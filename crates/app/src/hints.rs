//! Derive style and suggestions from echoed cells only, never from raw key history.
use eframe::egui::{Color32, Key};
use fdshell_catalog::commands::all;
use std::borrow::Cow;

#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub(crate) enum Tone {
    #[default]
    Plain,
    Host,
    Path,
    Command,
    Number,
    Option,
}

impl Tone {
    pub fn shell(self, dark: bool) -> Color32 {
        let p = crate::ui::theme::palette(dark);
        match self {
            Self::Host => p.literal,
            Self::Path => p.blue,
            Self::Command => p.word,
            Self::Number => p.gold,
            Self::Option => p.flag,
            Self::Plain => p.ink,
        }
    }
    pub fn ink(self, dark: bool) -> Color32 {
        let p = crate::ui::theme::palette(dark);
        match self {
            Self::Host => p.blue,
            Self::Path => p.sky,
            Self::Command => p.gold,
            Self::Option => p.word,
            Self::Number => p.rose,
            Self::Plain => p.ink,
        }
    }
}

#[cfg(test)]
const COLS: usize = 80;
pub(crate) fn prompt(row: &[u8]) -> Option<(usize, usize)> {
    let colon = row.iter().position(|&b| b == b':')?;
    let login = &row[..colon];
    let at = login.iter().position(|&b| b == b'@')?;
    if at == 0
        || at + 1 >= colon
        || !login
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || b"@.-_".contains(b))
    {
        return None;
    }
    let end = row.windows(2).position(|w| matches!(w, b"$ " | b"# "))?;
    if end <= colon + 1 {
        return None;
    }
    Some((colon, end))
}

// The caller supplies one slice of the frame buffer per line. Return whether
// this is a prompt so painting does not parse the same line twice.
pub(crate) fn color_line(row: &[u8], result: &mut [Tone]) -> bool {
    debug_assert_eq!(result.len(), row.len());
    result.fill(Tone::Plain);
    if let Some((colon, end)) = prompt(row) {
        result[..colon].fill(Tone::Host);
        result[end] = Tone::Number;
        result[colon + 1..end].fill(Tone::Path);
        let mut start = end + 2;
        let mut first = true;
        for word in row[start..].split(|&b| b == b' ') {
            if !word.is_empty() {
                let tone = if first {
                    Tone::Command
                } else if word.starts_with(b"-") {
                    Tone::Option
                } else if word.starts_with(b"/") || word.starts_with(b"~/") {
                    Tone::Path
                } else {
                    Tone::Plain
                };
                result[start..start + word.len()].fill(tone);
                first = false;
            }
            start += word.len() + 1;
        }
        return true;
    }
    let mut i = 0;
    while i < row.len() {
        let start = i;
        while i < row.len() && row[i] != b' ' {
            i += 1;
        }
        let word = &row[start..i];
        if !word.is_empty() {
            if word.ends_with(b"/") {
                result[start..i].fill(Tone::Host);
            } else if word.starts_with(b"/") {
                result[start..i].fill(Tone::Path);
            } else if word[0].is_ascii_digit() {
                let n = word
                    .iter()
                    .take_while(|b| b.is_ascii_digit() || b".%".contains(b))
                    .count();
                result[start..start + n].fill(Tone::Number);
            } else if matches!(
                word,
                b"Ubuntu"
                    | b"Linux"
                    | b"INFO"
                    | b"Processes:"
                    | b"Last"
                    | b"login:"
                    | b"System"
                    | b"load:"
                    | b"Memory"
                    | b"Swap"
                    | b"usage:"
            ) {
                result[start..i].fill(Tone::Host);
            }
        }
        i += 1;
    }
    false
}

#[cfg(test)]
fn tones(row: &[u8]) -> Vec<Tone> {
    let mut out = vec![Tone::Plain; row.len()];
    color_line(row, &mut out);
    out
}

