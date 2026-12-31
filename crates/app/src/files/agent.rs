//! One authenticated, non-interactive file channel per MCP call.
//! No desktop handles, local paths, or shell interpolation.
use super::{
    Channel, Entry, INVALID, Node, Profile, Result, adapter,
    change::{Draft, Kind},
    destination, directory,
    metrics::Sample,
    preview::Source,
    text, valid_path,
};
use sha2::{Digest, Sha256};

pub(crate) const MAX_TEXT: usize = 2048;
pub(crate) const MAX_READ: usize = super::preview::LIMIT as usize;
pub(crate) const CONFLICT: &str =
    "CONFLICT: refresh the remote file or directory and check permissions before retrying.";
pub(crate) const UNKNOWN: &str = "OUTCOME_UNKNOWN: inspect the remote target and any .fdshell-*.part before retrying. Do not replay.";

// Whitelist only explicit pre-publish refusals. Never include raw server errors.
pub(crate) fn write_error(error: &'static str) -> &'static str {
    match error {
        CONFLICT | text::REJECTED | text::MISSING_FILE | text::RIGHTS_CHANGED => CONFLICT,
        text::SHARED => {
            "CONFLICT: group- or world-writable parent directory. Safe replacement refused."
        }
        text::DENIED
        | text::CREATE_DENIED
        | text::OWNER
        | text::READ_ONLY
        | text::ATTRS
        | text::STAGING => {
            "CONFLICT: check file ownership and write permissions for both the file and parent directory."
        }
        text::UNSUPPORTED => "CONFLICT: server does not support atomic replacement.",
        _ => UNKNOWN,
    }
}
#[test]
fn write_outcomes_do_not_expose_server_errors() {
    for reason in [
        text::SHARED,
        text::DENIED,
        text::CREATE_DENIED,
        text::RIGHTS_CHANGED,
        text::REJECTED,
    ] {
        assert!(write_error(reason).starts_with("CONFLICT:"));
    }
    assert_eq!(write_error("unverified transport reply"), UNKNOWN);
}

pub(crate) fn component(name: &str) -> bool {
    valid_path(name)
        && name.trim() == name
        && name.len() <= 255
        && !name.starts_with('.')
        && !name.ends_with('.')
        && !name.contains(['/', '\\', ':'])
        && !name.contains([
            '\u{feff}', '\u{200b}', '\u{200c}', '\u{200d}', '\u{200e}', '\u{200f}',
        ])
}

pub(crate) fn relative(path: &str) -> bool {
    path.len() <= 2048 && path.split('/').count() <= 32 && path.split('/').all(component)
}

pub(crate) fn sha256(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut digest = String::with_capacity(64);
    for byte in Sha256::digest(bytes) {
        let _ = write!(digest, "{byte:02x}");
    }
    digest
}

// The version detects stale directory selections. It is neither a capability
// nor a content checksum. Recheck actual attributes before every mutation.
pub(crate) fn version(e: &Entry) -> String {
    sha256(
        format!(
            "{:?}/{:?}/{:?}/{:?}/{}",
            e.mode, e.size, e.owner, e.modified, e.name
        )
        .as_bytes(),
    )
}

pub(crate) struct Session {
    channel: Channel,
    writable: bool,
}

impl Session {
    pub(crate) async fn connect(p: &Profile, password: &str) -> Result<Self> {
        if p.driver != "ssh" || !p.mcp_access || !p.valid() {
            return Err(INVALID);
        }
        let (cmd, _lease) = adapter::file_channel(p, password).await?;
        let mut channel = Channel::connect(cmd).await?;
        channel.agent = true;
        Ok(Self {
            channel,
            writable: !p.mcp_protected(),
        })
    }

    pub(crate) async fn monitor(&mut self) -> Result<(Sample, Sample)> {
        self.channel.monitor().await
    }

    async fn resolve(&mut self, path: &str) -> Result<String> {
        if path != "." && !relative(path) {
            return Err(INVALID);
        }
        let response = self.channel.packet(16, b".", &[], 16384).await?;
        let home = directory::canonical_path(&response)?;
        if home == "/"
            || home.contains('\\')
            || home[1..]
                .split('/')
                .any(|part| matches!(part, "" | "." | ".."))
        {
            return Err(INVALID);
        }
        if path == "." {
            return Ok(home.to_owned());
        }
        destination(home, path).ok_or(INVALID)
    }

    pub(crate) async fn list(&mut self, path: &str) -> Result<Vec<Entry>> {
        let path = self.resolve(path).await?;
        self.channel.check_parent(&path).await?;
        let mut entries = self.channel.children(&path, 4096).await?;
        entries.retain(|e| component(&e.name));
        entries.sort_unstable_by(|a, b| a.name.cmp(&b.name));
        Ok(entries)
    }

    async fn target(&mut self, path: &str, write: bool) -> Result<(String, String)> {
        if path == "." || (write && !self.writable) {
            return Err(INVALID);
        }
        let full = self.resolve(path).await?;
        let (parent, name) = full.rsplit_once('/').ok_or(INVALID)?;
        self.channel.check_parent(parent).await?;
        if write {
            let dir = self.channel.properties(7, parent.as_bytes(), "").await?;
            if !dir.directory || dir.mode.is_none() {
                return Err(CONFLICT);
            }
            if dir.mode.is_some_and(|m| m & 0o022 != 0) {
                return Err(text::SHARED);
            }
        }
        Ok((parent.to_owned(), name.to_owned()))
    }

    async fn entry(&mut self, parent: &str, name: &str) -> Result<Entry> {
        let path = destination(parent, name).ok_or(INVALID)?;
        self.channel.properties(7, path.as_bytes(), name).await
    }

    async fn source(&mut self, parent: &str, name: &str, limit: usize) -> Result<Source> {
        let e = self.entry(parent, name).await?;
        let s = Source::new(parent, &e)?;
        if s.size > limit as u64 {
            return Err(INVALID);
        }
        Ok(s)
    }

    pub(crate) async fn read(&mut self, path: &str) -> Result<String> {
        let (parent, name) = self.target(path, false).await?;
        let s = self.source(&parent, &name, MAX_READ).await?;
        s.read(&mut self.channel, 0).await
    }

    pub(crate) async fn log(
        &mut self,
        path: &str,
        offset: Option<u64>,
        padding: u64,
    ) -> Result<(u64, u64, Vec<u8>)> {
        use super::preview::log;
        let (parent, name) = self.target(path, false).await?;
        let source = self.source(&parent, &name, usize::MAX).await?;
        if !log::matches(&source.entry) || padding > 12 * 1024 {
            return Err(INVALID);
        }
        let raw = log::window(
            &mut self.channel,
            &source,
            |size| {
                let start = offset
                    .unwrap_or_else(|| size.saturating_sub(MAX_TEXT as u64))
                    .min(size);
                start.saturating_sub(padding)
                    ..start.saturating_add(MAX_TEXT as u64 + padding).min(size)
            },
            false,
        )
        .await?
        .ok_or(INVALID)?;
        Ok((raw.entry.size.ok_or(INVALID)?, raw.range.start, raw.bytes))
    }

    async fn create(&mut self, parent: &str, name: &str, value: &str) -> Result<()> {
        let path = destination(parent, name).ok_or(INVALID)?;
        self.channel
            .require_absent(&path)
            .await
            .map_err(|_| CONFLICT)?;
        let c = &mut self.channel;
        // Verify the exclusive 0600 temporary file before the first byte.
        let (_, h, part) = c.empty_stage(parent).await?;
        c.parent_permits(parent, &part).await?;
        if !value.is_empty() {
            c.write_window(&h, 0, value.as_bytes()).await?;
        }
        c.apply_one(4, &h, &[]).await?;
        let staged = self.source(parent, &part.name, MAX_TEXT).await?;
        if staged.entry.mode != part.mode
            || staged.entry.owner != part.owner
            || staged.read(&mut self.channel, 0).await? != value
        {
            return Err(UNKNOWN);
        }
        let mut change = Draft::new(parent, Kind::Rename, Some(&staged.entry));
        change.input = name.into();
        self.channel.change(&change).await?;
        let saved = self.source(parent, name, MAX_TEXT).await?;
        if saved.read(&mut self.channel, 0).await? != value {
            return Err(UNKNOWN);
        }
        Ok(())
    }

    pub(crate) async fn write(&mut self, path: &str, expected: &str, value: &str) -> Result<()> {
        if value.len() > MAX_TEXT {
            return Err(INVALID);
        }
        text::Draft::normalize(value)?;
        let (parent, name) = self.target(path, true).await?;
        if expected.is_empty() {
            return self.create(&parent, &name, value).await;
        }
        let s = self
            .source(&parent, &name, MAX_TEXT)
            .await
            .map_err(|_| CONFLICT)?;
        let baseline = s.read(&mut self.channel, 0).await?;
        if sha256(baseline.as_bytes()) != expected || value == baseline || !text::eligible(&s.entry)
        {
            return Err(CONFLICT);
        }
        text::Draft::normalize(&baseline)?;
        self.channel.replace_text(&s, &baseline, value).await?;
        Ok(())
    }

    pub(crate) async fn manage(
        &mut self,
        path: &str,
        kind: Kind,
        input: &str,
        expected: &str,
    ) -> Result<()> {
        let (parent, name) = self.target(path, true).await?;
        let original = match kind {
            Kind::Folder if expected.is_empty() && input.is_empty() => None,
            Kind::Rename | Kind::Permissions | Kind::Remove => {
                if kind == Kind::Rename && !component(input) {
                    return Err(INVALID);
                }
                let e = self.entry(&parent, &name).await.map_err(|_| CONFLICT)?;
                if version(&e) != expected || !matches!(e.kind(), Node::Directory | Node::Regular) {
                    return Err(CONFLICT);
                }
                Some(e)
            }
            _ => return Err(INVALID),
        };
        let mut change = Draft::new(&parent, kind, original.as_ref());
        change.input = if kind == Kind::Folder {
            name
        } else {
            input.into()
        };
        // The provider checks an exact confirmPath before opening this channel.
        change.review = true;
        change.validate().map_err(|_| CONFLICT)?;
        self.channel.change(&change).await
    }
}
