//! Checked UTF-8 snapshots with a progressive, read-only prefix during transfer.
pub(crate) mod log;
use super::{Channel, Entry, Frame, INVALID, Result, destination, directory::Checkout};
use crate::{Profile, egui};
use std::time::Duration;
use tokio::{runtime::Runtime, sync::oneshot, task::JoinHandle};

pub(crate) const UNSUPPORTED: &str = "当前文件不支持预览";
const READ: &str = "无法读取文件，请检查权限和连接。";
pub(super) const LIMIT: u64 = 65536;
// An in-memory optimisation only. Larger documents use encrypted backing.
pub(crate) const INLINE_BYTES: usize = 1024 * 1024;
pub(crate) const DOCUMENT_LIMIT: usize = INLINE_BYTES * 2; // allow CRLF encoding
type FirstPaint = (oneshot::Sender<Page>, egui::Context);
const STEP: u64 = 16384;

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Access {
    View,
    Probe,
    Recheck,
}

#[derive(Clone)]
pub(crate) struct Source {
    pub parent: String,
    pub path: String,
    pub entry: Entry,
    pub(crate) size: u64,
    pub(super) continuous: bool,
}
impl Source {
    pub fn new(parent: &str, entry: &Entry) -> Result<Self> {
        let source = Self::for_view(parent, entry)?;
        source.supported().then_some(source).ok_or(UNSUPPORTED)
    }
    fn supported(&self) -> bool {
        self.entry.size.is_some()
            && self.entry.owner.is_some()
            && self.entry.modified.is_some()
            && self.entry.mode.is_some_and(|m| m & 0o170000 == 0o100000)
    }
    // A window can display an unsupported entry without ever opening it.
    pub fn for_view(parent: &str, entry: &Entry) -> Result<Self> {
        if !parent.starts_with('/')
            || entry.directory
            || entry.name.contains('/')
            || matches!(entry.name.as_str(), "" | "." | "..")
        {
            return Err(INVALID);
        }
        Ok(Self {
            parent: parent.to_owned(),
            path: destination(parent, &entry.name).ok_or(INVALID)?,
            entry: entry.clone(),
            size: entry.size.unwrap_or_default(),
            continuous: false,
        })
    }
    // sysfs attributes can advertise a whole page even for a few bytes.
    // Accept a shorter EOF only for a bounded, read-only sysfs snapshot.
    fn sysfs(&self) -> bool {
        self.path.starts_with("/sys/")
    }
    pub fn pages(&self) -> u64 {
        if self.size <= LIMIT || self.continuous {
            1
        } else {
            self.size.div_ceil(STEP)
        }
    }
    // Look ahead by three bytes so a split UTF-8 sequence stays on the first page.
    fn range(&self, index: u64) -> Result<(u64, usize, usize)> {
        if index >= self.pages() {
            return Err(INVALID);
        }
        let offset = index * STEP;
        let remaining = self.size - offset;
        let n = if self.size <= LIMIT || self.continuous {
            remaining
        } else {
            remaining.min(STEP)
        };
        Ok((offset, n as usize, remaining.min(n + 3) as usize))
    }
    pub(super) async fn read(&self, c: &mut Channel, index: u64) -> Result<String> {
        self.read_at(c, index, Access::View)
            .await
            .map(|(_, text)| text)
    }
    pub(super) async fn read_at(
        &self,
        c: &mut Channel,
        index: u64,
        access: Access,
    ) -> Result<(u64, String)> {
        if !self.supported() {
            return Err(UNSUPPORTED);
        }
        let (offset, wanted, total) = self.range(index)?;
        let buf = self.bytes(c, offset, total, access, None).await?;
        let text = self.text_segment(&buf, wanted, index)?;
        let skip = if index == 0 { 0 } else { edge(&buf, 0)? };
        Ok((offset + skip as u64, text))
    }
    fn text_segment(&self, buf: &[u8], wanted: usize, index: u64) -> Result<String> {
        if self.sysfs() && self.pages() == 1 {
            if buf.is_empty() {
                return Err(UNSUPPORTED);
            }
            return segment(buf, buf.len().min(wanted), false);
        }
        segment(buf, wanted, index != 0)
    }
    fn raster(&self) -> bool {
        self.entry.name.rsplit_once('.').is_some_and(|(_, ext)| {
            ["png", "jpg", "jpeg", "jpe", "jfif", "bmp"]
                .iter()
                .any(|s| ext.eq_ignore_ascii_case(s))
        })
    }
    async fn document(&self, c: &mut Channel, early: FirstPaint, edit: bool) -> Result<Page> {
        if !self.supported() || self.size > DOCUMENT_LIMIT as u64 || !self.continuous {
            return Err(UNSUPPORTED);
        }
        let bytes = self
            .bytes(c, 0, self.size as usize, Access::View, Some(early))
            .await?;
        // Index and normalize away from the frame loop, only after handle and path verification.
        tokio::task::spawn_blocking(move || {
            let raw = segment(&bytes, bytes.len(), false)?;
            drop(bytes);
            if edit && let Ok(draft) = super::text::Draft::new(&raw) {
                let mut page = Page::new(String::new());
                page.prepared = Some(Box::new(draft));
                return Ok(page);
            }
            Ok(Page::new(raw))
        })
        .await
        .map_err(|_| READ)?
    }
    pub(super) async fn page(&self, c: &mut Channel, index: u64) -> Result<Page> {
        if !self.raster() {
            return self.read(c, index).await.map(Page::new);
        }
        if !self.supported() || self.size > 2 * 1024 * 1024 || index != 0 {
            return Err(UNSUPPORTED);
        }
        let buf = self
            .bytes(c, 0, self.size as usize, Access::View, None)
            .await?;
        tokio::task::spawn_blocking(move || decode_raster(&buf))
            .await
            .map_err(|_| UNSUPPORTED)?
    }
    pub(super) async fn verified_handle(&self, c: &mut Channel, access: Access) -> Result<Vec<u8>> {
        let (entry, _) = self.checked_target(c, access).await?;
        if entry != self.entry {
            return Err(super::change::STALE);
        }
        self.open_checked(c, access).await
    }

