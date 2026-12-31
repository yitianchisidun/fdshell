//! Immutable batches in a session-owned queue. Each has its own conflict policy.
mod queue;
use super::{
    Channel, Frame, INVALID, Result, picker,
    receive::{self, Draft},
};
pub(crate) use queue::{Batch, Queue};
use std::sync::atomic::{AtomicBool, Ordering};
enum Job {
    Upload(Vec<Vec<Item>>),
    Download(Box<Draft>, Arc<AtomicBool>),
}
use crate::{
    Profile, egui,
    upload::{self, Item, Plan},
};
use std::{
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    runtime::Runtime,
    sync::{Semaphore, mpsc, oneshot, watch},
    task::JoinHandle,
    time::timeout,
};

const FAILED: &str = "上传未完成，请检查连接和写入权限。";
const EXISTS: &str = "目标已存在，已停止上传。";
const MOVED: &str = "目标目录已变化，请刷新后重新拖入。";
const TIMEOUT: &str = "上传响应超时，请核对远端结果。";
const DEADLINE: Duration = Duration::from_secs(30);
const CHUNK: usize = 32 * 1024;
const WINDOW: usize = 32;
const IN_FLIGHT: usize = 2 * WINDOW;
pub(super) const WRITE_WINDOW: usize = CHUNK * WINDOW;
fn acknowledge(pending: &mut [Option<(u32, usize)>], seq: u32, reply: &[u8]) -> Result<usize> {
    let slot = pending
        .iter_mut()
        .find(|slot| slot.is_some_and(|(id, _)| id == seq))
        .ok_or(INVALID)?;
    checked(reply)?;
    Ok(slot.take().ok_or(INVALID)?.1)
}

pub(super) fn string(value: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(4 + value.len());
    out.extend((value.len() as u32).to_be_bytes());
    out.extend(value);
    out
}
pub(super) fn status(packet: &[u8]) -> Result<u32> {
    if packet.first() != Some(&101) {
        return Err(INVALID);
    }
    Frame(packet.get(5..).ok_or(INVALID)?).number()
}
fn checked(packet: &[u8]) -> Result<()> {
    if status(packet)? == 0 {
        Ok(())
    } else {
        Err(FAILED)
    }
}
fn target(base: &str, name: &str) -> Result<String> {
    if !base.starts_with('/')
        || name
            .split('/')
            .any(|v| v.is_empty() || v == "." || v == ".." || v.contains(['\\', ':']))
    {
        return Err(MOVED);
    }
    super::destination(base, name).ok_or(MOVED)
}
// Only this queue may use the channel until finish. A failed request
// invalidates the entire channel, so no subsequent file can inherit its ACKs.
pub(super) struct WriteQueue {
    pending: [Option<(u32, usize)>; IN_FLIGHT],
    confirmed: u64,
    count: usize,
    frames: zeroize::Zeroizing<Vec<u8>>,
}
impl Default for WriteQueue {
    fn default() -> Self {
        Self {
            pending: [None; IN_FLIGHT],
            confirmed: 0,
            count: 0,
            frames: Default::default(),
        }
    }
}
impl WriteQueue {
    async fn drain_to(&mut self, c: &mut Channel, left: usize) -> Result<()> {
        while self.count > left {
            let (seq, reply) = c.read_response(16384).await.map_err(|_| FAILED)?;
            self.confirmed += acknowledge(&mut self.pending, seq, &reply)? as u64;
            self.count -= 1;
        }
        Ok(())
    }

    pub(super) async fn finish(mut self, c: &mut Channel) -> Result<()> {
        self.drain_to(c, 0).await
    }

    fn track(&mut self, id: u32, len: usize) -> Result<()> {
        let slot = self
            .pending
            .iter_mut()
            .find(|p| p.is_none())
            .ok_or(INVALID)?;
        *slot = Some((id, len));
        self.count += 1;
        Ok(())
    }

    pub(super) async fn copy(
        &mut self,
        c: &mut Channel,
        reader: &[u8],
        dest: &[u8],
        source: u64,
        offset: u64,
        size: usize,
    ) -> Result<()> {
        // OpenSSH copy-data length zero means "to EOF", never an empty block.
        if size == 0
            || size > WRITE_WINDOW
            || reader == dest
            || reader.is_empty()
            || dest.is_empty()
            || !c.copy_data
        {
            return Err(INVALID);
        }
        if self.count == IN_FLIGHT {
            self.drain_to(c, IN_FLIGHT - WINDOW / 2).await?;
        }
        let mut args = string(reader);
        args.extend(source.to_be_bytes());
        args.extend((size as u64).to_be_bytes());
        args.extend(string(dest));
        args.extend(offset.to_be_bytes());
        c.send_request(200, b"copy-data", &args).await?;
        self.track(c.seq, size)
    }

    pub(super) async fn push(
        &mut self,
        c: &mut Channel,
        h: &[u8],
        mut offset: u64,
        mut data: &[u8],
    ) -> Result<()> {
        if data.len() > WRITE_WINDOW || h.is_empty() || h.len() > 4096 {
            return Err(INVALID);
        }
        while !data.is_empty() {
            if self.count == IN_FLIGHT {
                self.drain_to(c, IN_FLIGHT - WINDOW / 2).await?;
            }
            let n = data.len().min((IN_FLIGHT - self.count) * CHUNK);
            self.frames.clear();
            self.frames.reserve(n + n.div_ceil(CHUNK) * (25 + h.len()));
            for bytes in data[..n].chunks(CHUNK) {
                let mut tail = [0; 12];
                tail[..8].copy_from_slice(&offset.to_be_bytes());
                tail[8..].copy_from_slice(&(bytes.len() as u32).to_be_bytes());
                offset = offset.checked_add(bytes.len() as u64).ok_or(INVALID)?;
                c.encode_request(&mut self.frames, 6, h, &tail, bytes)?;
                self.track(c.seq, bytes.len())?;
            }
            c.tx.write_all(&self.frames).await.map_err(|_| FAILED)?;
            data = &data[n..];
        }
        Ok(())
    }
}

