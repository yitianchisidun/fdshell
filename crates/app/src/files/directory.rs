//! Demand-driven directory pages. A continuation belongs to one OpenSSH
//! subsystem and one OPENDIR handle. Never reopen and skip remote entries.
use super::{Channel, ERROR, Entry, Frame, INVALID, LIMIT, Result, prepare};
use crate::{Profile, egui};
use std::{
    collections::VecDeque,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio::{
    sync::{mpsc, oneshot},
    task::JoinHandle,
    time::timeout,
};
use zeroize::Zeroizing;

const HISTORY: usize = 3;
const DEADLINE: Duration = Duration::from_secs(20);
const IDLE: Duration = Duration::from_secs(60);
const WINDOW: usize = 4;
const MAX_WIRE: usize = 4 * 1024 * 1024;
pub(crate) const EXPIRED: &str = "目录读取已结束，请刷新后从首页重新读取。";

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum Column {
    #[default]
    Name,
    Size,
}

#[derive(Clone, Copy, Default)]
pub(crate) struct Order {
    pub column: Column,
    pub descending: bool,
}
impl Order {
    fn apply(self, entries: &mut [Entry]) {
        entries.sort_unstable_by(|a, b| {
            // Keep folders first and unknown lengths last in either direction.
            let mut order = a.name.cmp(&b.name);
            if a.directory != b.directory {
                return b.directory.cmp(&a.directory);
            }
            if self.column == Column::Size && !a.directory {
                match (a.size, b.size) {
                    (Some(x), Some(y)) => order = x.cmp(&y).then(order),
                    (None, Some(_)) => return std::cmp::Ordering::Greater,
                    (Some(_), None) => return std::cmp::Ordering::Less,
                    _ => {}
                }
            }
            if self.descending {
                order.reverse()
            } else {
                order
            }
        });
    }
}
#[derive(Default)]
pub(crate) struct Browser {
    pub order: Order,
    pub path: String,
    pub path_input: String,
    pub editing_path: bool,
    pub home: String,
    opening_home: bool,
    pub path_choice: Option<usize>,
    pub history_only: bool,
    recent: VecDeque<String>,
    pub entries: Vec<Entry>,
    pub matches: crate::search::Rows<bool>,
    pub summary: (usize, Option<u64>),
    pub selected: Option<String>,
    pub error: Option<&'static str>,
    pub read_error: Option<&'static str>,
    pub filter: String,
    pub show_filter: bool,
    pub reset_scroll: bool,
    pub index: usize,
    previous: VecDeque<Vec<Entry>>,
    ahead: Vec<Vec<Entry>>,
    more: bool,
    worker: Option<Worker>,
    waiting: Option<Read>,
    link: Option<LinkRequest>,
}
#[derive(Clone, Copy)]
enum Read {
    Open,
    Follow,
    Refresh,
    Next,
}
pub(crate) enum Target {
    Directory(String),
    File(Box<super::preview::Source>),
}
const UNAVAILABLE: &str = "无法访问链接目标，请检查链接和权限。";
struct LinkRequest {
    rx: tokio::sync::oneshot::Receiver<Result<Target>>,
    task: Option<JoinHandle<()>>,
}
impl Drop for LinkRequest {
    fn drop(&mut self) {
        if let Some(task) = &self.task {
            task.abort();
        }
    }
}
// Hand off ownership, not a lock. Changing directories can drop the worker
// without interrupting a write or mixing two sets of packet sequence numbers.
type Loan = (Channel, oneshot::Sender<Channel>);
pub(crate) struct Checkout(oneshot::Receiver<Loan>);
impl Checkout {
    // Only fall back before the first request. After a cancellation, timeout
    // or protocol error the borrower must discard the channel, never replay.
    pub(super) async fn acquire(
        checkout: Option<Self>,
        profile: Profile,
    ) -> Result<(Channel, Option<oneshot::Sender<Channel>>)> {
        if let Some(Self(rx)) = checkout
            && let Ok(Ok((channel, back))) = timeout(Duration::from_millis(25), rx).await
        {
            return Ok((channel, Some(back)));
        }
        let (cmd, _lease) = prepare(profile, Default::default()).await?;
        Ok((Channel::connect(cmd).await?, None))
    }
}

async fn lend(channel: Channel, reply: oneshot::Sender<Loan>) -> Option<Channel> {
    let (back, returned) = oneshot::channel();
    match reply.send((channel, back)) {
        Ok(()) => returned.await.ok(),
        Err((unused, _)) => Some(unused),
    }
}

enum Request {
    Lend(oneshot::Sender<Loan>),
    Link(String, tokio::sync::oneshot::Sender<Result<Target>>),
    Open(String),
    Next,
    Preview(
        Box<super::preview::Source>,
        u64,
        tokio::sync::oneshot::Sender<Result<(super::preview::Page, super::preview::Capabilities)>>,
    ),
}
struct Worker {
    lending: Arc<AtomicBool>,
    task: JoinHandle<()>,
    next: mpsc::Sender<Request>,
    profile: Option<Profile>,
    pages: mpsc::Receiver<Result<Page>>,
}
impl Worker {
    fn available(&self, p: &Profile) -> bool {
        !self.lending.load(Ordering::Acquire)
            && !self.next.is_closed()
            && self.profile.as_ref() == Some(p)
    }
}
impl Drop for Worker {
    fn drop(&mut self) {
        self.task.abort();
    }
}
pub(super) struct Page {
    pub(super) path: String,
    pub(super) entries: Vec<Entry>,
    more: bool,
}
impl Browser {
    // Never resolve incomplete user input over the network. Only show paths
    // from this authenticated browser, its ancestors and its visible page.
    pub fn filter_page(&mut self, show_hidden: bool) {
        let term = self.filter.trim();
        self.matches.update(term, show_hidden, |rows| {
            let query = term.to_lowercase();
            let mut folders = 0;
            let mut bytes = Some(0u64);
            for (i, e) in self.entries.iter().enumerate() {
                if (!show_hidden && e.name.starts_with('.'))
                    || !crate::search::contains(&e.name, &query)
                {
                    continue;
                }
                rows.push(i);
                folders += usize::from(e.directory);
                if e.kind() == super::Node::Regular {
                    bytes = bytes.and_then(|sum| sum.checked_add(e.size?));
                }
            }
            self.summary = (folders, bytes);
        });
    }
    pub fn suggestions(&self, hidden: bool) -> Vec<String> {
        let input = &self.path_input;
        let mut options = Vec::with_capacity(6);
        if !self.history_only {
            if input == &self.path && !self.path.is_empty() {
                options.push(self.path.clone());
                if self.path != "/"
                    && let Some((parent, _)) = self.path.rsplit_once('/')
                {
                    options.push(if parent.is_empty() {
                        "/".to_string()
                    } else {
                        parent.to_string()
                    });
                }
            }
            if (input != &self.path || self.path == "/") && !self.path.is_empty() {
                let base = self.path.trim_end_matches('/');
                let prefix = if input.starts_with('/') {
                    input.strip_prefix(base).and_then(|v| v.strip_prefix('/'))
                } else {
                    Some(input.strip_prefix("./").unwrap_or(input))
                };
                if let Some(prefix) = prefix {
                    for e in &self.entries {
                        if e.directory
                            && (hidden || !e.name.starts_with('.'))
                            && e.name.starts_with(prefix)
                            && let Some(path) = super::destination(&self.path, &e.name)
                        {
                            options.push(path);
                            if options.len() == 6 {
                                return options;
                            }
                        }
                    }
                }
            }
        }
        for p in &self.recent {
            if (self.history_only || input == &self.path || p.starts_with(input))
                && !options.contains(p)
            {
                options.push(p.clone());
                if options.len() == 6 {
                    break;
                }
            }
        }
        options
    }
    pub fn busy(&self) -> bool {
        self.waiting.is_some() || self.link.is_some()
    }
    pub fn resolve(
        &mut self,
        rt: &tokio::runtime::Runtime,
        ctx: &egui::Context,
        profile: &Profile,
        entry: &Entry,
    ) {
        if self.busy() || entry.kind() != super::Node::Link || !self.entries.contains(entry) {
            return;
        }
        let Some(path) = super::destination(&self.path, &entry.name) else {
            self.error = Some(INVALID);
            return;
        };
        self.error = None;
        let (tx, rx) = tokio::sync::oneshot::channel();
        if let Some(worker) = self.worker.as_ref()
            && worker.available(profile)
        {
            if worker.next.try_send(Request::Link(path, tx)).is_ok() {
                self.link = Some(LinkRequest { rx, task: None });
            } else {
                self.error = Some(UNAVAILABLE);
            }
        } else {
            let ctx = ctx.clone();
            let profile = profile.clone();
            let task = rt.spawn(async move {
                let result = timeout(DEADLINE, async {
                    let (cmd, _lease) = prepare(profile, Default::default()).await?;
                    Channel::connect(cmd).await?.resolve_link(&path).await
                })
                .await
                .unwrap_or(Err(ERROR));
                let _ = tx.send(result);
                ctx.request_repaint();
            });
            self.link = Some(LinkRequest {
                rx,
                task: Some(task),
            });
        }
        ctx.request_repaint();
    }
    pub fn resolved(&mut self) -> Option<Target> {
        let result = match self.link.as_mut()?.rx.try_recv() {
            Ok(result) => result,
            Err(tokio::sync::oneshot::error::TryRecvError::Empty) => return None,
            Err(_) => Err(UNAVAILABLE),
        };
        self.link = None;
        match result {
            Ok(target) => Some(target),
            Err(reason) => {
                self.error = Some(reason);
                None
            }
        }
    }
    pub fn cancel(&mut self) {
        self.link = None;
        self.worker = None;
        self.path_choice = None;
        self.waiting = None;
        self.path_input.clone_from(&self.path);
    }
    pub fn more(&self) -> bool {
        self.more || !self.ahead.is_empty()
    }
    pub fn first_cached(&self) -> bool {
        self.previous.is_empty()
    }
    pub fn expired(&self) -> bool {
        self.more
            && self.ahead.is_empty()
            && !self.busy()
            && self.worker.as_ref().is_none_or(|w| w.next.is_closed())
    }
    pub(crate) fn sort_by(&mut self, column: Column) {
        self.order = if self.order.column != column {
            Order {
                column,
                descending: false,
            }
        } else if self.order.descending {
            Order::default()
        } else {
            Order {
                column,
                descending: true,
            }
        };
        self.matches = Default::default();
        self.order.apply(&mut self.entries);
        self.reset_scroll = true;
    }
    fn reset_selection(&mut self) {
        self.matches = Default::default();
        self.order.apply(&mut self.entries);
        self.reset_scroll = true;
        self.filter.clear();
        self.selected = None;
        self.error = None;
        self.path_input.clone_from(&self.path);
    }
    fn advance(&mut self, entries: Vec<Entry>) {
        if self.previous.len() == HISTORY {
            self.previous.pop_front();
        }
        self.previous
            .push_back(std::mem::replace(&mut self.entries, entries));
        self.index += 1;
        self.reset_selection();
    }
    // The successful save already verified the final path and metadata.
    // Update only known rows. A reload would discard the current page,
    // selection, scroll position and filter, and could start another SSH.
    pub(crate) fn apply_saved(&mut self, parent: &str, entry: &Entry) {
        if self.path != parent || self.read_error.is_some() {
            return;
        }
        for page in std::iter::once(&mut self.entries)
            .chain(&mut self.previous)
            .chain(&mut self.ahead)
        {
            if let Some(old) = page
                .iter_mut()
                .find(|row| row.name == entry.name && !row.directory)
            {
                self.matches = Default::default();
                old.clone_from(entry);
                if self.order.column == Column::Size {
                    self.order.apply(page);
                }
            }
        }
    }
    // Editors may borrow only this terminal's idle authenticated subsystem.
    // Keep the directory handle and continuation private to its owner.
    pub(crate) fn checkout(
        &self,
        p: &Profile,
        source: &super::preview::Source,
    ) -> Option<Checkout> {
        let w = self.worker.as_ref()?;
        if self.busy()
            || self.more
            || self.read_error.is_some()
            || source.parent != self.path
            || !w.available(p)
            || w.lending.swap(true, Ordering::AcqRel)
        {
            return None;
        }
        let (tx, rx) = oneshot::channel();
        if w.next.try_send(Request::Lend(tx)).is_err() {
            w.lending.store(false, Ordering::Release);
            return None;
        }
        Some(Checkout(rx))
    }
    pub(super) fn preview(
        &self,
        profile: &Profile,
        source: &super::preview::Source,
        index: u64,
    ) -> Option<
        tokio::sync::oneshot::Receiver<
            Result<(super::preview::Page, super::preview::Capabilities)>,
        >,
    > {
        let w = self.worker.as_ref()?;
        if self.busy() || !w.available(profile) || source.parent != self.path {
            return None;
        }
        let (tx, rx) = tokio::sync::oneshot::channel();
        w.next
            .try_send(Request::Preview(Box::new(source.clone()), index, tx))
            .ok()?;
        Some(rx)
    }
    pub fn has_unread_pages(&self) -> bool {
        self.more
    }
    pub fn cached_pages(&self) -> std::ops::RangeInclusive<usize> {
        self.index.saturating_sub(self.previous.len())..=self.index + self.ahead.len()
    }
    pub fn seek_cached(&mut self, page: usize) {
        if !self.busy() && self.cached_pages().contains(&page) {
            for _ in 0..page.abs_diff(self.index) {
                self.turn(page > self.index);
            }
        }
    }
    pub fn turn(&mut self, forward: bool) {
        if self.busy() {
            return;
        }
        if !forward {
            if let Some(old) = self.previous.pop_back() {
                self.ahead.push(std::mem::replace(&mut self.entries, old));
                self.index -= 1;
                self.reset_selection();
            }
        } else if let Some(next) = self.ahead.pop() {
            self.advance(next);
        } else if self.more {
            if self
                .worker
                .as_ref()
                .is_some_and(|w| w.next.try_send(Request::Next).is_ok())
            {
                self.waiting = Some(Read::Next);
                self.error = None;
            } else {
                self.error = Some(EXPIRED);
            }
        }
    }
    fn accept(&mut self, kind: Read, page: Page) -> Result<()> {
        match kind {
            Read::Open | Read::Follow | Read::Refresh => {
                self.read_error = None;
                self.previous.clear();
                self.ahead.clear();
                self.index = 0;
                self.path_choice = None;
                if self.opening_home {
                    self.home.clone_from(&page.path);
                }
                self.history_only = false;
                self.recent.retain(|p| p != &page.path);
                self.recent.push_front(page.path.clone());
                self.recent.truncate(12);
                self.path = page.path;
                self.entries = page.entries;
                self.reset_selection();
            }
            Read::Next => {
                if self.path != page.path || !self.ahead.is_empty() || !self.more {
                    return Err(INVALID);
                }
                self.advance(page.entries);
            }
        }
        self.more = page.more;
        Ok(())
    }
    pub fn poll(&mut self) -> Option<bool> {
        self.waiting.as_ref()?;
        let result = match self.worker.as_mut()?.pages.try_recv() {
            Ok(r) => r,
            Err(mpsc::error::TryRecvError::Empty) => return None,
            Err(_) => Err(ERROR),
        };
        let kind = self.waiting.take()?;
        if let Err(reason) = result.and_then(|p| self.accept(kind, p)) {
            self.read_failed(kind, reason);
            return Some(false);
        }
        Some(true)
    }
    fn read_failed(&mut self, kind: Read, reason: &'static str) {
        self.cancel();
        if matches!(kind, Read::Refresh) || self.path.is_empty() {
            // A vanished or inaccessible directory cannot remain a drop target.
            self.entries.clear();
            self.previous.clear();
            self.ahead.clear();
            self.index = 0;
            self.more = false;
            self.reset_selection();
            self.read_error = Some(reason);
        } else {
            // A shell hint is not necessarily in the SFTP namespace (e.g. chroot).
            // Do not tell the user that the directory still shown has vanished.
            self.error = Some(if matches!(kind, Read::Follow) && reason == MISSING {
                FOLLOW_MISSING
            } else {
                reason
            });
        }
    }
    pub fn follow_path(
        &mut self,
        runtime: &tokio::runtime::Runtime,
        ctx: egui::Context,
        p: Profile,
        path: String,
    ) {
        self.load(runtime, ctx, p, Default::default(), path);
        if matches!(self.waiting, Some(Read::Open)) {
            self.waiting = Some(Read::Follow);
        }
    }
    pub fn load(
        &mut self,
        runtime: &tokio::runtime::Runtime,
        ctx: egui::Context,
        p: Profile,
        secret: Zeroizing<String>,
        path: String,
    ) {
        self.opening_home = path.is_empty() || path == ".";
        let kind = if path == self.path {
            Read::Refresh
        } else {
            Read::Open
        };
        // At most one outstanding request. A cancelled/failed worker and its
        // reply queue are dropped together, so stale pages cannot win a race.
        if !self.busy()
            && secret.is_empty()
            && let Some(w) = &self.worker
            && w.available(&p)
            && w.next.try_send(Request::Open(path.clone())).is_ok()
        {
            self.waiting = Some(kind);
            self.error = None;
            self.path_choice = None;
            self.path_input.clone_from(&self.path);
            ctx.request_repaint();
            return;
        }
        self.cancel();
        self.error = None;
        let profile = Some(p.clone());
        let (send, pages) = mpsc::channel(1);
        let (next, mut requests) = mpsc::channel::<Request>(1);
        let lending = Arc::new(AtomicBool::new(false));
        let flag = lending.clone();
        let task = runtime.spawn(async move {
            let first = timeout(DEADLINE, async {
                let (command, lease) = prepare(p, secret).await?;
                let mut c = Channel::connect(command).await?;
                let mut dir = c.open_directory(&path, None).await?;
                drop(lease);
                let first = dir.page(&mut c).await?;
                Ok((c, dir, first))
            })
            .await
            .unwrap_or(Err(ERROR));
            let (mut c, mut dir, mut page) = match first {
                Ok(v) => v,
                Err(e) => {
                    let _ = send.try_send(Err(e));
                    ctx.request_repaint();
                    return;
                }
            };
            loop {
                let more = page.more;
                if send.try_send(Ok(page)).is_err() {
                    return;
                }
                ctx.request_repaint();
                // Display completed rows first. Drain CLOSE before reusing
                // this channel; a failed close invalidates only the worker.
                if !matches!(timeout(DEADLINE, dir.drain_close(&mut c)).await, Ok(Ok(()))) {
                    requests.close();
                    ctx.request_repaint();
                    return;
                }
                let request = loop {
                    let Ok(Some(request)) = timeout(IDLE, requests.recv()).await else {
                        requests.close();
                        ctx.request_repaint();
                        return;
                    };
                    if let Request::Lend(reply) = request {
                        let Some(ready) = lend(c, reply).await else {
                            return;
                        };
                        c = ready;
                        flag.store(false, Ordering::Release);
                        continue;
                    }
                    if let Request::Link(path, reply) = request {
                        if reply.is_closed() {
                            continue;
                        }
                        let result = timeout(DEADLINE, c.resolve_link(&path))
                            .await
                            .unwrap_or(Err(ERROR));
                        let broken = matches!(result, Err(ERROR | INVALID));
                        let _ = reply.send(result);
                        ctx.request_repaint();
                        if broken {
                            return;
                        }
                        continue;
                    }
                    let Request::Preview(source, index, reply) = request else {
                        break request;
                    };
                    if reply.is_closed() {
                        continue;
                    }
                    let result = timeout(DEADLINE, source.page(&mut c, index))
                        .await
                        .unwrap_or(Err(ERROR));
                    // An incomplete exchange may have left an unread reply or open handle.
                    let broken =
                        result.is_err() && !matches!(result, Err(super::preview::UNSUPPORTED));
                    let _ = reply.send(result.map(|text| (text, c.capabilities())));
                    ctx.request_repaint();
                    if broken {
                        return;
                    }
                };
                match timeout(DEADLINE, async {
                    if let Request::Open(path) = request {
                        // EOF already closed the handle. Otherwise release it
                        // in the same batch as the new directory requests.
                        let old = more.then_some(dir.handle.as_slice());
                        dir = c.open_directory(&path, old).await?;
                    } else if !more {
                        return Err(EXPIRED);
                    }
                    dir.page(&mut c).await
                })
                .await
                .unwrap_or(Err(ERROR))
                {
                    Ok(v) => page = v,
                    Err(e) => {
                        let _ = send.try_send(Err(e));
                        ctx.request_repaint();
                        return;
                    }
                }
            }
        });
        self.worker = Some(Worker {
            lending,
            task,
            next,
            pages,
            profile,
        });
        self.waiting = Some(kind);
    }
}

#[derive(Default)]
struct Packet {
    bytes: Vec<u8>,
    offset: usize,
    remaining: u32,
}
impl Packet {
    fn decode(bytes: Vec<u8>) -> Result<Option<Self>> {
        let mut frame = Frame(bytes.get(5..).ok_or(INVALID)?);
        let count = frame.number()?;
        if bytes[0] == 101 && count == 1 {
            return Ok(None);
        }
        if bytes[0] != 104 {
            return Err(ERROR);
        }
        if count == 0 || count > 16384 {
            return Err(INVALID);
        }
        Ok(Some(Self {
            bytes,
            offset: 9,
            remaining: count,
        }))
    }
    fn take(&mut self) -> Result<Option<Entry>> {
        while self.remaining > 0 {
            let mut frame = Frame(&self.bytes[self.offset..]);
            let e = frame.entry()?;
            self.offset = self.bytes.len() - frame.0.len();
            self.remaining -= 1;
            if self.remaining == 0 && !frame.0.is_empty() {
                return Err(INVALID);
            }
            if !matches!(e.name.as_str(), "." | "..") {
                return Ok(Some(e));
            }
        }
        Ok(None)
    }
}

struct Directory {
    path: String,
    link_hints: bool,
    handle: Vec<u8>,
    packets: VecDeque<Packet>,
    eof: bool,
    pending_close: bool,
    #[cfg(test)]
    rounds: usize,
    lookahead: Option<Entry>,
}

fn direct_open(path: &str) -> bool {
    path == "."
        || path == "/"
        || path
            .strip_prefix('/')
            .is_some_and(|tail| !tail.split('/').any(|part| matches!(part, "" | "." | "..")))
}

const FOLLOW_MISSING: &str = "SFTP 中找不到终端目录，已保留原目录。";
const MISSING: &str = "目录不存在，请返回上级目录";
const DENIED: &str = "没有权限读取此目录";

fn open_error(packet: &[u8]) -> &'static str {
    match super::send::status(packet) {
        Ok(2) => MISSING,
        Ok(3) => DENIED,
        _ => ERROR,
    }
}
pub(super) fn canonical_path(real: &[u8]) -> Result<&str> {
    let mut names = Frame(real.get(5..).ok_or(INVALID)?);
    if real[0] != 104 || names.number()? != 1 {
        return Err(open_error(real));
    }
    let path = names.path()?;
    if !path.starts_with('/') {
        return Err(INVALID);
    }
    Ok(path)
}

