//! Serialize audit I/O on a dedicated worker. The UI never waits for SQLite.
use super::{Entry, store::Store};
use eframe::egui::Context;
use std::{
    collections::VecDeque,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc,
    },
    time::Duration,
};

#[cfg(test)]
pub(super) mod timing;

pub(crate) type Rows = Vec<(u64, Entry)>;
pub(crate) type Batch = (Rows, usize);
pub(crate) type Reply = mpsc::Receiver<Option<Batch>>;
pub(crate) const PAGE: usize = 50;

// A seek is relative to the first visible event. New arrivals above that
// boundary must not move older rows while the user reads previous pages.
#[derive(Clone, Copy)]
pub(crate) struct Cursor {
    pub ceiling: u64,
    pub skip: usize,
    pub total: usize,
}
enum Ack {
    Shutdown(mpsc::Sender<bool>),
    Request(tokio::sync::oneshot::Sender<bool>),
}
impl Ack {
    fn finish(self, ok: bool) {
        match self {
            Self::Shutdown(tx) => {
                let _ = tx.send(ok);
            }
            Self::Request(tx) => {
                let _ = tx.send(ok);
            }
        }
    }
}
enum Job {
    Save(VecDeque<Entry>, Option<Ack>),
    Page(
        Option<Cursor>,
        &'static str,
        Option<bool>,
        String,
        mpsc::Sender<Option<Batch>>,
    ),
    Detail(u64, mpsc::Sender<Option<String>>),
    Delete(Option<u64>, mpsc::Sender<Option<Batch>>),
}
#[derive(Clone)]
pub(crate) struct Journal {
    #[cfg(test)]
    pub(super) timing: timing::Samples,
    tx: mpsc::SyncSender<Job>,
    revision: Arc<AtomicU64>,
    failed: Arc<AtomicBool>,
    pub(super) seed: Arc<std::sync::OnceLock<zeroize::Zeroizing<String>>>,
}
impl Journal {
    pub fn open(path: PathBuf, ctx: Context) -> Option<Self> {
        // Allow bounded per-client concurrency, including approval, teardown
        // and background UI reads. Saturation still fails closed.
        let (tx, rx) = mpsc::sync_channel(super::transport::SLOTS * 16);
        let revision = Arc::new(AtomicU64::new(0));
        let failed = Arc::new(AtomicBool::new(false));
        let seed = Arc::new(std::sync::OnceLock::new());
        #[cfg(test)]
        let timing = timing::Samples::default();
        let worker = Self {
            #[cfg(test)]
            timing: timing.clone(),
            seed: seed.clone(),
            tx,
            revision: revision.clone(),
            failed: failed.clone(),
        };
        std::thread::Builder::new()
            .name("mcp-history".into())
            .spawn(move || {
                let Ok(mut db) = Store::open(&path) else {
                    failed.store(true, Ordering::Release);
                    ctx.request_repaint();
                    return;
                };
                #[cfg(test)]
                {
                    db.3 = timing;
                }
                if let Some(key) = path.parent().and_then(super::transport::publish) {
                    let _ = seed.set(key);
                }
                ctx.request_repaint();
                let mut pending = None;
                let mut replies = Vec::with_capacity(16);
                while let Some(job) = pending.take().or_else(|| rx.recv().ok()) {
                    let saving = matches!(job, Job::Save(..));
                    let ok = match job {
                        Job::Save(mut entries, reply) => {
                            // Coalesce only consecutive, already waiting writes. Never
                            // add a delay, or overtake a page, detail or delete request.
                            replies.extend(reply);
                            for _ in 1..16 {
                                match rx.try_recv() {
                                    Ok(Job::Save(more, ack)) => {
                                        entries.extend(more);
                                        replies.extend(ack);
                                    }
                                    Ok(other) => {
                                        pending = Some(other);
                                        break;
                                    }
                                    Err(_) => break,
                                }
                            }
                            let ok = db.append_batch(&entries).is_ok();
                            if ok {
                                revision.fetch_add(1, Ordering::Release);
                            }
                            for reply in replies.drain(..) {
                                reply.finish(ok);
                            }
                            ok
                        }
                        Job::Page(before, svc, result, term, reply) => {
                            let rows = db.scan(before, svc, result, &term);
                            let ok = rows.is_ok();
                            let _ = reply.send(rows.ok());
                            ok
                        }
                        Job::Detail(id, reply) => {
                            let value = db.detail(id);
                            let ok = value.is_ok();
                            let _ = reply.send(value.ok().flatten());
                            ok
                        }
                        Job::Delete(id, reply) => {
                            let ok = db.delete(id).is_ok();
                            revision.fetch_add(1, Ordering::Release);
                            let _ = reply.send(ok.then(|| (Vec::new(), 0)));
                            ok
                        }
                    };
                    if !ok {
                        failed.store(true, Ordering::Release);
                    }
                    if saving && ok {
                        // Coalesce log-only notifications. Replies, prompts and
                        // history reads are independent of the next GUI frame.
                        ctx.request_repaint_after(Duration::from_millis(100));
                    } else {
                        ctx.request_repaint();
                    }
                    if !ok {
                        break;
                    }
                }
            })
            .ok()?;
        Some(worker)
    }
    pub fn revision(&self) -> u64 {
        self.revision.load(Ordering::Acquire)
    }
    pub fn failed(&self) -> bool {
        self.failed.load(Ordering::Acquire)
    }
    fn send(&self, job: Job) -> bool {
        if self.failed() || self.tx.try_send(job).is_err() {
            self.failed.store(true, Ordering::Release);
            return false;
        }
        true
    }
    pub fn page(
        &self,
        before: Option<Cursor>,
        service: &'static str,
        ok: Option<bool>,
        term: String,
    ) -> Reply {
        let (tx, rx) = mpsc::channel();
        self.send(Job::Page(before, service, ok, term, tx));
        rx
    }
    pub fn detail(&self, id: u64) -> mpsc::Receiver<Option<String>> {
        let (tx, rx) = mpsc::channel();
        self.send(Job::Detail(id, tx));
        rx
    }
    pub fn delete(&self, id: Option<u64>) -> Reply {
        let (tx, rx) = mpsc::channel();
        self.send(Job::Delete(id, tx));
        rx
    }
    pub fn submit(&self, entries: VecDeque<Entry>) -> bool {
        entries.is_empty() || self.send(Job::Save(entries, None))
    }
    // A slow disk must not park a runtime worker or release a reply before COMMIT.
    pub(super) async fn persist(&self, entries: VecDeque<Entry>) -> bool {
        if entries.is_empty() {
            return !self.failed();
        }
        let (tx, rx) = tokio::sync::oneshot::channel();
        self.send(Job::Save(entries, Some(Ack::Request(tx))))
            && matches!(
                tokio::time::timeout(Duration::from_secs(4), rx).await,
                Ok(Ok(true))
            )
    }
    // Shutdown can run outside a Tokio runtime.
    pub(super) fn commit(&self, entries: VecDeque<Entry>) -> bool {
        if entries.is_empty() {
            return !self.failed();
        }
        let (tx, rx) = mpsc::channel();
        self.send(Job::Save(entries, Some(Ack::Shutdown(tx))))
            && tokio::task::block_in_place(|| rx.recv_timeout(Duration::from_secs(4)) == Ok(true))
    }
}
