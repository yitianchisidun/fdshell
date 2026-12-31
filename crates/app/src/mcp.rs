//! Short-lived, local MCP. Only the desktop resolves connection handles.
pub(crate) mod consent;
mod detail;
pub(crate) mod journal;
pub(crate) mod operation;
mod protocol;
pub(crate) mod providers;
mod store;
pub(crate) use store::SERVICES as AUDIT_SERVICES;
mod transport;
use eframe::egui;
use std::{
    collections::VecDeque,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, SystemTime},
};
use tokio::task::JoinHandle;
pub(crate) use transport::bridge;

// Explicit non-string projections. Never serialize a connection, driver or raw response.
#[derive(Clone, Copy)]
pub(crate) enum Stats {
    Ssh { cores: usize, memory_kib: u64 },
    Mysql(usize),
    Postgres(usize),
    Dm(usize),
    Redis(u32, usize),
}
pub(crate) struct Entry {
    pub at: SystemTime,
    pub client: String,
    pub target: Option<u64>,
    pub service: &'static str,
    pub action: &'static str,
    pub command: Option<&'static str>,
    pub ok: bool,
    pub(super) detail: Option<String>,
}
#[derive(Default)]
struct Peer {
    consent: consent::Session,
    proof: Option<([u8; 32], consent::Pairings)>,
    client: String,
    application: String,
    ready: bool,
    modern: Option<[u8; 32]>,
    wait: Option<operation::Request>,
    queue: VecDeque<Entry>,
}
impl Peer {
    fn log(&mut self, action: &'static str, command: Option<&'static str>, ok: bool) {
        self.queue.push_back(Entry {
            at: SystemTime::now(),
            client: self.client.clone(),
            target: None,
            service: "MCP",
            action,
            command,
            detail: None,
            ok,
        });
    }
}
#[derive(Default)]
pub(crate) struct Endpoint {
    pub application: String,
    task: Option<JoinHandle<()>>,
    peer: Arc<Mutex<Peer>>,
    changed: Arc<AtomicBool>,
    pub client: String,
}
impl Drop for Endpoint {
    fn drop(&mut self) {
        if let Some(task) = self.task.take() {
            task.abort();
        }
    }
}
impl Endpoint {
    #[cfg(test)]
    pub(crate) fn attach_fixture(&mut self, app: &str, serial: u64) -> consent::Session {
        let mut peer = self.peer.lock().unwrap_or_else(|err| err.into_inner());
        peer.ready = true;
        peer.application = app.into();
        peer.client = format!("{app} #{serial}");
        Self::sync_peer(&mut self.client, &mut self.application, &mut peer);
        peer.consent.clone()
    }
    pub fn active(&self) -> bool {
        self.task.is_some()
    }
    pub fn start(
        &mut self,
        rt: &tokio::runtime::Runtime,
        ctx: &egui::Context,
        db: journal::Journal,
        code: String,
        access: operation::Access,
    ) {
        if self.active() {
            return;
        }
        let state = self.peer.clone();
        let changed = self.changed.clone();
        let ctx = ctx.clone();
        self.task = Some(rt.spawn(async move {
            let code = zeroize::Zeroizing::new(code);
            // The desktop may be minimized for the entire session. Reopen the
            // pipe here without waiting for another UI frame.
            while !db.failed() {
                let reason = transport::serve_attached(
                    code.to_string(),
                    |bytes, key| {
                        let state = state.clone();
                        let changed = changed.clone();
                        let ctx = ctx.clone();
                        let db = db.clone();
                        let access = access.clone();
                        async move {
                            let (reply, entries, wait, transition, session) = {
                                let mut peer = state.lock().ok()?;
                                let ready = peer.ready;
                                if peer.client.is_empty() {
                                    peer.proof = key.map(|k| (k, access.pairings().clone()));
                                }
                                let reply = peer.handle(&bytes);
                                (
                                    reply,
                                    std::mem::take(&mut peer.queue),
                                    peer.wait.take(),
                                    ready != peer.ready,
                                    peer.consent.clone(),
                                )
                            };
                            if transition {
                                changed.store(true, Ordering::Release);
                                ctx.request_repaint();
                            }
                            if !db.persist(entries).await {
                                return Some(vec![]);
                            }
                            if let Some(wait) = wait {
                                return wait.complete(&db, reply?, access, &session, &ctx).await;
                            }
                            reply
                        }
                    },
                    transport::IDLE,
                    || {
                        state
                            .lock()
                            .map_or(std::time::Duration::ZERO, |p| p.consent.remaining())
                    },
                )
                .await;
                let Ok(mut departed) = state.lock().map(|mut slot| std::mem::take(&mut *slot))
                else {
                    break;
                };
                if departed.ready {
                    changed.store(true, Ordering::Release);
                    ctx.request_repaint();
                    departed.log(
                        reason,
                        None,
                        matches!(reason, "客户端关闭输入" | "空闲会话已释放"),
                    );
                    if !db.persist(departed.queue).await {
                        break;
                    }
                } else {
                    // Avoid a retry loop on OS pipe creation or handshake failures.
                    tokio::time::sleep(Duration::from_millis(500)).await;
                }
            }
            ctx.request_repaint();
        }));
    }
    pub(crate) fn session(&self) -> Option<(String, consent::Session)> {
        let p = self.peer.try_lock().ok()?;
        p.ready.then(|| (p.client.clone(), p.consent.clone()))
    }
    pub fn disconnect(&mut self) {
        // A displayed row can be stale if a client reconnected between frames.
        let Ok(peer) = self.peer.lock() else { return };
        if peer.client != self.client || !peer.ready {
            return;
        }
        peer.consent.disconnect();
        if let Some(t) = &self.task {
            t.abort();
        }
        drop(peer);
        self.stop();
    }
    fn stop(&mut self) {
        if let Some(t) = self.task.take() {
            t.abort();
        }
        self.changed = Arc::new(AtomicBool::new(true));
        let peer = std::mem::take(&mut self.peer);
        if let Ok(mut p) = peer.lock() {
            if p.ready {
                p.log("桌面端断开会话", None, true);
            }
            let queue = std::mem::take(&mut p.queue);
            drop(p);
            self.peer = Arc::new(Mutex::new(Peer {
                queue,
                ..Default::default()
            }));
        }
        self.client.clear();
        self.application.clear();
    }
    // Worker commits normal requests. Only session changes and stop queues
    // require the desktop to inspect the peer; shutdown still drains synchronously.
    pub fn poll(&mut self, ctx: &egui::Context) -> VecDeque<Entry> {
        if self.task.as_ref().is_some_and(|task| task.is_finished()) {
            self.stop();
        }
        if !self.changed.load(Ordering::Acquire) {
            return VecDeque::new();
        }
        self.changed.store(false, Ordering::Release);
        let Ok(mut p) = self.peer.try_lock() else {
            self.changed.store(true, Ordering::Release);
            ctx.request_repaint_after(Duration::from_millis(16));
            return VecDeque::new();
        };
        Self::sync_peer(&mut self.client, &mut self.application, &mut p)
    }
    fn tick(&mut self) -> VecDeque<Entry> {
        if self.task.as_ref().is_some_and(|task| task.is_finished()) {
            self.stop();
        }
        let Ok(mut p) = self.peer.lock() else {
            return VecDeque::new();
        };
        Self::sync_peer(&mut self.client, &mut self.application, &mut p)
    }
    fn sync_peer(client: &mut String, application: &mut String, p: &mut Peer) -> VecDeque<Entry> {
        if !p.ready {
            client.clear();
            application.clear();
        } else if *client != p.client {
            client.clone_from(&p.client);
            application.clone_from(&p.application);
        }
        std::mem::take(&mut p.queue)
    }
}
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum PairedClient {
    Codex,
    WorkBuddy,
    Json,
}
#[derive(Default)]
pub(crate) struct Hub {
    pub access: operation::Access,
    pub slots: [Endpoint; transport::SLOTS],
    pub paused: bool,
}
impl Hub {
    pub fn revoke(&mut self) {
        self.access.clear();
        for slot in &self.slots {
            if let Ok(p) = slot.peer.lock() {
                p.consent.clear();
            }
        }
    }
    pub fn shutdown(&mut self, db: Option<&journal::Journal>) {
        self.pause();
        if let Some(db) = db {
            db.commit(self.slots.iter_mut().flat_map(Endpoint::tick).collect());
        }
    }
    pub fn pause(&mut self) {
        self.paused = true;
        self.revoke();
        for slot in &mut self.slots {
            if slot.active() {
                slot.stop();
            }
        }
    }
    pub fn available(db: &journal::Journal) -> bool {
        db.seed.get().is_some() && !db.failed()
    }
    pub fn listen(
        &mut self,
        rt: &tokio::runtime::Runtime,
        ctx: &egui::Context,
        db: &journal::Journal,
    ) {
        let Some(seed) = db.seed.get() else { return };
        if self.paused || db.failed() {
            return;
        }
        for (i, slot) in self.slots.iter_mut().enumerate() {
            if slot.active() {
                continue;
            }
            slot.start(
                rt,
                ctx,
                db.clone(),
                transport::slot_key(seed, i),
                self.access.clone(),
            );
        }
    }
    pub fn config(codex: bool) -> Option<String> {
        Self::config_for(&std::env::current_exe().ok()?, codex)
    }
    pub(crate) fn paired_config(client: PairedClient) -> Option<(String, String)> {
        let codex = client == PairedClient::Codex;
        let (label, sealed) = transport::paired_config()?;
        let mut config = Self::config(codex)?;
        if codex {
            config.push_str(&format!(
                "\nenv = {{ {} = \"{}\" }}",
                transport::PAIR_ENV,
                sealed
            ));
        } else {
            let mut value: serde_json::Value = serde_json::from_str(&config).ok()?;
            value["mcpServers"]["fdshell"]["env"] =
                serde_json::json!({(transport::PAIR_ENV):sealed});
            // WorkBuddy's bundled stdio host reports the MCP server key
            // as clientInfo.name. Keep generic fdshell entries anonymous.
            if client == PairedClient::WorkBuddy {
                let servers = value["mcpServers"].as_object_mut()?;
                let service = servers.remove("fdshell")?;
                servers.insert("fdshell-workbuddy".into(), service);
            }
            config = serde_json::to_string_pretty(&value).ok()?;
        }
        Some((label, config))
    }
    fn config_for(exe: &std::path::Path, codex: bool) -> Option<String> {
        // Older/standalone distributions only have the embedded stdio entry.
        // Never search PATH or the working directory for a different program.
        let companion = exe.with_file_name("fdshell-mcp.exe");
        let path = if companion.symlink_metadata().is_ok_and(|m| m.is_file()) {
            companion.as_path()
        } else {
            exe
        }
        .to_str()?;
        if codex {
            Some(format!(
                "[mcp_servers.fdshell]\ncommand = {}\nargs = [\"--mcp\"]\ntool_timeout_sec = 120",
                serde_json::to_string(path).ok()?
            ))
        } else {
            serde_json::to_string_pretty(
                &serde_json::json!({"mcpServers":{"fdshell":{"command":path,"args":["--mcp"]}}}),
            )
            .ok()
        }
    }
}

