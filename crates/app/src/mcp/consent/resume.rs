//! Only the desktop owns these short-lived grants. A new attachment gets a
//! fresh Slot (no transport, task, preview receipt or database cache). The one
//! shared watch channel lets a single revoke interrupt every attached reader.
use super::*;
use sha2::{Digest, Sha256};

use crate::mcp::agents::{Directory, Identity};
const MAX_SAVED: usize = 128;
pub(crate) fn fingerprint(key: &[u8]) -> String {
    let h = Sha256::digest(key);
    format!(
        "{:02X}{:02X}-{:02X}{:02X}-{:02X}{:02X}",
        h[0], h[1], h[2], h[3], h[4], h[5]
    )
}

#[derive(Default, Clone)]
pub(crate) struct Pairings(Arc<Mutex<Index>>);
#[derive(Default)]
struct Index {
    agents: Arc<Directory>,
    revision: Option<u64>,
    saved: BTreeMap<(Identity, u64), Record>,
    pending: Vec<Waiting>,
}
struct Waiting {
    key: (Identity, u64),
    app: String,
    tx: std::sync::Weak<watch::Sender<State>>,
}
fn follow(tx: &watch::Sender<State>, id: u64) {
    tx.send_if_modified(|state| {
        if !matches!(state, State::Pending) {
            return false;
        }
        *state = State::Follow(id);
        true
    });
}
fn app(client: &str) -> &str {
    client.split(" #").next().unwrap_or_default()
}
struct Record {
    client: String,
    prompt: Prompt,
    tx: Arc<watch::Sender<State>>,
    until: Window,
}
#[derive(Clone)]
pub(super) struct Binding {
    key: Identity,
    client: String,
    pairs: Pairings,
}
pub(crate) struct Saved {
    pub agent: Option<String>,
    pub owner: String,
    pub label: String,
    pub grant: Live,
}
impl Index {
    fn prune(&mut self) {
        self.saved.retain(|_, item| !item.until.left().is_zero());
    }
}
impl Binding {
    pub(super) fn change(&self, id: u64, unblock: bool) -> bool {
        self.pairs.change(id, unblock)
    }
}
impl Pairings {
    pub(in crate::mcp) fn accepts(&self, key: &Identity) -> bool {
        self.0.lock().is_ok_and(|i| i.agents.accepts(key))
    }
    pub(in crate::mcp) fn install(&self, directory: Arc<Directory>) {
        if let Ok(mut index) = self.0.lock() {
            index.saved.retain(|(key, _), record| {
                if directory.accepts(key) {
                    return true;
                }
                record.tx.send_replace(State::Revoked);
                false
            });
            index.pending.retain(|w| directory.accepts(&w.key.0));
            index.agents = directory;
        }
    }
    pub(in crate::mcp) fn reset(&self, revision: Option<u64>) {
        if let Ok(mut index) = self.0.lock() {
            index.revision = revision;
            index.pending.clear();
            for (_, record) in std::mem::take(&mut index.saved) {
                record.tx.send_replace(State::Revoked);
            }
        }
    }

