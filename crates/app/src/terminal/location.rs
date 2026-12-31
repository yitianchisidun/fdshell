//! OSC 7 is an untrusted display hint from this terminal, never an instruction.
//! No shell commands, local path access, new host or write target is accepted.
use crate::egui;
use std::time::{Duration, Instant};

pub(crate) struct Location {
    pub(super) refill: usize,
    pub(crate) no_alt_scroll: bool,
    host: String,
    last: Option<(String, Instant)>,
    title: Option<(String, usize)>,
    lossy_row: Option<usize>,
    // A ConPTY resize replays a partial old screen before the shell redraws.
    resized: Option<Instant>,
}
impl Location {
    pub fn new(host: &str) -> Self {
        Self {
            refill: 0,
            no_alt_scroll: false,
            host: host.to_owned(),
            last: None,
            title: None,
            lossy_row: None,
            resized: None,
        }
    }
    pub(super) fn resizing(&mut self) {
        self.resized = Some(Instant::now());
        // A title mapped to the old screen row is not an identity for a
        // basename on the resized screen. Keep explicit OSC 7 reports.
        self.title = None;
    }

    fn settle(&self) -> Duration {
        self.resized.map_or(Duration::ZERO, |at| {
            Duration::from_millis(250).saturating_sub(at.elapsed())
        })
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
        checked_path(String::from_utf8(bytes).ok()?)
    }
}
impl vt100::Callbacks for Location {
    fn unhandled_csi(
        &mut self,
        _: &mut vt100::Screen,
        i1: Option<u8>,
        i2: Option<u8>,
        params: &[&[u16]],
        c: char,
    ) {
        if i1 == Some(b'?')
            && i2.is_none()
            && matches!(c, 'h' | 'l')
            && params.contains(&[1007].as_slice())
        {
            self.no_alt_scroll = c == 'l';
        }
    }
    // vt100 omits invalid UTF-8 from cells. Never treat the remaining
    // fragments as an intact path, including on an explicit terminal drop.
    fn unhandled_char(&mut self, screen: &mut vt100::Screen, _: char) {
        if !screen.alternate_screen() {
            self.lossy_row =
                Some(screen.scrollback_len() + usize::from(screen.cursor_position().0));
        }
    }
    fn on_scroll(&mut self, _: vt100::capture::RowContents<'_>, alternate: bool) {
        if !alternate {
            self.lossy_row = self.lossy_row.and_then(|r| r.checked_sub(1));
            self.title = self
                .title
                .take()
                .and_then(|(text, row)| Some((text, row.checked_sub(1)?)));
        }
    }
    fn set_window_title(&mut self, screen: &mut vt100::Screen, data: &[u8]) {
        // Some bashrc variants put the full path only in the xterm title.
        // Never retain arbitrary titles or use a title without a live prompt.
        self.title = std::str::from_utf8(data)
            .ok()
            .filter(|s| !screen.alternate_screen() && s.len() <= 2048)
            .filter(|s| {
                s.split_once(':').is_some_and(|(login, path)| {
                    valid_login(login) && path.trim_start().starts_with(['/', '~'])
                })
            })
            .map(|s| {
                (
                    s.to_owned(),
                    screen.scrollback_len() + usize::from(screen.cursor_position().0),
                )
            });
    }
    fn unhandled_osc(&mut self, screen: &mut vt100::Screen, params: &[&[u8]]) {
        if let [b"7", data] = params
            && !screen.alternate_screen()
        {
            self.last = self.parse(data).map(|path| (path, Instant::now()));
        }
    }
}

