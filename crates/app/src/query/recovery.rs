use super::*;
use crate::{
    egui,
    storage::{
        Vault,
        recovery::{Copies, FAILED},
    },
    task::Task,
};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};
#[derive(Default)]
pub(crate) struct Recovery {
    pub show: bool,
    pub copies: Copies,
    pub loaded: bool,
    pub failed: bool,
    loading: Option<Task<Copies>>,
    saving: Option<Task<()>>,
    pending: bool,
}
#[derive(Default)]
pub(crate) struct Session {
    pub recovery_id: Option<u64>,
    pub due: Option<Instant>,
    pub reconnect: bool,
    pub reconnecting: bool,
    pub inspect: bool,
    pub waits: Option<Task<super::waits::Edges>>,
    pub rows: Option<Result<super::waits::Edges, &'static str>>,
    pub fetched: Option<Instant>,
    pub stale: bool,
    pub monitor: bool,
    pub recover: bool,
}
impl Session {
    pub fn edited(&mut self) {
        if self.recovery_id.is_some() {
            self.due = Some(Instant::now() + Duration::from_millis(800));
        }
    }
}
impl Recovery {
    pub fn remove_draft(&mut self, draft: Option<Draft>) {
        if let Some(id) = draft.and_then(|d| d.session.recovery_id) {
            self.discard(id);
        }
    }
    pub fn discard(&mut self, id: u64) {
        self.copies.remove(&id);
        self.pending = true;
    }
    pub fn tick(
        &mut self,
        open: &mut BTreeMap<u64, Draft>,
        vault: Arc<Vault>,
        rt: &tokio::runtime::Runtime,
        ctx: &egui::Context,
    ) -> Result<(), &'static str> {
        if !self.loaded {
            if self.loading.is_none() {
                let read = vault.recovery_reader();
                self.loading = Some(Task::start(rt, ctx, FAILED, async move {
                    tokio::task::spawn_blocking(read)
                        .await
                        .map_err(|_| FAILED)?
                }));
                return Ok(());
            }
            let Some(result) = self.loading.as_mut().and_then(Task::poll) else {
                return Ok(());
            };
            self.loaded = true;
            self.loading = None;
            match result {
                Ok(c) => {
                    self.copies = c;
                    self.show = !self.copies.is_empty();
                }
                Err(e) => {
                    self.failed = true;
                    return Err(e);
                }
            }
        }
        if self.failed {
            return Ok(());
        }
        if let Some(r) = self.saving.as_mut().and_then(Task::poll) {
            self.saving = None;
            r?;
        }
        for draft in open.values_mut() {
            let Some(id) = draft.session.recovery_id else {
                continue;
            };
            let Some(due) = draft.session.due else {
                continue;
            };
            if let Some(delay) = due.checked_duration_since(Instant::now()) {
                ctx.request_repaint_after(delay);
                continue;
            }
            draft.session.due = None;
            if !draft.dirty() || draft.doc.text.trim().is_empty() {
                if self.copies.contains_key(&id) {
                    self.discard(id);
                }
                continue;
            }
            if draft.doc.check() {
                let mut doc = draft.doc.clone();
                doc.id = 0;
                doc.revision = 0;
                doc.source = None;
                self.copies.insert(id, doc);
                self.pending = true;
            }
        }
        if self.pending && self.saving.is_none() {
            self.pending = false;
            let docs = self.copies.clone();
            self.saving = Some(Task::start(rt, ctx, FAILED, async move {
                tokio::task::spawn_blocking(move || vault.write_recovery(&docs))
                    .await
                    .map_err(|_| FAILED)?
            }));
        }
        Ok(())
    }
}

#[cfg(all(test, windows))]
#[test]
fn opt_in_recovery_follows_target_and_discards_saved_copies()
-> Result<(), Box<dyn std::error::Error>> {
    use std::fs;
    let dir = std::env::temp_dir().join(format!(
        "fdshell-draft-{}",
        getrandom::u64().map_err(|_| "random")?
    ));
    fs::create_dir(&dir)?;
    let (vault, mut book) = Vault::test_store(dir.clone())?;
    vault.save(&mut book)?;
    let vault = Arc::new(vault);
    let ctx = egui::Context::default();
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .build()?;
    let flush = |w: &mut Workspace| -> Result<(), &'static str> {
        let start = Instant::now();
        loop {
            w.recovery.tick(&mut w.open, vault.clone(), &rt, &ctx)?;
            if w.recovery.loaded && w.recovery.saving.is_none() && !w.recovery.pending {
                return Ok(());
            }
            if start.elapsed() > Duration::from_secs(5) {
                return Err(FAILED);
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    };
    let mut p = Profile::new("postgres");
    p.id = 18;
    p.host = "localhost".into();
    p.user = "fixture".into();
    p.database = "shipping".into();
    let mut w = Workspace::default();
    let mut doc = Document::new(&p, None, "draft".into());
    doc.text = "SELECT 42".into();
    let key = w.insert(doc)?;
    flush(&mut w)?;
    assert!(vault.recovery_reader()()?.is_empty());
    let d = w.open.get_mut(&key).ok_or(FAILED)?;
    d.session.recovery_id = Some(7);
    d.edited();
    assert!(d.session.due.is_some());
    d.session.due = Some(Instant::now());
    flush(&mut w)?;
    assert!(vault.recovery_reader()()?[&7].matches(&p));
    p.database = "billing".into();
    let d = w.open.get_mut(&key).ok_or(FAILED)?;
    d.retarget(&p);
    d.session.due = Some(Instant::now());
    flush(&mut w)?;
    let mut restored = Workspace::default();
    flush(&mut restored)?;
    assert!(restored.open.is_empty() && restored.recovery.show);
    assert!(restored.recovery.copies[&7].matches(&p));
    let d = w.open.get_mut(&key).ok_or(FAILED)?;
    d.original.clone_from(&d.doc.text);
    d.session.due = Some(Instant::now());
    flush(&mut w)?;
    assert!(vault.recovery_reader()()?.is_empty());
    drop(rt);
    drop(vault);
    for file in ["connections.fds", "writer.lock"] {
        fs::remove_file(dir.join(file))?;
    }
    fs::remove_dir(dir)?;
    Ok(())
}