impl Channel {
    async fn request(&mut self, kind: u8, arg: &[u8], tail: &[u8]) -> Result<Vec<u8>> {
        timeout(DEADLINE, self.packet(kind, arg, tail, 16384))
            .await
            .map_err(|_| TIMEOUT)?
            .map_err(|_| FAILED)
    }
    async fn verify_parent(&mut self, parent: &str) -> Result<()> {
        let real = self.request(16, parent.as_bytes(), &[]).await?;
        let mut names = Frame(&real[5..]);
        if real[0] != 104 || names.number()? != 1 || names.path()? != parent {
            return Err(MOVED);
        }
        Ok(())
    }
    async fn absent(&mut self, path: &str) -> Result<()> {
        let reply = self.request(7, path.as_bytes(), &[]).await?;
        if reply[0] == 105 {
            return Err(EXISTS);
        }
        if status(&reply)? != 2 {
            return Err(FAILED);
        }
        Ok(())
    }
    // A bounded window keeps slow links usable. Replies can arrive in any order.
    pub(super) async fn write_window(
        &mut self,
        handle: &[u8],
        offset: u64,
        contents: &[u8],
    ) -> Result<()> {
        let mut queue = WriteQueue::default();
        queue.push(self, handle, offset, contents).await?;
        queue.finish(self).await
    }
    async fn send_file(
        &mut self,
        path: &str,
        partial: &str,
        source: std::fs::File,
        len: u64,
        replace: Option<super::Entry>,
        progress: &mut Progress,
    ) -> Result<()> {
        // SSH_FXF_WRITE | CREAT | EXCL, SSH_FILEXFER_ATTR_PERMISSIONS, 0600.
        let open = self
            .request(
                3,
                partial.as_bytes(),
                &[0, 0, 0, 42, 0, 0, 0, 4, 0, 0, 1, 128],
            )
            .await?;
        if open[0] != 102 {
            return Err(FAILED);
        }
        let handle = Frame(&open[5..]).string()?;
        let base = super::staging::parent(path)?;
        let dir = super::staging::parent(partial)?;
        let created = if let Some(old) = &replace {
            let e = timeout(DEADLINE, self.properties(8, handle, ""))
                .await
                .map_err(|_| TIMEOUT)??;
            if e.size != Some(0) || e.mode != Some(0o100600) {
                return Err(FAILED);
            }
            timeout(DEADLINE, self.check_creator(dir, base, &e, old))
                .await
                .map_err(|_| TIMEOUT)??;
            Some(e)
        } else {
            None
        };
        let mut source = tokio::fs::File::from_std(source);
        let mut buf = vec![
            0;
            WRITE_WINDOW
                .min(usize::try_from(len).unwrap_or(usize::MAX))
                .max(1)
        ];
        let mut offset = 0_u64;
        let mut writes = WriteQueue::default();
        while offset < len {
            let n = (len - offset).min(buf.len() as u64) as usize;
            timeout(DEADLINE, source.read_exact(&mut buf[..n]))
                .await
                .map_err(|_| TIMEOUT)?
                .map_err(|_| upload::CHANGED)?;
            timeout(DEADLINE, writes.push(self, handle, offset, &buf[..n]))
                .await
                .map_err(|_| TIMEOUT)??;
            offset += n as u64;
            progress.update(std::mem::take(&mut writes.confirmed), false);
        }
        timeout(DEADLINE, writes.drain_to(self, 0))
            .await
            .map_err(|_| TIMEOUT)??;
        progress.update(writes.confirmed, false);
        if timeout(DEADLINE, source.read(&mut buf[..1]))
            .await
            .map_err(|_| TIMEOUT)?
            .map_err(|_| upload::CHANGED)?
            != 0
        {
            return Err(upload::CHANGED);
        }
        if let (Some(old), Some(created)) = (&replace, &created) {
            timeout(DEADLINE, self.restore_stage_owner(handle, created, old))
                .await
                .map_err(|_| TIMEOUT)??;
            let mut attrs = 4u32.to_be_bytes().to_vec();
            attrs.extend((old.mode.ok_or(FAILED)? & 0o777).to_be_bytes());
            checked(&self.request(10, handle, &attrs).await?)?;
        }
        checked(&self.request(4, handle, &[]).await?)?;
        if let Some(old) = replace {
            return timeout(DEADLINE, async {
                let saved = self.publication_entries(path, &old, partial).await?;
                if saved.mode != old.mode || saved.owner != old.owner || saved.size != Some(len) {
                    return Err(FAILED);
                }
                let mut args = string(partial.as_bytes());
                args.extend(string(path.as_bytes()));
                checked(&self.request(200, super::text::POSIX, &args).await?)?;
                if dir != base {
                    self.remove_staging_dir(dir, &old).await?;
                }
                Ok(())
            })
            .await
            .map_err(|_| TIMEOUT)?;
        }
        self.verify_parent(base).await?;
        // New names always use non-overwriting v3 RENAME, even after "apply all".
        self.absent(path).await?;
        checked(
            &self
                .request(18, partial.as_bytes(), &string(path.as_bytes()))
                .await?,
        )
    }
    async fn batch(&mut self, base: &str, items: Vec<Item>, progress: &mut Progress) -> Result<()> {
        self.verify_parent(base).await?;
        let mut ignored = std::collections::HashSet::<String>::new();
        for item in items {
            let path = target(base, &item.relative)?;
            let parent = path
                .rsplit_once('/')
                .map(|(p, _)| if p.is_empty() { "/" } else { p })
                .ok_or(MOVED)?;
            if ignored.contains(parent) {
                if item.directory {
                    ignored.insert(path);
                }
                progress.skip();
                continue;
            }
            let directory = item.directory;
            let len = item.len;
            let local = timeout(DEADLINE, tokio::task::spawn_blocking(move || item.open()))
                .await
                .map_err(|_| TIMEOUT)?
                .map_err(|_| FAILED)??;
            self.verify_parent(parent).await?;
            let reply = self.request(7, path.as_bytes(), &[]).await?;
            let mut replace = None;
            let mut dir = parent.to_owned();
            if reply[0] == 105 {
                if progress.decisions.is_none() {
                    return Err(EXISTS);
                }
                let old = Frame(&reply[5..]).attributes(path.rsplit('/').next().ok_or(INVALID)?)?;
                if directory && old.kind() == super::Node::Directory {
                    self.verify_parent(&path).await?;
                    progress.done += 1;
                    progress.update(0, false);
                    continue;
                }
                let safe = !directory
                    && self.posix_rename
                    && super::text::eligible(&old)
                    && old.owner.is_some()
                    && old.modified.is_some();
                if !progress.ask(&path, safe).await? {
                    if directory {
                        ignored.insert(path);
                    }
                    progress.skip();
                    continue;
                }
                dir = timeout(DEADLINE, async {
                    let isolate = self.isolation_required(parent, &old).await?;
                    self.verify(7, path.as_bytes(), &old).await?;
                    // Confirm actual write access without truncating the original.
                    let h = self.open_handle(&path, &[0, 0, 0, 2, 0, 0, 0, 0]).await?;
                    self.verify(8, &h, &old).await?;
                    self.apply_one(4, &h, &[]).await?;
                    self.stage_directory(parent, &old, isolate).await
                })
                .await
                .map_err(|_| TIMEOUT)??;
                replace = Some(old);
            } else if status(&reply)? != 2 {
                return Err(FAILED);
            }
            if directory {
                checked(
                    &self
                        .request(14, path.as_bytes(), &[0, 0, 0, 4, 0, 0, 1, 192])
                        .await?,
                )?;
            } else {
                let partial = target(&dir, &super::staging::random_name("part")?)?;
                self.send_file(&path, &partial, local, len, replace, progress)
                    .await?;
            }
            progress.done += 1;
            progress.update(0, false);
        }
        progress.update(0, true);
        Ok(())
    }
}
#[derive(Clone, Copy, Default)]
pub(crate) struct Tick {
    pub bytes: u64,
    pub resumed_at: u64,
    pub done: usize,
    pub started: Option<Instant>,
    pub skipped: usize,
    pub plan: Option<(u64, usize)>,
}
pub(crate) struct Conflict {
    pub path: String,
    pub safe: bool,
    pub apply: bool,
    pub answer: oneshot::Sender<(bool, bool)>,
}
pub(crate) struct Inbox {
    rx: mpsc::Receiver<Conflict>,
    pub pending: Option<Conflict>,
}
pub(super) struct Progress {
    decisions: Option<mpsc::Sender<Conflict>>,
    policy: Arc<tokio::sync::Mutex<Option<bool>>>,
    current: Option<(Tasks, usize)>,
    tick: Tick,
    pub(super) done: usize,
    ctx: egui::Context,
    tx: watch::Sender<Tick>,
    last: Instant,
}
impl Progress {
    pub(super) fn begin(&mut self) {
        self.tick.started = Some(Instant::now());
        self.tick.resumed_at = self.tick.bytes;
        self.update(0, true);
    }
    pub(super) fn skip(&mut self) {
        self.tick.skipped += 1;
        self.update(0, true);
    }
    pub(super) fn set_plan(&mut self, bytes: u64, count: usize) {
        self.tick.plan = Some((bytes, count));
        self.update(0, true);
    }
    async fn ask(&mut self, path: &str, safe: bool) -> Result<bool> {
        let mut policy = self.policy.lock().await;
        if let Some(replace) = *policy {
            return Ok(replace && safe);
        }
        let (answer, rx) = oneshot::channel();
        self.decisions
            .as_ref()
            .ok_or(EXISTS)?
            .send(Conflict {
                path: path.into(),
                safe,
                answer,
                apply: false,
            })
            .await
            .map_err(|_| FAILED)?;
        self.ctx.request_repaint();
        let (replace, all) = rx.await.map_err(|_| "已取消")?;
        if all && safe {
            *policy = Some(replace);
        }
        Ok(replace && safe)
    }
    pub(super) fn update(&mut self, n: u64, force: bool) {
        self.tick.bytes += n;
        self.tick.done = self.done;
        if force || self.last.elapsed() >= Duration::from_millis(125) {
            if let Some((tasks, index)) = &self.current {
                let mut list = tasks.lock().unwrap_or_else(|err| err.into_inner());
                list[*index].tick = self.tick;
                let mut total = Tick::default();
                for row in list.iter() {
                    total.bytes += row.tick.bytes;
                    total.resumed_at += row.tick.resumed_at;
                    total.done += row.tick.done;
                    total.skipped += row.tick.skipped;
                    total.started = total.started.or(row.tick.started);
                    if row.tick.plan.is_some() {
                        total.plan = row.tick.plan;
                    }
                }
                self.tx.send_replace(total);
            } else {
                self.tx.send_replace(self.tick);
            }
            self.ctx.request_repaint();
            self.last = Instant::now();
        }
    }
}
async fn run(
    p: Profile,
    path: String,
    plan: Job,
    slots: Arc<Semaphore>,
    mut progress: Progress,
) -> Result<()> {
    let _permit = slots.acquire().await.map_err(|_| FAILED)?;
    match plan {
        Job::Download(d, gate) => {
            progress.tick.started = Some(Instant::now());
            progress.update(0, true);
            let mut channel = connect(p).await.map_err(|_| receive::FAILED)?;
            receive::download(&mut channel, *d, gate, &mut progress).await
        }
        Job::Upload(groups) => {
            let second = (groups.len() > 1)
                .then(|| slots.try_acquire().ok())
                .flatten();
            let auxiliary = second.as_ref().map(|_| connect(p.clone()));
            send_groups(&path, groups, progress, connect(p), auxiliary).await
        }
    }
}