fn directory_handle(open: &[u8]) -> Result<&[u8]> {
    if open.first() != Some(&102) {
        return Err(open_error(open));
    }
    let mut frame = Frame(open.get(5..).ok_or(INVALID)?);
    let handle = frame.string()?;
    if handle.len() > 256 || !frame.0.is_empty() {
        return Err(INVALID);
    }
    Ok(handle)
}

fn closed(reply: &[u8]) -> Result<()> {
    if super::send::status(reply)? != 0 {
        return Err(ERROR);
    }
    Ok(())
}

impl Channel {
    async fn resolve_link(&mut self, path: &str) -> Result<Target> {
        if !direct_open(path) || !path.starts_with('/') || !super::valid_path(path) {
            return Err(INVALID);
        }
        // No shell commands. Resolve only on explicit activation. Recheck both
        // link type and canonical target instead of trusting the display hint.
        self.send_request(7, path.as_bytes(), &[]).await?;
        self.send_request(16, path.as_bytes(), &[]).await?;
        let pair = self.read_batch(2, 16384).await?;
        if pair[0][0] != 105 || Frame(&pair[0][5..]).attributes("")?.kind() != super::Node::Link {
            return Err(UNAVAILABLE);
        }
        let real = canonical_path(&pair[1]).map_err(|_| UNAVAILABLE)?;
        if !direct_open(real) || !super::valid_path(real) || real == path {
            return Err(UNAVAILABLE);
        }
        let (parent, name) = real.rsplit_once('/').ok_or(INVALID)?;
        let reply = self.packet(7, real.as_bytes(), &[], 16384).await?;
        if reply[0] != 105 {
            return Err(UNAVAILABLE);
        }
        let target = Frame(&reply[5..]).attributes(name)?;
        match target.kind() {
            super::Node::Directory => Ok(Target::Directory(real.to_owned())),
            super::Node::Regular => {
                super::preview::Source::new(if parent.is_empty() { "/" } else { parent }, &target)
                    .map(|s| Target::File(Box::new(s)))
            }
            _ => Err(super::preview::UNSUPPORTED),
        }
    }
    // Piggyback a bounded number of STAT hints on the existing CLOSE round
    // trip. A broken or inaccessible link never invalidates a directory.
    async fn finish_list(
        &mut self,
        handle: &[u8],
        path: &str,
        entries: &mut [Entry],
    ) -> Result<()> {
        self.send_request(4, handle, &[]).await?;
        let mut indices = Vec::new();
        for (i, e) in entries
            .iter()
            .enumerate()
            .filter(|(_, e)| e.kind() == super::Node::Link)
            .take(16)
        {
            if let Some(name) = super::destination(path, &e.name) {
                self.send_request(17, name.as_bytes(), &[]).await?;
                indices.push(i);
            }
        }
        let replies = self.read_batch(1 + indices.len(), 16384).await?;
        closed(&replies[0])?;
        for (index, packet) in indices.into_iter().zip(&replies[1..]) {
            if packet[0] == 105
                && let Ok(attr) = Frame(&packet[5..]).attributes("")
            {
                entries[index].link_dir = match attr.kind() {
                    super::Node::Directory => Some(true),
                    super::Node::Regular => Some(false),
                    _ => None,
                };
            }
        }
        Ok(())
    }
    async fn open_directory(&mut self, requested: &str, old: Option<&[u8]>) -> Result<Directory> {
        let requested = if requested.is_empty() { "." } else { requested };
        if !super::valid_path(requested) {
            return Err(INVALID);
        }
        // SFTP v3 permits outstanding requests. Only the authenticated
        // home (.) and simple absolute paths can be opened directly.
        if let Some(handle) = old {
            self.send_request(4, handle, &[]).await?;
        }
        self.send_request(16, requested.as_bytes(), &[]).await?;
        let direct = direct_open(requested);
        if direct {
            self.send_request(11, requested.as_bytes(), &[]).await?;
        }
        let count = usize::from(old.is_some()) + 1 + usize::from(direct);
        let replies = self.read_batch(count, 262144).await?;
        let mut replies = replies.iter();
        if old.is_some() {
            closed(replies.next().ok_or(INVALID)?)?;
        }
        let path = canonical_path(replies.next().ok_or(INVALID)?)?;
        let candidate = replies.next().map(|r| directory_handle(r)).transpose()?;
        let handle = match candidate {
            Some(handle) if requested == "." || requested == path => handle.to_vec(),
            other => {
                // An alias may have changed between REALPATH and OPENDIR.
                // Never read the alias handle under a different absolute path.
                if let Some(handle) = other {
                    closed(&self.exchange(4, handle).await?)?;
                }
                directory_handle(&self.exchange(11, path.as_bytes()).await?)?.to_vec()
            }
        };
        Ok(Directory::new(path, handle))
    }
    pub(super) async fn children(&mut self, path: &str, limit: usize) -> Result<Vec<Entry>> {
        let mut dir = self.open_directory(path, None).await?;
        // Non-interactive consumers never need STAT hints for symlinks.
        if dir.path != path {
            return Err(INVALID);
        }
        dir.link_hints = false;
        let mut rows = Vec::new();
        loop {
            let page = dir.page(self).await?;
            if page.path != path || rows.len() + page.entries.len() > limit {
                return Err("目录已变化或超过 4096 项。");
            }
            rows.extend(page.entries);
            if !page.more {
                break;
            }
        }
        dir.drain_close(self).await?;
        Ok(rows)
    }
    #[cfg(test)]
    pub(super) async fn list(&mut self, path: &str) -> Result<Page> {
        let mut dir = self.open_directory(path, None).await?;
        let page = dir.page(self).await?;
        dir.drain_close(self).await?;
        Ok(page)
    }
}

