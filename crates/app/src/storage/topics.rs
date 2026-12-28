//! Local broker destinations only. A single FIFO serializes writes with tab reopen
//! and profile deletion. No payload, credential, route header or publish timer.
use super::*;
use crate::model::Profile;
use eframe::egui;
use std::{
    sync::mpsc::{self, Receiver, SyncSender},
    thread,
};

const MAX: usize = 4 * 1024 * 1024;
const ERROR: &str = "无法保存主题历史";
pub(crate) const LOAD_ERROR: &str = "无法读取主题历史";
#[derive(Default, Serialize, Deserialize, PartialEq, Debug)]
pub(crate) struct Saved {
    pub subscriptions: Vec<(String, u8, bool)>,
    pub recent: Vec<String>,
}
#[derive(Clone)]
struct Target {
    file: PathBuf,
    aad: String,
}
impl Target {
    fn new(v: &Vault, p: &Profile) -> Self {
        Self {
            file: v.root.join(format!("topics-{}.fds", p.id)),
            aad: p.topic_binding(),
        }
    }
    fn read(&self, vault: &Vault) -> Outcome<Saved> {
        let f = match File::open(&self.file) {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Saved::default()),
            Err(_) => return Err(LOAD_ERROR),
        };
        let mut blob = Vec::new();
        f.take(MAX as u64 + 1)
            .read_to_end(&mut blob)
            .map_err(|_| LOAD_ERROR)?;
        if blob.len() > MAX {
            return Err(LOAD_ERROR);
        }
        let data = vault
            .key
            .open(&blob, self.aad.as_bytes())
            .map_err(|_| LOAD_ERROR)?;
        let s: Saved = serde_json::from_slice(&data).map_err(|_| LOAD_ERROR)?;
        if s.subscriptions.len() > 256
            || s.recent.len() > 20
            || s.subscriptions
                .iter()
                .any(|(f, q, _)| *q > 2 || !crate::mqtt::topic(f, true))
            || s.recent.iter().any(|n| n.is_empty() || n.len() > 65535)
        {
            return Err(LOAD_ERROR);
        }
        Ok(s)
    }
    fn write(&self, vault: &Vault, s: &Saved) -> Outcome<()> {
        if s.recent.is_empty() && s.subscriptions.is_empty() {
            return self.erase();
        }
        let bytes = Zeroizing::new(serde_json::to_vec(s).map_err(|_| ERROR)?);
        if bytes.len() > MAX {
            return Err(ERROR);
        }
        let data = vault
            .key
            .seal(&bytes, self.aad.as_bytes())
            .map_err(|_| ERROR)?;
        if data.len() > MAX {
            return Err(ERROR);
        }
        let tmp = self
            .file
            .with_extension(format!("{:016x}.new", getrandom::u64().map_err(|_| ERROR)?));
        let mut f = File::create_new(&tmp).map_err(|_| ERROR)?;
        let result = (|| {
            f.write_all(&data)?;
            f.sync_all()?;
            drop(f);
            fs::rename(&tmp, &self.file)
        })();
        if result.is_err() {
            let _ = fs::remove_file(tmp);
            return Err(ERROR);
        }
        Ok(())
    }
    fn erase(&self) -> Outcome<()> {
        match fs::remove_file(&self.file) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(_) => Err(ERROR),
        }
    }
}
enum Job {
    Read(Target, mpsc::Sender<Outcome<Saved>>, egui::Context),
    Write(Target, Saved, egui::Context),
    Erase(Target),
    Stop,
}
struct Worker {
    tx: SyncSender<Job>,
    join: Option<thread::JoinHandle<()>>,
}
impl Drop for Worker {
    fn drop(&mut self) {
        let _ = self.tx.send(Job::Stop);
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}
#[derive(Default)]
pub(crate) struct Store(Option<Worker>);
impl Store {
    fn sender(&mut self, v: &Arc<Vault>) -> Option<SyncSender<Job>> {
        if self.0.is_none() {
            let (tx, rx) = mpsc::sync_channel(32);
            let vault = v.clone();
            let join = thread::Builder::new()
                .name("topic-history".into())
                .spawn(move || {
                    while let Ok(job) = rx.recv() {
                        match job {
                            Job::Read(t, reply, ctx) => {
                                let _ = reply.send(t.read(&vault));
                                ctx.request_repaint();
                            }
                            Job::Write(t, s, ctx) => {
                                if t.write(&vault, &s).is_err() {
                                    warn(&ctx)
                                }
                            }
                            Job::Erase(t) => {
                                let _ = t.erase();
                            }
                            Job::Stop => break,
                        }
                    }
                })
                .ok()?;
            self.0 = Some(Worker {
                tx,
                join: Some(join),
            });
        }
        Some(self.0.as_ref()?.tx.clone())
    }
    pub(crate) fn erase(&mut self, v: Option<&Arc<Vault>>, p: &Profile) {
        if let Some(v) = v
            && let Some(tx) = self.sender(v)
        {
            let _ = tx.send(Job::Erase(Target::new(v, p)));
        }
    }
}
fn warn(ctx: &egui::Context) {
    crate::ui::feedback::post(ctx, crate::ui::feedback::Tone::Warning, ERROR);
}
#[derive(Default)]
pub(crate) struct Link {
    writing: Option<(SyncSender<Job>, Target, egui::Context)>,
    reading: Option<Receiver<Outcome<Saved>>>,
    attached: bool,
}
impl Link {
    pub(crate) fn attach(
        &mut self,
        store: &mut Store,
        v: Option<&Arc<Vault>>,
        p: &Profile,
        ctx: &egui::Context,
    ) {
        if self.attached {
            return;
        }
        let Some(v) = v else { return };
        let Some(tx) = store.sender(v) else {
            warn(ctx);
            return;
        };
        let t = Target::new(v, p);
        let (reply, rx) = mpsc::channel();
        if tx
            .try_send(Job::Read(t.clone(), reply, ctx.clone()))
            .is_err()
        {
            warn(ctx);
            return;
        }
        self.attached = true;
        self.writing = Some((tx, t, ctx.clone()));
        self.reading = Some(rx);
    }
    pub(crate) fn loading(&self) -> bool {
        self.reading.is_some()
    }
    pub(crate) fn take(&mut self) -> Option<Outcome<Saved>> {
        let r = match self.reading.as_ref()?.try_recv() {
            Ok(r) => r,
            Err(mpsc::TryRecvError::Empty) => return None,
            Err(_) => Err(LOAD_ERROR),
        };
        self.reading = None;
        if r.is_err() {
            self.writing = None
        }
        Some(r)
    }
    pub(crate) fn save(&self, s: Saved) {
        if let Some((tx, t, ctx)) = &self.writing
            && !self.loading()
            && tx.try_send(Job::Write(t.clone(), s, ctx.clone())).is_err()
        {
            warn(ctx)
        }
    }
}

#[cfg(all(test, windows))]
#[test]
fn closed_vault_reopens_history_only_for_the_original_target()
-> Result<(), Box<dyn std::error::Error>> {
    let root = std::env::temp_dir().join(format!("fdshell-topic-store-{:016x}", getrandom::u64()?));
    let (vault, mut book) = Vault::test_store(root.clone())?;
    vault.save(&mut book)?;
    let mut p = Profile::new("kafka");
    p.id = 7;
    p.host = "127.0.0.1".into();
    let target = Target::new(&vault, &p);
    let saved = Saved {
        recent: vec!["test-private-channel".into()],
        ..Default::default()
    };
    target.write(&vault, &saved)?;
    drop(vault);
    let (vault, _) = Vault::test_store(root.clone())?;
    assert_eq!(target.read(&vault)?, saved);
    p.port += 1;
    assert!(Target::new(&vault, &p).read(&vault).is_err());
    p.id = 8;
    assert_eq!(Target::new(&vault, &p).read(&vault)?, Saved::default());
    target.erase()?;
    drop(vault);
    fs::remove_file(root.join("connections.fds"))?;
    fs::remove_file(root.join("writer.lock"))?;
    fs::remove_dir(root)?;
    Ok(())
}