async fn send_groups<F: std::future::Future<Output = Result<Channel>>>(
    path: &str,
    groups: Vec<Vec<Item>>,
    progress: Progress,
    first: F,
    second: Option<F>,
) -> Result<()> {
    let queue = tokio::sync::Mutex::new(groups.into_iter().enumerate());
    let worker = |open: F, mut report: Progress| {
        let queue = &queue;
        async move {
            let mut channel = open.await?;
            loop {
                let Some((index, items)) = queue.lock().await.next() else {
                    break;
                };
                report.done = 0;
                report.tick = Tick {
                    started: Some(Instant::now()),
                    ..Tick::default()
                };
                if let Some((_, i)) = report.current.as_mut() {
                    *i = index;
                }
                report.update(0, true);
                let result = channel.batch(path, items, &mut report).await;
                report.update(0, true);
                if let Some((tasks, _)) = &report.current {
                    tasks.lock().unwrap_or_else(|e| e.into_inner())[index].result = Some(result);
                }
                result?;
            }
            Ok(())
        }
    };
    if let Some(other_open) = second {
        // Join in the owning future. Cancellation drops both channels and permits.
        let snapshot = progress.current.clone();
        let other = Progress {
            decisions: progress.decisions.clone(),
            policy: progress.policy.clone(),
            current: progress.current.clone(),
            tick: Tick::default(),
            done: 0,
            ctx: progress.ctx.clone(),
            tx: progress.tx.clone(),
            last: Instant::now(),
        };
        let (a, b) = tokio::join!(worker(other_open, other), worker(first, progress));
        // One channel may be refused while its sibling completes the queue.
        if let Some((tasks, _)) = snapshot {
            let rows = tasks.lock().unwrap_or_else(|e| e.into_inner());
            if rows.iter().all(|r| r.result == Some(Ok(()))) {
                return Ok(());
            }
        }
        a.and(b)
    } else {
        worker(first, progress).await
    }
}
pub(super) async fn connect(p: Profile) -> Result<Channel> {
    timeout(DEADLINE, async {
        let (cmd, _lease) = super::prepare(p, Default::default()).await?;
        Channel::connect(cmd).await
    })
    .await
    .map_err(|_| TIMEOUT)?
    .map_err(|_| FAILED)
}