fn read_window(entries: usize, reads: usize) -> usize {
    // Include one lookahead entry. Never let a non-progressing peer that
    // only sends dot entries bypass the existing per-page read cap.
    let count = if entries == 0 || reads == 0 {
        2
    } else {
        ((LIMIT + 1 - entries) * reads)
            .div_ceil(entries)
            .clamp(1, WINDOW)
    };
    count.min((LIMIT + 3).saturating_sub(reads))
}

impl Directory {
    fn new(path: &str, handle: Vec<u8>) -> Self {
        Self {
            path: path.into(),
            link_hints: true,
            handle,
            packets: VecDeque::with_capacity(WINDOW),
            eof: false,
            pending_close: false,
            #[cfg(test)]
            rounds: 0,
            lookahead: None,
        }
    }

    async fn drain_close(&mut self, c: &mut Channel) -> Result<()> {
        if std::mem::take(&mut self.pending_close) {
            let reply = c.read_batch(1, 16384).await?;
            closed(&reply[0])?;
        }
        Ok(())
    }
    async fn page(&mut self, c: &mut Channel) -> Result<Page> {
        let mut entries = Vec::with_capacity(LIMIT);
        if let Some(first) = self.lookahead.take() {
            entries.push(first);
        }
        let mut budget = MAX_WIRE;
        let mut reads = 0;
        loop {
            if let Some(packet) = self.packets.front_mut() {
                let Some(entry) = packet.take()? else {
                    self.packets.pop_front();
                    continue;
                };
                if entries.len() == LIMIT {
                    self.lookahead = Some(entry);
                    break;
                }
                entries.push(entry);
                continue;
            }
            if self.eof {
                if self.link_hints && entries.iter().any(|e| e.kind() == super::Node::Link) {
                    c.finish_list(&self.handle, &self.path, &mut entries)
                        .await?;
                } else {
                    c.send_request(4, &self.handle, &[]).await?;
                    self.pending_close = true;
                }
                break;
            }
            // Ask for two packets first (small folders usually return names + EOF).
            // Estimate the next window from this page only. Drain every reply
            // before a directory switch, a preview or a CLOSE can reuse the channel.
            let count = read_window(entries.len(), reads);
            if count == 0 {
                return Err(INVALID);
            }
            reads += count;
            for _ in 0..count {
                c.send_request(12, &self.handle, &[]).await?;
            }
            #[cfg(test)]
            {
                self.rounds += 1;
            }
            for reply in c.read_batch(count, 262144).await? {
                budget = budget.checked_sub(reply.len()).ok_or(INVALID)?;
                match Packet::decode(reply)? {
                    Some(_) if self.eof => return Err(INVALID),
                    Some(packet) => self.packets.push_back(packet),
                    None => self.eof = true,
                }
            }
        }
        Ok(Page {
            path: self.path.clone(),
            entries,
            more: self.lookahead.is_some(),
        })
    }
}

