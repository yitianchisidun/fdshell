//! Bounded SFTP v3 requests over a dedicated OpenSSH subsystem.
//! SFTP paths never enter a shell. Process snapshots use a separate SSH channel.
pub(crate) mod agent;
pub(crate) mod archive;
pub(crate) mod change;
mod checksum;
mod delta;
pub(crate) mod document;
pub(crate) mod find;
pub(crate) mod metrics;
mod mounts;
pub(crate) mod picker;
pub(crate) mod preview;
pub(crate) mod processes;
pub(crate) mod receive;
pub(crate) mod send;
mod snapshot;
mod staging;
pub(crate) mod text;
use crate::{Profile, adapter};
pub(crate) mod directory;
use crate::child_io::{Pipes, Stream};
pub(crate) use directory::Browser;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use zeroize::Zeroizing;

const INVALID: &str = "SFTP 返回格式无效或超过读取上限。";
const ERROR: &str = "无法读取目录，请检查主机指纹、登录方式和 SFTP 权限。";
const LIMIT: usize = 200;
type Result<T> = std::result::Result<T, &'static str>;

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Entry {
    pub name: String,
    pub directory: bool,
    // A paint hint only. Never use a followed attribute to authorize an operation.
    pub link_dir: Option<bool>,
    pub size: Option<u64>,
    pub mode: Option<u32>,
    owner: Option<(u32, u32)>,
    modified: Option<u32>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Node {
    Directory,
    Regular,
    Link,
    Pipe,
    Socket,
    Character,
    Block,
    Unknown,
}
impl Entry {
    #[cfg(test)]
    pub(crate) fn fixture(index: usize) -> Self {
        let directory = index.is_multiple_of(6);
        let ext = ["", "toml", "json", "rs", "png", "txt"][index % 6];
        Self {
            name: format!("item-{index}.{ext}"),
            directory,
            link_dir: None,
            size: Some(index as u64 * 41),
            mode: Some(if directory { 0o040755 } else { 0o100644 }),
            owner: None,
            modified: None,
        }
    }
    pub fn kind(&self) -> Node {
        match self.mode.unwrap_or(0) & 0o170000 {
            0o040000 => Node::Directory,
            0o100000 => Node::Regular,
            0o120000 => Node::Link,
            0o010000 => Node::Pipe,
            0o140000 => Node::Socket,
            0o020000 => Node::Character,
            0o060000 => Node::Block,
            _ => Node::Unknown,
        }
    }
}
async fn prepare(
    p: Profile,
    secret: Zeroizing<String>,
) -> Result<(std::process::Command, Option<crate::askpass::Lease>)> {
    let secret = if secret.is_empty() {
        let profile = p.clone();
        tokio::task::spawn_blocking(move || profile.password())
            .await
            .map_err(|_| ERROR)??
    } else {
        secret
    };
    adapter::file_channel(&p, &secret).await
}
struct Channel {
    _child: tokio::process::Child,
    rx: tokio::io::BufReader<Stream>,
    tx: Stream,
    seq: u32,
    #[cfg(test)]
    rounds: u32,
    #[cfg(test)]
    sent: bool,
    agent: bool,
    posix_rename: bool,
    copy_data: bool,
    check_file: bool,
    statvfs: bool,
}
pub(crate) fn valid_path(path: &str) -> bool {
    !path.is_empty()
        && path.len() <= 4096
        && !path
            .chars()
            .any(|c| c.is_control() || matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}'))
}
pub(crate) fn destination(base: &str, input: &str) -> Option<String> {
    if !valid_path(input) {
        return None;
    }
    // Browser paths are canonical. Requiring the server to traverse a deleted
    // directory to resolve "missing/.." would make the Up button unusable.
    if input == ".." && base.starts_with('/') && valid_path(base) {
        let path = base.trim_end_matches('/');
        let parent = path.rsplit_once('/').map_or("", |(parent, _)| parent);
        return Some(if parent.is_empty() {
            "/".into()
        } else {
            parent.into()
        });
    }
    let path = if input.starts_with('/') {
        input.to_owned()
    } else {
        format!("{}/{}", base.trim_end_matches('/'), input)
    };
    (path.starts_with('/') && valid_path(&path)).then_some(path)
}
struct Frame<'a>(&'a [u8]);
impl<'a> Frame<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        let (head, tail) = self.0.split_at_checked(n).ok_or(INVALID)?;
        self.0 = tail;
        Ok(head)
    }
    fn number(&mut self) -> Result<u32> {
        Ok(u32::from_be_bytes(
            self.take(4)?.try_into().map_err(|_| INVALID)?,
        ))
    }
    fn string(&mut self) -> Result<&'a [u8]> {
        let len = self.number()?;
        self.take(len as usize)
    }
    fn path(&mut self) -> Result<&'a str> {
        let name = std::str::from_utf8(self.string()?).map_err(|_| INVALID)?;
        if !valid_path(name) {
            return Err(INVALID);
        }
        Ok(name)
    }
    fn entry(&mut self) -> Result<Entry> {
        let name = self.path()?;
        if name.contains('/') || name.len() > 1024 {
            return Err(INVALID);
        }
        self.string()?;
        self.attributes(name)
    }
    fn attributes(&mut self, name: &str) -> Result<Entry> {
        let flags = self.number()?;
        if flags & !0x8000000f != 0 {
            return Err(INVALID);
        }
        let size = if flags & 1 != 0 {
            Some(u64::from_be_bytes(
                self.take(8)?.try_into().map_err(|_| INVALID)?,
            ))
        } else {
            None
        };
        let owner = if flags & 2 != 0 {
            Some((self.number()?, self.number()?))
        } else {
            None
        };
        let mode = (flags & 4 != 0).then(|| self.number()).transpose()?;
        let directory = mode.is_some_and(|m| m & 0o170000 == 0o040000);
        let modified = if flags & 8 != 0 {
            self.number()?;
            Some(self.number()?)
        } else {
            None
        };
        if flags & 0x80000000 != 0 {
            let count = self.number()?;
            if count > 64 {
                return Err(INVALID);
            }
            for _ in 0..count {
                self.string()?;
                self.string()?;
            }
        }
        Ok(Entry {
            name: name.into(),
            owner,
            modified,
            size,
            mode,
            directory,
            link_dir: None,
        })
    }
}
// Treat ambiguous extension advertisements as unsupported. Validate the entire frame.
fn supports(bytes: &[u8], key: &[u8], required: &[u8]) -> Result<bool> {
    let mut fields = Frame(bytes);
    let mut count = 0;
    let mut matched = false;
    while !fields.0.is_empty() {
        let name = fields.string()?;
        let version = fields.string()?;
        if name == key {
            count += 1;
            matched = version == required;
        }
    }
    Ok(count == 1 && matched)
}
// Responses within each pipeline may arrive out of order. Reject duplicates
// and replies outside this phase before interpreting any payload.
fn record(replies: &mut [Vec<u8>], end: u32, id: u32, packet: Vec<u8>) -> Result<()> {
    let back = end.checked_sub(id).ok_or(INVALID)? as usize;
    let index = replies.len().checked_sub(back + 1).ok_or(INVALID)?;
    let slot = &mut replies[index];
    if !slot.is_empty() || packet.len() < 5 {
        return Err(INVALID);
    }
    *slot = packet;
    Ok(())
}