#[derive(Clone)]
pub(crate) struct Task {
    pub name: String,
    pub directory: bool,
    pub total: u64,
    pub count: usize,
    pub tick: Tick,
    pub result: Option<Result<()>>,
    pub archived: bool,
}
pub(crate) type Tasks = Arc<std::sync::Mutex<Vec<Task>>>;
fn group_roots(items: Vec<Item>) -> Vec<Vec<Item>> {
    let mut groups: Vec<Vec<Item>> = Vec::new();
    for item in items {
        if item.relative.contains('/')
            && let Some(last) = groups.last_mut()
        {
            last.push(item);
        } else {
            groups.push(vec![item]);
        }
    }
    groups
}
fn scheduled(groups: &[Vec<Item>]) -> Vec<Task> {
    groups
        .iter()
        .filter_map(|g| {
            g.first().map(|item| {
                let mut task = Task::new(
                    &item.relative,
                    item.directory,
                    g.iter().map(|v| v.len).sum(),
                );
                task.count = g.len();
                task
            })
        })
        .collect()
}
impl Task {
    fn new(name: &str, directory: bool, total: u64) -> Self {
        Self {
            name: name.to_owned(),
            directory,
            total,
            count: 1,
            tick: Tick::default(),
            result: None,
            archived: false,
        }
    }
}
pub(crate) struct Worker<T> {
    task: JoinHandle<()>,
    rx: oneshot::Receiver<Result<T>>,
}
impl<T> Drop for Worker<T> {
    fn drop(&mut self) {
        self.task.abort();
    }
}
impl<T> Worker<T> {
    fn poll(&mut self) -> Option<Result<T>> {
        match self.rx.try_recv() {
            Ok(reply) => Some(reply),
            Err(oneshot::error::TryRecvError::Closed) => Some(Err(FAILED)),
            Err(_) => None,
        }
    }
}
#[derive(Default)]
pub(crate) enum Transfer {
    #[default]
    Idle,
    Choosing(String, picker::Selection),
    Gathering {
        path: String,
        shell: bool,
        paths: Vec<PathBuf>,
        until: Instant,
    },
    Scanning(String, Worker<Plan>, bool, Vec<String>),
    Review(String, Plan, bool),
    Destination(Box<Draft>, picker::Selection),
    Receive(Box<Draft>),
    Sending {
        path: String,
        total: u64,
        count: usize,
        gate: Option<Arc<AtomicBool>>,
        job: Worker<()>,
        control: Option<Arc<receive::resume::Control>>,
        tasks: Tasks,
        inbox: Box<Inbox>,
        progress: watch::Receiver<Tick>,
    },
    Finished {
        path: String,
        result: Result<()>,
        attempted: bool,
        report: Option<(Tasks, Tick)>,
        download: bool,
    },
}
impl Transfer {
    pub fn available(&self) -> bool {
        matches!(self, Self::Idle | Self::Finished { .. })
    }
    pub fn choose(
        &mut self,
        ctx: &egui::Context,
        target: String,
        kind: picker::Pick,
    ) -> Result<()> {
        if !self.available() || !target.starts_with('/') {
            return Err(MOVED);
        }
        *self = Self::Choosing(target, kind.open(ctx.clone())?);
        Ok(())
    }
    pub fn downloading(&self) -> bool {
        matches!(
            self,
            Self::Destination(..)
                | Self::Receive(_)
                | Self::Sending { gate: Some(_), .. }
                | Self::Finished { download: true, .. }
        )
    }
    pub fn waiting(&self) -> bool {
        matches!(self,Self::Sending{inbox,..} if inbox.pending.is_some())
    }
    pub fn destination(&mut self, ctx: &egui::Context, d: Draft) -> Result<()> {
        if !self.available() {
            return Err(MOVED);
        }
        *self = Self::Destination(Box::new(d), picker::Pick::Destination.open(ctx.clone())?);
        Ok(())
    }
    pub fn cancel_transfer(&mut self) -> bool {
        let Self::Sending {
            path,
            tasks,
            progress,
            gate,
            ..
        } = self
        else {
            return false;
        };
        if gate
            .as_ref()
            .is_some_and(|g| g.swap(true, Ordering::AcqRel))
        {
            return false;
        }
        let tick = *progress.borrow();
        let attempted = tick.started.is_some();
        *self = Self::Finished {
            path: path.clone(),
            result: Err("已取消"),
            attempted,
            report: Some((tasks.clone(), tick)),
            download: gate.is_some(),
        };
        true
    }
    // OLE reports one DroppedFile per path. Separate repaints can split a
    // single gesture into multiple frames. Never merge different destinations.
    pub fn accepts_drop(&self, target: &str, from_shell: bool) -> bool {
        self.available()
            || matches!(self,Self::Gathering{path,shell,..} if path==target && *shell==from_shell)
    }
    pub fn gather(
        &mut self,
        ctx: &egui::Context,
        target: String,
        from_shell: bool,
        items: Vec<PathBuf>,
    ) -> bool {
        const SETTLE: Duration = Duration::from_millis(120);
        if !self.accepts_drop(&target, from_shell) || !target.starts_with('/') || items.is_empty() {
            return false;
        }
        if self.available() {
            *self = Self::Gathering {
                path: target,
                shell: from_shell,
                paths: Vec::new(),
                until: Instant::now(),
            };
        }
        let Self::Gathering { paths, until, .. } = self else {
            return false;
        };
        for item in items {
            if paths.len() > upload::MAX_ROOTS {
                break;
            }
            if !paths.contains(&item) {
                paths.push(item);
            }
        }
        *until = Instant::now() + SETTLE;
        ctx.request_repaint_after(SETTLE);
        true
    }
    pub fn scan(&mut self, rt: &Runtime, ctx: egui::Context, path: String, paths: Vec<PathBuf>) {
        if !self.available() {
            return;
        }
        let names = paths
            .iter()
            .take(upload::MAX_ROOTS)
            .filter_map(|p| p.file_name())
            .map(|n| n.to_string_lossy().into_owned())
            .collect();
        let (tx, rx) = oneshot::channel();
        let task = rt.spawn_blocking(move || {
            let _ = tx.send(upload::prepare(paths));
            ctx.request_repaint();
        });
        *self = Self::Scanning(path, Worker { task, rx }, false, names);
    }
    pub fn confirm(
        &mut self,
        rt: &Runtime,
        ctx: egui::Context,
        p: Profile,
        current: &str,
        slots: Arc<Semaphore>,
    ) {
        if !matches!(self, Self::Review(..) | Self::Receive(_)) {
            return;
        }
        let (path, total, count, gate, plan) = match std::mem::take(self) {
            Self::Review(path, plan, _) if current == path && p.driver == "ssh" && p.valid() => (
                path,
                plan.total.bytes,
                plan.items.len(),
                None,
                Job::Upload(group_roots(plan.items)),
            ),
            Self::Receive(d)
                if current == d.source.parent && d.ready() && p.driver == "ssh" && p.valid() =>
            {
                let gate = Arc::new(AtomicBool::new(false));
                (
                    d.folder.join(&d.name).display().to_string(),
                    d.source.size,
                    1,
                    Some(gate.clone()),
                    Job::Download(d, gate),
                )
            }
            other => {
                *self = Self::Finished {
                    path: current.to_string(),
                    result: Err(MOVED),
                    attempted: false,
                    report: None,
                    download: other.downloading(),
                };
                return;
            }
        };
        let (tx, rx) = oneshot::channel();
        let (events, progress) = watch::channel(Tick::default());
        let rows = match &plan {
            Job::Upload(groups) => scheduled(groups),
            Job::Download(d, _) => vec![Task::new(&d.name, d.source.entry.directory, total)],
        };
        let tasks = Arc::new(std::sync::Mutex::new(rows));
        let (decisions, requests) = mpsc::channel(1);
        let report = Progress {
            decisions: Some(decisions),
            policy: Default::default(),
            current: Some((tasks.clone(), 0)),
            tick: Tick::default(),
            done: 0,
            ctx: ctx.clone(),
            tx: events,
            last: Instant::now(),
        };
        let dest = path.clone();
        let control = matches!(&plan,Job::Download(d,_) if !d.source.entry.directory && d.ready())
            .then(|| Arc::new(receive::resume::Control::default()));
        let signal = control.clone();
        let task = rt.spawn(async move {
            let outcome = match (signal, plan) {
                (Some(signal), Job::Download(d, gate)) => {
                    receive::resume::run(p, *d, gate, slots, report, signal).await
                }
                (_, plan) => run(p, dest, plan, slots, report).await,
            };
            let _ = tx.send(outcome);
            ctx.request_repaint();
        });
        *self = Self::Sending {
            control,
            path,
            total,
            count,
            gate,
            job: Worker { task, rx },
            tasks,
            inbox: Box::new(Inbox {
                rx: requests,
                pending: None,
            }),
            progress,
        };
    }
    pub fn poll(&mut self, rt: &Runtime, ctx: &egui::Context) -> Option<bool> {
        match self {
            Self::Gathering { until, .. } => {
                if let Some(left) = until.checked_duration_since(Instant::now()) {
                    ctx.request_repaint_after(left);
                } else if let Self::Gathering {
                    path, shell, paths, ..
                } = std::mem::take(self)
                {
                    self.scan(rt, ctx.clone(), path, paths);
                    if let Self::Scanning(_, _, origin, _) = self {
                        *origin = shell;
                    }
                }
                None
            }
            Self::Destination(d, rx) => {
                match rx.try_recv() {
                    Ok(Some(mut paths)) if paths.len() == 1 => {
                        d.folder = paths.remove(0);
                        if let Self::Destination(d, _) = std::mem::take(self) {
                            *self = Self::Receive(d);
                        }
                    }
                    Ok(None) => *self = Self::Idle,
                    Err(oneshot::error::TryRecvError::Empty) => return None,
                    _ => {
                        *self = Self::Finished {
                            path: d.source.path.clone(),
                            attempted: false,
                            download: true,
                            result: Err(picker::FAILED),
                            report: None,
                        }
                    }
                }
                None
            }
            Self::Choosing(path, rx) => {
                match rx.try_recv() {
                    Ok(Some(paths)) => {
                        let target = std::mem::take(path);
                        *self = Self::Idle;
                        self.scan(rt, ctx.clone(), target, paths);
                    }
                    Ok(None) => *self = Self::Idle,
                    Err(oneshot::error::TryRecvError::Empty) => return None,
                    Err(oneshot::error::TryRecvError::Closed) => {
                        *self = Self::Finished {
                            path: std::mem::take(path),
                            result: Err(picker::FAILED),
                            attempted: false,
                            report: None,
                            download: false,
                        };
                    }
                }
                None
            }
            Self::Scanning(path, w, shell, _) => {
                let result = w.poll()?;
                *self = match result {
                    Ok(plan) => Self::Review(path.clone(), plan, *shell),
                    Err(e) => Self::Finished {
                        path: path.clone(),
                        result: Err(e),
                        attempted: false,
                        report: None,
                        download: false,
                    },
                };
                None
            }
            Self::Sending {
                path,
                job,
                gate,
                tasks,
                inbox,
                progress,
                ..
            } => {
                if inbox.pending.is_none() {
                    inbox.pending = inbox.rx.try_recv().ok();
                }
                let result = job.poll()?;
                let tick = *progress.borrow();
                *self = Self::Finished {
                    path: path.clone(),
                    result,
                    attempted: true,
                    report: Some((tasks.clone(), tick)),
                    download: gate.is_some(),
                };
                Some(result.is_ok())
            }
            _ => None,
        }
    }
}
#[cfg(all(test, windows))]
pub(super) async fn check_download(
    c: &mut Channel,
    s: &super::preview::Source,
    expected: &str,
) -> Result<()> {
    let folder = PathBuf::from(std::env::var_os("FDSHELL_LOOP_DIR").ok_or(FAILED)?);
    receive::check_staging(&folder)?;
    let (tx, _rx) = watch::channel(Tick::default());
    let mut progress = Progress {
        decisions: None,
        policy: Default::default(),
        current: None,
        tick: Tick::default(),
        done: 0,
        tx,
        ctx: egui::Context::default(),
        last: Instant::now(),
    };
    let draft = Draft {
        source: s.clone(),
        name: "download.md".into(),
        folder: folder.clone(),
    };
    receive::download(c, draft, Arc::new(AtomicBool::new(false)), &mut progress).await?;
    assert_eq!(progress.tick.bytes, s.size);
    assert_eq!(
        std::fs::read(folder.join("download.md")).map_err(|_| FAILED)?,
        expected.as_bytes()
    );
    assert_eq!(
        std::fs::read(folder.join("download.md:Zone.Identifier")).map_err(|_| FAILED)?,
        b"[ZoneTransfer]\r\nZoneId=3\r\n"
    );
    assert_eq!(
        std::fs::read(folder.join("README.md")).map_err(|_| FAILED)?,
        b"do not replace"
    );
    let mut entry = s.entry.clone();
    entry.name = "data.bin".into();
    entry.size = Some(256 * 2051 + 3);
    let binary = super::preview::Source::new("/srv", &entry)?;
    let d = Draft {
        source: binary,
        name: "binary.bin".into(),
        folder: folder.clone(),
    };
    progress.tick = Tick::default();
    progress.done = 0;
    receive::download(c, d, Arc::new(AtomicBool::new(false)), &mut progress).await?;
    let bytes = std::fs::read(folder.join("binary.bin")).map_err(|_| FAILED)?;
    assert_eq!(bytes.len(), 256 * 2051 + 3);
    assert_eq!(progress.tick.bytes, bytes.len() as u64);
    assert!(
        bytes[..256 * 2051]
            .iter()
            .enumerate()
            .all(|(i, v)| *v == i as u8)
    );
    assert!(bytes.ends_with(b"end"));
    let mut top = s.entry.clone();
    top.name = "tree".into();
    top.directory = true;
    top.mode = Some(0o40755);
    top.size = Some(0);
    let mut d = Draft::from_entry("/edits", &top)?;
    d.folder = folder.clone();
    progress.tick = Tick::default();
    progress.done = 0;
    receive::download(c, d, Arc::new(AtomicBool::new(false)), &mut progress).await?;
    assert!(folder.join("tree/empty").is_dir());
    assert_eq!(
        std::fs::read(folder.join("tree/sub/item.txt")).map_err(|_| FAILED)?,
        b"original"
    );
    assert!(folder.join("tree/zero.txt").is_file());
    assert!(!folder.join("tree/cwd").exists());
    assert_eq!(progress.tick.skipped, 1);
    assert_eq!(progress.tick.plan, Some((8, 5)));
    Ok(())
}
#[cfg(test)]
pub(super) async fn vm_transfer(c: &mut Channel, base: &str) -> Result<()> {
    let root =
        std::env::temp_dir().join(format!("vm-file-{}", getrandom::u64().map_err(|_| FAILED)?));
    std::fs::create_dir(&root).map_err(|_| FAILED)?;
    let path = root.join("payload.bin");
    let data = (0..1_048_583).map(|i| (i % 251) as u8).collect::<Vec<_>>();
    std::fs::write(&path, &data).map_err(|_| FAILED)?;
    let (tx, _rx) = watch::channel(Tick::default());
    let mut progress = Progress {
        decisions: None,
        policy: Default::default(),
        current: None,
        tick: Tick::default(),
        done: 0,
        tx,
        ctx: egui::Context::default(),
        last: Instant::now(),
    };
    let plan = upload::prepare(vec![path.clone()])?;
    c.batch(base, plan.items, &mut progress).await?;
    assert_eq!(progress.tick.bytes, data.len() as u64);
    let plan = upload::prepare(vec![path.clone()])?;
    assert_eq!(c.batch(base, plan.items, &mut progress).await, Err(EXISTS));
    let mode = |bits: u32| [4u32.to_be_bytes(), bits.to_be_bytes()].concat();
    c.apply_one(9, base.as_bytes(), &mode(0o775)).await?;
    let (decisions, _rx) = mpsc::channel(1);
    progress.decisions = Some(decisions);
    *progress.policy.lock().await = Some(true);
    let plan = upload::prepare(vec![path.clone()])?;
    c.batch(base, plan.items, &mut progress).await?;
    c.apply_one(9, base.as_bytes(), &mode(0o700)).await?;
    eprintln!("SFTP VM: confirmed 0775 upload overwrite verified");
    let entry = c
        .list(base)
        .await?
        .entries
        .into_iter()
        .find(|e| e.name == "payload.bin")
        .ok_or(FAILED)?;
    let source = super::preview::Source::new(base, &entry)?;
    progress.tick = Tick::default();
    progress.done = 0;
    receive::resume::vm_check(
        c,
        Draft {
            source: source.clone(),
            name: "resumed.bin".into(),
            folder: root.clone(),
        },
        &data,
        &mut progress,
    )
    .await?;
    assert_eq!(progress.tick.bytes, data.len() as u64);
    assert_eq!(progress.done, 1);
    let local = root.join("readback.bin");
    let draft = Draft {
        source,
        name: "readback.bin".into(),
        folder: root.clone(),
    };
    progress.tick = Tick::default();
    progress.done = 0;
    receive::download(c, draft, Arc::new(AtomicBool::new(false)), &mut progress).await?;
    assert_eq!(progress.tick.bytes, data.len() as u64);
    assert!(std::fs::read(&local).map_err(|_| FAILED)? == data);
    assert_eq!(
        std::fs::read(root.join("readback.bin:Zone.Identifier")).map_err(|_| FAILED)?,
        b"[ZoneTransfer]\r\nZoneId=3\r\n"
    );
    for path in [path, local] {
        std::fs::remove_file(path).map_err(|_| FAILED)?;
    }
    std::fs::remove_dir(root).map_err(|_| FAILED)?;
    eprintln!(
        "SFTP VM: 1048583 bytes application upload, conflict, download, Internet Zone.Identifier"
    );
    Ok(())
}