#[cfg(test)]
async fn timed_page(
    c: &mut Channel,
    path: &str,
    old: Option<&[u8]>,
    serial: bool,
) -> Result<(Directory, Page)> {
    let start = std::time::Instant::now();
    let mut dir = if serial {
        // Baseline on the same fixture and authenticated channel. Only
        // directory setup differs, both use the same bounded page reader.
        if let Some(handle) = old {
            closed(&c.exchange(4, handle).await?)?;
        }
        let real = c.exchange(16, path.as_bytes()).await?;
        let canonical = canonical_path(&real)?;
        let open = c.exchange(11, canonical.as_bytes()).await?;
        Directory::new(canonical, directory_handle(&open)?.to_vec())
    } else {
        c.open_directory(path, old).await?
    };
    let page = dir.page(c).await?;
    if serial {
        dir.drain_close(c).await?;
    }
    let ms = start.elapsed().as_millis();
    dir.drain_close(c).await?;
    let method = if serial { "serial" } else { "batched" };
    let case = match path {
        "." => "home",
        "/many" => "large",
        _ if old.is_some() => "switch",
        _ => "refresh",
    };
    eprintln!("SFTP {case} {method} {ms} ms");
    Ok((dir, page))
}

#[cfg(test)]
pub(super) fn editor_fixture(c: Channel, p: &Profile) -> (Browser, oneshot::Receiver<Channel>) {
    let (next, mut requests) = mpsc::channel(1);
    let (_, pages) = mpsc::channel(1);
    let (done, rx) = oneshot::channel();
    let task = tokio::spawn(async move {
        if let Some(Request::Lend(reply)) = requests.recv().await
            && let Some(c) = lend(c, reply).await
        {
            let _ = done.send(c);
        }
    });
    (
        Browser {
            path: "/edits".into(),
            worker: Some(Worker {
                task,
                next,
                pages,
                profile: Some(p.clone()),
                lending: Default::default(),
            }),
            ..Default::default()
        },
        rx,
    )
}