    pub(crate) fn has_entries(&self) -> bool {
        self.0.lock().is_ok_and(|mut index| {
            index.prune();
            !index.saved.is_empty()
        })
    }
    #[cfg(test)]
    pub(crate) fn fixture(&self, client: &str) -> Session {
        let mut s = Session::default();
        self.reset(Some(1));
        s.bind([3; 32], client, self);
        s
    }
    pub(crate) fn list(&self) -> Vec<Saved> {
        let Ok(mut index) = self.0.lock() else {
            return vec![];
        };
        index.prune();
        index
            .saved
            .iter()
            .filter_map(|((key, target), item)| {
                let (scopes, blocked) = match &*item.tx.borrow() {
                    State::Allowed(scopes, _) => (scopes.clone(), false),
                    State::Revoked => (vec![], true),
                    _ => return None,
                };
                Some(Saved {
                    agent: index.agents.find(key).map(|a| a.name.clone()),
                    owner: item.client.clone(),
                    label: fingerprint(key),
                    grant: Live {
                        id: item.prompt.id,
                        target: *target,
                        scopes,
                        left: item.until.left(),
                        blocked,
                        once: false,
                        paired: true,
                    },
                })
            })
            .collect()
    }
    pub(crate) fn change(&self, id: u64, unblock: bool) -> bool {
        let Ok(mut index) = self.0.lock() else {
            return false;
        };
        index.prune();
        let Some((&key, record)) = index.saved.iter().find(|(_, item)| item.prompt.id == id) else {
            return false;
        };
        if unblock {
            if !matches!(*record.tx.borrow(), State::Revoked) {
                return false;
            }
            index.saved.remove(&key);
        } else {
            if !matches!(*record.tx.borrow(), State::Allowed(..)) {
                return false;
            }
            record.tx.send_replace(State::Revoked);
        }
        true
    }
}
impl Session {
    pub(in crate::mcp) fn identity(&self) -> Option<Identity> {
        self.2.as_ref().map(|b| b.key)
    }
    pub(crate) fn agent_name(&self) -> Option<String> {
        let b = self.2.as_ref()?;
        let index = b.pairs.0.lock().ok()?;
        Some(index.agents.find(&b.key)?.name.clone())
    }
    pub(in crate::mcp) fn bind(&mut self, key: Identity, client: &str, pairs: &Pairings) {
        self.2 = Some(Binding {
            key,
            client: client.to_owned(),
            pairs: pairs.clone(),
        });
    }
    pub(crate) fn label(&self) -> Option<String> {
        self.2.as_ref().map(|b| fingerprint(&b.key))
    }
    #[cfg(test)]
    pub(crate) fn paired_fixture(client: &str) -> Self {
        Pairings::default().fixture(client)
    }
    // Only register a weak notification target. Until the user opts in, each
    // prompt stays independent, including one-shot and session-only decisions.
    pub(super) fn register_prompt(&self, p: &Prompt, tx: &Arc<watch::Sender<State>>) {
        let Some(b) = &self.2 else { return };
        let Ok(mut index) = b.pairs.0.lock() else {
            return;
        };
        if index.revision != Some(p.revision) {
            return;
        }
        let key = (b.key, p.target);
        if let Some(record) = index.saved.get(&key)
            && app(&record.client) == app(&b.client)
            && !record.until.left().is_zero()
        {
            // Covers a grant issued after sync_pair but before registration.
            follow(tx, record.prompt.id);
            return;
        }
        index.pending.retain(|waiter| {
            waiter.tx.upgrade().is_some_and(|pipe| {
                pipe.receiver_count() > 0 && matches!(*pipe.borrow(), State::Pending)
            })
        });
        index.pending.push(Waiting {
            key,
            app: app(&b.client).to_owned(),
            tx: Arc::downgrade(tx),
        });
    }
    pub(crate) fn can_remember(&self, p: &Prompt) -> bool {
        let Some(b) = &self.2 else { return false };
        let Ok(mut index) = b.pairs.0.lock() else {
            return false;
        };
        index.prune();
        p.need.read()
            && index.agents.accepts(&b.key)
            && index.revision == Some(p.revision)
            && index.saved.len() < MAX_SAVED
            && !index.saved.contains_key(&(b.key, p.target))
    }
    pub(crate) fn remember_read(&self, p: &Prompt, minutes: u64) -> bool {
        if !p.need.read() || !MINUTES.contains(&minutes) {
            return false;
        }
        let Some(b) = &self.2 else { return false };
        let Ok(mut slots) = self.0.lock() else {
            return false;
        };
        let Some(slot) = slots
            .get_mut(&p.target)
            .filter(|slot| slot.prompt.id == p.id)
        else {
            return false;
        };
        let prompt = &slot.prompt;
        if !prompt.need.read()
            || !prompt.active()
            || prompt.wait.left().is_zero()
            || !matches!(*slot.tx.borrow(), State::Pending)
        {
            return false;
        }
        let Ok(mut index) = b.pairs.0.lock() else {
            return false;
        };
        index.prune();
        let key = (b.key, prompt.target);
        if !index.agents.accepts(&b.key)
            || index.revision != Some(prompt.revision)
            || index.saved.len() >= MAX_SAVED
            || index.saved.contains_key(&key)
        {
            return false;
        }
        let scopes = prompt
            .choices
            .iter()
            .copied()
            .filter(|s| s.read())
            .collect::<Vec<_>>();
        if !scopes.contains(&prompt.need) {
            return false;
        }
        let until = Window::new(Duration::from_secs(minutes * 60));
        if !slot.decide_pending(State::Allowed(scopes, until)) {
            return false;
        }
        slot.paired = true;
        // The index lock remains held until insertion. Waiters must re-check
        // this exact grant, including any revocation, before proceeding.
        index.pending.retain(|waiter| {
            let Some(tx) = waiter.tx.upgrade() else {
                return false;
            };
            if waiter.key == key && waiter.app == app(&b.client) {
                follow(&tx, prompt.id);
                return false;
            }
            true
        });
        let mut prompt = prompt.clone();
        prompt.once = false;
        prompt.original = None;
        prompt.database = None;
        index.saved.insert(
            key,
            Record {
                client: b.client.clone(),
                prompt,
                tx: slot.tx.clone(),
                until,
            },
        );
        true
    }