    // Only a caller that checks every original byte (or its complete digest)
    // may accept an mtime-only change. Never update the live editor's baseline.
    pub(super) async fn original_handle(&self, c: &mut Channel) -> Result<(Self, Vec<u8>, bool)> {
        let (entry, isolate) = self.checked_target(c, Access::Probe).await?;
        if entry.owner != self.entry.owner || entry.mode != self.entry.mode {
            return Err(super::text::RIGHTS_CHANGED);
        }
        if entry.size != self.entry.size {
            return Err(super::text::REJECTED);
        }
        let mut current = self.clone();
        current.entry.modified = Some(entry.modified.ok_or(super::change::CHECK)?);
        if entry != current.entry {
            return Err(super::change::STALE);
        }
        let h = current.open_checked(c, Access::Probe).await?;
        Ok((current, h, isolate))
    }

    async fn checked_target(&self, c: &mut Channel, access: Access) -> Result<(Entry, bool)> {
        // Check path and parent together. Do not open until all checks succeed.
        c.send_request(16, self.parent.as_bytes(), &[]).await?;
        c.send_request(7, self.path.as_bytes(), &[]).await?;
        if access != Access::View {
            c.send_request(7, self.parent.as_bytes(), &[]).await?;
        }
        let replies = c
            .read_batch(if access != Access::View { 3 } else { 2 }, 16384)
            .await?;
        Channel::verify_parent_path(&replies[0], &self.parent)?;
        if access != Access::View && super::send::status(&replies[1]) == Ok(2) {
            return Err(super::text::MISSING_FILE);
        }
        let entry = Channel::target_entry(&replies[1], &self.entry.name)?;
        let isolate = access != Access::View && c.destination_policy(&replies[2], &self.entry)?;
        Ok((entry, isolate))
    }
    async fn open_checked(&self, c: &mut Channel, access: Access) -> Result<Vec<u8>> {
        let flags = if access == Access::Probe { 3 } else { 1 };
        let reply = c
            .packet(
                3,
                self.path.as_bytes(),
                &[0, 0, 0, flags, 0, 0, 0, 0],
                16384,
            )
            .await?;
        if access == Access::Probe && super::send::status(&reply) == Ok(3) {
            return Err(super::text::DENIED);
        }
        let handle = Channel::parse_handle(&reply)?;
        c.verify(8, &handle, &self.entry).await?;
        Ok(handle)
    }
    async fn bytes(
        &self,
        c: &mut Channel,
        offset: u64,
        total: usize,
        access: Access,
        early: Option<FirstPaint>,
    ) -> Result<Vec<u8>> {
        let handle = self.verified_handle(c, access).await?;
        self.read_handle(c, offset, total, handle, early).await
    }
    pub(super) async fn read_handle(
        &self,
        c: &mut Channel,
        offset: u64,
        total: usize,
        handle: Vec<u8>,
        mut early: Option<FirstPaint>,
    ) -> Result<Vec<u8>> {
        if !self.sysfs() {
            if total <= LIMIT as usize {
                return c
                    .read_closed(&handle, self, offset, total)
                    .await
                    .map_err(|_| READ);
            }
            let mut out = Vec::with_capacity(total);
            let mut reads =
                super::receive::ReadAhead::new(&handle, offset, total as u64, 256 * 1024)?;
            while out.len() < total {
                out.extend(reads.next(c).await.map_err(|_| READ)?);
                if let Some((tx, ctx)) = early.take() {
                    let text = segment(&out, (LIMIT as usize).min(out.len()), false)?;
                    let _ = tx.send(Page::new(text));
                    ctx.request_repaint();
                }
            }
            c.finish_reader(&handle, self).await?;
            return Ok(out);
        }
        let mut buf = Vec::with_capacity(total);
        let mut short_eof = false;
        for _ in 0..64 + total / 32768 {
            if buf.len() == total {
                break;
            }
            let count = (total - buf.len()).min(32768);
            let mut tail = [0_u8; 12];
            tail[..8].copy_from_slice(&(offset + buf.len() as u64).to_be_bytes());
            tail[8..].copy_from_slice(&(count as u32).to_be_bytes());
            let reply = c
                .packet(5, &handle, &tail, (count + 9).max(4096))
                .await
                .map_err(|_| READ)?;
            if self.sysfs()
                && self.pages() == 1
                && reply[0] == 101
                && super::send::status(&reply)? == 1
            {
                short_eof = true;
                break;
            }
            if reply[0] != 103 {
                return Err(READ);
            }
            let mut frame = Frame(&reply[5..]);
            let bytes = frame.string()?;
            if bytes.is_empty() || bytes.len() > count || !frame.0.is_empty() {
                return Err(INVALID);
            }
            buf.extend(bytes);
        }
        c.finish_reader(&handle, self).await?;
        if !short_eof && buf.len() != total {
            return Err(READ);
        }
        Ok(buf)
    }
}
fn decode_raster(bytes: &[u8]) -> Result<Page> {
    let format = image::guess_format(bytes).map_err(|_| UNSUPPORTED)?;
    let mut page = Page::new(String::new());
    page.pixels = Some(crate::raster::decode(bytes, format).ok_or(UNSUPPORTED)?);
    Ok(page)
}
fn edge(buf: &[u8], mut i: usize) -> Result<usize> {
    // Assign a boundary LF to the preceding segment, keeping CRLF indivisible.
    if buf.get(i) == Some(&b'\n') {
        return Ok(i + 1);
    }
    for _ in 0..3 {
        if !buf.get(i).is_some_and(|v| v & 0xc0 == 0x80) {
            return Ok(i);
        }
        i += 1;
    }
    if buf.get(i).is_some_and(|v| v & 0xc0 == 0x80) {
        return Err(UNSUPPORTED);
    }
    Ok(i)
}
fn segment(buf: &[u8], wanted: usize, later: bool) -> Result<String> {
    let start = if later { edge(buf, 0)? } else { 0 };
    let text = std::str::from_utf8(buf.get(start..edge(buf, wanted)?).ok_or(INVALID)?)
        .map_err(|_| UNSUPPORTED)?;
    if text.chars().any(|c| {
        (c.is_control() && !matches!(c, '\r' | '\n' | '\t'))
            || matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}')
    }) {
        return Err(UNSUPPORTED);
    }
    Ok(text.to_owned())
}

