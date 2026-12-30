//! Session lifetime, not a popup lifetime. The first two batches may prepare
//! concurrently. The global semaphore still limits actual SFTP connections.
use super::{Draft, History, Record, Result, Tick, Transfer, egui, picker};
use crate::files::preview::{Preview, in_use};
use std::{collections::VecDeque, path::PathBuf};

const CAPACITY: usize = 32;
const FULL: &str = "传输队列已满，请等部分任务完成后重试。";

pub(crate) struct Batch {
    pub id: u64,
    pub state: Transfer,
    pub names: Vec<String>,
    pub visible: Vec<super::Task>,
    pub roots: Vec<String>,
}

impl Batch {
    // Never let two batches check/replace the same target concurrently.
    pub fn overlaps(&self, earlier: &Self) -> bool {
        self.roots.iter().any(|p| earlier.includes(p))
            || earlier.roots.iter().any(|p| self.includes(p))
    }
    fn includes(&self, path: &str) -> bool {
        self.roots.iter().any(|root| in_use(root, path))
    }
    // Scans run asynchronously. A window may have opened while waiting.
    pub fn check_editors(&mut self, windows: &[Preview]) {
        if matches!(self.state, Transfer::Review(..))
            && windows
                .iter()
                .any(|v| (v.edit || v.protected()) && self.includes(&v.source.path))
        {
            self.stop_preflight("请先关闭对应的文件窗口。");
        }
    }
    // Both dialog and drop batches expose filenames during local preflight.
    pub fn poll(&mut self, rt: &tokio::runtime::Runtime, ctx: &egui::Context) -> bool {
        let chooser = matches!(
            self.state,
            Transfer::Choosing(..) | Transfer::Destination(..)
        );
        self.state.poll(rt, ctx);
        if let Transfer::Scanning(_, _, _, names) = &mut self.state
            && !names.is_empty()
            && self.names.is_empty()
        {
            self.names = std::mem::take(names);
        }
        if let Transfer::Review(path, plan, _) = &self.state
            && self.roots.is_empty()
        {
            self.names = plan
                .items
                .iter()
                .filter(|i| !i.relative.contains('/'))
                .map(|i| i.relative.clone())
                .collect();
            self.roots = self
                .names
                .iter()
                .map(|n| format!("{}/{}", path.trim_end_matches('/'), n))
                .collect();
        }
        chooser && matches!(self.state, Transfer::Scanning(..) | Transfer::Receive(..))
    }
    pub fn cancel_preflight(&mut self) {
        self.stop_preflight("已取消");
    }
    fn stop_preflight(&mut self, reason: &'static str) {
        if let Transfer::Gathering { path, .. }
        | Transfer::Scanning(path, ..)
        | Transfer::Review(path, ..) = &self.state
        {
            self.state = Transfer::Finished {
                path: path.clone(),
                result: Err(reason),
                attempted: false,
                report: None,
                download: false,
            };
        }
    }
}

#[derive(Default)]
pub(crate) struct Queue {
    pub live: VecDeque<Batch>,
    pub last: Transfer,
    pub history: History,
    next: u64,
    pub refresh: Option<String>,
    pub popup: Option<egui::Id>,
    pub refreshing: bool,
}

