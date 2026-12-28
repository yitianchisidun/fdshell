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
enum Job {
    Save(VecDeque<Entry>, Option<mpsc::Sender<bool>>),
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
    tx: mpsc::SyncSender<Job>,
    revision: Arc<AtomicU64>,
    failed: Arc<AtomicBool>,
    pub(super) seed: Arc<std::sync::OnceLock<zeroize::Zeroizing<String>>>,
}
impl Journal {
    pub fn open(path: PathBuf, ctx: Context) -> Option<Self> {
        let (tx, rx) = mpsc::sync_channel(64);
        let revision = Arc::new(AtomicU64::new(0));
        let failed = Arc::new(AtomicBool::new(false));
        let seed = Arc::new(std::sync::OnceLock::new());
        let worker = Self {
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
                if let Some(key) = path.parent().and_then(super::transport::publish) {
                    let _ = seed.set(key);
                }
                ctx.request_repaint();
                while let Ok(job) = rx.recv() {
                    let ok = match job {
                        Job::Save(entries, reply) => {
                            let ok = entries.iter().all(|e| db.append(e).is_ok());
                            if let Some(reply) = reply {
                                let _ = reply.send(ok);
                            }
                            revision.fetch_add(1, Ordering::Release);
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
                    ctx.request_repaint();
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
    // Only the pipe task may use this path. Never send a result before commit.
    pub(super) fn commit(&self, entries: VecDeque<Entry>) -> bool {
        if entries.is_empty() {
            return !self.failed();
        }
        let (tx, rx) = mpsc::channel();
        self.send(Job::Save(entries, Some(tx)))
            && tokio::task::block_in_place(|| rx.recv_timeout(Duration::from_secs(4)) == Ok(true))
    }
}
