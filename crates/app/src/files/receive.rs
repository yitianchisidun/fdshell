//! Read-only remote source. Publish a complete local file without replacing a name.
use super::{Channel, Frame, INVALID, Result, preview::Source, send::Progress};
use std::{
    fs::{self, File, OpenOptions},
    hash::{BuildHasher, RandomState},
    io::Write,
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};
use tokio::{io::AsyncWriteExt, task::spawn_blocking, time::timeout};

const LOCAL: &str = "无法保存，请检查下载目录、磁盘空间和文件系统。";
pub(super) const FAILED: &str = "下载未完成，请刷新目录并检查连接和权限。";
const EXISTS: &str = "本地已存在同名项，请选择其他目录。";
const CHUNK: usize = 32768;
const WINDOW: usize = 32;
pub(super) const READ_WINDOW: u64 = (CHUNK * WINDOW) as u64;
const LIMIT: u64 = 16 * 1024 * 1024 * 1024;
const WAIT: Duration = Duration::from_secs(30);

pub(crate) struct Draft {
    pub source: Source,
    pub folder: PathBuf,
    pub name: String,
}
impl Draft {
    pub fn from_entry(parent: &str, entry: &super::Entry) -> Result<Self> {
        let source = match entry.kind() {
            super::Node::Regular => Source::new(parent, entry)?,
            super::Node::Directory => Source {
                entry: entry.clone(),
                parent: parent.into(),
                path: super::destination(parent, &entry.name).ok_or(INVALID)?,
                size: 0,
                continuous: false,
            },
            _ => return Err(INVALID),
        };
        if source.size > LIMIT {
            return Err("单文件下载上限为 16 GiB。");
        }
        if !valid(&entry.name) {
            return Err("文件名不适用于 Windows。");
        }
        Ok(Self {
            source,
            folder: PathBuf::new(),
            name: entry.name.clone(),
        })
    }
    pub fn ready(&self) -> bool {
        self.folder.is_absolute() && valid(&self.name)
    }
}
fn valid(name: &str) -> bool {
    !matches!(name, "" | "." | "..")
        && name.trim() == name
        && !name.contains(['\\', '/', ':', '?', '*', '"', '<', '>', '|'])
        && crate::upload::name_key(Path::new(name)).is_ok_and(|key| {
            !matches!(key.as_str(), "desktop.ini" | "autorun.inf")
                && !matches!(
                    key.rsplit('.').next(),
                    Some("lnk" | "url" | "scf" | "library-ms" | "search-ms" | "local")
                )
        })
}
#[cfg(windows)]
fn pin(folder: &Path) -> Result<Vec<File>> {
    use std::{
        os::windows::fs::OpenOptionsExt,
        path::{Component, Prefix},
    };
    if !folder.is_absolute()
        || !matches!(folder.components().next(), Some(Component::Prefix(p)) if matches!(p.kind(), Prefix::Disk(_)))
        || folder.components().any(|x| x == Component::ParentDir)
    {
        return Err(LOCAL);
    }
    let mut held = Vec::new();
    for dir in folder
        .ancestors()
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .filter(|x| x.is_absolute())
    {
        // Open the junction itself, not its target. Deny renames while writing.
        let file = OpenOptions::new()
            .access_mode(0)
            .share_mode(3)
            .custom_flags(0x02200000)
            .open(dir)
            .map_err(|_| LOCAL)?;
        let info = file.metadata().map_err(|_| LOCAL)?;
        if !info.is_dir() || crate::upload::special(&info) {
            return Err(LOCAL);
        }
        held.push(file);
    }
    Ok(held)
}
#[cfg(not(windows))]
fn pin(_: &Path) -> Result<Vec<File>> {
    Err(LOCAL)
}