#[cfg(test)]
pub(crate) async fn loopback(cmd: std::process::Command) -> Result<()> {
    let root = PathBuf::from(std::env::var_os("FDSHELL_LOOP_DIR").ok_or(FAILED)?);
    let mut channel = Channel::connect(cmd).await?;
    let (tx, _rx) = watch::channel(Tick::default());
    let mut progress = Progress {
        decisions: None,
        policy: Default::default(),
        current: None,
        tick: Tick::default(),
        done: 0,
        tx,
        ctx: egui::Context::default(),
        last: Instant::now(),
    };
    let plan = upload::prepare(vec![root.join("batch")])?;
    channel.batch("/srv", plan.items, &mut progress).await?;
    assert_eq!(progress.tick.bytes, 3 * 1024 * 1024 + 256);
    assert_eq!(progress.tick.done, 5);
    for name in ["batch", "README.md", "denied.txt"] {
        let plan = upload::prepare(vec![root.join(name)])?;
        let result = channel.batch("/srv", plan.items, &mut progress).await;
        assert_eq!(
            result,
            Err(if name == "denied.txt" { FAILED } else { EXISTS })
        );
    }
    let path = root.join("upload.txt");
    std::fs::write(&path, b"new bytes").map_err(|_| FAILED)?;
    for decision in [false, true] {
        let plan = upload::prepare(vec![path.clone()])?;
        let (tx, mut rx) = mpsc::channel(1);
        progress.decisions = Some(tx);
        *progress.policy.lock().await = None;
        let respond = tokio::spawn(async move {
            let question = rx.recv().await.ok_or(FAILED)?;
            assert_eq!(question.path, "/edits/upload.txt");
            assert!(question.safe);
            question.answer.send((decision, true)).map_err(|_| FAILED)
        });
        channel.batch("/edits", plan.items, &mut progress).await?;
        respond.await.map_err(|_| FAILED)??;
        assert_eq!(*progress.policy.lock().await, Some(decision));
        assert_eq!(progress.tick.skipped, 1);
    }
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn responses_are_bound_to_the_current_window() {
        let mut pending = [Some((3, 512)), Some((4, 127))];
        let ok = [101, 0, 0, 0, 4, 0, 0, 0, 0];
        assert_eq!(acknowledge(&mut pending, 4, &ok), Ok(127));
        assert!(acknowledge(&mut pending, 4, &ok).is_err());
        assert!(acknowledge(&mut pending, 5, &ok).is_err());
        assert!(acknowledge(&mut pending, 3, &[101, 0, 0, 0, 3, 0, 0, 0, 4]).is_err());
    }
    #[test]
    fn picker_cancellation_and_late_reply_never_schedule_transfers() -> Result<()> {
        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .map_err(|_| FAILED)?;
        let ctx = egui::Context::default();
        let (tx, rx) = oneshot::channel();
        let mut state = Transfer::Choosing("/srv".into(), rx);
        assert!(!state.available());
        state.scan(&rt, ctx.clone(), "/other".into(), vec![]);
        assert!(matches!(state, Transfer::Choosing(..)));
        assert!(state.poll(&rt, &ctx).is_none());
        tx.send(None).map_err(|_| FAILED)?;
        assert!(state.poll(&rt, &ctx).is_none() && matches!(state, Transfer::Idle));

        let (tx, rx) = oneshot::channel();
        let mut state = Transfer::Choosing("/srv".into(), rx);
        drop(tx);
        assert!(state.poll(&rt, &ctx).is_none());
        assert!(matches!(
            state,
            Transfer::Finished {
                attempted: false,
                result: Err(picker::FAILED),
                ..
            }
        ));

        let (tx, rx) = oneshot::channel();
        drop(Transfer::Choosing("/old".into(), rx));
        assert!(tx.send(Some(vec![])).is_err());
        Ok(())
    }

    #[test]
    fn picker_result_only_enters_preflight_for_original_target() -> Result<()> {
        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .map_err(|_| FAILED)?;
        let ctx = egui::Context::default();
        let (tx, rx) = oneshot::channel();
        let mut state = Transfer::Choosing("/srv/app".into(), rx);
        tx.send(Some(vec![PathBuf::from("invalid"); 33]))
            .map_err(|_| FAILED)?;
        assert!(state.poll(&rt, &ctx).is_none());
        assert!(matches!(&state,Transfer::Scanning(path,_,_,_) if path=="/srv/app"));
        if let Transfer::Scanning(_, w, _, _) = &mut state {
            rt.block_on(&mut w.task).map_err(|_| FAILED)?;
        }
        assert!(state.poll(&rt, &ctx).is_none());
        assert!(matches!(
            state,
            Transfer::Finished {
                attempted: false,
                result: Err("请一次选择 1 至 32 个文件或目录。"),
                ..
            }
        ));
        Ok(())
    }

    #[test]
    fn split_drop_stays_in_one_destination() -> Result<()> {
        let ctx = egui::Context::default();
        let mut state = Transfer::Idle;
        for shell in [false, true] {
            assert!(state.gather(&ctx, "/srv".into(), shell, vec!["first".into()]));
            assert!(state.gather(
                &ctx,
                "/srv".into(),
                shell,
                vec!["first".into(), "second".into(), "folder".into()]
            ));
            assert!(!state.gather(&ctx, "/other".into(), shell, vec!["bad".into()]));
            assert!(!state.gather(&ctx, "/srv".into(), !shell, vec!["bad".into()]));
            assert!(
                matches!(&state,Transfer::Gathering{paths,..} if paths.len()==3 && paths[2]==std::path::Path::new("folder"))
            );
            state = Transfer::Idle;
        }
        Ok(())
    }

    #[test]
    fn canceled_queue_does_not_start() -> Result<()> {
        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .map_err(|_| FAILED)?;
        let slots = Arc::new(Semaphore::new(0));
        let mut p = Profile::new("ssh");
        p.host = "127.0.0.1".into();
        p.user = "fixture".into();
        p.name = "fixture".into();
        let mut batch = Transfer::Review("/old".into(), Plan::default(), false);
        batch.confirm(
            &rt,
            egui::Context::default(),
            p.clone(),
            "/new",
            slots.clone(),
        );
        assert!(matches!(
            batch,
            Transfer::Finished {
                result: Err(MOVED),
                attempted: false,
                ..
            }
        ));
        let mut batch = Transfer::Review("/srv".into(), Plan::default(), false);
        batch.confirm(&rt, egui::Context::default(), p, "/srv", slots);
        assert!(batch.cancel_transfer());
        assert!(matches!(
            batch,
            Transfer::Finished {
                attempted: false,
                ..
            }
        ));
        assert!(!batch.cancel_transfer());
        Ok(())
    }
    #[test]
    fn upload_groups_and_results_stay_separate()
    -> std::result::Result<(), Box<dyn std::error::Error>> {
        let tmp = std::env::temp_dir().join(format!("fdshell-groups-{}", std::process::id()));
        let folder = tmp.join("dir.zip");
        std::fs::create_dir_all(folder.join("empty"))?;
        std::fs::write(folder.join("data"), b"data")?;
        std::fs::write(tmp.join("file"), b"file")?;
        let groups = group_roots(upload::prepare(vec![folder, tmp.join("file")])?.items);
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0].len(), 3);
        assert!(groups[0][0].directory);
        assert_eq!(groups[1][0].relative, "file");
        let mut done = Task::new("dir.zip", true, 4);
        done.result = Some(Ok(()));
        let tasks = Arc::new(std::sync::Mutex::new(vec![
            done,
            Task::new("file", false, 4),
        ]));
        let mut ended = Transfer::Finished {
            path: "/srv".to_owned(),
            download: false,
            attempted: true,
            result: Err("已取消"),
            report: Some((tasks, Tick::default())),
        };
        let mut history = History::default();
        history.collect(&mut ended);
        history.collect(&mut ended);
        assert_eq!(history.rows.len(), 2);
        assert!(history.rows[0].directory && history.rows[0].result.is_ok());
        assert_eq!(history.rows[1].result, Err("已取消"));
        std::fs::remove_dir_all(tmp)?;
        Ok(())
    }
    #[test]
    fn only_relative_components() {
        for bad in [
            "../file",
            "/root",
            "a/..",
            "a/./b",
            "a//b",
            "a:b",
            "a\\b",
            "a\u{202e}",
        ] {
            assert!(target("/srv", bad).is_err());
        }
        assert_eq!(target("/", "a/资料"), Ok("/a/资料".into()));
        assert!(checked(&[]).is_err());
    }
}