impl Channel {
    async fn read_batch(&mut self, count: usize, max: usize) -> Result<Vec<Vec<u8>>> {
        let mut replies = vec![Vec::new(); count];
        for _ in 0..count {
            let (id, packet) = self.read_response(max).await?;
            record(&mut replies, self.seq, id, packet)?;
        }
        Ok(replies)
    }

    async fn connect(command: std::process::Command) -> Result<Self> {
        let Pipes { child, rx, tx } = Pipes::spawn(command).await.map_err(|_| ERROR)?;
        let mut channel = Self {
            rx: tokio::io::BufReader::with_capacity(128 * 1024, rx),
            tx,
            seq: 0,
            #[cfg(test)]
            rounds: 0,
            #[cfg(test)]
            sent: false,
            agent: false,
            posix_rename: false,
            copy_data: false,
            check_file: false,
            statvfs: false,
            _child: child,
        };
        let hello = channel.exchange(1, &[]).await?;
        if hello[0] != 2 {
            return Err(INVALID);
        }
        channel.posix_rename = text::supports_replace(&hello[5..])?;
        channel.check_file = checksum::offered(&hello[5..])?;
        channel.copy_data = supports(&hello[5..], b"copy-data", b"1")?;
        channel.statvfs = supports(&hello[5..], mounts::STATVFS, b"2")?;
        Ok(channel)
    }
    async fn exchange(&mut self, kind: u8, arg: &[u8]) -> Result<Vec<u8>> {
        self.packet(kind, arg, &[], 262144).await
    }
    async fn packet(&mut self, kind: u8, arg: &[u8], tail: &[u8], max: usize) -> Result<Vec<u8>> {
        self.send_request(kind, arg, tail).await?;
        let (seq, reply) = self.read_response(max).await?;
        if seq != if kind == 1 { 3 } else { self.seq } {
            return Err(INVALID);
        }
        Ok(reply)
    }
    async fn send_request(&mut self, kind: u8, arg: &[u8], tail: &[u8]) -> Result<()> {
        let mut packet = Vec::with_capacity(13 + arg.len() + tail.len());
        self.encode_request(&mut packet, kind, arg, tail, &[])?;
        self.tx.write_all(&packet).await.map_err(|_| ERROR)
    }
    // Multiple complete frames may share one pipe write. Each keeps its own ID.
    fn encode_request(
        &mut self,
        packet: &mut Vec<u8>,
        kind: u8,
        arg: &[u8],
        tail: &[u8],
        data: &[u8],
    ) -> Result<()> {
        if arg.len() > 4096 {
            return Err(INVALID);
        }
        let start = packet.len();
        packet.extend([0, 0, 0, 0, kind]);
        if kind == 1 {
            packet.extend(3u32.to_be_bytes());
        } else {
            self.seq = self.seq.checked_add(1).ok_or(INVALID)?;
            packet.extend(self.seq.to_be_bytes());
            packet.extend((arg.len() as u32).to_be_bytes());
            packet.extend(arg);
            packet.extend_from_slice(tail);
            packet.extend_from_slice(data);
        }
        let len = u32::try_from(packet.len() - start - 4).map_err(|_| INVALID)?;
        packet[start..start + 4].copy_from_slice(&len.to_be_bytes());
        #[cfg(test)]
        {
            self.sent = true;
        }
        Ok(())
    }
    async fn read_response(&mut self, max: usize) -> Result<(u32, Vec<u8>)> {
        let mut reply = Vec::new();
        let seq = self.response_into(max, &mut reply).await?;
        Ok((seq, reply))
    }
    async fn response_into(&mut self, max: usize, reply: &mut Vec<u8>) -> Result<u32> {
        #[cfg(test)]
        if std::mem::take(&mut self.sent) {
            self.rounds += 1;
        }
        let n = self.rx.read_u32().await.map_err(|_| ERROR)?;
        if !(5..=max).contains(&(n as usize)) {
            return Err(INVALID);
        }
        reply.resize(n as usize, 0);
        self.rx.read_exact(reply).await.map_err(|_| ERROR)?;
        let mut header = Frame(&reply[1..]);
        header.number()
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn directory_targets_are_literal_protocol_paths() {
        assert_eq!(destination("/srv", "/tmp/a b").as_deref(), Some("/tmp/a b"));
        assert_eq!(
            destination("/srv/", "../app").as_deref(),
            Some("/srv/../app")
        );
        assert_eq!(destination("/", "资料").as_deref(), Some("/资料"));
        for (base, expected) in [
            ("/root/test", "/root"),
            ("/root/", "/"),
            ("/", "/"),
            ("/项目 1/目录", "/项目 1"),
        ] {
            assert_eq!(destination(base, "..").as_deref(), Some(expected));
        }
        for input in ["", "a\nb", "\u{202e}x", &"x".repeat(4096)] {
            assert!(destination("/srv", input).is_none());
        }
    }
    #[test]
    fn reject_invalid_directory_entries() {
        for v in [
            b"\xff\xff\xff\xff".as_slice(),
            b"\0\0\0\x04../a",
            b"\0\0\0\x02a\n",
            b"\0\0\0\x01x",
        ] {
            assert!(Frame(v).entry().is_err());
        }
    }
    #[test]
    fn directory_and_size_are_from_attributes() -> Result<()> {
        let e = Frame(b"\0\0\0\x03dir\0\0\0\0\0\0\0\x05\0\0\0\0\0\0\x01\0\0\0\x41\xed").entry()?;
        assert!(e.directory);
        assert_eq!(e.mode.map(|m| m & 0o170000), Some(0o040000));
        assert_eq!(e.size, Some(256));
        Ok(())
    }
}