fn checked_path(mut path: String) -> Option<String> {
    if !path.starts_with('/')
        || !crate::files::valid_path(&path)
        || path.contains(['\\', '\u{fffd}'])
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

fn expand(raw: &str, home: &str) -> Option<String> {
    // PROMPT_DIRTRIM can abbreviate a path. Never try to reconstruct it.
    if raw.split('/').any(|s| matches!(s, "..." | "…")) {
        return None;
    }
    let path = if raw == "~" || raw.starts_with("~/") {
        if !home.starts_with('/') {
            return None;
        }
        if raw == "~" {
            home.to_owned()
        } else {
            format!("{}{}", home.trim_end_matches('/'), &raw[1..])
        }
    } else {
        raw.to_owned()
    };
    checked_path(path)
}

fn valid_login(login: &str) -> bool {
    login.split_once('@').is_some_and(|(user, host)| {
        !user.is_empty()
            && !host.is_empty()
            && user
                .bytes()
                .chain(host.bytes())
                .all(|b| b.is_ascii_alphanumeric() || b".-_".contains(&b))
    })
}

fn prompt_line(parser: &vt100::Parser<Location>, wrapped: bool) -> Option<(String, usize)> {
    let screen = parser.screen();
    if screen.alternate_screen() || screen.scrollback() != 0 || screen.hide_cursor() {
        return None;
    }
    let (row, col) = screen.cursor_position();
    let width = screen.size().1.get();
    if col > width || screen.row_wrapped(row) {
        return None;
    }
    let mut start = row;
    while start > 0 && screen.row_wrapped(start - 1) {
        if !wrapped || usize::from(row - start + 1) * usize::from(width) > 4096 {
            return None;
        }
        start -= 1;
    }
    let offset = screen.scrollback_len();
    if parser
        .callbacks()
        .lossy_row
        .is_some_and(|r| (offset + usize::from(start)..=offset + usize::from(row)).contains(&r))
    {
        return None;
    }
    let mut line = screen.contents_between(start, 0, row, col);
    // Readline can repaint a prompt over a soft-wrapped old one without
    // erasing its prefix. Reject concatenated logins even after settling.
    // Do not infer a destination by cutting away part of a remote path.
    if let Some((head, tail)) = line.split_once(':') {
        let prefix = head.rsplit_once(") ").map_or(head, |(_, s)| s);
        let login = prefix.strip_prefix('[').unwrap_or(prefix);
        if valid_login(login)
            && tail
                .match_indices(login)
                .any(|(i, _)| tail[i + login.len()..].starts_with([':', ' ']))
        {
            return None;
        }
    }
    // ConPTY can move over the final blank without writing a space.
    if col > 0 && !screen.cell(row, col - 1)?.has_contents() && line.ends_with(['$', '#']) {
        line.push(' ');
    }
    // A cursor moved back to the prompt may have input to its right.
    if (col..width).any(|x| {
        screen
            .cell(row, x)
            .is_some_and(|c| !c.contents().trim().is_empty())
    }) {
        return None;
    }
    Some((line, offset + usize::from(start)))
}

// Read-only fallback for conventional Bash and Zsh prompts. Require a login
// and an absolute or home-relative path. A basename alone is ambiguous.
fn prompt_parts<'a>(line: &'a str, title: Option<&'a str>) -> Option<(&'a str, &'a str)> {
    let line = line
        .strip_suffix(' ')
        .unwrap_or(line)
        .strip_suffix(['$', '#', '%'])?;
    if line.contains("$ ") || line.contains("# ") || line.contains("% ") {
        return None;
    }
    let line = if let Some(prefix) = line.strip_prefix('(') {
        let (env, rest) = prefix.split_once(") ")?;
        if env.is_empty()
            || !env
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
        {
            return None;
        }
        rest
    } else {
        line
    };
    let line = if let Some(start) = line.strip_prefix('[') {
        start.strip_suffix(']')?
    } else {
        line.strip_suffix(' ').unwrap_or(line)
    };
    let (login, raw) = line.split_once([':', ' '])?;
    if !valid_login(login) {
        return None;
    }
    let raw = raw.strip_prefix(' ').unwrap_or(raw);
    if raw.starts_with('/') || raw == "~" || raw.starts_with("~/") {
        return Some((login, raw));
    }
    let path = title?.strip_prefix(login)?.strip_prefix(':')?.trim_start();
    (!raw.is_empty() && path.rsplit('/').next() == Some(raw)).then_some((login, path))
}

