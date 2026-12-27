//! OSC 7 is an untrusted display hint from this terminal, never an instruction.
//! No shell commands, local path access, new host or write target is accepted.
use crate::egui;
use std::time::{Duration, Instant};

pub(crate) struct Location {
    pub(super) refill: usize,
    host: String,
    last: Option<(String, Instant)>,
}
impl Location {
    pub fn new(host: &str) -> Self {
        Self {
            refill: 0,
            host: host.to_owned(),
            last: None,
        }
    }
    fn parse(&self, data: &[u8]) -> Option<String> {
        if data.len() > 2048 {
            return None;
        }
        let uri = std::str::from_utf8(data).ok()?.strip_prefix("file://")?;
        let (host, part) = uri.split_once('/')?;
        if host.is_empty()
            || !host.eq_ignore_ascii_case(&self.host)
            || host.contains(['@', '?', '#', '%', '\\'])
        {
            return None;
        }
        let mut bytes = vec![b'/'];
        let mut input = part.bytes();
        while let Some(c) = input.next() {
            match c {
                b'%' => {
                    let digit = |c: u8| char::from(c).to_digit(16).map(|n| n as u8);
                    let v = digit(input.next()?)? * 16 + digit(input.next()?)?;
                    if v == b'/' {
                        return None;
                    }
                    bytes.push(v);
                }
                b'?' | b'#' => return None,
                _ => bytes.push(c),
            }
        }
        let mut path = String::from_utf8(bytes).ok()?;
        if !crate::files::valid_path(&path)
            || path.contains('\\')
            || path.contains("//")
            || path.split('/').any(|s| matches!(s, "." | ".."))
        {
            return None;
        }
        if path.len() > 1 && path.ends_with('/') {
            path.pop();
        }
        Some(path)
    }
}
impl vt100::Callbacks for Location {
    fn unhandled_osc(&mut self, screen: &mut vt100::Screen, params: &[&[u8]]) {
        if let [b"7", data] = params
            && !screen.alternate_screen()
        {
            let Some(path) = self.parse(data) else {
                self.last = None;
                return;
            };
            if self.last.as_ref().is_none_or(|(p, _)| p != &path) {
                self.last = Some((path, Instant::now()));
            }
        }
    }
}
#[derive(Default)]
pub(crate) struct Follow {
    pub paused: bool,
    seen: Option<Instant>,
    identity: Option<String>,
    hint: Option<(String, Instant)>,
    requested: Option<Instant>,
}
impl Follow {
    // Explicit drops must resolve a live prompt, even if browsing is paused.
    // Never reuse a cached OSC message, old prompt or a manually browsed folder.
    pub fn current_prompt(&self, screen: &vt100::Screen, user: &str, home: &str) -> Option<String> {
        let mut fresh = Self {
            identity: self.identity.clone(),
            ..Self::default()
        };
        fresh.observe(screen, user, home);
        fresh.hint.map(|(path, _)| path)
    }
    pub fn toggle(&mut self) {
        self.paused = !self.paused;
        self.seen = None;
    }
    // Read the current prompt only. A hint can navigate the same read-only
    // browser channel, never authenticate, run shell text or initiate a write.
    pub fn observe(&mut self, screen: &vt100::Screen, user: &str, home: &str) {
        if screen.alternate_screen() || screen.scrollback() != 0 || screen.hide_cursor() {
            return;
        }
        let (r, c) = screen.cursor_position();
        if !(5..=screen.size().1.get()).contains(&c) {
            return;
        }
        let mut row = String::with_capacity(c as usize);
        for x in 0..c {
            let Some(cell) = screen.cell(r, x) else {
                return;
            };
            if cell.is_wide_continuation() {
                continue;
            }
            if cell.has_contents() {
                row.push_str(cell.contents());
            } else {
                row.push(' ');
            }
        }
        let Some((colon, end)) = crate::hints::prompt(row.as_bytes()) else {
            return;
        };
        let login = &row[..colon];
        let Some((account, host)) = login.split_once('@') else {
            return;
        };
        if end + 2 != row.len()
            || account != user
            || host.contains('@')
            || self.identity.as_deref().is_some_and(|old| old != login)
        {
            return;
        }
        let raw = &row[colon + 1..end];
        let path = if raw == "~" || raw.starts_with("~/") {
            if !home.starts_with('/') {
                return;
            }
            if raw == "~" {
                home.to_owned()
            } else {
                format!("{}{}", home.trim_end_matches('/'), &raw[1..])
            }
        } else {
            raw.to_owned()
        };
        if !path.starts_with('/')
            || !crate::files::valid_path(&path)
            || path.contains('\\')
            || path.contains("//")
            || path.split('/').any(|s| matches!(s, "." | ".."))
        {
            return;
        }
        self.identity.get_or_insert_with(|| login.to_owned());
        if self.hint.as_ref().is_none_or(|(p, _)| *p != path) {
            self.hint = Some((path, Instant::now()));
        }
    }
    pub fn target(
        &mut self,
        ctx: &egui::Context,
        location: &Location,
        current: &str,
    ) -> Option<String> {
        if self.paused {
            return None;
        }
        let (path, at) = location.last.as_ref().or(self.hint.as_ref())?;
        if self.seen == Some(*at) {
            return None;
        }
        if path == current {
            self.seen = Some(*at);
            return None;
        }
        let settle = Duration::from_millis(65).saturating_sub(at.elapsed());
        let throttle = self.requested.map_or(Duration::ZERO, |t| {
            Duration::from_millis(220).saturating_sub(t.elapsed())
        });
        let delay = settle.max(throttle);
        if !delay.is_zero() {
            ctx.request_repaint_after(delay);
            return None;
        }
        self.seen = Some(*at);
        self.requested = Some(Instant::now());
        Some(path.clone())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn drop_requires_live_prompt_even_when_follow_is_paused() {
        let mut t = vt100::Parser::default();
        let mut f = Follow::default();
        f.toggle();
        t.process(b"root@server:~/site# ");
        f.observe(t.screen(), "root", "/root");
        assert_eq!(
            f.current_prompt(t.screen(), "root", "/root").as_deref(),
            Some("/root/site")
        );
        t.process(b"cd /var\r\n");
        assert!(f.current_prompt(t.screen(), "root", "/root").is_none());
        t.process(b"root@server:/var# ");
        assert_eq!(
            f.current_prompt(t.screen(), "root", "/root").as_deref(),
            Some("/var")
        );
        t.process(b"\x1b[?1049h");
        assert!(f.current_prompt(t.screen(), "root", "/root").is_none());
    }
    #[test]
    fn prompt_fallback_binds_login_home_and_host_alias() {
        let mut t = vt100::Parser::default();
        let mut f = Follow::default();
        for line in [
            "root@server:~/workspace# ",
            "root@other:/bad# ",
            "dev@server:/bad$ ",
            "root@server:/bad# cd /tmp",
            "root@server:~/../bad# ",
        ] {
            t.process(format!("\r\n{line}").as_bytes());
            f.observe(t.screen(), "root", "/root");
            assert_eq!(
                f.hint.as_ref().map(|v| v.0.as_str()),
                Some("/root/workspace")
            );
        }
        t.process(b"\r\nroot@server:/var/www# ");
        f.observe(t.screen(), "root", "/root");
        assert_eq!(f.hint.as_ref().map(|v| v.0.as_str()), Some("/var/www"));
    }
    #[test]
    fn rapid_navigation_uses_the_latest_path_without_a_multi_second_delay() {
        let ctx = egui::Context::default();
        let mut location = Location::new("demo");
        let mut f = Follow::default();
        let now = Instant::now();
        location.last = Some(("/first".into(), now - Duration::from_millis(100)));
        assert_eq!(f.target(&ctx, &location, "/").as_deref(), Some("/first"));
        location.last = Some(("/second".into(), now));
        assert!(f.target(&ctx, &location, "/first").is_none());
        location.last = Some(("/final".into(), now - Duration::from_millis(80)));
        f.requested = Some(now - Duration::from_millis(240));
        assert_eq!(
            f.target(&ctx, &location, "/first").as_deref(),
            Some("/final")
        );
        assert!(f.target(&ctx, &location, "/first").is_none());
    }
    #[test]
    fn only_current_host_absolute_paths() {
        let l = Location::new("demo");
        assert_eq!(
            l.parse(b"file://DEMO/srv/a%20b/").as_deref(),
            Some("/srv/a b")
        );
        assert_eq!(
            l.parse(b"file://demo/%E8%B5%84%E6%96%99").as_deref(),
            Some("/资料")
        );
        for s in [
            "file:///srv",
            "file://other/srv",
            "file://demo@other/",
            "file://demo/srv?next",
            "file://demo//tmp",
            "file://demo/../tmp",
            "file://demo/%2e%2e/x",
            "file://demo/a%2Fb",
            "file://demo/%00",
            "file://demo/%5c",
            "file://demo/%ff",
            "file://demo/%",
            "file://demo/%e2%80%ae",
            "https://demo/path",
        ] {
            assert!(l.parse(s.as_bytes()).is_none(), "{s}");
        }
    }
    #[test]
    fn fragmented_hints_are_session_bound_and_never_replayed() {
        let mut t = vt100::Parser::new_with_callbacks(
            vt100::Parser::DEFAULT_ROWS,
            vt100::Parser::DEFAULT_COLS,
            0,
            Location::new("demo"),
        );
        t.process(b"user@demo:/etc$ cd /tmp\r\n\x1b]7;file://de");
        assert!(t.callbacks().last.is_none());
        t.process(b"mo/srv\x1b\\");
        assert_eq!(
            t.callbacks().last.as_ref().map(|v| v.0.as_str()),
            Some("/srv")
        );
        let mut f = Follow::default();
        let ctx = egui::Context::default();
        if let Some((_, at)) = &mut t.callbacks_mut().last {
            *at -= Duration::from_secs(4);
        }
        assert_eq!(
            f.target(&ctx, t.callbacks(), "/home").as_deref(),
            Some("/srv")
        );
        t.process(b"\x1b]7;file://demo/srv\x07");
        assert_eq!(f.target(&ctx, t.callbacks(), "/home"), None);
        t.process(b"\x1b]7;file://demo/log\x07");
        f.toggle();
        assert_eq!(f.target(&ctx, t.callbacks(), "/home"), None);
        t.process(b"\x1b]7;file://other/path\x07");
        assert!(t.callbacks().last.is_none());
    }
}