#[derive(Default)]
pub(crate) struct Hints {
    // A PTY echo alone cannot distinguish recalled text from typing.
    // Keep only a per-terminal mode flag, never a local history buffer.
    browsing_history: bool,
    prefix: String,
    pub items: Vec<(Cow<'static, str>, &'static str)>,
    pub selected: Option<usize>,
}
impl Hints {
    pub fn prefix(&self) -> &str {
        &self.prefix
    }
    pub fn reset(&mut self) {
        self.prefix.clear();
        self.dismiss();
    }
    pub fn dismiss(&mut self) {
        self.selected = None;
        self.items.clear();
    }
    #[cfg(test)]
    fn update(&mut self, row: &[u8], col: usize) {
        self.complete(row, col, "", std::iter::empty());
    }
    pub fn complete<'a>(
        &mut self,
        row: &[u8],
        col: usize,
        base: &str,
        dirs: impl Iterator<Item = &'a str>,
    ) {
        let Some((colon, end)) = prompt(row) else {
            return self.reset();
        };
        if col <= end + 2 || col >= row.len() || row[col..].iter().any(|&v| v != b' ') {
            return self.reset();
        }
        let value = &row[end + 2..col];
        if value.len() > 40
            || !value
                .iter()
                .all(|v| v.is_ascii_alphanumeric() || b" -_./".contains(v))
        {
            return self.reset();
        }
        let Ok(prefix) = std::str::from_utf8(value) else {
            return self.reset();
        };
        if prefix == self.prefix {
            return;
        }
        self.reset();
        self.prefix.push_str(prefix);
        if self.browsing_history {
            return;
        }
        // Entries are untrusted. Only plain path components from this session's
        // current directory page can contribute a suffix. No remote lookup.
        if let Some(arg) = prefix.strip_prefix("cd ") {
            let (parent, part) = arg
                .rsplit_once('/')
                .map_or(("", arg), |(parent, part)| (&arg[..=parent.len()], part));
            if !base.starts_with('/')
                || (if parent.is_empty() {
                    &row[colon + 1..end] != base.as_bytes()
                } else {
                    parent.strip_suffix('/') != Some(base.trim_end_matches('/'))
                })
            {
                return;
            }
            for dir in dirs
                .filter(|s| {
                    s.starts_with(part)
                        && !s.is_empty()
                        && !matches!(*s, "." | "..")
                        && !s.starts_with('-')
                        && s.bytes()
                            .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
                        && end + 2 + 3 + parent.len() + s.len() + 1 < row.len()
                })
                .take(6)
            {
                self.items
                    .push((Cow::Owned(format!("cd {parent}{dir}/")), "目录"));
            }
            return;
        }
        // Only insert a flag from the bundled dictionary. Argument placeholders
        // and explanations are display-only and never reach the PTY.
        if prefix.contains(' ') {
            for template in [
                "vi -c 'set number' ",
                "vim -c 'set number' ",
                "nvim -c 'set number' ",
            ] {
                if template.starts_with(prefix) && end + 2 + template.len() < row.len() {
                    self.items.push((Cow::Borrowed(template), "带行号打开"));
                    return;
                }
            }
            for command in all().iter().filter(|c| {
                matches!(c.driver, "ssh" | "docker")
                    && prefix
                        .strip_prefix(c.name)
                        .is_some_and(|s| s.starts_with(' '))
            }) {
                for note in command.options.split(" · ") {
                    let Some((flag, help)) = note.split_once(' ') else {
                        continue;
                    };
                    if !flag.starts_with('-')
                        || flag.len() < 2
                        || !flag.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
                    {
                        continue;
                    }
                    let name = format!("{} {flag}", command.name);
                    if name.starts_with(prefix)
                        && name != prefix
                        && end + 2 + name.len() < row.len()
                    {
                        self.items.push((Cow::Owned(name), help));
                        if self.items.len() == 6 {
                            return;
                        }
                    }
                }
            }
            if !self.items.is_empty() {
                return;
            }
        }
        let extra = [
            ("ls -a", "包含隐藏项"),
            ("ls -l", "显示文件详情"),
            ("ls -lh", "以易读单位显示大小"),
            ("ls -t", "按修改时间排序"),
        ];
        let names = all()
            .iter()
            .filter(|c| matches!(c.driver, "ssh" | "docker"))
            .map(|c| (c.name, c.description));
        self.items.extend(
            names
                .chain(extra)
                .filter(|(name, _)| {
                    name.starts_with(prefix)
                        && name
                            .bytes()
                            .all(|v| v.is_ascii_alphanumeric() || b" -_./".contains(&v))
                })
                .map(|(n, d)| (Cow::Borrowed(n), d)),
        );
        self.items.sort_by_cached_key(|(name, _)| {
            (
                !name[prefix.len()..].starts_with(' ') && *name != prefix,
                name.len(),
                name.clone(),
            )
        });
        self.items.truncate(6);
        if self.items.len() == 1 && self.items[0].0 == prefix {
            self.dismiss();
        }
    }
    pub fn pick(&mut self, index: usize) -> Option<Vec<u8>> {
        let suffix = self
            .items
            .get(index)?
            .0
            .strip_prefix(&self.prefix)?
            .as_bytes()
            .to_vec();
        self.dismiss();
        Some(suffix)
    }
    /// Only a visible popup may consume a key. Once an arrow reaches the
    /// shell, suppress suggestions through subsequent echoes and cursor moves.
    pub fn route(&mut self, key: Option<Key>, packet: Vec<u8>) -> Vec<u8> {
        if let Some(suffix) = key.and_then(|k| self.key(k)) {
            return suffix;
        }
        self.dismiss();
        match packet.as_slice() {
            b"\x1b[A" | b"\x1b[B" | b"\x1bOA" | b"\x1bOB" | b"\x10" | b"\x0e" => {
                self.browsing_history = true
            }
            b"\r" | b"\x03" => {
                self.browsing_history = false;
            }
            b"\x7f" | b"\x1b[3~" | b"\x15" | b"\x17" | b"\x0b" => self.browsing_history = false,
            [first, ..] if *first >= 32 => self.browsing_history = false,
            _ => {}
        }
        packet
    }

    fn key(&mut self, key: Key) -> Option<Vec<u8>> {
        let n = self.items.len();
        if n == 0 {
            return None;
        }
        match key {
            Key::ArrowDown => self.selected = Some(self.selected.map_or(0, |i| (i + 1) % n)),
            Key::ArrowUp => self.selected = Some(self.selected.map_or(n - 1, |i| (i + n - 1) % n)),
            Key::Escape => self.dismiss(),
            Key::Enter if self.selected.is_some() => return self.pick(self.selected?),
            _ => return None,
        }
        Some(Vec::new())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn line(bytes: &[u8]) -> [u8; COLS] {
        let mut row = [b' '; COLS];
        row[..bytes.len()].copy_from_slice(bytes);
        row
    }
    #[test]
    fn shell_colors_are_display_only() {
        let row = tones(&line(b"root@host:~# pwd"));
        assert_eq!(row[0], Tone::Host);
        assert_eq!(row[10], Tone::Path);
        assert_eq!(row[13], Tone::Command);
        let row = tones(&line(b"Ubuntu 22.04 /srv"));
        assert_eq!(row[7], Tone::Number);
        assert_eq!(row[13], Tone::Path);
    }
    #[test]
    fn editor_template_is_explicit_and_never_runs_the_command() {
        for name in ["vi", "vim", "nvim"] {
            let mut hints = Hints::default();
            let prefix = format!("test@host:~$ {name} ");
            hints.update(&line(prefix.as_bytes()), prefix.len());
            assert_eq!(hints.pick(0), Some(b"-c 'set number' ".to_vec()));
            hints.reset();
            hints.update(&line(prefix.as_bytes()), prefix.len());
            assert_eq!(hints.route(Some(Key::Enter), vec![13]), vec![13]);
        }
    }

    #[test]
    fn touch_completion_only_adds_the_missing_suffix() {
        let mut hints = Hints::default();
        let prefix = b"root@host:~/workspace# touc";
        hints.update(&line(prefix), prefix.len());
        assert_eq!(hints.items.len(), 1);
        assert_eq!(hints.items[0].0, "touch");
        assert!(hints.items[0].1.contains("时间戳"));
        assert_eq!(hints.selected, None);
        assert_eq!(hints.pick(0), Some(b"h".to_vec()));
    }
    #[test]
    fn history_stays_with_the_shell_until_the_echo_changes_after_an_edit() {
        let mut h = Hints::default();
        for (key, packet, command) in [
            (Key::ArrowUp, b"\x1b[A", "ls"),
            (Key::ArrowUp, b"\x1b[A", "sudo "),
            (Key::ArrowDown, b"\x1b[B", "ls"),
        ] {
            assert_eq!(h.route(Some(key), packet.to_vec()), packet);
            let v = format!("dev@local:/srv$ {command}");
            h.update(&line(v.as_bytes()), v.len());
            h.reset(); // background directory or focus update
            h.update(&line(v.as_bytes()), v.len());
            assert!(h.items.is_empty());
        }
        h.route(Some(Key::End), b"\x1b[F".to_vec());
        h.route(None, b" ".to_vec());
        let old = b"dev@local:/srv$ ls";
        h.update(&line(old), old.len());
        assert!(h.items.is_empty());
        let edited = b"dev@local:/srv$ ls ";
        h.update(&line(edited), edited.len());
        assert!(!h.items.is_empty());
        assert!(h.route(Some(Key::ArrowDown), b"\x1b[B".to_vec()).is_empty());
        assert_eq!(h.selected, Some(0));
    }
    #[test]
    fn hints_wrap_and_never_submit() {
        let mut h = Hints::default();
        let v = b"dev@local:/srv$ ls";
        h.update(&line(v), v.len());
        assert!(h.items.len() > 1);
        assert_eq!(h.selected, None);
        assert!(h.key(Key::Enter).is_none());
        h.key(Key::ArrowUp);
        assert_eq!(h.selected, Some(h.items.len() - 1));
        h.key(Key::ArrowDown);
        assert_eq!(h.selected, Some(0));
        h.key(Key::ArrowDown);
        assert_eq!(h.key(Key::Enter), Some(b" -a".to_vec()));
        h.update(&line(v), v.len());
        assert!(h.items.is_empty());
    }
    #[test]
    fn directory_completion_never_sends_shell_metacharacters() {
        let mut h = Hints::default();
        let line1 = b"dev@host:/srv$ cd /srv/";
        h.complete(
            &line(line1),
            line1.len(),
            "/srv",
            [
                "-", "..", "..;cmd", "$(pwd)", "foo bar", "name\n", "x/y", "assets",
            ]
            .into_iter(),
        );
        assert_eq!(h.items.len(), 1);
        assert!(h.key(Key::Enter).is_none());
        h.key(Key::ArrowUp);
        assert_eq!(h.key(Key::Enter), Some(b"assets/".to_vec()));
        let line2 = b"dev@host:/srv$ cd ass";
        h.complete(&line(line2), line2.len(), "/tmp", ["assets"].into_iter());
        assert!(h.items.is_empty());
        h.reset();
        h.complete(&line(line2), line2.len(), "/srv", ["assets"].into_iter());
        assert_eq!(h.pick(0), Some(b"ets/".to_vec()));
    }
    #[test]
    fn argument_hints_are_opt_in_and_never_send_placeholders() {
        for (prefix, suffix) in [("sudo ", "-i"), ("sudo -", "i"), ("docker ps --f", "ilter")] {
            let mut h = Hints::default();
            let s = format!("root@server:~/workspace# {prefix}");
            h.update(&line(s.as_bytes()), s.len());
            assert_eq!(h.selected, None);
            assert!(h.key(Key::Enter).is_none());
            h.key(Key::ArrowDown);
            assert_eq!(h.key(Key::Enter), Some(suffix.as_bytes().to_vec()));
        }
        let r = tones(&line(b"user@host:~$ sudo -u dev /tmp"));
        assert_eq!(
            (r[13], r[18], r[21], r[25]),
            (Tone::Command, Tone::Option, Tone::Plain, Tone::Path)
        );
    }
    #[test]
    fn never_complete_password_or_middle_of_line() {
        let mut h = Hints::default();
        for s in [
            "Password: ls",
            "user@host:~$ ls;ls",
            "output: ls",
            "dev@box's password: ls",
        ] {
            h.update(&line(s.as_bytes()), s.len());
            assert!(h.items.is_empty());
        }
        let v = b"user@host:~$ ls -a";
        h.update(&line(v), v.len() - 2);
        assert!(h.items.is_empty());
    }
}