#[derive(Default)]
pub(crate) struct Follow {
    pub paused: bool,
    seen: Option<String>,
    identity: Option<String>,
    hint: Option<(String, Instant)>,
    report: Option<Instant>,
    prefer_prompt: bool,
    requested: Option<Instant>,
}
impl Follow {
    fn matches_login(&self, login: &str, user: &str) -> bool {
        login
            .split_once('@')
            .is_some_and(|(account, host)| account == user && !host.contains('@'))
            && self.identity.as_deref().is_none_or(|old| old == login)
    }
    // Explicit drops require the original single-line, fully specified prompt.
    // Never use a cached OSC, a title, or the broader navigation fallbacks.
    pub fn current_prompt(
        &self,
        parser: &vt100::Parser<Location>,
        user: &str,
        home: &str,
    ) -> Option<String> {
        if !parser.callbacks().settle().is_zero() {
            return None;
        }
        let (line, _) = prompt_line(parser, false)?;
        let (colon, end) = crate::hints::prompt(line.as_bytes())?;
        if end + 2 != line.len() || !self.matches_login(&line[..colon], user) {
            return None;
        }
        expand(&line[colon + 1..end], home)
    }
    pub fn toggle(&mut self) {
        self.paused = !self.paused;
        self.seen = None;
    }
    fn observe(&mut self, parser: &vt100::Parser<Location>, user: &str, home: &str) -> Option<()> {
        let (line, row) = prompt_line(parser, true)?;
        // A previous directory can have an identical basename.
        let title = parser
            .callbacks()
            .title
            .as_ref()
            .filter(|(_, at)| *at == row)
            .map(|(s, _)| s.as_str());
        let (login, raw) = prompt_parts(&line, title)?;
        if !self.matches_login(login, user) {
            return None;
        }
        let path = expand(raw, home)?;
        self.identity.get_or_insert_with(|| login.to_owned());
        if self.hint.as_ref().is_none_or(|(p, _)| *p != path) {
            self.hint = Some((path, Instant::now()));
            self.prefer_prompt = true;
        }
        Some(())
    }
    pub fn target(
        &mut self,
        ctx: &egui::Context,
        parser: &vt100::Parser<Location>,
        user: &str,
        home: &str,
        current: &str,
    ) -> Option<String> {
        let location = parser.callbacks();
        let screen = parser.screen();
        if screen.alternate_screen() || screen.scrollback() != 0 || screen.hide_cursor() {
            return None;
        }
        let wait = location.settle();
        if !wait.is_zero() {
            ctx.request_repaint_after(wait);
            return None;
        }
        let live = self.observe(parser, user, home).is_some();
        // A fresh OSC 7 wins over the prompt drawn with it. A later prompt
        // change can take over if the shell stops sending directory reports.
        let report = location.last.as_ref().map(|(_, at)| *at);
        if self.report != report {
            self.report = report;
            self.prefer_prompt = false;
        }
        if self.paused {
            return None;
        }
        let (path, at) = if self.prefer_prompt || report.is_none() {
            if !live {
                return None;
            }
            self.hint.as_ref()?
        } else {
            location.last.as_ref()?
        };
        if self.seen.as_ref() == Some(path) {
            return None;
        }
        if path == current {
            self.seen = Some(path.clone());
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
        self.seen = Some(path.clone());
        self.requested = Some(Instant::now());
        Some(path.clone())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    fn parser() -> vt100::Parser<Location> {
        vt100::Parser::new_with_callbacks(
            vt100::Parser::DEFAULT_ROWS,
            vt100::Parser::DEFAULT_COLS,
            0,
            Location::new("demo"),
        )
    }
    #[test]
    fn extended_prompts_only_navigate_a_live_browser() {
        for (line, expected) in [
            ("(venv) dev@alias:~/项目$ ", "/home/dev/项目"),
            ("[dev@alias /srv/test data]$ ", "/srv/test data"),
            ("dev@alias /srv/app % ", "/srv/app"),
            (
                "\x1b]0;dev@alias:~/应用/data\x07[dev@alias data]$ ",
                "/home/dev/应用/data",
            ),
            (
                "\x1b]2;dev@alias: /srv/data\x1b\\[dev@alias data]$ ",
                "/srv/data",
            ),
        ] {
            let mut t = parser();
            let mut f = Follow::default();
            for chunk in line.as_bytes().chunks(2) {
                t.process(chunk);
            }
            assert!(f.observe(&t, "dev", "/home/dev").is_some(), "{line}");
            assert_eq!(f.hint.as_ref().map(|h| h.0.as_str()), Some(expected));
            assert!(f.current_prompt(&t, "dev", "/home/dev").is_none());
        }
    }
    #[test]
    fn incomplete_or_ambiguous_prompts_cannot_redirect_navigation() {
        for line in [
            "[dev@server data]$ ",
            "dev@server:/work/dispatdev@server:/work/dispatch/app$ ",
            "(venv) dev@server:/olddev@server:/fresh$ ",
            "dev@server:/srv/app#dev@server:/srv/app# ",
            "\x1b]0;dev@server:/old/data\x07\r\n[dev@server data]$ ",
            "\x1b]0;dev@other:/srv/data\x07[dev@server data]$ ",
            "\x1b]0;root@server:/srv/data\x07[dev@server data]$ ",
            "\x1b]0;dev@server:/srv/data\x07[dev@server else]$ ",
            "\x1b]0;dev@server:/srv/../data\x07[dev@server data]$ ",
            "dev@server:~/.../data$ ",
            "dev@server:~/\u{fffd}$ ",
            "dev@server:~/\u{202e}test$ ",
            "dev@server:~/test$ cd /tmp$ ",
            "dev@server:~/test$ edit\x1b[4D",
            "dev@server:~/test\r\n/path$ ",
            "\x1b[?25ldev@server:~/test$ ",
            "\x1b[?1049hdev@server:~/test$ ",
        ] {
            let mut t = parser();
            t.process(line.as_bytes());
            let mut f = Follow::default();
            assert!(f.observe(&t, "dev", "/home/dev").is_none(), "{line}");
            assert!(f.current_prompt(&t, "dev", "/home/dev").is_none(), "{line}");
        }
    }
    #[test]
    fn resized_screen_cannot_navigate_or_target_a_drop_during_redraw()
    -> Result<(), Box<dyn std::error::Error>> {
        let ctx = egui::Context::default();
        let mut t = parser();
        let mut f = Follow::default();
        t.process(b"dev@server:/work/dispatch/app$ ");
        assert!(
            f.target(&ctx, &t, "dev", "/home/dev", "/work/dispatch/app")
                .is_none()
        );
        super::super::viewport::resize(&mut t, vt100::Parser::DEFAULT_ROWS, 42u16.try_into()?);
        t.process(b"\r\x1b[2Kdev@server:/work/dispat$ ");
        assert!(
            f.target(&ctx, &t, "dev", "/home/dev", "/work/dispatch/app")
                .is_none()
        );
        assert!(f.current_prompt(&t, "dev", "/home/dev").is_none());
        assert_eq!(
            f.hint.as_ref().map(|(p, _)| p.as_str()),
            Some("/work/dispatch/app")
        );
        t.callbacks_mut().resized = Some(Instant::now() - Duration::from_secs(1));
        t.process(b"\r\x1b[2Kdev@server:/work/dispatdev@server:/work/dispatch/app$ ");
        assert!(f.observe(&t, "dev", "/home/dev").is_none());
        t.process(b"\r\ndev@server:/srv/data$ ");
        assert!(f.observe(&t, "dev", "/home/dev").is_some());
        f.hint.as_mut().ok_or("missing hint")?.1 = Instant::now() - Duration::from_secs(1);
        assert_eq!(
            f.target(&ctx, &t, "dev", "/home/dev", "/work/dispatch/app")
                .as_deref(),
            Some("/srv/data")
        );
        Ok(())
    }
    #[test]
    fn long_prompt_uses_only_soft_wraps() -> Result<(), Box<dyn std::error::Error>> {
        for cols in 12u16..38 {
            let mut t = parser();
            t.set_size(vt100::Parser::DEFAULT_ROWS, cols.try_into()?);
            t.process("dev@host:\x1b[34m/srv/服务目录/client data/source\x1b[0m$ ".as_bytes());
            let mut f = Follow::default();
            // With one spare column before a wide glyph vt100 leaves
            // the wrap flag clear. A hard newline must never be guessed.
            if matches!(cols, 15 | 17 | 19 | 21) {
                assert!(f.observe(&t, "dev", "/home/dev").is_none(), "{cols}");
                continue;
            }
            assert!(f.observe(&t, "dev", "/home/dev").is_some(), "{cols}");
            assert_eq!(
                f.hint.as_ref().map(|h| h.0.as_str()),
                Some("/srv/服务目录/client data/source"),
                "{cols}"
            );
            assert!(f.current_prompt(&t, "dev", "/home/dev").is_none());
        }
        Ok(())
    }
    #[test]
    fn an_old_osc_cannot_mask_new_prompts_or_override_a_pause() {
        let ctx = egui::Context::default();
        let mut t = parser();
        let mut f = Follow::default();
        t.process(b"\x1b]7;file://demo/srv\x07dev@demo:~$ ");
        let before = Instant::now() - Duration::from_secs(1);
        if let Some((_, at)) = &mut t.callbacks_mut().last {
            *at = before;
        }
        assert_eq!(
            f.target(&ctx, &t, "dev", "/home/dev", "/").as_deref(),
            Some("/srv")
        );
        assert!(f.target(&ctx, &t, "dev", "/home/dev", "/srv").is_none());
        f.toggle();
        t.process(b"\r\ndev@demo:/var/log$ ");
        assert!(f.target(&ctx, &t, "dev", "/home/dev", "/srv").is_none());
        if let Some((_, at)) = &mut f.hint {
            *at = before;
        }
        f.requested = None;
        f.toggle();
        assert_eq!(
            f.target(&ctx, &t, "dev", "/home/dev", "/srv").as_deref(),
            Some("/var/log")
        );
        assert!(f.target(&ctx, &t, "dev", "/home/dev", "/manual").is_none());
    }
    #[test]
    fn drop_requires_live_prompt_even_when_follow_is_paused() {
        let mut t = parser();
        let mut f = Follow::default();
        f.toggle();
        t.process(b"root@server:~/site# ");
        let _ = f.observe(&t, "root", "/root");
        assert_eq!(
            f.current_prompt(&t, "root", "/root").as_deref(),
            Some("/root/site")
        );
        t.process(b"cd /var\r\n");
        assert!(f.current_prompt(&t, "root", "/root").is_none());
        t.process(b"root@server:/var# ");
        assert_eq!(
            f.current_prompt(&t, "root", "/root").as_deref(),
            Some("/var")
        );
        t.process(b"\x1b[?1049h");
        assert!(f.current_prompt(&t, "root", "/root").is_none());
    }
    #[test]
    fn prompt_fallback_binds_login_home_and_host_alias() {
        let mut t = parser();
        let mut f = Follow::default();
        for line in [
            "root@server:~/workspace# ",
            "root@other:/bad# ",
            "dev@server:/bad$ ",
            "root@server:/bad# cd /tmp",
            "root@server:~/../bad# ",
        ] {
            t.process(format!("\r\n{line}").as_bytes());
            let _ = f.observe(&t, "root", "/root");
            assert_eq!(
                f.hint.as_ref().map(|v| v.0.as_str()),
                Some("/root/workspace")
            );
        }
        t.process(b"\r\nroot@server:/var/www# ");
        let _ = f.observe(&t, "root", "/root");
        assert_eq!(f.hint.as_ref().map(|v| v.0.as_str()), Some("/var/www"));
    }
    #[test]
    fn rapid_navigation_uses_the_latest_path_without_a_multi_second_delay() {
        let ctx = egui::Context::default();
        let mut t = parser();
        let mut f = Follow::default();
        let now = Instant::now();
        t.callbacks_mut().last = Some(("/first".into(), now - Duration::from_millis(100)));
        assert_eq!(
            f.target(&ctx, &t, "root", "/root", "/").as_deref(),
            Some("/first")
        );
        t.callbacks_mut().last = Some(("/second".into(), now));
        assert!(f.target(&ctx, &t, "root", "/root", "/first").is_none());
        t.callbacks_mut().last = Some(("/final".into(), now - Duration::from_millis(80)));
        f.requested = Some(now - Duration::from_millis(240));
        assert_eq!(
            f.target(&ctx, &t, "root", "/root", "/first").as_deref(),
            Some("/final")
        );
        assert!(f.target(&ctx, &t, "root", "/root", "/first").is_none());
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
            f.target(&ctx, &t, "user", "/home", "/home").as_deref(),
            Some("/srv")
        );
        t.process(b"\x1b]7;file://demo/srv\x07");
        assert_eq!(f.target(&ctx, &t, "user", "/home", "/home"), None);
        t.process(b"\x1b]7;file://demo/log\x07");
        f.toggle();
        assert_eq!(f.target(&ctx, &t, "user", "/home", "/home"), None);
        t.process(b"\x1b]7;file://other/path\x07");
        assert!(t.callbacks().last.is_none());
    }
}