// Index once in the worker. A long unbroken line should not create a 64K-glyph mesh.
pub(crate) struct Page {
    pub(crate) text: String,
    starts: Vec<u32>,
    pub(super) prepared: Option<Box<super::text::Draft>>,
    pub pixels: Option<egui::ColorImage>,
    pub wrapped: bool,
}
impl Page {
    pub(super) fn archived(data: super::archive::Archive) -> Result<Self> {
        let mut page = Self::new(String::new());
        let mut draft = super::text::Draft::new("")?;
        draft.wide = Some(super::archive::View::new(data)?);
        page.prepared = Some(Box::new(draft));
        Ok(page)
    }
    pub(crate) fn new(text: String) -> Self {
        let mut starts = vec![0];
        let mut line = 0;
        let mut wrapped = false;
        for (pos, byte) in text.bytes().enumerate() {
            if byte == b'\n' {
                line = pos + 1;
                starts.push(line as u32);
            } else if pos - line >= 4096 && text.is_char_boundary(pos) {
                wrapped = true;
                line = pos;
                starts.push(line as u32);
            }
        }
        starts.push(text.len() as u32);
        Self {
            text,
            starts,
            prepared: None,
            pixels: None,
            wrapped,
        }
    }
    pub fn len(&self) -> usize {
        self.starts.len() - 1
    }
    pub fn offset(&self, row: usize) -> usize {
        self.starts[row] as usize
    }
    pub fn row_at(&self, pos: usize) -> usize {
        self.starts[..self.len()]
            .partition_point(|&at| at as usize <= pos)
            .saturating_sub(1)
    }
    pub fn line(&self, index: usize) -> &str {
        let s = &self.text[self.starts[index] as usize..self.starts[index + 1] as usize];
        let s = s.strip_suffix('\n').unwrap_or(s);
        s.strip_suffix('\r').unwrap_or(s)
    }
}
pub fn in_use(path: &str, open: &str) -> bool {
    path == open
        || open
            .strip_prefix(path)
            .is_some_and(|rest| rest.starts_with('/'))
}