impl Queue {
    pub fn available(&self) -> bool {
        self.live.is_empty()
    }
    pub fn waiting(&self) -> bool {
        self.live.iter().any(|b| b.state.waiting())
    }
    pub fn gathering(&self) -> bool {
        self.live.iter().any(
            |b| matches!(b.state,Transfer::Gathering{until,..} if until>std::time::Instant::now()),
        )
    }
    pub fn front(&self) -> &Transfer {
        self.live.front().map_or(&self.last, |b| &b.state)
    }
    pub fn can_edit(&self, path: &str) -> bool {
        !self.live.iter().any(|batch| batch.includes(path))
    }
    pub fn can_upload(&self) -> bool {
        self.live.len() < CAPACITY
            && !self
                .live
                .iter()
                .any(|b| b.state.downloading() || matches!(b.state, Transfer::Choosing(..)))
    }
    fn push(&mut self, state: Transfer) {
        self.next = self.next.wrapping_add(1);
        let roots = match &state {
            Transfer::Destination(d, _) | Transfer::Receive(d) => vec![d.source.path.clone()],
            _ => Vec::new(),
        };
        self.live.push_back(Batch {
            id: self.next,
            state,
            names: Vec::new(),
            visible: Vec::new(),
            roots,
        });
        self.history.filter = 0;
    }
    pub fn choose(
        &mut self,
        ctx: &egui::Context,
        target: String,
        kind: picker::Pick,
    ) -> Result<()> {
        if !self.can_upload() {
            return Err(FULL);
        }
        let mut state = Transfer::Idle;
        state.choose(ctx, target, kind)?;
        self.push(state);
        Ok(())
    }
    pub fn destination(&mut self, ctx: &egui::Context, d: Draft) -> Result<()> {
        if !self.available() {
            return Err(super::MOVED);
        }
        let mut state = Transfer::Idle;
        state.destination(ctx, d)?;
        self.push(state);
        Ok(())
    }
    pub fn accepts_drop(&self, path: &str, shell: bool) -> bool {
        self.can_upload() || self.live.back().is_some_and(|b| {
            matches!(b.state, Transfer::Gathering { until,.. } if until>std::time::Instant::now())
                && b.state.accepts_drop(path, shell)
        })
    }
    pub fn gather(
        &mut self,
        ctx: &egui::Context,
        target: String,
        shell: bool,
        items: Vec<PathBuf>,
    ) -> Result<()> {
        if !target.starts_with('/') || items.is_empty() {
            return Err(super::MOVED);
        }
        if !self.live.back().is_some_and(|b| {
            matches!(b.state, Transfer::Gathering { until,.. } if until>std::time::Instant::now())
                && b.state.accepts_drop(&target, shell)
        }) {
            if self.live.len() >= CAPACITY {
                return Err(FULL);
            }
            if !self.can_upload() {
                return Err("请先处理当前传输任务。");
            }
            self.push(Transfer::Idle);
        }
        let b = self.live.back_mut().ok_or(super::MOVED)?;
        if !b.state.gather(ctx, target, shell, items) {
            return Err(super::MOVED);
        }
        if let Transfer::Gathering { paths, .. } = &b.state {
            b.names = paths
                .iter()
                .filter_map(|p| p.file_name())
                .map(|n| n.to_string_lossy().into_owned())
                .collect();
        }
        self.history.reveal_drop = true;
        self.history.filter = 0;
        Ok(())
    }

    pub fn archive(&mut self) -> bool {
        let mut deferred = false;
        let mut i = 0;
        while i < self.live.len() {
            let b = &mut self.live[i];
            if !b.state.available() {
                // Files within a multi-root batch can finish independently.
                if let Transfer::Sending {
                    tasks, path, gate, ..
                } = &b.state
                    && let Ok(mut rows) = tasks.try_lock()
                {
                    for task in rows.iter_mut().filter(|t| !t.archived) {
                        if let Some(result) = task.result {
                            self.history.rows.push_front(Record {
                                name: task.name.clone(),
                                directory: task.directory,
                                path: path.clone(),
                                tick: task.tick,
                                download: gate.is_some(),
                                result,
                            });
                            task.archived = true;
                        }
                    }
                }
                i += 1;
                continue;
            }
            if let Some(mut batch) = self.live.remove(i)
                && let Transfer::Finished {
                    path,
                    attempted,
                    result,
                    download,
                    report,
                    ..
                } = &batch.state
            {
                if !attempted && report.is_none() {
                    if batch.names.is_empty() {
                        batch.names.push(path.clone());
                    }
                    for name in batch.names.drain(..).rev() {
                        self.history.rows.push_front(Record {
                            name,
                            directory: false,
                            path: path.clone(),
                            tick: Tick::default(),
                            download: *download,
                            result: *result,
                        });
                    }
                }
                if !self.history.collect(&mut batch.state) {
                    self.live.insert(i, batch);
                    deferred = true;
                    i += 1;
                    continue;
                }
                self.last = batch.state;
            }
        }
        self.history.rows.truncate(128);
        deferred
    }
}
impl Drop for Queue {
    fn drop(&mut self) {
        for b in &mut self.live {
            b.state.cancel_transfer();
        }
    }
}

