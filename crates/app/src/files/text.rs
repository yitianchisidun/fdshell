//! Guarded same-filesystem replacement for complete or paged UTF-8 snapshots.
pub(crate) mod compare;
use super::{
    Channel, Entry, Frame, Result,
    directory::Checkout,
    preview::{Page, Source},
    send::{status, string},
};
use crate::{Profile, egui};
use sha2::{Digest, Sha256};
use std::time::Duration;
use tokio::{runtime::Handle, sync::oneshot, task::JoinHandle};

pub(super) const POSIX: &[u8] = b"posix-rename@openssh.com";
pub(crate) const UNSUPPORTED: &str = "服务器不支持原子替换，仅可查看。";
pub(super) const MISSING_FILE: &str = "远端文件不存在，未保存更改。请保留草稿。";
pub(super) const REJECTED: &str = "远端内容已变化，未覆盖原文件。";
pub(super) const SHARED: &str = "所在目录允许同组或其他用户写入，无法安全替换。";
pub(super) const OWNER: &str = "目录所有者与文件不符，无法安全替换。";
pub(super) const STAGING: &str = "无法验证私有临时目录，已停止替换。请检查目录权限。";
pub(super) const ATTRS: &str = "服务器不允许保留原文件的所有者、属组或权限，未替换原件。";
pub(super) const RIGHTS_CHANGED: &str = "文件权限或所有者已变化，请重新打开。";
pub(super) const CREATE_DENIED: &str = "无法创建临时文件，请检查目录写入权限。";
const DISCONNECTED: &str = "SFTP 连接失败，未写入远端。";
pub(super) const DENIED: &str = "服务器拒绝读写文件，请检查账号权限。";
const FAILED: &str = "未完成保存。请核对目录中的临时文件和原文件。";
const UNKNOWN: &str = "保存结果不明，请先核对远端内容，勿重复提交。";
pub(crate) const INVALID: &str = "请使用 UTF-8 文本，避免控制字符和混合换行。";
const LIMIT: usize = super::preview::LIMIT as usize;
use super::preview::DOCUMENT_LIMIT;
pub(super) fn supports_replace(bytes: &[u8]) -> Result<bool> {
    super::supports(bytes, POSIX, b"1")
}
pub const READ_ONLY: &str = "仅可编辑具备所有者读写权限且无特殊权限位的普通文件。";
fn editable_mode(mode: u32) -> bool {
    mode & 0o177600 == 0o100600
}
pub fn eligible(e: &Entry) -> bool {
    e.mode.is_some_and(editable_mode) && e.size.is_some()
}
pub(super) fn validate(s: &str) -> Result<()> {
    if s.chars().any(|c| {
        (c.is_control() && !matches!(c, '\t' | '\n'))
            || matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}')
    }) {
        Err(INVALID)
    } else {
        Ok(())
    }
}
// Only used before opening a target. Preserve specific host-key and login errors.
pub(super) fn connection_error(error: &'static str) -> &'static str {
    match error {
        super::ERROR => DISCONNECTED,
        _ => error,
    }
}
impl Channel {
    pub(super) async fn properties(&mut self, kind: u8, arg: &[u8], name: &str) -> Result<Entry> {
        let r = self.packet(kind, arg, &[], 16384).await?;
        Self::target_entry(&r, name)
    }
    pub(super) async fn parent_permits(&mut self, parent: &str, e: &Entry) -> Result<()> {
        self.check_parent(parent).await?;
        let reply = self.packet(7, parent.as_bytes(), &[], 16384).await?;
        Self::verify_parent_rights(&reply, e)
    }
    pub(super) fn verify_parent_rights(reply: &[u8], e: &Entry) -> Result<()> {
        use super::change::CHECK;
        let dir = Self::target_entry(reply, "")?;
        if !dir.directory {
            return Err(CHECK);
        }
        let (uid, _) = dir.owner.ok_or(CHECK)?;
        if dir.mode.ok_or(CHECK)? & 0o022 != 0 {
            return Err(SHARED);
        }
        if uid != 0 && uid != e.owner.ok_or(CHECK)?.0 {
            return Err(OWNER);
        }
        Ok(())
    }
    // Desktop saves can isolate staging in a private child on the same
    // filesystem. Agent calls never acquire this additional capability.
    pub(super) fn destination_policy(&self, reply: &[u8], e: &Entry) -> Result<bool> {
        match Self::verify_parent_rights(reply, e) {
            Ok(()) => Ok(false),
            Err(SHARED | OWNER) if !self.agent && e.owner.is_some() => Ok(true),
            Err(e) => Err(e),
        }
    }
    pub(super) async fn isolation_required(&mut self, parent: &str, e: &Entry) -> Result<bool> {
        self.send_request(16, parent.as_bytes(), &[]).await?;
        self.send_request(7, parent.as_bytes(), &[]).await?;
        let replies = self.read_batch(2, 16384).await?;
        Self::verify_parent_path(&replies[0], parent)?;
        self.destination_policy(&replies[1], e)
    }
    // The initial snapshot uses one read/write handle without CREATE or TRUNCATE.
    async fn preflight(
        &mut self,
        s: &Source,
        index: u64,
        baseline: &str,
    ) -> Result<(Source, u64, bool)> {
        if index == 0 && s.pages() == 1 && s.size <= DOCUMENT_LIMIT as u64 {
            let (snapshot, handle, isolate) =
                s.original_handle(self).await.map_err(connection_error)?;
            let original = snapshot
                .read_handle(self, 0, s.size as usize, handle, None)
                .await?;
            if original != baseline.as_bytes() {
                return Err(REJECTED);
            }
            return Ok((snapshot, 0, isolate));
        }
        let (offset, current) = s
            .read_at(self, index, super::preview::Access::Probe)
            .await?;
        if current != baseline {
            return Err(REJECTED);
        }
        Ok((
            s.clone(),
            offset,
            self.isolation_required(&s.parent, &s.entry).await?,
        ))
    }
    pub(super) async fn checked_reader(&mut self, s: &Source) -> Result<Vec<u8>> {
        self.verify(7, s.path.as_bytes(), &s.entry).await?;
        self.open_reader(s).await
    }
    async fn open_reader(&mut self, s: &Source) -> Result<Vec<u8>> {
        let h = self.open_handle(&s.path, &[0, 0, 0, 1, 0, 0, 0, 0]).await?;
        self.verify(8, &h, &s.entry).await?;
        Ok(h)
    }
    // Only bounded windows are ever resident, even for a multi-gigabyte file.
    async fn stage(
        &mut self,
        s: &Source,
        isolate: bool,
        cut: std::ops::Range<u64>,
        value: &str,
        baseline: &str,
    ) -> Result<Source> {
        let size = s
            .size
            .checked_sub(cut.end - cut.start)
            .and_then(|n| n.checked_add(value.len() as u64))
            .ok_or(FAILED)?;
        let (path, h, before) = self.create_stage(s, isolate).await?;
        let mut digest = Sha256::new();
        let reader = if s.pages() > 1 {
            Some(self.checked_reader(s).await?)
        } else {
            None
        };
        let mut written = 0u64;
        for (i, range) in [0..cut.start, cut.end..s.size].into_iter().enumerate() {
            if i == 1 {
                let mut writes = super::send::WriteQueue::default();
                for chunk in value.as_bytes().chunks(super::send::WRITE_WINDOW) {
                    writes.push(self, &h, written, chunk).await?;
                    digest.update(chunk);
                    written += chunk.len() as u64;
                }
                writes.finish(self).await?;
            }
            let mut pos = range.start;
            while pos < range.end {
                let n = (range.end - pos).min(256 * 1024) as usize;
                let bytes =
                    super::receive::window(self, reader.as_deref().ok_or(FAILED)?, pos, n).await?;
                if self.copy_data && n >= 4096 {
                    let mut writes = super::send::WriteQueue::default();
                    writes
                        .copy(self, reader.as_deref().ok_or(FAILED)?, &h, pos, written, n)
                        .await?;
                    writes.finish(self).await?;
                } else {
                    self.write_window(&h, written, &bytes).await?;
                }
                digest.update(&bytes);
                pos += n as u64;
                written += n as u64;
            }
        }
        if let Some(reader) = reader {
            self.finish_reader(&reader, s).await?;
        }
        if written != size {
            return Err(FAILED);
        }
        self.finish_stage(s, (path, h, before), size, digest, Some(baseline))
            .await
    }
    async fn create_stage(
        &mut self,
        s: &Source,
        isolate: bool,
    ) -> Result<(String, Vec<u8>, Entry)> {
        let dir = self.stage_directory(&s.parent, &s.entry, isolate).await?;
        let stage = self.empty_stage(&dir).await?;
        self.check_creator(&dir, &s.parent, &stage.2, &s.entry)
            .await?;
        Ok(stage)
    }
    pub(super) async fn empty_stage(&mut self, parent: &str) -> Result<(String, Vec<u8>, Entry)> {
        let name = super::staging::random_name("part")?;
        let path = super::destination(parent, &name).ok_or(FAILED)?;
        let reply = self
            .packet(
                3,
                path.as_bytes(),
                &[0, 0, 0, 42, 0, 0, 0, 4, 0, 0, 1, 128],
                16384,
            )
            .await?;
        if status(&reply) == Ok(3) {
            return Err(CREATE_DENIED);
        }
        let h = Self::parse_handle(&reply)?;
        let before = self.properties(8, &h, &name).await?;
        if before.size != Some(0) || before.mode != Some(0o100600) {
            return Err(FAILED);
        }
        Ok((path, h, before))
    }
    async fn finish_stage(
        &mut self,
        s: &Source,
        stage: (String, Vec<u8>, Entry),
        size: u64,
        digest: Sha256,
        baseline: Option<&str>,
    ) -> Result<Source> {
        let (path, h, before) = stage;
        let name = &before.name;
        let dir = super::staging::parent(&path)?;
        self.restore_stage_owner(&h, &before, &s.entry).await?;
        if dir != s.parent {
            self.private_directory(dir, &before).await?;
        }
        if before.mode != s.entry.mode {
            let mut attrs = 4u32.to_be_bytes().to_vec();
            attrs.extend((s.entry.mode.ok_or(FAILED)? & 0o777).to_be_bytes());
            self.send_request(10, &h, &attrs).await?;
        }
        self.send_request(4, &h, &[]).await?;
        self.send_request(7, path.as_bytes(), &[]).await?;
        let count = if before.mode != s.entry.mode { 3 } else { 2 };
        let paired = baseline.is_some() && s.size <= LIMIT as u64 && size <= LIMIT as u64;
        if paired {
            self.send_request(16, s.parent.as_bytes(), &[]).await?;
            self.send_request(7, s.parent.as_bytes(), &[]).await?;
            self.send_request(7, s.path.as_bytes(), &[]).await?;
        }
        let mut replies = self
            .read_batch(if paired { count + 3 } else { count }, 16384)
            .await?;
        if paired {
            Self::verify_parent_path(&replies[count], &s.parent)?;
            if self.destination_policy(&replies[count + 1], &s.entry)? && dir == s.parent {
                return Err(STAGING);
            }
            Self::verify_entry(&replies[count + 2], &s.entry)?;
            replies.truncate(count);
        }
        let attrs = replies.pop().ok_or(FAILED)?;
        if attrs[0] != 105 {
            return Err(FAILED);
        }
        for (i, reply) in replies.into_iter().enumerate() {
            if status(&reply)? != 0 {
                return Err(if count == 3 && i == 0 { ATTRS } else { FAILED });
            }
        }
        let saved = Frame(&attrs[5..]).attributes(name)?;
        if saved.mode != s.entry.mode || saved.owner != s.entry.owner {
            return Err(ATTRS);
        }
        if saved.size != Some(size) {
            return Err(FAILED);
        }
        let staged = Source::new(dir, &saved)?;
        if paired {
            let (written, current) = self.read_pair(&staged, s).await?;
            if current != baseline.ok_or(FAILED)?.as_bytes() {
                return Err(REJECTED);
            }
            if digest.finalize() != Sha256::digest(&written) {
                return Err(FAILED);
            }
            return Ok(staged);
        }
        // The preceding LSTAT validated this exact entry after CLOSE.
        let reader = self.open_reader(&staged).await?;
        let check = self.hash_reader(&reader, &staged, None).await?;
        if <[u8; 32]>::from(digest.finalize()) != check {
            return Err(FAILED);
        }
        Ok(staged)
    }
    async fn publish(&mut self, s: &Source, staged: Source) -> Result<Source> {
        if staged.parent != s.parent || s.size > LIMIT as u64 || staged.size > LIMIT as u64 {
            if self
                .publication_entries(&s.path, &s.entry, &staged.path)
                .await?
                != staged.entry
            {
                return Err(FAILED);
            }
        } else {
            // Small private saves already validated both names in read_pair.
            self.verify(7, staged.path.as_bytes(), &staged.entry)
                .await
                .map_err(|_| FAILED)?;
        }
        let mut tail = string(staged.path.as_bytes());
        tail.extend(string(s.path.as_bytes()));
        let reply = self
            .packet(200, POSIX, &tail, 4096)
            .await
            .map_err(|_| UNKNOWN)?;
        if status(&reply).map_err(|_| UNKNOWN)? != 0 {
            return Err(FAILED);
        }
        if staged.parent != s.parent {
            self.remove_staging_dir(&staged.parent, &s.entry)
                .await
                .map_err(|_| UNKNOWN)?;
        }
        let mut entry = staged.entry;
        entry.name.clone_from(&s.entry.name);
        let mut target = Source::new(&s.parent, &entry).map_err(|_| UNKNOWN)?;
        target.continuous = s.continuous;
        Ok(target)
    }
    async fn checksum(&mut self, s: &Source) -> Result<[u8; 32]> {
        let handle = s
            .verified_handle(self, super::preview::Access::Recheck)
            .await?;
        self.hash_reader(&handle, s, None).await
    }
    async fn hash_reader(
        &mut self,
        handle: &[u8],
        s: &Source,
        mut blocks: Option<&mut Vec<[u8; 32]>>,
    ) -> Result<[u8; 32]> {
        use super::receive::{READ_WINDOW, ReadAhead};
        let mut digest = Sha256::new();
        if s.size <= LIMIT as u64 {
            digest.update(self.read_closed(handle, s, 0, s.size as usize).await?);
        } else if self.check_file
            && let Some(hash) = self
                .remote_digest(handle, s.size, blocks.as_deref_mut())
                .await?
        {
            self.finish_reader(handle, s).await?;
            return Ok(hash);
        } else {
            let mut reads = ReadAhead::new(handle, 0, s.size, READ_WINDOW)?;
            let mut pos = 0;
            while pos < s.size {
                let bytes = reads.next(self).await?;
                digest.update(&bytes);
                // Limit the transient index to 2 MiB even on multi-terabyte inputs.
                if self.copy_data
                    && let Some(index) = &mut blocks
                    && index.len() < 65_536
                {
                    index.push(Sha256::digest(&bytes).into());
                }
                pos += bytes.len() as u64;
            }
            self.finish_reader(handle, s).await?;
        }
        Ok(digest.finalize().into())
    }
    async fn replace_archive(
        &mut self,
        s: &Source,
        file: &super::archive::Archive,
    ) -> Result<Saved> {
        let mut blocks = Vec::new();
        if !self.posix_rename {
            return Err(UNSUPPORTED);
        }
        if !file.editable || !eligible(&s.entry) {
            return Err(READ_ONLY);
        }
        let (snapshot, handle, isolate) =
            s.original_handle(self).await.map_err(connection_error)?;
        let s = &snapshot;
        if self.hash_reader(&handle, s, Some(&mut blocks)).await? != file.baseline {
            return Err(REJECTED);
        }
        let mapped = self.copy_data && file.delta.available();
        let reader = if blocks.is_empty() && !mapped {
            None
        } else {
            Some(self.checked_reader(s).await?)
        };
        let stage = self.create_stage(s, isolate).await?;
        const {
            assert!(super::send::WRITE_WINDOW as u64 == super::receive::READ_WINDOW);
        }
        let mut digest = Sha256::new();
        // Storage blocks have variable size. Combine them into one bounded
        // network window and verify all acknowledgements before closing.
        let mut size = 0;
        let mut writes = super::send::WriteQueue::default();
        let mut window = zeroize::Zeroizing::new(Vec::with_capacity(super::send::WRITE_WINDOW));
        for i in 0..file.len() {
            let data = file.read(i)?;
            validate(&data)?;
            let encoded = file
                .crlf
                .then(|| zeroize::Zeroizing::new(data.replace('\n', "\r\n")));
            let mut bytes = encoded.as_deref().unwrap_or(&data).as_bytes();
            digest.update(bytes);
            while !bytes.is_empty() {
                let count = bytes.len().min(super::send::WRITE_WINDOW - window.len());
                window.extend_from_slice(&bytes[..count]);
                bytes = &bytes[count..];
                if window.len() == super::send::WRITE_WINDOW
                    || (i + 1 == file.len() && bytes.is_empty())
                {
                    let index = size / super::receive::READ_WINDOW;
                    if let Some(h) = reader.as_deref()
                        && mapped
                    {
                        let mut at = 0;
                        while at < window.len() {
                            let pos = size + at as u64;
                            let (src, n) = file.delta.run(pos..size + window.len() as u64);
                            if let Some(from) = src {
                                if from.checked_add(n as u64).is_none_or(|end| end > s.size) {
                                    return Err(FAILED);
                                }
                                writes.copy(self, h, &stage.1, from, pos, n).await?;
                            } else {
                                writes
                                    .push(self, &stage.1, pos, &window[at..at + n])
                                    .await?;
                            }
                            at += n;
                        }
                    } else if let Some(h) = reader.as_deref()
                        && let Some(original) = blocks.get(index as usize)
                        && *original == <[u8; 32]>::from(Sha256::digest(&*window))
                    {
                        writes
                            .copy(self, h, &stage.1, size, size, window.len())
                            .await?;
                    } else {
                        writes.push(self, &stage.1, size, &window).await?;
                    }
                    size += window.len() as u64;
                    window.clear();
                }
            }
        }
        if !window.is_empty() {
            writes.push(self, &stage.1, size, &window).await?;
            size += window.len() as u64;
        }
        writes.finish(self).await?;
        if let Some(h) = reader {
            self.finish_reader(&h, s).await?;
        }
        let expected: [u8; 32] = digest.clone().finalize().into();
        let staged = self.finish_stage(s, stage, size, digest, None).await?;
        if self.checksum(s).await? != file.baseline {
            return Err(REJECTED);
        }
        let source = self.publish(s, staged).await?;
        if self.checksum(&source).await.map_err(|_| UNKNOWN)? != expected {
            return Err(UNKNOWN);
        }
        Ok(Saved {
            source,
            text: String::new(),
            index: 0,
            checksum: Some(expected),
        })
    }
    pub(super) async fn replace_text(
        &mut self,
        s: &Source,
        baseline: &str,
        value: &str,
    ) -> Result<Source> {
        self.replace_segment(s, 0, baseline, value)
            .await
            .map(|saved| saved.source)
    }
    async fn replace_segment(
        &mut self,
        s: &Source,
        index: u64,
        baseline: &str,
        value: &str,
    ) -> Result<Saved> {
        if !self.posix_rename {
            return Err(UNSUPPORTED);
        }
        if !eligible(&s.entry)
            || baseline == value
            || value.len() > if s.continuous { DOCUMENT_LIMIT } else { LIMIT }
        {
            return Err(INVALID);
        }
        validate(&value.replace("\r\n", "\n"))?;
        let (snapshot, offset, isolate) = self.preflight(s, index, baseline).await?;
        let s = &snapshot;
        let end = offset
            .checked_add(baseline.len() as u64)
            .filter(|n| *n <= s.size)
            .ok_or(REJECTED)?;
        let staged = self
            .stage(s, isolate, offset..end, value, baseline)
            .await
            .map_err(|e| {
                if matches!(e, CREATE_DENIED | ATTRS | STAGING | REJECTED) {
                    e
                } else {
                    FAILED
                }
            })?;
        let target_index = index.min(staged.pages() - 1);
        // stage already re-read and hashed every byte. For a full replacement
        // the verified bytes are exactly value. Partial edits may shift pages.
        let expected = if offset == 0 && end == s.size {
            value.to_owned()
        } else {
            staged.read(self, target_index).await.map_err(|_| FAILED)?
        };
        Draft::new(&expected).map_err(|_| FAILED)?;
        // SFTP has no compare-and-swap. Minimize the race, never truncate the source.
        // Full single-page edits already compared both snapshots in the last batch.
        if s.size > LIMIT as u64 || staged.size > LIMIT as u64 {
            let (position, current) = s
                .read_at(self, index, super::preview::Access::Recheck)
                .await
                .map_err(|_| FAILED)?;
            if position != offset || current != baseline {
                return Err(FAILED);
            }
        }
        let target = self.publish(s, staged).await?;
        if target.read(self, target_index).await.map_err(|_| UNKNOWN)? != expected {
            return Err(UNKNOWN);
        }
        Ok(Saved {
            checksum: None,
            source: target,
            index: target_index,
            text: expected,
        })
    }
}
struct Saved {
    checksum: Option<[u8; 32]>,
    source: Source,
    index: u64,
    text: String,
}
struct Saving {
    full: bool,
    edited: bool,
    queued: bool,
    task: JoinHandle<()>,
    rx: oneshot::Receiver<Result<Saved>>,
}
impl Drop for Saving {
    fn drop(&mut self) {
        self.task.abort();
    }
}
#[derive(PartialEq, Eq)]
pub enum Confirm {
    None,
    Save,
    Discard,
}
pub(crate) struct Draft {
    // Reopening the same path must never inherit undo history from a previous snapshot.
    pub instance: u64,
    pub lines: Option<super::document::Lines>,
    pub wide: Option<super::archive::View>,
    pub text: String,
    pub confirm: Confirm,
    pub notice: Option<Result<()>>,
    pub review: Option<Box<compare::Review>>,
    original: String,
    crlf: bool,
    pending: Option<Saving>,
    save_again: bool,
    rewriting: Option<oneshot::Receiver<Result<super::archive::View>>>,
    pub revision: u64,
    pub cache_failed: bool,
}
impl Draft {
    pub(crate) fn normalize(raw: &str) -> Result<(String, bool)> {
        let text = raw.replace("\r\n", "\n");
        let crlf = text != raw;
        if crlf && text.replace('\n', "\r\n") != raw {
            return Err(INVALID);
        }
        validate(&text)?;
        Ok((text, crlf))
    }
    pub fn new(raw: &str) -> Result<Self> {
        let (text, crlf) = Self::normalize(raw)?;
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Ok(Self {
            wide: None,
            rewriting: None,
            revision: 0,
            cache_failed: false,
            instance: NEXT.fetch_add(1, Ordering::Relaxed),
            lines: (text.len() > LIMIT).then(|| super::document::Lines::new(&text)),
            text: text.clone(),
            original: text,
            crlf,
            pending: None,
            save_again: false,
            notice: None,
            review: None,
            confirm: Confirm::None,
        })
    }
    pub fn replace(&mut self, range: std::ops::Range<usize>, value: &str) -> bool {
        if !self.can_type()
            || self.text.get(range.clone()).is_none()
            || self.text.len() - range.len() + value.len() > u32::MAX as usize
        {
            self.notice = Some(Err(INVALID));
            return false;
        }
        self.note_edit();
        self.text.replace_range(range.clone(), value);
        if let Some(lines) = &mut self.lines {
            lines.changed(&self.text, range, value.len());
        } else if self.text.len() > LIMIT {
            self.lines = Some(super::document::Lines::new(&self.text));
        }
        true
    }
    pub fn uses_crlf(&self) -> bool {
        self.crlf
    }
    fn encode(&self, text: &str) -> String {
        if self.crlf {
            text.replace('\n', "\r\n")
        } else {
            text.to_owned()
        }
    }
    pub fn dirty(&self) -> bool {
        self.wide.as_ref().is_some_and(|w| w.dirty) || self.text != self.original
    }
    // Only full snapshots can stay editable. A paged save can change
    // the page boundaries and cannot safely rebase a second edit.
    pub fn can_type(&self) -> bool {
        !self.comparing()
            && !self.replacing()
            && self.confirm == Confirm::None
            && self.pending.as_ref().is_none_or(|s| s.full)
    }
    pub fn note_edit(&mut self) {
        if let Some(pending) = &mut self.pending {
            pending.edited = true;
            pending.queued = false;
        }
        // No save shortcut authorizes edits typed after that shortcut.
        self.save_again = false;
    }
    pub fn save_intent(&mut self, shortcut: bool) -> bool {
        if let Some(pending) = &mut self.pending {
            if shortcut && pending.edited {
                pending.queued = true;
            }
            return false;
        }
        let queued = std::mem::take(&mut self.save_again);
        !self.replacing() && (shortcut || queued)
    }
    pub fn saving(&self) -> bool {
        self.pending.is_some()
            || self.replacing()
            || self.review.as_ref().is_some_and(|r| r.export.is_some())
    }
    pub fn replacing(&self) -> bool {
        self.rewriting.is_some()
    }
    pub fn rewrite(
        &mut self,
        rt: &Handle,
        ctx: &egui::Context,
        change: Option<(String, String, Option<u64>)>,
    ) {
        if self.saving() || self.confirm != Confirm::None {
            return;
        }
        if let Some((query, value, Some(at))) = change.as_ref()
            && let Some(view) = self.wide.as_mut()
            && view.change_hit(*at, query, value)
        {
            self.revision += 1;
            return;
        }
        let data = self.wide.as_ref().map(|v| v.data.clone());
        let text = zeroize::Zeroizing::new(self.text.clone());
        let original = zeroize::Zeroizing::new(self.original.clone());
        let crlf = self.crlf;
        let (tx, rx) = oneshot::channel();
        self.rewriting = Some(rx);
        let ctx = ctx.clone();
        let id = ctx.viewport_id();
        rt.spawn_blocking(move || {
            let transform = || -> Result<super::archive::View> {
                let source = match data {
                    Some(a) => a,
                    None => {
                        let encoded =
                            crlf.then(|| zeroize::Zeroizing::new(original.replace('\n', "\r\n")));
                        let bytes = encoded.as_deref().unwrap_or(&original).as_bytes();
                        super::archive::Archive::from_buffer(&text, bytes, crlf)?
                    }
                };
                let next = if let Some((needle, value, at)) = change {
                    source.replace(&needle, &value, at, || tx.is_closed())?
                } else {
                    source
                };
                super::archive::View::new(next)
            };
            let result = transform();
            if tx.send(result).is_ok() {
                ctx.request_repaint_of(id);
            }
        });
    }
    pub fn refresh_rewrite(&mut self) -> Result<bool> {
        let Some(rx) = self.rewriting.as_mut() else {
            return Ok(false);
        };
        let received = match rx.try_recv() {
            Err(oneshot::error::TryRecvError::Empty) => return Ok(false),
            Err(_) => Err(FAILED),
            Ok(result) => result,
        };
        self.rewriting = None;
        self.cache_failed = received.is_err();
        let mut next = received?;
        next.dirty = true;
        self.revision += 1;
        self.wide = Some(next);
        self.lines = None;
        use zeroize::Zeroize;
        self.text.zeroize();
        self.original.zeroize();
        Ok(true)
    }
    pub fn validate(&self) -> Result<()> {
        validate(&self.text)?;
        if self.text.len() > DOCUMENT_LIMIT
            || (self.crlf
                && self.text.len() + self.text.bytes().filter(|&b| b == b'\n').count()
                    > DOCUMENT_LIMIT)
        {
            return Err(INVALID);
        }
        Ok(())
    }
    pub fn request_save(&mut self) -> bool {
        if self.confirm != Confirm::None || self.saving() || self.comparing() || !self.dirty() {
            return false;
        }
        if let Err(e) = self.validate() {
            self.notice = Some(Err(e));
            return false;
        }
        self.confirm = Confirm::Save;
        if let Some(view) = &self.wide {
            return view.offsets.last().is_some_and(|v| v.0 != 0);
        }
        !self.text.trim().is_empty() || self.original.is_empty()
    }
    pub fn submit(
        &mut self,
        rt: &Handle,
        ctx: &egui::Context,
        p: &Profile,
        s: &Source,
        index: u64,
        browser: &super::Browser,
    ) {
        if self.saving()
            || self.comparing()
            || self.confirm != Confirm::Save
            || !self.dirty()
            || self.validate().is_err()
        {
            return;
        }
        self.confirm = Confirm::None;
        self.notice = None;
        ctx.request_repaint();
        let archive = self.wide.as_ref().map(|view| view.data.clone());
        let lease = browser.checkout(p, s);
        let p = p.clone();
        let ctx = ctx.clone();
        let s = s.clone();
        let before = self.encode(&self.original);
        let after = self.encode(&self.text);
        let full = archive.is_some() || (s.pages() == 1 && (s.continuous || after.len() <= LIMIT));
        let (tx, rx) = oneshot::channel();
        let output = self
            .wide
            .as_ref()
            .and_then(|v| v.offsets.last())
            .map_or(after.len() as u64, |p| p.0);
        let wait = 30 + s.size.max(output) / (128 * 1024);
        let task = rt.spawn(async move {
            let result = tokio::time::timeout(Duration::from_secs(wait), async {
                let (mut c, back) = Checkout::acquire(lease, p)
                    .await
                    .map_err(connection_error)?;
                let saved = if let Some(file) = archive {
                    c.replace_archive(&s, &file).await?
                } else {
                    c.replace_segment(&s, index, &before, &after).await?
                };
                if let Some(back) = back {
                    let _ = back.send(c);
                }
                Ok(saved)
            })
            .await
            .unwrap_or(Err(UNKNOWN));
            let _ = tx.send(result);
            ctx.request_repaint();
        });
        self.pending = Some(Saving {
            task,
            rx,
            full,
            edited: false,
            queued: false,
        });
    }
    pub fn poll(
        &mut self,
        source: &mut Source,
        page: &mut Option<Result<Page>>,
        index: &mut u64,
    ) -> Option<bool> {
        let outcome = match self.pending.as_mut()?.rx.try_recv() {
            Ok(r) => r,
            Err(oneshot::error::TryRecvError::Empty) => return None,
            Err(_) => Err(UNKNOWN),
        };
        let pending = self.pending.take()?;
        let ok = outcome.is_ok();
        self.save_again = ok && pending.queued;
        match outcome {
            Ok(saved) => {
                self.review = None;
                let same_page = saved.index == *index;
                *source = saved.source;
                *index = saved.index;
                if let Some(checksum) = saved.checksum
                    && let Some(view) = self.wide.as_mut()
                {
                    view.data.baseline = checksum;
                    // Edits made during an in-flight save refer to the previous
                    // source. Invalidate those offsets until a clean commit.
                    view.data.delta = if pending.edited {
                        Default::default()
                    } else {
                        super::delta::Delta::new(source.size)
                    };
                    view.dirty = pending.edited;
                    self.notice = (!pending.edited).then_some(Ok(()));
                    return Some(true);
                }
                if pending.full && pending.edited && same_page {
                    // Advance only the baseline. Keep the live editor, selection,
                    // search and undo history intact even when the user undid edits.
                    self.original = if self.crlf {
                        saved.text.replace("\r\n", "\n")
                    } else {
                        saved.text.clone()
                    };
                    self.notice = (!self.dirty()).then_some(Ok(()));
                    if saved.text.len() <= LIMIT {
                        *page = Some(Ok(Page::new(saved.text)));
                    }
                    return Some(true);
                }
                if same_page && self.encode(&self.text) == saved.text {
                    self.original.clone_from(&self.text);
                    self.notice = Some(Ok(()));
                    if self.text.len() > LIMIT {
                        return Some(true);
                    }
                } else if let Ok(mut next) = Self::new(&saved.text) {
                    if same_page && next.text == self.text {
                        next.instance = self.instance;
                    }
                    next.notice = Some(Ok(()));
                    *self = next;
                } else {
                    self.notice = Some(Err(UNKNOWN));
                }
                *page = Some(Ok(Page::new(saved.text)));
            }
            Err(e) => {
                self.notice = Some(Err(e));
                if pending.full && self.wide.is_none() {
                    self.review = Some(Box::new(compare::Review {
                        reason: Some(e),
                        ..Default::default()
                    }));
                }
            }
        }
        Some(ok)
    }
}

// The delayed paged edit and the complete archive round trip each get
// the same independent deadline and a fresh SFTP subsystem.
#[cfg(test)]
pub(crate) async fn archive_loopback(cmd: std::process::Command) -> Result<()> {
    let mut c = Channel::connect(cmd).await?;
    let entry = c.properties(7, b"/edits/whole.log", "whole.log").await?;
    let s = Source::new("/edits", &entry)?;
    assert!(s.size > 16 * 1024 * 1024);
    let start = std::time::Instant::now();
    let (tx, rx) = oneshot::channel();
    let profile = Profile::new("ssh");
    let (browser, returned) = super::directory::editor_fixture(c, &profile);
    let checkout = browser.checkout(&profile, &s).ok_or(FAILED)?;
    let (mut borrowed, back) = Checkout::acquire(Some(checkout), profile).await?;
    let (page, early) = tokio::join!(
        s.archive(&mut borrowed, (tx, egui::Context::default()), true),
        async {
            let initial = rx.await.map_err(|_| FAILED)?;
            eprintln!("SFTP first text {} ms", start.elapsed().as_millis());
            let view = initial.prepared.and_then(|d| d.wide).ok_or(FAILED)?;
            assert!(!view.data.editable && view.parts[&0].text.starts_with("first-target\n"));
            Ok::<_, &'static str>(())
        }
    );
    early?;
    back.ok_or(FAILED)?.send(borrowed).map_err(|_| FAILED)?;
    c = returned.await.map_err(|_| FAILED)?;
    let file = page?.prepared.and_then(|d| d.wide).ok_or(FAILED)?.data;
    eprintln!("SFTP full document {} ms", start.elapsed().as_millis());
    let scan = std::time::Instant::now();
    let hits = super::find::Source::Archive(file.clone()).search("target", || false)?;
    eprintln!("SFTP search {} ms", scan.elapsed().as_millis());
    assert_eq!(hits.len, 2);
    assert!(hits.get(1).is_some_and(|n| n > 15 * 1024 * 1024));
    let value = if std::env::var("FDSHELL_TEST_SHIFT").as_deref() == Ok("1") {
        "结果\n增加一行"
    } else {
        "结果"
    };
    let changed = file.replace("target", value, None, || false)?;
    let mut stale = changed.clone();
    stale.baseline[0] ^= 1;
    assert!(c.replace_archive(&s, &stale).await.is_err());
    let started = std::time::Instant::now();
    let rounds = c.rounds;
    let saved = c.replace_archive(&s, &changed).await?;
    eprintln!(
        "SFTP verified archive save {} batches {} ms",
        c.rounds - rounds,
        started.elapsed().as_millis()
    );
    assert!(saved.checksum.is_some());
    Ok(())
}

#[test]
fn save_guards_distinguish_directory_and_connection_failures() -> Result<()> {
    let e = compare::sample("draft", "remote")?.source_copy().entry;
    let check = |uid: u32, mode: u32| {
        let mut attr = vec![105, 0, 0, 0, 1];
        for n in [6, uid, 1000, mode] {
            attr.extend(n.to_be_bytes());
        }
        Channel::verify_parent_rights(&attr, &e)
    };
    assert_eq!(check(0, 0o040755), Ok(()));
    assert_eq!(check(1000, 0o040700), Ok(()));
    assert_eq!(check(1001, 0o040755), Err(OWNER));
    assert_eq!(check(0, 0o040775), Err(SHARED));
    assert_eq!(check(1000, 0o040707), Err(SHARED));
    assert_eq!(check(1000, 0o100644), Err(super::change::CHECK));
    assert_eq!(
        Channel::verify_parent_rights(&[], &e),
        Err(super::change::CHECK)
    );
    assert_eq!(connection_error(super::ERROR), DISCONNECTED);
    assert_eq!(connection_error(super::INVALID), super::INVALID);
    Ok(())
}

#[cfg(test)]
pub(super) async fn vm_edit(c: &mut Channel, base: &str, name: &str) -> Result<()> {
    let e = c
        .properties(7, format!("{base}/{name}").as_bytes(), name)
        .await?;
    let s = Source::new(base, &e)?;
    assert_eq!(s.read(c, 0).await?, "");
    assert!(c.posix_rename);
    let text = "remote UTF-8 文件\r\n第二行\r\n";
    let changed = c.replace_text(&s, "", text).await?;
    assert_eq!(changed.read(c, 0).await?, text);
    assert!(matches!(
        c.replace_text(&s, "", "stale").await,
        Err(REJECTED)
    ));
    assert!(matches!(
        c.replace_text(&changed, "wrong", "stale").await,
        Err(REJECTED)
    ));
    assert_eq!(changed.read(c, 0).await?, text);
    // SETSTAT in this isolated fixture exercises the actual OpenSSH server.
    let mut stamp = 8u32.to_be_bytes().to_vec();
    let t = changed.entry.modified.ok_or(FAILED)?.saturating_sub(60);
    stamp.extend(t.to_be_bytes());
    stamp.extend(t.to_be_bytes());
    c.apply_one(9, changed.path.as_bytes(), &stamp).await?;
    let touched = changed;
    let mut chmod = touched.clone();
    chmod.entry.mode = Some(touched.entry.mode.ok_or(FAILED)? ^ 0o004);
    assert!(matches!(
        c.replace_text(&chmod, text, "invalid").await,
        Err(RIGHTS_CHANGED)
    ));
    let other = text.replacen("remote", "REMOTE", 1);
    assert!(matches!(
        c.replace_text(&touched, &other, "invalid").await,
        Err(REJECTED)
    ));
    let conf = "server {\n    listen 8889;\n    # 配置文件\n}\n";
    let saved = c.replace_text(&touched, text, conf).await?;
    assert_eq!(saved.read(c, 0).await?, conf);
    let mode = |bits: u32| [4u32.to_be_bytes(), bits.to_be_bytes()].concat();
    c.apply_one(9, base.as_bytes(), &mode(0o775)).await?;
    c.agent = true;
    assert!(matches!(
        c.replace_text(&saved, conf, text).await,
        Err(SHARED)
    ));
    c.agent = false;
    assert!(matches!(
        c.replace_text(&saved, "stale", text).await,
        Err(REJECTED)
    ));
    let first = c.replace_text(&saved, conf, text).await?;
    assert_eq!(first.read(c, 0).await?, text);
    c.apply_one(9, base.as_bytes(), &mode(0o777)).await?;
    let saved = c.replace_text(&first, text, conf).await?;
    assert_eq!(saved.entry.owner, first.entry.owner);
    assert_eq!(saved.entry.mode, first.entry.mode);
    assert_eq!(c.read_revision(&saved).await?.1, conf);
    assert_eq!(c.list(base).await?.entries.len(), 1);
    c.apply_one(9, base.as_bytes(), &mode(0o555)).await?;
    assert!(matches!(
        c.replace_text(&saved, conf, text).await,
        Err(CREATE_DENIED)
    ));
    assert_eq!(saved.read(c, 0).await?, conf);
    c.apply_one(9, base.as_bytes(), &mode(0o700)).await?;
    c.replace_text(&saved, conf, text).await?;
    eprintln!(
        "SFTP VM: 0775 and 0777 shared saves verified, agent and stale writes refused, read-only folder denied staging, next explicit save verified"
    );
    eprintln!(
        "SFTP VM: timestamp-only save verified, same-size content and permission conflicts refused"
    );
    Ok(())
}

#[cfg(test)]
pub(crate) async fn loopback(cmd: std::process::Command) -> Result<()> {
    let cold = std::time::Instant::now();
    let mut c = Channel::connect(cmd).await?;
    eprintln!("SFTP subsystem startup {} ms", cold.elapsed().as_millis());
    let large_entry = c.properties(7, b"/edits/paged.txt", "paged.txt").await?;
    let paged = Source::new("/edits", &large_entry)?;
    let page = paged.read(&mut c, 1).await?;
    assert_eq!(page, "b".repeat(16381));
    assert!(matches!(
        c.replace_segment(&paged, 1, "stale", "ignored").await,
        Err(REJECTED)
    ));
    let mut stale = paged.clone();
    stale.entry.modified = Some(paged.entry.modified.ok_or(FAILED)?.wrapping_add(1));
    assert!(matches!(
        c.replace_segment(&stale, 1, &page, "ignored").await,
        Err(super::change::STALE)
    ));
    let updated = c
        .replace_segment(&paged, 1, &page, "修改后的段落\r\n")
        .await?;
    assert_eq!(updated.index, 1);
    assert!(updated.text.starts_with("修改后的段落\r\n"));
    assert!(updated.source.size > 6 * 1024 * 1024);
    let name = "edit.txt";
    let e = c.properties(7, b"/edits/edit.txt", name).await?;
    let s = Source::new("/edits", &e)?;
    assert!(c.posix_rename);
    c.posix_rename = false;
    assert!(matches!(
        c.replace_text(&s, "before", "after").await,
        Err(UNSUPPORTED)
    ));
    c.posix_rename = true;
    assert!(matches!(
        c.replace_text(&s, "change", "after").await,
        Err(REJECTED)
    ));
    // The fixture changes the original after the initial check and can
    // corrupt an equal-length stage. Neither case may reach rename.
    for value in ["racing", "broken", "refused"] {
        assert!(c.replace_text(&s, "before", value).await.is_err());
    }
    assert_eq!(s.read(&mut c, 0).await?, "before");
    let mut missing = s.clone();
    missing.path = "/edits/deleted.txt".into();
    missing.entry.name = "deleted.txt".into();
    assert!(matches!(
        c.replace_text(&missing, "before", "updated").await,
        Err(MISSING_FILE)
    ));
    let profile = Profile::new("ssh");
    let rounds = c.rounds;
    let start = c.seq;
    let (browser, returned) = super::directory::editor_fixture(c, &profile);
    let mut other = profile.clone();
    other.host = "other.invalid".into();
    assert!(browser.checkout(&other, &s).is_none());
    let mut elsewhere = paged.clone();
    elsewhere.parent = "/different".into();
    assert!(browser.checkout(&profile, &elsewhere).is_none());
    let mut draft = Draft::new("before")?;
    draft.text = "更新\n".into();
    draft.crlf = true;
    let mut target = s.clone();
    let mut page = None;
    let mut index = 0;
    let ctx = egui::Context::default();
    let started = std::time::Instant::now();
    assert!(draft.request_save());
    draft.submit(&Handle::current(), &ctx, &profile, &s, index, &browser);
    assert!(browser.checkout(&profile, &s).is_none());
    let submitted = started.elapsed();
    let mut c = tokio::time::timeout(Duration::from_secs(5), returned)
        .await
        .map_err(|_| FAILED)?
        .map_err(|_| FAILED)?;
    while draft.saving() {
        if let Some(ok) = draft.poll(&mut target, &mut page, &mut index) {
            assert!(ok);
            break;
        }
        tokio::task::yield_now().await;
    }
    assert!(!draft.dirty());
    eprintln!("SFTP submit {} us", submitted.as_micros());
    // Catch accidental extra full reads on the normal, single-page path.
    eprintln!(
        "SFTP save {} batches {} requests {} ms",
        c.rounds - rounds,
        c.seq - start,
        started.elapsed().as_millis()
    );
    assert!(c.seq - start <= 40);
    assert!(c.rounds - rounds <= 17);
    assert_eq!(target.read(&mut c, 0).await?, "更新\r\n");
    assert!(c.replace_text(&s, "before", "stale").await.is_err());
    let (snapshot, bytes) = c.read_revision(&s).await?;
    assert_eq!(bytes, "更新\r\n");
    let mut draft = Draft::new("before")?;
    draft.text = "my edits\n".into();
    draft.review = Some(Box::new(compare::Review {
        view: Some(compare::Comparison::new(snapshot, &draft.text, &bytes)?),
        ..Default::default()
    }));
    assert!(!draft.can_type());
    let mut base = s.clone();
    let mut page = None;
    draft.adopt(&mut base, &mut page);
    assert!(draft.dirty() && draft.can_type());
    assert_eq!(draft.encode(&draft.text), "my edits\r\n");
    let empty = c.replace_text(&target, "更新\r\n", "").await?;
    assert!(c.replace_text(&base, "更新\r\n", "my edits").await.is_err());
    assert_eq!(empty.read(&mut c, 0).await?, "");
    let max = "🚀".repeat(LIMIT / 4);
    let large = c.replace_text(&empty, "", &max).await?;
    assert_eq!(large.read(&mut c, 0).await?, max);
    assert!(
        c.replace_text(&large, &max, &format!("{max}x"))
            .await
            .is_err()
    );
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn edit_scripts_without_relaxing_special_bits() {
        for mode in [0o100600, 0o100644, 0o100664, 0o100700, 0o100755] {
            assert!(editable_mode(mode));
        }
        for mode in [0o100400, 0o104755, 0o102755, 0o101777, 0o120777, 0o40755] {
            assert!(!editable_mode(mode));
        }
    }
    #[test]
    fn shortcut_is_explicit_and_clearing_still_needs_review() -> Result<()> {
        let mut d = Draft::new("before")?;
        assert!(!d.request_save());
        d.text = "changed".into();
        assert!(d.request_save());
        assert!(!d.request_save());
        d.confirm = Confirm::None;
        d.text = "  \n".into();
        assert!(!d.request_save() && d.confirm == Confirm::Save);
        d.confirm = Confirm::Discard;
        d.text = "changed".into();
        assert!(!d.request_save());
        d.confirm = Confirm::None;
        d.text = "bad\0".into();
        assert!(!d.request_save() && d.confirm == Confirm::None);
        Ok(())
    }
    #[test]
    fn snapshot_identity_and_utf8_byte_budget() -> Result<()> {
        let mut draft = Draft::new("")?;
        let second = Draft::new("")?;
        assert_ne!(draft.instance, second.instance);
        draft.text = "🚀".repeat(DOCUMENT_LIMIT / 4);
        draft.validate()?;
        draft.text.push('x');
        assert!(draft.validate().is_err());
        Ok(())
    }
    #[test]
    fn completion_keeps_draft_on_failure_and_editor_identity_on_success() -> Result<()> {
        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .map_err(|_| FAILED)?;
        let mut draft = Draft::new("before")?;
        let id = draft.instance;
        draft.text = "edit".to_owned();
        let mut source = Source::new(
            "/srv",
            &Entry {
                name: "file.txt".into(),
                directory: false,
                size: Some(6),
                link_dir: None,
                mode: Some(0o100600),
                owner: Some((1000, 1000)),
                modified: Some(1),
            },
        )?;
        let mut page = Some(Ok(Page::new("before".into())));
        let mut index = 0;
        for ok in [false, true] {
            let (tx, rx) = oneshot::channel();
            draft.pending = Some(Saving {
                full: true,
                edited: false,
                queued: false,
                task: rt.spawn(async {}),
                rx,
            });
            assert!(!draft.request_save());
            let result = if ok {
                Ok(Saved {
                    checksum: None,
                    source: source.clone(),
                    index,
                    text: "edit".into(),
                })
            } else {
                Err(MISSING_FILE)
            };
            tx.send(result).map_err(|_| FAILED)?;
            assert_eq!(draft.poll(&mut source, &mut page, &mut index), Some(ok));
            assert_eq!(draft.dirty(), !ok);
            assert_eq!(draft.review.is_some(), !ok);
            assert_eq!(draft.instance, id);
            assert_eq!(draft.text, "edit");
            assert!(!draft.saving());
            assert_eq!(
                draft.notice,
                Some(if ok { Ok(()) } else { Err(MISSING_FILE) })
            );
        }
        Ok(())
    }
    #[tokio::test]
    async fn concurrent_edits_survive_save_and_failures_do_not_resubmit() -> Result<()> {
        for (success, later) in [(true, false), (true, true), (false, false)] {
            let mut draft = Draft::new("old\r\n")?;
            draft.text = "snapshot\n".into();
            let mut source = Source::new(
                "/srv",
                &Entry {
                    name: "f.txt".into(),
                    directory: false,
                    size: Some(5),
                    link_dir: None,
                    mode: Some(0o100600),
                    owner: Some((1, 1)),
                    modified: Some(1),
                },
            )?;
            let (tx, rx) = oneshot::channel();
            draft.pending = Some(Saving {
                full: true,
                edited: false,
                queued: false,
                task: tokio::spawn(async {}),
                rx,
            });
            assert!(draft.can_type());
            assert!(draft.replace(0..8, "new"));
            assert!(!draft.save_intent(true));
            if later {
                assert!(draft.replace(0..3, "latest"));
            }
            let result = if success {
                Ok(Saved {
                    checksum: None,
                    source: source.clone(),
                    index: 0,
                    text: "snapshot\r\n".into(),
                })
            } else {
                Err(REJECTED)
            };
            tx.send(result).map_err(|_| FAILED)?;
            assert_eq!(draft.poll(&mut source, &mut None, &mut 0), Some(success));
            assert_eq!(draft.text, if later { "latest\n" } else { "new\n" });
            assert_eq!(draft.original, if success { "snapshot\n" } else { "old\n" });
            assert!(draft.dirty());
            assert_eq!(draft.save_intent(false), success && !later);
            assert!(!draft.save_intent(false));
        }
        Ok(())
    }
    #[test]
    fn require_explicit_extension_and_version() -> Result<()> {
        assert!(!supports_replace(&[])?);
        let mut data = string(POSIX);
        assert!(supports_replace(&data).is_err());
        data.extend(string(b"1"));
        assert!(supports_replace(&data)?);
        data.extend(data.clone());
        assert!(!supports_replace(&data)?);
        Ok(())
    }
    #[test]
    fn preserve_crlf_and_reject_mixed_or_invalid_drafts() -> Result<()> {
        let mut draft = Draft::new("a\r\nb\r\n")?;
        assert!(!draft.dirty());
        draft.text.push('测');
        assert!(draft.dirty());
        assert_eq!(draft.encode(&draft.text), "a\r\nb\r\n测");
        draft.text = "\n".repeat(32769);
        draft.validate()?;
        draft.text = "\n".repeat(DOCUMENT_LIMIT / 2 + 1);
        assert!(draft.validate().is_err());
        for value in ["a\nb\r\n", "a\rb", "a\0", "a\u{202e}"] {
            assert!(Draft::new(value).is_err());
        }
        Ok(())
    }
}