struct Stage {
    file: Option<File>,
    temp: PathBuf,
    dest: PathBuf,
    _pins: Vec<File>,
}
impl Drop for Stage {
    fn drop(&mut self) {
        drop(self.file.take());
        let _ = fs::remove_file(&self.temp);
    }
}
impl Stage {
    fn create(folder: &Path, name: &str) -> Result<Self> {
        if !valid(name) {
            return Err(LOCAL);
        }
        let pins = pin(folder)?;
        let dest = folder.join(name);
        match fs::symlink_metadata(&dest) {
            Ok(_) => return Err(EXISTS),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            _ => return Err(LOCAL),
        }
        let temp = folder.join(format!(
            ".fdshell-{:016x}.part",
            RandomState::new().hash_one(name)
        ));
        let mut options = OpenOptions::new();
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            options.share_mode(1);
        }
        let file = options
            .write(true)
            .create_new(true)
            .open(&temp)
            .map_err(|_| LOCAL)?;
        let stage = Self {
            file: Some(file),
            temp,
            dest,
            _pins: pins,
        };
        let mut zone = stage.temp.as_os_str().to_owned();
        zone.push(":Zone.Identifier");
        let mut stream = File::create_new(zone).map_err(|_| LOCAL)?;
        stream
            .write_all(b"[ZoneTransfer]\r\nZoneId=3\r\n")
            .and_then(|()| stream.sync_all())
            .map_err(|_| LOCAL)?;
        Ok(stage)
    }
    #[cfg(all(windows, test))]
    fn publish(self, size: u64, gate: &AtomicBool) -> Result<()> {
        self.publish_checked(size, gate, true)
    }
    fn publish_checked(self, size: u64, gate: &AtomicBool, last: bool) -> Result<()> {
        let file = self.file.as_ref().ok_or(LOCAL)?;
        file.sync_all().map_err(|_| LOCAL)?;
        if file.metadata().map_err(|_| LOCAL)?.len() != size {
            return Err(LOCAL);
        }
        if if last {
            gate.swap(true, Ordering::AcqRel)
        } else {
            gate.load(Ordering::Acquire)
        } {
            return Err("已取消");
        }
        fs::hard_link(&self.temp, &self.dest).map_err(|e| {
            if e.kind() == std::io::ErrorKind::AlreadyExists {
                EXISTS
            } else {
                LOCAL
            }
        })
    }
}
// Exported drafts have the same origin and no-clobber rules as downloads.
pub(super) fn save_draft(dest: &Path, data: &[u8]) -> Result<()> {
    let folder = dest.parent().filter(|dir| dir.is_absolute()).ok_or(LOCAL)?;
    let name = dest.file_name().and_then(|v| v.to_str()).ok_or(LOCAL)?;
    let mut stage = Stage::create(folder, name)?;
    stage
        .file
        .as_mut()
        .ok_or(LOCAL)?
        .write_all(data)
        .map_err(|_| LOCAL)?;
    stage.publish_checked(data.len() as u64, &AtomicBool::new(false), true)
}
struct Part {
    seq: u32,
    range: std::ops::Range<usize>,
    attempts: u8,
}

struct Batch {
    base: u64,
    data: Vec<u8>,
    pending: Vec<Part>,
}

impl Batch {
    fn accept(&mut self, seq: u32, reply: &[u8]) -> Result<Option<Part>> {
        let i = self
            .pending
            .iter()
            .position(|p| p.seq == seq)
            .ok_or(INVALID)?;
        let mut part = self.pending.swap_remove(i);
        if reply.first() != Some(&103) {
            return Err(FAILED);
        }
        let mut frame = Frame(reply.get(5..).ok_or(INVALID)?);
        let data = frame.string()?;
        if data.is_empty() || data.len() > part.range.len() || !frame.0.is_empty() {
            return Err(INVALID);
        }
        let start = part.range.start;
        part.range.start += data.len();
        self.data[start..part.range.start].copy_from_slice(data);
        if part.range.is_empty() {
            return Ok(None);
        }
        if part.attempts >= 64 {
            return Err(FAILED);
        }
        Ok(Some(part))
    }