pub(crate) struct Record {
    pub name: String,
    pub directory: bool,
    pub path: String,
    pub tick: Tick,
    pub download: bool,
    pub result: Result<()>,
}
#[derive(Default)]
pub(crate) struct History {
    // A drop may span several OLE frames. Open once, after collection,
    // so the popup cannot intercept the remaining files.
    pub reveal_drop: bool,
    pub rows: std::collections::VecDeque<Record>,
    pub filter: usize,
}
impl History {
    // A cancelled worker may still be publishing its last progress update.
    // Keep the report intact until the next frame instead of waiting on it.
    pub fn collect(&mut self, transfer: &mut Transfer) -> bool {
        if let Transfer::Finished {
            path,
            result,
            report,
            download,
            ..
        } = transfer
            && let Some((tasks, tick)) = report.as_ref()
        {
            let mut tasks = match tasks.try_lock() {
                Ok(rows) => rows,
                Err(std::sync::TryLockError::WouldBlock) => return false,
                Err(std::sync::TryLockError::Poisoned(e)) => e.into_inner(),
            };
            for task in tasks.iter_mut().rev().filter(|t| !t.archived) {
                let outcome = task.result.unwrap_or_else(|| {
                    if task.tick.started.is_none() && tick.started.is_some() {
                        Err("已取消")
                    } else {
                        *result
                    }
                });
                self.rows.push_front(Record {
                    name: std::mem::take(&mut task.name),
                    directory: task.directory,
                    path: path.clone(),
                    tick: task.tick,
                    download: *download,
                    result: outcome,
                });
            }
            self.rows.truncate(128);
            drop(tasks);
            *report = None;
        }
        true
    }
}