    // Lock order is always local slots -> desktop index -> watch state.
    pub(super) fn sync_pair(
        &self,
        slots: &mut BTreeMap<u64, Slot>,
        p: &crate::Profile,
        revision: u64,
    ) {
        let Some(b) = &self.2 else { return };
        let Ok(index) = b.pairs.0.lock() else { return };
        let saved = index
            .saved
            .get(&(b.key, p.id))
            .filter(|r| r.prompt.revision == revision && !r.until.left().is_zero());
        if let Some(local) = slots.get(&p.id) {
            if local.paired && saved.is_none_or(|r| r.prompt.id != local.prompt.id) {
                if let Some(old) = slots.remove(&p.id) {
                    self.1.clear_for(&old.tx);
                }
            } else if local.prompt.revision == revision {
                let active = match &*local.tx.borrow() {
                    State::Allowed(_, w) => !w.left().is_zero(),
                    State::Once(w) => !w.left().is_zero() && local.prompt.active(),
                    State::Pending => {
                        local.prompt.active()
                            && local.tx.receiver_count() > 0
                            && !local.prompt.wait.left().is_zero()
                    }
                    State::Cancelled | State::Follow(_) => false,
                    State::Blocked | State::Revoked => true,
                };
                if active || saved.is_none() {
                    return;
                }
            }
        }
        let Some(item) = saved else { return };
        // Name is an extra restriction, never proof. Another config using the
        // same application label is still indexed by a different public key.
        if app(&item.client) != app(&b.client) {
            return;
        }
        if !matches!(&*item.tx.borrow(),State::Allowed(scopes,_) if scopes.iter().all(|s|s.read()))
            && !matches!(&*item.tx.borrow(), State::Revoked)
        {
            return;
        }
        slots.insert(
            p.id,
            Slot {
                prompt: item.prompt.clone(),
                tx: item.tx.clone(),
                paired: true,
                restored: true,
                fresh: true,
                timed_out: false,
                previews: vec![],
                dm_schema: (p.driver == "dm" && p.database.is_empty()).then(Arc::default),
            },
        );
    }
    pub(in crate::mcp) fn disconnect(&self) {
        if let Some(b) = &self.2
            && let Ok(index) = b.pairs.0.lock()
        {
            for ((key, _), r) in &index.saved {
                if *key == b.key {
                    r.tx.send_replace(State::Revoked);
                }
            }
        }
        self.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn deadline_survives_disconnect_without_expired_reuse() -> Result<(), &'static str> {
        let mut p = crate::Profile::new("redis");
        p.id = 10;
        p.mcp_access = true;
        let ctx = eframe::egui::Context::default();
        let index = Pairings::default();
        let initial = index.fixture("Codex #10");
        let (grant, prompt) = tokio::join!(biased;initial.authorize(&p,1,Scope::Get,&ctx),async{
            let prompt=initial.pending().ok_or("missing prompt")?;
            assert!(initial.remember_read(&prompt,15));
            Ok::<_,&'static str>(prompt)
        });
        let before = grant?.0;
        let q = prompt?;
        drop(initial);
        assert!(index.has_entries());
        let mut restored = Session::default();
        restored.bind([3; 32], "Codex #11", &index);
        let after = restored.authorize(&p, 1, Scope::Get, &ctx).await?.0;
        assert!(before.valid() && after.valid());
        {
            let mut state = index.0.lock().map_err(|_| "fixture")?;
            let saved = state.saved.get_mut(&([3; 32], p.id)).ok_or("missing")?;
            saved.until = Window::new(Duration::ZERO);
            saved.tx.send_modify(|s| {
                if let State::Allowed(_, w) = s {
                    *w = saved.until;
                }
            });
        }
        assert!(!before.valid() && !after.valid());
        assert!(!index.has_entries());
        assert!(!index.change(q.id, true));
        let mut info = serde_json::json!({});
        restored.describe(&p, 1, &mut info);
        assert_ne!(info["authorization"]["status"], "granted");
        assert!(restored.live().is_empty());
        Ok(())
    }
}