#[cfg(test)]
mod session_tests {
    use super::*;
    #[test]
    fn mcp_config_prefers_a_local_regular_file_and_falls_back() -> std::io::Result<()> {
        let dir = std::env::temp_dir().join(format!("fdshell-配置-{}", std::process::id()));
        std::fs::create_dir(&dir)?;
        let desktop = dir.join("fdshell.exe");
        let companion = dir.join("fdshell-mcp.exe");
        let verify = |want: &std::path::Path| -> std::io::Result<()> {
            let path = want.to_string_lossy();
            let raw = Hub::config_for(&desktop, false).ok_or(std::io::ErrorKind::InvalidData)?;
            let value: serde_json::Value = serde_json::from_str(&raw)?;
            let entry = &value["mcpServers"]["fdshell"];
            assert_eq!(entry["command"], path.as_ref());
            assert_eq!(entry["args"], serde_json::json!(["--mcp"]));
            let codex = Hub::config_for(&desktop, true).ok_or(std::io::ErrorKind::InvalidData)?;
            assert!(codex.contains(&serde_json::to_string(&path)?));
            assert!(codex.contains("tool_timeout_sec = 120"));
            Ok(())
        };
        verify(&desktop)?;
        std::fs::create_dir(&companion)?;
        verify(&desktop)?;
        std::fs::remove_dir(&companion)?;
        std::fs::write(&companion, [])?;
        verify(&companion)?;
        std::fs::remove_file(companion)?;
        std::fs::remove_dir(dir)
    }
    #[test]
    fn busy_session_does_not_block_ui_or_drop_audit() -> Result<(), &'static str> {
        let ctx = egui::Context::default();
        let mut ep = Endpoint::default();
        let state = ep.peer.clone();
        let mut p = state.lock().map_err(|_| "peer")?;
        p.ready = true;
        p.client = "local-session".into();
        p.log("客户端接入", None, true);
        ep.changed.store(true, Ordering::Release);
        assert!(ep.poll(&ctx).is_empty());
        drop(p);
        assert_eq!(ep.poll(&ctx).len(), 1);
        assert_eq!(ep.client, "local-session");
        assert!(ep.poll(&ctx).is_empty());
        ep.stop();
        assert_eq!(ep.tick().len(), 1);
        assert!(ep.client.is_empty());
        Ok(())
    }
}