#[cfg(test)]
pub(crate) async fn parallel_loopback(
    first: std::process::Command,
    second: std::process::Command,
) -> Result<()> {
    let root = PathBuf::from(std::env::var_os("FDSHELL_LOOP_DIR").ok_or(FAILED)?);
    let mut paths = Vec::new();
    for i in 1..=3 {
        let path = root.join(format!("lane{i}.txt"));
        std::fs::write(&path, vec![i; i as usize]).map_err(|_| FAILED)?;
        paths.push(path);
    }
    let groups = group_roots(upload::prepare(paths)?.items);
    let tasks = Arc::new(std::sync::Mutex::new(scheduled(&groups)));
    let (tx, _rx) = watch::channel(Tick::default());
    let report = Progress {
        decisions: None,
        policy: Default::default(),
        current: Some((tasks.clone(), 0)),
        tick: Tick::default(),
        done: 0,
        tx,
        ctx: egui::Context::default(),
        last: Instant::now(),
    };
    send_groups(
        "/srv",
        groups,
        report,
        Channel::connect(first),
        Some(Channel::connect(second)),
    )
    .await?;
    let rows = tasks.lock().unwrap_or_else(|e| e.into_inner());
    assert_eq!(rows.len(), 3);
    for row in rows.iter() {
        assert_eq!(row.result, Some(Ok(())));
        assert_eq!(row.tick.bytes, row.total);
        assert_eq!(row.tick.done, 1);
    }
    Ok(())
}