#[cfg(test)]
impl Queue {
    pub(crate) fn example(rt: &tokio::runtime::Runtime, download: bool) -> Self {
        use super::{Arc, AtomicBool, Inbox, Task, Worker, mpsc, oneshot, receive, watch};
        let mut q = Self::default();
        let tick = Tick {
            bytes: 619 * 1048576,
            started: Some(std::time::Instant::now() - std::time::Duration::from_secs(29)),
            ..Default::default()
        };
        let total = 7_900 * 1048576;
        let mut row = Task::new("map-20261230.tif", false, total);
        row.tick = tick;
        q.push(Transfer::Sending {
            path: if download {
                "D:/maps/map-20261230.tif"
            } else {
                "/data/maps"
            }
            .into(),
            total,
            count: 1,
            gate: download.then(|| Arc::new(AtomicBool::new(false))),
            control: download.then(|| Arc::new(receive::resume::Control::default())),
            job: Worker {
                task: rt.spawn(std::future::pending()),
                rx: oneshot::channel().1,
            },
            tasks: Arc::new(std::sync::Mutex::new(vec![row])),
            progress: watch::channel(tick).1,
            inbox: Box::new(Inbox {
                rx: mpsc::channel(1).1,
                pending: None,
            }),
        });
        q
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn queue_separates_gestures_destinations_and_cancellation() -> Result<()> {
        let mut q = Queue::default();
        let ctx = egui::Context::default();
        let target = "/work";
        q.gather(&ctx, target.into(), false, vec!["one".into()])?;
        q.gather(&ctx, target.into(), false, vec!["two".into()])?;
        assert_eq!(q.live.len(), 1);
        assert_eq!(q.live[0].names, ["one", "two"]);
        if let Transfer::Gathering { until, .. } = &mut q.live[0].state {
            *until = std::time::Instant::now();
        }
        q.gather(&ctx, target.into(), false, vec!["three".into()])?;
        q.gather(&ctx, "/backup".into(), true, vec!["other".into()])?;
        assert_eq!(q.live.len(), 3);
        q.live[1].cancel_preflight();
        q.archive();
        assert_eq!(q.live.len(), 2);
        assert_eq!(q.live[0].names, ["one", "two"]);
        assert_eq!(q.live[1].names, ["other"]);
        assert_eq!(q.history.rows[0].name, "three");
        assert_eq!(q.history.rows[0].result, Err("已取消"));
        for i in 2..CAPACITY {
            q.gather(
                &ctx,
                format!("/dest-{i}"),
                false,
                vec![format!("item-{i}").into()],
            )?;
        }
        assert_eq!(
            q.gather(&ctx, "/overflow".into(), false, vec!["more".into()]),
            Err(FULL)
        );
        assert_eq!(q.live.len(), CAPACITY);
        Ok(())
    }

    #[test]
    fn picker_names_and_cancelled_report_survive_concurrent_updates() -> Result<()> {
        let rt = tokio::runtime::Runtime::new().map_err(|_| FULL)?;
        let ctx = egui::Context::default();
        let mut q = Queue::default();
        q.history.filter = 2;
        let (tx, rx) = tokio::sync::oneshot::channel();
        q.push(Transfer::Choosing("/app".into(), rx));
        tx.send(Some(vec!["demo/一.txt".into(), "demo/two.txt".into()]))
            .map_err(|_| FULL)?;
        assert!(q.live[0].poll(&rt, &ctx));
        assert_eq!(q.live[0].names, ["一.txt", "two.txt"]);
        assert_eq!(q.history.filter, 0);
        q.live[0].cancel_preflight();
        assert!(!q.archive());
        assert_eq!(q.history.rows.len(), 2);
        let mut q = Queue::example(&rt, false);
        let Transfer::Sending { tasks, .. } = &q.live[0].state else {
            return Err(FULL);
        };
        let tasks = tasks.clone();
        let guard = tasks.lock().map_err(|_| FULL)?;
        assert!(q.live[0].state.cancel_transfer());
        assert!(q.archive());
        assert!(!q.available() && q.history.rows.is_empty());
        drop(guard);
        assert!(!q.archive());
        assert!(!q.archive());
        assert!(q.available() && q.history.rows.len() == 1);
        Ok(())
    }

    #[test]
    fn transfer_protection_is_scoped_and_checks_editors_after_scanning() -> Result<()> {
        use crate::files::{Entry, preview::Source};
        let mut q = Queue::default();
        let mut file = Entry::fixture(1);
        file.owner = Some((1000, 1000));
        file.modified = Some(1);
        let editor = Preview::new(Source::for_view("/app/site", &file)?, true);
        let path = editor.source.path.clone();
        assert!(editor.edit);
        q.push(Transfer::Review("/app".into(), Default::default(), false));
        let batch = &mut q.live[0];
        batch.names.push("site".into());
        batch.roots.push("/app/site".into());
        batch.check_editors(&[Preview::new(Source::for_view("/app/site", &file)?, false)]);
        assert!(matches!(batch.state, Transfer::Review(..)));
        assert!(!q.can_edit(&path));
        assert!(!q.can_edit("/app/site"));
        assert!(q.can_edit("/app/site.conf"));
        assert!(q.can_edit("/other/site"));
        q.live[0].check_editors(&[editor]);
        assert!(!q.archive());
        assert_eq!(q.history.rows[0].result, Err("请先关闭对应的文件窗口。"));
        assert!(q.can_edit(&path));
        q.push(Transfer::Receive(Box::new(Draft::from_entry(
            "/app/site",
            &file,
        )?)));
        assert!(!q.can_edit(&path));
        assert!(q.can_edit("/app/site/other"));
        Ok(())
    }

    #[test]
    fn only_overlapping_remote_roots_wait_for_their_sibling() {
        let batch = |s: &str| Batch {
            id: 0,
            state: Transfer::Idle,
            visible: vec![],
            names: vec![],
            roots: vec![s.into()],
        };
        let a = batch("/data/site");
        for path in ["/data/site", "/data/site/image", "/data"] {
            assert!(a.overlaps(&batch(path)));
        }
        for path in ["/data/sites", "/data/other", "/backup/site"] {
            assert!(!a.overlaps(&batch(path)));
        }
    }
}