    fn queue(
        &mut self,
        c: &mut Channel,
        handle: &[u8],
        frames: &mut Vec<u8>,
        mut part: Part,
    ) -> Result<()> {
        let mut tail = [0; 12];
        tail[..8].copy_from_slice(&(self.base + part.range.start as u64).to_be_bytes());
        tail[8..].copy_from_slice(&(part.range.len() as u32).to_be_bytes());
        c.encode_request(frames, 5, handle, &tail, &[])?;
        part.seq = c.seq;
        part.attempts += 1;
        self.pending.push(part);
        Ok(())
    }
}

// Keep the next window in flight while the caller hashes, decrypts or
// writes the current one. No other requests may share this channel until
// the range is consumed. At most 64 READs, including short-read retries.
pub(super) struct ReadAhead<'a> {
    handle: &'a [u8],
    offset: u64,
    end: u64,
    next_size: u64,
    batches: std::collections::VecDeque<Batch>,
    frames: Vec<u8>,
    response: Vec<u8>,
}
impl<'a> ReadAhead<'a> {
    pub(super) fn new(handle: &'a [u8], offset: u64, size: u64, first: u64) -> Result<Self> {
        if handle.is_empty() || handle.len() > 4096 || first == 0 || first > READ_WINDOW {
            return Err(INVALID);
        }
        Ok(Self {
            handle,
            offset,
            end: offset.checked_add(size).ok_or(INVALID)?,
            next_size: first,
            batches: std::collections::VecDeque::with_capacity(2),
            frames: Vec::new(),
            response: Vec::with_capacity(CHUNK + 9),
        })
    }
    pub(super) async fn next(&mut self, c: &mut Channel) -> Result<Vec<u8>> {
        while self.offset < self.end && self.batches.len() < 2 {
            let n = self.next_size.min(self.end - self.offset) as usize;
            self.next_size = READ_WINDOW;
            let mut batch = Batch {
                base: self.offset,
                data: vec![0; n],
                pending: Vec::with_capacity(WINDOW),
            };
            self.frames.clear();
            for start in (0..n).step_by(CHUNK) {
                let part = Part {
                    seq: 0,
                    range: start..(start + CHUNK).min(n),
                    attempts: 0,
                };
                batch.queue(c, self.handle, &mut self.frames, part)?;
            }
            c.tx.write_all(&self.frames).await.map_err(|_| FAILED)?;
            self.batches.push_back(batch);
            self.offset += n as u64;
        }
        while self.batches.front().is_some_and(|b| !b.pending.is_empty()) {
            let seq = c.response_into(CHUNK + 9, &mut self.response).await?;
            let batch = self
                .batches
                .iter_mut()
                .find(|b| b.pending.iter().any(|p| p.seq == seq))
                .ok_or(INVALID)?;
            if let Some(part) = batch.accept(seq, &self.response)? {
                self.frames.clear();
                batch.queue(c, self.handle, &mut self.frames, part)?;
                c.tx.write_all(&self.frames).await.map_err(|_| FAILED)?;
            }
        }
        Ok(self.batches.pop_front().ok_or(INVALID)?.data)
    }
}
pub(super) async fn window(c: &mut Channel, h: &[u8], base: u64, n: usize) -> Result<Vec<u8>> {
    if n == 0 || n > CHUNK * WINDOW {
        return Err(INVALID);
    }
    ReadAhead::new(h, base, n as u64, READ_WINDOW)?
        .next(c)
        .await
}
pub(super) async fn download(
    c: &mut Channel,
    draft: Draft,
    gate: std::sync::Arc<AtomicBool>,
    progress: &mut Progress,
) -> Result<()> {
    if !draft.ready() {
        return Err(LOCAL);
    }
    if !draft.source.entry.directory {
        return file(c, draft, gate, true, progress).await;
    }
    // Scan first. Never materialize a link, socket or device as a local file.
    let mut todo = vec![(draft, 0usize)];
    let mut dirs = Vec::new();
    let mut files = Vec::new();
    let mut left = 4095usize;
    let mut bytes = 0u64;
    while let Some((dir, depth)) = todo.pop() {
        if depth > 32 {
            return Err("目录深度超过 32 层。");
        }
        let s = &dir.source;
        let children = timeout(WAIT, async {
            c.check_parent(&s.parent).await?;
            c.verify(7, s.path.as_bytes(), &s.entry).await?;
            let rows = c.children(&s.path, left).await?;
            c.verify(7, s.path.as_bytes(), &s.entry).await?;
            Ok::<_, &'static str>(rows)
        })
        .await
        .map_err(|_| FAILED)??;
        left -= children.len();
        let folder = dir.folder.join(&dir.name);
        let mut names = std::collections::HashSet::new();
        for e in children {
            if !matches!(e.kind(), super::Node::Directory | super::Node::Regular) {
                progress.skip();
                continue;
            }
            let mut child = Draft::from_entry(&s.path, &e)?;
            if !names.insert(child.name.to_lowercase()) {
                return Err(EXISTS);
            }
            child.folder = folder.clone();
            if e.directory {
                todo.push((child, depth + 1));
            } else {
                bytes = bytes.checked_add(child.source.size).ok_or(FAILED)?;
                files.push(child);
            }
        }
        dirs.push(folder);
    }
    progress.set_plan(bytes, dirs.len() + files.len());
    for path in dirs {
        let stop = gate.clone();
        spawn_blocking(move || {
            let _pins = pin(path.parent().ok_or(LOCAL)?)?;
            if stop.load(Ordering::Acquire) {
                return Err("已取消");
            }
            fs::create_dir(&path).map_err(|e| {
                if e.kind() == std::io::ErrorKind::AlreadyExists {
                    EXISTS
                } else {
                    LOCAL
                }
            })
        })
        .await
        .map_err(|_| LOCAL)??;
        progress.done += 1;
        progress.update(0, false);
    }
    let count = files.len();
    for (i, d) in files.into_iter().enumerate() {
        file(c, d, gate.clone(), i + 1 == count, progress).await?;
    }
    progress.update(0, true);
    Ok(())
}
async fn file(
    c: &mut Channel,
    draft: Draft,
    gate: std::sync::Arc<AtomicBool>,
    last: bool,
    progress: &mut Progress,
) -> Result<()> {
    let Draft {
        source: s,
        folder,
        name,
    } = draft;
    if s.size > LIMIT {
        return Err(FAILED);
    }
    let handle = timeout(WAIT, async {
        c.check_parent(&s.parent).await?;
        c.verify(7, s.path.as_bytes(), &s.entry).await?;
        let h = c.open_handle(&s.path, &[0, 0, 0, 1, 0, 0, 0, 0]).await?;
        c.verify(8, &h, &s.entry).await?;
        Ok::<_, &'static str>(h)
    })
    .await
    .map_err(|_| FAILED)?
    .map_err(|_| FAILED)?;
    let mut stage = spawn_blocking(move || Stage::create(&folder, &name))
        .await
        .map_err(|_| LOCAL)??;
    let mut pos = 0;
    let mut reads = ReadAhead::new(&handle, 0, s.size, READ_WINDOW)?;
    while pos < s.size {
        let data = timeout(WAIT, reads.next(c))
            .await
            .map_err(|_| FAILED)?
            .map_err(|_| FAILED)?;
        let n = data.len();
        stage = spawn_blocking(move || {
            stage
                .file
                .as_mut()
                .ok_or(LOCAL)?
                .write_all(&data)
                .map_err(|_| LOCAL)?;
            Ok::<_, &'static str>(stage)
        })
        .await
        .map_err(|_| LOCAL)??;
        pos += n as u64;
        progress.update(n as u64, false);
    }
    timeout(WAIT, async {
        c.verify(8, &handle, &s.entry).await?;
        c.verify(7, s.path.as_bytes(), &s.entry).await?;
        c.check_parent(&s.parent).await?;
        if super::send::status(&c.packet(4, &handle, &[], 4096).await?)? != 0 {
            return Err(FAILED);
        }
        Ok(())
    })
    .await
    .map_err(|_| FAILED)?
    .map_err(|_| FAILED)?;
    spawn_blocking(move || stage.publish_checked(s.size, &gate, last))
        .await
        .map_err(|_| LOCAL)??;
    progress.done += 1;
    progress.update(0, true);
    Ok(())
}
#[cfg(all(windows, test))]
pub(super) fn check_staging(folder: &Path) -> Result<()> {
    let copy = folder.join("retained-draft.txt");
    save_draft(&copy, b"draft\r\n")?;
    assert_eq!(save_draft(&copy, b"lost"), Err(EXISTS));
    assert_eq!(fs::read(&copy).map_err(|_| LOCAL)?, b"draft\r\n");
    let mut zone = copy.as_os_str().to_owned();
    zone.push(":Zone.Identifier");
    assert!(
        fs::read_to_string(zone)
            .map_err(|_| LOCAL)?
            .contains("ZoneId=3")
    );
    fs::remove_file(&copy).map_err(|_| LOCAL)?;
    let gate = AtomicBool::new(true);
    let stage = Stage::create(folder, "never.txt")?;
    let tmp = stage.temp.clone();
    assert_eq!(stage.publish(0, &gate), Err("已取消"));
    assert!(!tmp.exists() && !folder.join("never.txt").exists());
    assert!(matches!(Stage::create(folder, "README.md"), Err(EXISTS)));
    let stage = Stage::create(folder, "race.txt")?;
    let dst = stage.dest.clone();
    fs::write(&dst, "original").map_err(|_| LOCAL)?;
    assert!(stage.publish(0, &AtomicBool::new(false)).is_err());
    assert_eq!(fs::read(dst).map_err(|_| LOCAL)?, b"original");
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reordered_reads_resume_short_ranges_without_reusing_ids() -> Result<()> {
        let mut batch = Batch {
            base: 20,
            data: vec![0; 4],
            pending: vec![
                Part {
                    seq: 1,
                    range: 0..2,
                    attempts: 1,
                },
                Part {
                    seq: 2,
                    range: 2..4,
                    attempts: 1,
                },
            ],
        };
        let data = |s: &[u8]| {
            let mut packet = vec![103, 0, 0, 0, 0];
            packet.extend(super::super::send::string(s));
            packet
        };
        assert!(batch.accept(2, &data(b"cd"))?.is_none());
        assert!(batch.accept(2, &data(b"cd")).is_err());
        let mut part = batch.accept(1, &data(b"a"))?.ok_or(INVALID)?;
        assert_eq!(part.range, 1..2);
        part.seq = 3;
        batch.pending.push(part);
        assert!(batch.accept(1, &data(b"x")).is_err());
        assert!(batch.accept(3, &data(b"b"))?.is_none());
        assert_eq!(batch.data, b"abcd");
        Ok(())
    }
    #[test]
    fn malformed_reads_and_overflow_are_rejected() {
        assert!(ReadAhead::new(b"h", u64::MAX, 1, 1).is_err());
        assert!(ReadAhead::new(b"h", 0, 1, 0).is_err());
        for data in [b"".as_slice(), b"a", b"abc"] {
            let mut batch = Batch {
                base: 0,
                data: vec![0; 2],
                pending: vec![Part {
                    seq: 5,
                    range: 0..2,
                    attempts: 64,
                }],
            };
            let mut packet = vec![103, 0, 0, 0, 5];
            packet.extend(super::super::send::string(data));
            assert!(batch.accept(5, &packet).is_err());
        }
    }
    #[test]
    fn single_windows_basename() {
        for name in [
            "..",
            "..\\a",
            "c:/a",
            "a:b",
            "COM¹",
            "LPT1.txt",
            "hello.",
            "a ",
            "foo.lnk",
            "desktop.ini",
            "a\u{202e}.txt",
            "*.txt",
            "a/",
        ] {
            assert!(!valid(name), "{name}");
        }
        assert!(valid("资料 1.pdf"));
    }
}