#[cfg(test)]
pub(crate) async fn loopback(command: std::process::Command, path: &str) -> Result<()> {
    let mut c = Channel::connect(command).await?;
    if path == "/denied" {
        assert!(c.open_directory(path, None).await.is_err());
        return Ok(());
    }
    if path == "." {
        let mut browser = Browser::default();
        browser.accept(Read::Open, c.list("/srv/removed").await?)?;
        let Err(reason) = c.list(&browser.path).await else {
            return Err(INVALID);
        };
        assert_eq!(reason, MISSING);
        browser.read_failed(Read::Refresh, reason);
        let parent = super::destination(&browser.path, "..").ok_or(INVALID)?;
        browser.accept(Read::Open, c.list(&parent).await?)?;
        assert_eq!(browser.path, "/srv");
        assert!(browser.read_error.is_none() && !browser.entries.is_empty());
        let special = c.list("/links").await?;
        assert_eq!(special.entries.len(), 7);
        assert_eq!(special.entries[0].link_dir, Some(true));
        assert_eq!(special.entries[1].link_dir, Some(false));
        assert_eq!(special.entries[2].link_dir, None);
        assert!(matches!(c.resolve_link("/links/cwd").await?,Target::Directory(d) if d=="/edits"));
        assert!(
            matches!(c.resolve_link("/links/doc").await?,Target::File(s) if s.path=="/srv/README.md")
        );
        assert!(matches!(
            c.resolve_link("/links/missing").await,
            Err(UNAVAILABLE)
        ));
        for e in &special.entries {
            assert!(!super::text::eligible(e));
            assert!(super::preview::Source::new("/links", e).is_err());
        }
    }
    let mut baseline = None;
    for serial in [true, false] {
        let (dir, page) = timed_page(&mut c, path, None, serial).await?;
        assert_eq!(dir.rounds, if path == "." { 1 } else { 4 });
        assert_eq!(page.more, path == "/many");
        let old = page.more.then_some(dir.handle.as_slice());
        let mut browser = Browser::default();
        browser.accept(Read::Open, page)?;
        let (_, mut next) = timed_page(&mut c, "/srv", old, serial).await?;
        if path == "." {
            assert_eq!(browser.path, "/srv");
            browser.order.apply(&mut next.entries);
            assert!(browser.entries == next.entries);
        } else {
            assert_eq!(browser.path, "/many");
            assert_eq!(browser.entries.len(), LIMIT);
        }
        browser.accept(Read::Open, next)?;
        assert_eq!(browser.path, "/srv");
        assert!(!browser.more() && browser.entries.len() == 5 && browser.entries[0].directory);
        assert!(browser.first_cached() && browser.index == 0);
        if path == "." && serial {
            crate::ui::ops_lab::file_menu(&browser.entries)?;
        }
        assert!(
            browser
                .entries
                .iter()
                .any(|e| e.name == "部署说明.txt" && e.size == Some(185))
        );
        if let Some(entries) = baseline {
            assert!(browser.entries == entries);
        }
        baseline = Some(browser.entries);
    }
    if path == "/many" {
        let mut dir = c.open_directory(path, None).await?;
        let mut browser = Browser::default();
        browser.accept(Read::Open, dir.page(&mut c).await?)?;
        // The loopback server sends 16 entries per NAME packet. Reading
        // the first page with lookahead used to require 13 serial rounds.
        assert_eq!(dir.rounds, 4);
        let mut names = std::collections::BTreeSet::new();
        loop {
            assert_eq!(
                browser.entries.len(),
                if browser.index < 5 { 200 } else { 1 }
            );
            for e in &browser.entries {
                assert!(names.insert(e.name.clone()));
            }
            if !browser.more() {
                break;
            }
            browser.accept(Read::Next, dir.page(&mut c).await?)?;
            dir.drain_close(&mut c).await?;
        }
        assert_eq!(names.len(), 1001);
        assert_eq!(browser.index, 5);
        assert!(names.contains("文件-0200.txt") && names.contains("文件-1000.txt"));
        for _ in 0..4 {
            browser.turn(false);
        }
        assert!(browser.first_cached() && browser.index == 2);
        for _ in 0..3 {
            browser.turn(true);
        }
        assert!(!browser.more() && browser.entries[0].name == "文件-1000.txt");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn adaptive_read_window_preserves_per_page_caps() {
        assert_eq!(read_window(0, 0), 2);
        assert_eq!(read_window(32, 2), WINDOW);
        assert_eq!(read_window(200, 2), 1);
        assert_eq!(read_window(0, LIMIT + 2), 1);
        assert_eq!(read_window(0, LIMIT + 3), 0);
    }
    fn group(n: usize) -> Page {
        Page {
            path: "/srv".into(),
            entries: vec![Entry {
                name: format!("page-{n}"),
                directory: false,
                size: None,
                mode: None,
                link_dir: None,
                owner: None,
                modified: None,
            }],
            more: true,
        }
    }
    #[test]
    fn cached_seeks_never_walk_the_server_or_read_evicted_pages() -> Result<()> {
        let mut b = Browser::default();
        b.accept(Read::Open, group(0))?;
        for n in 1..=5 {
            b.accept(Read::Next, group(n))?;
        }
        assert_eq!(b.cached_pages(), 2..=5);
        for (dest, want) in [(2, 2), (0, 2), (6, 2), (5, 5), (3, 3)] {
            b.seek_cached(dest);
            assert_eq!(b.index, want);
            assert_eq!(b.entries[0].name, format!("page-{want}"));
            assert!(!b.busy());
        }
        Ok(())
    }
    #[test]
    fn saved_metadata_preserves_navigation_and_reorders_by_size() -> Result<()> {
        let mut b = Browser::default();
        let mut first = group(0);
        first.entries.extend(group(1).entries);
        first.entries[0].size = Some(2);
        first.entries[1].size = Some(3);
        b.accept(Read::Open, first)?;
        b.sort_by(Column::Size);
        b.filter = "page".into();
        b.selected = Some("page-0".into());
        b.reset_scroll = false;
        let mut saved = b.entries[0].clone();
        saved.size = Some(4);
        b.apply_saved("/other", &saved);
        assert_eq!(b.entries[0].size, Some(2));
        b.apply_saved("/srv", &saved);
        assert!(b.entries[1] == saved);
        assert!(!b.reset_scroll && b.filter == "page" && b.selected.as_deref() == Some("page-0"));
        b.accept(Read::Next, group(2))?;
        saved.size = Some(1);
        b.apply_saved("/srv", &saved);
        b.turn(false);
        assert!(b.entries[0] == saved);
        Ok(())
    }
    #[test]
    fn failed_refresh_invalidates_rows_but_keeps_the_path_for_recovery() -> Result<()> {
        let mut b = Browser::default();
        b.accept(Read::Open, group(0))?;
        let path = b.path.clone();
        let mut packet = [101, 0, 0, 0, 1, 0, 0, 0, 2];
        assert_eq!(canonical_path(&packet), Err(MISSING));
        packet[8] = 3;
        assert_eq!(directory_handle(&packet), Err(DENIED));
        b.read_failed(Read::Follow, MISSING);
        assert_eq!(b.error, Some(FOLLOW_MISSING));
        assert_eq!(b.path, path);
        assert!(!b.entries.is_empty());
        assert_eq!(b.read_error, None);
        b.read_failed(Read::Open, MISSING);
        assert_eq!(b.error, Some(MISSING));
        b.read_failed(Read::Open, DENIED);
        assert_eq!(b.error, Some(DENIED));
        assert!(!b.entries.is_empty());
        b.read_failed(Read::Refresh, MISSING);
        assert_eq!(b.path, path);
        assert_eq!(b.read_error, Some(MISSING));
        assert_eq!(
            super::super::destination(&b.path, "..").as_deref(),
            Some("/")
        );
        assert!(!b.busy());
        assert!(b.entries.is_empty() && !b.more());
        b.accept(Read::Open, group(0))?;
        assert!(b.read_error.is_none() && !b.entries.is_empty());
        Ok(())
    }
    #[test]
    fn directory_filter_tracks_hidden_sort_saved_size_and_failure() -> Result<()> {
        let mut b = Browser::default();
        let mut page = group(0);
        let file = |name: &str, size| Entry {
            name: name.into(),
            directory: false,
            size: Some(size),
            mode: Some(0o100600),
            link_dir: None,
            owner: None,
            modified: None,
        };
        page.entries = vec![file(".env", 5), file("a.log", 10), file("b.log", 2)];
        b.accept(Read::Open, page)?;
        b.filter_page(false);
        assert_eq!(b.summary, (0, Some(12)));
        b.filter_page(true);
        assert_eq!(b.summary, (0, Some(17)));
        b.filter = "A.LOG".into();
        b.filter_page(true);
        assert_eq!(b.summary, (0, Some(10)));
        b.sort_by(Column::Size);
        b.filter_page(true);
        assert_eq!(b.entries[b.matches.indices()[0]].name, "a.log");
        let parent = b.path.clone();
        b.apply_saved(&parent, &file("a.log", 1));
        b.filter_page(true);
        assert_eq!(b.summary, (0, Some(1)));
        assert_eq!(b.entries[b.matches.indices()[0]].name, "a.log");
        b.read_failed(Read::Refresh, INVALID);
        b.filter_page(true);
        assert!(b.matches.indices().is_empty());
        Ok(())
    }
    #[test]
    fn local_order_is_stable_across_navigation() -> Result<()> {
        let mut b = Browser::default();
        let make = |name: &str, directory, size| Entry {
            name: name.into(),
            directory,
            size,
            mode: None,
            link_dir: None,
            owner: None,
            modified: None,
        };
        let mut first = group(0);
        first.entries = vec![
            make("a", false, None),
            make("b", false, Some(20)),
            make("c", false, Some(3)),
            make("d", true, None),
        ];
        b.accept(Read::Open, first)?;
        let names = |b: &Browser| b.entries.iter().map(|e| e.name.clone()).collect::<String>();
        assert_eq!(names(&b), "dabc");
        b.selected = Some("c".into());
        b.filter = "keep".into();
        b.sort_by(Column::Size);
        assert_eq!(names(&b), "dcba");
        assert_eq!(b.selected.as_deref(), Some("c"));
        assert_eq!(b.filter, "keep");
        b.accept(Read::Next, group(1))?;
        b.sort_by(Column::Size);
        b.turn(false);
        assert_eq!(names(&b), "dbca");
        b.sort_by(Column::Size);
        assert!(b.order.column == Column::Name && !b.order.descending);
        assert_eq!(names(&b), "dabc");
        b.sort_by(Column::Size);
        b.sort_by(Column::Name);
        assert_eq!(names(&b), "dabc");
        b.sort_by(Column::Name);
        assert_eq!(names(&b), "dcba");
        Ok(())
    }
    #[test]
    fn bounded_history_does_not_replay_or_cross_paths() -> Result<()> {
        let mut b = Browser::default();
        b.accept(Read::Open, group(0))?;
        for i in 1..=40 {
            b.selected = Some("old".into());
            b.filter = "test".into();
            b.accept(Read::Next, group(i))?;
            assert!(b.previous.len() <= 3 && b.ahead.is_empty());
            assert!(b.filter.is_empty() && b.selected.is_none());
        }
        for _ in 0..10 {
            b.turn(false);
        }
        assert!(b.index == 37 && b.first_cached() && b.more() && !b.expired());
        assert!(b.accept(Read::Next, group(40)).is_err());
        for _ in 0..3 {
            b.turn(true);
        }
        assert!(b.index == 40 && b.expired());
        let mut other = group(41);
        other.path = "/tmp".into();
        assert!(b.accept(Read::Next, other).is_err());
        assert_eq!(b.entries[0].name, "page-40");
        b.accept(Read::Open, group(0))?;
        assert_eq!(b.index, 0);
        assert!(b.ahead.is_empty() && b.previous.is_empty());
        Ok(())
    }
    fn packet(names: &[&str]) -> Vec<u8> {
        let mut b = vec![104, 0, 0, 0, 1];
        b.extend((names.len() as u32).to_be_bytes());
        for name in names {
            b.extend((name.len() as u32).to_be_bytes());
            b.extend(name.as_bytes());
            b.extend([0; 8]);
        }
        b
    }
    #[test]
    fn directory_batch_requires_a_valid_absolute_result() -> Result<()> {
        for path in [".", "/", "/srv", "/srv/资料"] {
            assert!(direct_open(path));
        }
        for path in ["app", "/srv/../app", "/srv/./app", "/srv//app", "/srv/"] {
            assert!(!direct_open(path));
        }
        assert_eq!(canonical_path(&packet(&["/srv"]))?, "/srv");
        for reply in [
            packet(&[]),
            packet(&["relative"]),
            packet(&["/one", "/two"]),
            packet(&["/a\nb"]),
            vec![101, 0, 0, 0, 2, 0, 0, 0, 3],
        ] {
            assert!(canonical_path(&reply).is_err());
        }
        Ok(())
    }
    #[test]
    fn directory_batch_rejects_failed_close_and_invalid_handle() -> Result<()> {
        let mut close = vec![101, 0, 0, 0, 1, 0, 0, 0, 0];
        closed(&close)?;
        close[8] = 4;
        assert!(closed(&close).is_err());
        assert!(directory_handle(&close).is_err());
        let mut reply = vec![102, 0, 0, 0, 2];
        reply.extend(super::super::send::string(&[7; 256]));
        assert_eq!(directory_handle(&reply)?, &[7; 256]);
        assert!(closed(&reply).is_err());
        reply.push(0);
        assert!(directory_handle(&reply).is_err());
        reply[8] = 1;
        assert!(directory_handle(&reply).is_err());
        Ok(())
    }
    #[test]
    fn pending_packet_keeps_only_unread_names_across_boundaries() -> Result<()> {
        let mut names = vec!["."; 2];
        names.extend(["report"; LIMIT]);
        names.extend(["..", "tail", "last"]);
        let mut p = Packet::decode(packet(&names))?.ok_or(INVALID)?;
        for _ in 0..LIMIT {
            assert_eq!(p.take()?.ok_or(INVALID)?.name, "report");
        }
        assert_eq!(p.take()?.ok_or(INVALID)?.name, "tail");
        assert_eq!(p.take()?.ok_or(INVALID)?.name, "last");
        assert!(p.take()?.is_none());
        Ok(())
    }
    #[test]
    fn suggestions_are_local_case_sensitive_and_bounded() -> Result<()> {
        let mut b = Browser::default();
        b.accept(Read::Open, group(0))?;
        assert_eq!(b.path_input, b.path);
        b.path = "/srv".into();
        let mut dir = b.entries[0].clone();
        dir.directory = true;
        b.entries = [
            ".secret", "Api", "app", "assets", "conf", "test", "other", "last",
        ]
        .into_iter()
        .map(|s| Entry {
            name: s.into(),
            ..dir.clone()
        })
        .collect();
        b.path_input = "/srv/".into();
        assert_eq!(
            b.suggestions(false),
            [
                "/srv/Api",
                "/srv/app",
                "/srv/assets",
                "/srv/conf",
                "/srv/test",
                "/srv/other"
            ]
        );
        b.path_input = "a".into();
        assert_eq!(b.suggestions(false), ["/srv/app", "/srv/assets"]);
        b.path_input = "/srv2/a".into();
        assert!(b.suggestions(true).is_empty());
        b.path_input = "./.".into();
        assert_eq!(b.suggestions(true), ["/srv/.secret"]);
        b.accept(
            Read::Open,
            Page {
                path: "/srv/assets".into(),
                ..group(0)
            },
        )?;
        assert_eq!(b.path_input, "/srv/assets");
        b.accept(
            Read::Open,
            Page {
                path: "/srv/assets".into(),
                ..group(0)
            },
        )?;
        assert_eq!(b.path_input, b.path);
        Ok(())
    }
    #[test]
    fn history_tracks_only_successful_opens_per_browser() -> Result<()> {
        let mut b = Browser::default();
        for i in 0..20 {
            b.accept(
                Read::Open,
                Page {
                    path: format!("/var/{i}"),
                    ..group(i)
                },
            )?;
        }
        assert_eq!(b.recent.len(), 12);
        assert_eq!(&b.suggestions(true)[..2], ["/var/19", "/var"]);
        b.history_only = true;
        assert_eq!(&b.suggestions(true)[..2], ["/var/19", "/var/18"]);
        b.accept(
            Read::Open,
            Page {
                path: "/var/18".into(),
                ..group(0)
            },
        )?;
        b.path_input = "/var/1".into();
        assert_eq!(b.suggestions(true)[0], "/var/18");
        assert_eq!(b.recent.iter().filter(|p| *p == "/var/18").count(), 1);
        assert!(Browser::default().suggestions(true).is_empty());
        Ok(())
    }
    #[test]
    fn truncated_packet_and_invalid_name_fail_closed() -> Result<()> {
        assert!(Packet::decode(packet(&[])).is_err());
        assert!(Packet::decode(vec![104; 8]).is_err());
        assert!(Packet::decode(vec![101, 0, 0, 0, 1, 0, 0, 0, 1])?.is_none());
        assert!(Packet::decode(vec![101, 0, 0, 0, 1, 0, 0, 0, 3]).is_err());
        let mut bad = packet(&["x"]);
        bad.pop();
        let mut extra = packet(&["y"]);
        extra.push(1);
        for bytes in [bad, extra, packet(&["../x"]), packet(&["\u{202e}log"])] {
            assert!(Packet::decode(bytes)?.ok_or(INVALID)?.take().is_err());
        }
        Ok(())
    }
    #[tokio::test]
    async fn cancelled_read_cannot_replace_the_previous_page() -> Result<()> {
        let mut b = Browser::default();
        b.accept(Read::Open, group(0))?;
        let (next, mut requests) = mpsc::channel::<Request>(1);
        let (send, pages) = mpsc::channel(1);
        b.worker = Some(Worker {
            lending: Default::default(),
            profile: None,
            next,
            pages,
            task: tokio::spawn(async { std::future::pending::<()>().await }),
        });
        b.turn(true);
        b.turn(true);
        assert!(b.busy() && requests.try_recv().is_ok() && requests.try_recv().is_err());
        b.cancel();
        assert!(send.try_send(Ok(group(1))).is_err());
        assert!(b.poll().is_none() && b.expired() && !b.busy());
        assert_eq!(b.entries[0].name, "page-0");
        Ok(())
    }
}