#[derive(Clone, Copy)]
pub(super) struct Capabilities {
    rename: bool,
    copy: bool,
    digest: bool,
}
impl Channel {
    pub(super) fn capabilities(&self) -> Capabilities {
        Capabilities {
            rename: self.posix_rename,
            copy: self.copy_data,
            digest: self.check_file,
        }
    }
}
impl Capabilities {
    fn label(self) -> &'static str {
        match (self.rename, self.copy, self.digest) {
            (false, _, _) => "服务器不支持原子替换，仅可查看。",
            (true, true, true) => "支持安全替换、服务端复制和 SHA-256 校验",
            (true, true, false) => "支持安全替换和服务端复制，需回读校验",
            (true, false, true) => "支持安全替换和 SHA-256 校验，需完整上传",
            (true, false, false) => "安全替换需完整上传并回读校验",
        }
    }
}
struct Request {
    rx: oneshot::Receiver<Result<(Page, Capabilities)>>,
    task: Option<JoinHandle<()>>,
}
impl Drop for Request {
    fn drop(&mut self) {
        if let Some(t) = &self.task {
            t.abort();
        }
    }
}
pub(crate) struct Preview {
    pub log: Option<Box<log::Log>>,
    pub source: Source,
    pub index: u64,
    pub edit: bool,
    pub draft: Option<super::text::Draft>,
    pub blocked: Option<&'static str>,
    pub save_hint: Option<&'static str>,
    pub focus: bool,
    pub initial_bounds: Option<egui::Rect>,
    pub result: Option<Result<Page>>,
    pub texture: Option<egui::TextureHandle>,
    pending: Option<Request>,
    first: Option<oneshot::Receiver<Page>>,
    pub find: super::find::Find,
}
impl Preview {
    pub fn protected(&self) -> bool {
        self.draft.as_ref().is_some_and(|d| d.dirty() || d.saving())
    }
    pub fn loading(&self) -> bool {
        self.pending.is_some()
    }
    pub fn new(mut source: Source, edit: bool) -> Self {
        source.continuous =
            !source.raster() && !source.sysfs() && source.size <= INLINE_BYTES as u64;
        let log = !source.sysfs()
            && (log::matches(&source.entry) || (!edit && log::large_text(&source.entry)))
            && (!edit || source.size > INLINE_BYTES as u64);
        let edit = edit && !source.sysfs() && !log;
        Self {
            log: log.then(Box::default),
            source,
            index: 0,
            edit,
            draft: None,
            blocked: None,
            save_hint: None,
            focus: true,
            initial_bounds: None,
            result: None,
            texture: None,
            pending: None,
            first: None,
            find: Default::default(),
        }
    }
    pub fn open(
        &mut self,
        rt: &Runtime,
        ctx: &egui::Context,
        p: &Profile,
        browser: &super::Browser,
    ) {
        if self.log.is_some() {
            let seek = if log::matches(&self.source.entry) {
                log::Seek::Tail
            } else {
                log::Seek::Head
            };
            self.request_log(rt, ctx, p, browser, seek);
            return;
        }
        self.load(rt, ctx, p, 0, browser);
    }
    pub fn load(
        &mut self,
        rt: &Runtime,
        ctx: &egui::Context,
        p: &Profile,
        index: u64,
        browser: &super::Browser,
    ) {
        if !self.source.supported() {
            self.result = Some(Err(UNSUPPORTED));
            return;
        }
        if self.log.is_some()
            || self.protected()
            || self.pending.is_some()
            || index >= self.source.pages()
        {
            return;
        }
        self.draft = None;
        self.blocked = None;
        self.save_hint = None;
        self.index = index;
        self.result = None;
        self.texture = None;
        self.find = Default::default();
        self.first = None;
        let stream = !self.source.raster() && !self.source.sysfs() && self.source.size > LIMIT;
        if !stream
            && (!self.source.raster() || self.source.size <= LIMIT)
            && let Some(rx) = browser.preview(p, &self.source, index)
        {
            self.pending = Some(Request { rx, task: None });
            return;
        }
        let checkout = stream.then(|| browser.checkout(p, &self.source)).flatten();
        let profile = p.clone();
        let source = self.source.clone();
        let ctx = ctx.clone();
        let (tx, rx) = oneshot::channel();
        let early = stream.then(|| {
            let (tx, first) = oneshot::channel();
            self.first = Some(first);
            (tx, ctx.clone())
        });
        let editable = self.edit && super::text::eligible(&source.entry);
        let task = rt.spawn(async move {
            let seconds = if stream {
                20 + source.size / (128 * 1024)
            } else {
                20
            };
            let result = tokio::time::timeout(Duration::from_secs(seconds), async {
                let (mut c, back) = Checkout::acquire(checkout, profile)
                    .await
                    .map_err(|_| READ)?;
                let page = if let Some(early) = early {
                    let edit = editable && c.posix_rename;
                    if source.continuous {
                        source.document(&mut c, early, edit).await?
                    } else {
                        source.archive(&mut c, early, edit).await?
                    }
                } else {
                    source.page(&mut c, index).await?
                };
                let supported = c.capabilities();
                if let Some(back) = back {
                    let _ = back.send(c);
                }
                Ok((page, supported))
            })
            .await
            .unwrap_or(Err(READ));
            let _ = tx.send(result);
            ctx.request_repaint();
        });
        self.pending = Some(Request {
            rx,
            task: Some(task),
        });
    }
    pub fn poll(&mut self) -> Option<bool> {
        if self.log.is_some() {
            return self.poll_log();
        }
        if let Some(first) = self.first.as_mut()
            && let Ok(mut page) = first.try_recv()
        {
            self.draft = page.prepared.take().map(|d| *d);
            self.result = Some(Ok(page));
            self.first = None;
        }
        if self.pending.is_some()
            && let Some(w) = self.draft.as_mut().and_then(|d| d.wide.as_mut())
        {
            w.extend_prefix();
        }
        let r = match self.pending.as_mut()?.rx.try_recv() {
            Ok(r) => r,
            Err(oneshot::error::TryRecvError::Closed) => Err(READ),
            Err(oneshot::error::TryRecvError::Empty) => return None,
        };
        self.pending = None;
        let ok = r.is_ok();
        self.first = None;
        self.find.anchor = self.find.selected().unwrap_or_default();
        self.find.invalidate();
        let prefix = self.draft.take();
        self.result = Some(r.map(|(mut page, features)| {
            let supported = features.rename;
            if page.pixels.is_none() && self.edit && super::text::eligible(&self.source.entry) {
                self.save_hint = Some(features.label());
            }
            if let Some(mut draft) = page.prepared.take() {
                if let Some(mut prefix) = prefix
                    && let (Some(prev), Some(next)) = (prefix.wide.as_mut(), draft.wide.as_mut())
                {
                    draft.instance = prefix.instance;
                    next.parts = std::mem::take(&mut prev.parts);
                }
                self.draft = Some(*draft);
                return page;
            }
            if page.pixels.is_some() {
                return page;
            }
            if self.source.pages() == 1 && !super::text::eligible(&self.source.entry) {
                self.blocked = Some(super::text::READ_ONLY);
            } else if self.edit && super::text::eligible(&self.source.entry) {
                if supported {
                    match super::text::Draft::new(&page.text) {
                        Ok(d) => self.draft = Some(d),
                        Err(e) => self.blocked = Some(e),
                    }
                } else {
                    self.blocked = Some(super::text::UNSUPPORTED);
                }
            }
            page
        }));
        Some(ok)
    }
}
#[cfg(test)]
pub(crate) async fn loopback(cmd: std::process::Command) -> Result<()> {
    let mut c = Channel::connect(cmd).await?;
    let listing = c.list("/srv").await?;
    let file = listing
        .entries
        .iter()
        .find(|e| e.name == "README.md")
        .ok_or(READ)?;
    let s = Source::new("/srv", file)?;
    let read = s.read(&mut c, 0).await?;
    assert!(read.starts_with("# fdshell\n"));
    assert_eq!(read.len(), 3054);
    #[cfg(windows)]
    super::send::check_download(&mut c, &s, &read).await?;
    let mut sparse = file.clone();
    sparse.name = "large.log".into();
    sparse.size = Some((1_u64 << 40) + 3);
    let huge = Source::new("/srv", &sparse)?;
    let start = huge.read(&mut c, 0).await?;
    assert_eq!(start.len(), 16387);
    assert!(start.ends_with('🌏'));
    let middle = huge.read(&mut c, 1).await?;
    assert_eq!(middle, "b".repeat(16381));
    assert_eq!(huge.read(&mut c, huge.pages() - 1).await?, "end");
    let mut changed = s;
    changed.entry.size = Some(3000);
    assert!(changed.read(&mut c, 0).await.is_err());
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    #[test]
    fn raster_is_bounded_and_never_uses_text_fallback() -> Result<()> {
        for format in [
            image::ImageFormat::Png,
            image::ImageFormat::Jpeg,
            image::ImageFormat::Bmp,
        ] {
            let mut bytes = std::io::Cursor::new(Vec::new());
            image::DynamicImage::new_rgb8(3, 4)
                .write_to(&mut bytes, format)
                .map_err(|_| READ)?;
            let page = decode_raster(bytes.get_ref())?;
            assert_eq!(page.pixels.ok_or(READ)?.size, [3, 4]);
            assert!(decode_raster(&bytes.get_ref()[..8]).is_err());
        }
        let mut huge = std::io::Cursor::new(Vec::new());
        image::DynamicImage::new_rgb8(4097, 1)
            .write_to(&mut huge, image::ImageFormat::Png)
            .map_err(|_| READ)?;
        assert!(decode_raster(huge.get_ref()).is_err());
        assert!(decode_raster(b"<svg onload='alert()'/>").is_err());
        Ok(())
    }
    #[test]
    fn preserve_long_lines_and_path_boundaries() {
        let long = "a".repeat(4095) + "🚀" + "end";
        let p = Page::new(format!("first\r\n{long}\n"));
        assert!(p.wrapped);
        assert_eq!(p.len(), 4);
        assert_eq!(p.line(0), "first");
        assert_eq!(p.line(1).to_owned() + p.line(2), long);
        assert_eq!(p.line(3), "");
        assert!(in_use("/srv/app", "/srv/app/notes"));
        assert!(in_use("/srv/app", "/srv/app"));
        assert!(!in_use("/srv/app", "/srv/application"));
    }
    pub(crate) fn sample(size: u64) -> Entry {
        Entry {
            name: "readme.md".into(),
            directory: false,
            link_dir: None,
            owner: Some((1, 2)),
            modified: Some(3),
            size: Some(size),
            mode: Some(0o100644),
        }
    }
    #[test]
    fn sysfs_is_read_only_and_short_eof_is_not_a_partial_document() -> Result<()> {
        let source = Source::new("/sys/power", &sample(4096))?;
        assert_eq!(source.text_segment(b"enabled\n", 4096, 0)?, "enabled\n");
        assert_eq!(source.text_segment(b"", 4096, 0), Err(UNSUPPORTED));
        assert_eq!(source.text_segment(b"\x00", 4096, 0), Err(UNSUPPORTED));
        assert!(!Preview::new(source, true).edit);
        let regular = Source::new("/system", &sample(4096))?;
        assert!(regular.text_segment(b"short", 4096, 0).is_err());
        Ok(())
    }
    #[test]
    fn split_unicode_and_reject_binary() -> Result<()> {
        let bytes = "a世界🚀b".as_bytes();
        for i in 1..bytes.len() {
            let a = segment(&bytes[..(i + 3).min(bytes.len())], i, false)?;
            let b = segment(&bytes[i..], bytes.len() - i, true)?;
            assert_eq!(a + &b, "a世界🚀b");
        }
        for bytes in ["abc\r\nxyz", "a\n\nb", "a界\nb", "a🌏\r\n界", "a🌏"] {
            for i in 1..bytes.len() {
                let a = segment(&bytes.as_bytes()[..(i + 3).min(bytes.len())], i, false)?;
                let b = segment(&bytes.as_bytes()[i..], bytes.len() - i, true)?;
                assert_eq!(a + &b, bytes);
            }
        }
        for v in [&b"\xff"[..], b"x\0y", b"x\x1b", "a\u{202e}".as_bytes()] {
            assert_eq!(segment(v, v.len(), false), Err(UNSUPPORTED));
        }
        Ok(())
    }
    #[test]
    fn bounds_for_sparse_files_and_links() -> Result<()> {
        for n in [0, 1, LIMIT, LIMIT + 1, 1 << 42, u64::MAX] {
            let s = Source::new("/srv", &sample(n))?;
            assert!(s.range(s.pages()).is_err());
            let (start, len, read) = s.range(s.pages() - 1)?;
            assert_eq!(start + len as u64, n);
            assert!(read <= LIMIT as usize);
        }
        let mut e = sample(0);
        e.mode = Some(0o120777);
        assert!(Source::new("/srv", &e).is_err());
        assert!(!Source::for_view("/srv", &e)?.supported());
        let mut e = sample(30);
        e.owner = None;
        assert!(!Source::for_view("/srv", &e)?.supported());
        assert!(Source::new("/srv", &e).is_err());
        e.name = "../outside".into();
        assert!(Source::for_view("/srv", &e).is_err());
        Ok(())
    }
}
