//! Key tabs own bounded snapshots. Navigation never clones a connection or
//! gives an old value the WATCH context of a more recent read.
use super::{LEASE, Report, Snapshot, directory::Page};
use crate::{Desktop, egui, ui::tabs::Tab};
use std::collections::BTreeMap;

pub(crate) const PROTECTED: &str = "请先保存或取消 Redis 键的编辑。";
pub(crate) type Slot = (u64, u64);
#[derive(Default)]
pub(crate) struct Workspace {
    serial: u64,
    pub active: Option<Slot>,
    pub closing: Option<Slot>,
    parked: BTreeMap<Slot, Box<Snapshot>>,
    directories: BTreeMap<u64, Box<Page>>,
}
impl Workspace {
    pub fn find(&self, owner: u64, db: u32, name: &str) -> Option<u64> {
        self.parked.iter().find_map(|(&(id, n), k)| {
            (id == owner && k.target.db_index() == db && k.key == name).then_some(n)
        })
    }
    fn count(&self, owner: u64) -> usize {
        self.parked.keys().filter(|(id, _)| *id == owner).count()
            + usize::from(self.active.is_some_and(|(id, _)| id == owner))
    }
    fn activate(&mut self, id: u64, db: u32, name: &str) -> Slot {
        // Normal reads either open a new key or replace that key on refresh.
        // A commit returns to the slot whose snapshot it consumed.
        let n = if let Some((_, n)) = self.active {
            n
        } else if let Some(n) = self.find(id, db, name) {
            self.parked.remove(&(id, n));
            n
        } else {
            self.serial += 1;
            self.serial
        };
        self.active = Some((id, n));
        (id, n)
    }
}
impl Desktop {
    pub(crate) fn key_snapshot(&self, slot: Slot) -> Option<&Snapshot> {
        if self.key_tabs.active == Some(slot) {
            if let Some(Report::Key(k)) = &self.report {
                return Some(k);
            }
            return None;
        }
        self.key_tabs.parked.get(&slot).map(Box::as_ref)
    }
    pub(crate) fn held_key(&self, owner: u64) -> Option<Slot> {
        self.key_tabs.parked.iter().find_map(|(&slot, k)| {
            (slot.0 == owner
                && k.browsing
                && (k.loading() || (k.connection.is_some() && k.edit.is_some())))
            .then_some(slot)
        })
    }
    pub(crate) fn redis_live(&self, owner: Option<u64>) -> bool {
        let matches = |id| owner.is_none_or(|wanted| wanted == id);
        (self.selected.is_some_and(matches) && self.directory.as_ref().is_some_and(|d| d.active()))
            || self
                .key_tabs
                .directories
                .iter()
                .any(|(&id, d)| matches(id) && d.active())
            || self
                .key_tabs
                .active
                .into_iter()
                .chain(self.key_tabs.parked.keys().copied())
                .any(|slot| {
                    matches(slot.0)
                        && self
                            .key_snapshot(slot)
                            .is_some_and(|k| k.connection.is_some() || k.loading())
                })
    }
    pub(crate) fn key_draft(&self, owner: Option<u64>) -> Option<Slot> {
        self.key_tabs
            .active
            .into_iter()
            .chain(self.key_tabs.parked.keys().copied())
            .find(|slot| {
                owner.is_none_or(|id| slot.0 == id)
                    && self.key_snapshot(*slot).is_some_and(|k| k.edit.is_some())
            })
    }
    pub(crate) fn park_key(&mut self) {
        let Some(slot) = self.key_tabs.active.take() else {
            return;
        };
        let Some(Report::Key(mut k)) = self.report.take() else {
            return;
        };
        if let Some(draft) = &mut k.edit {
            draft.review = false;
        }
        if let Some(tree) = &mut self.directory {
            tree.park(slot.1, &mut k);
        }
        self.key_tabs.parked.insert(slot, k);
        self.expiry_dialog = None;
        self.shell.show_value = false;
        self.redis_key.clear();
    }
    pub(crate) fn suspend_keys(&mut self, next: Option<u64>) {
        self.park_key();
        if let Some(page) = self.directory.take()
            && let Some(id) = self.selected
            // Retain a small number of live directory tabs even without a key
            // open. Drafts keep their own lease and are never displaced.
            && (self.key_tabs.count(id) > 0 || ((page.active() || page.temporary.is_some()) && self.key_tabs.directories.len() < 4))
        {
            self.key_tabs.directories.insert(id, page);
        }
        self.directory = next.and_then(|id| self.key_tabs.directories.remove(&id));
    }
    pub(crate) fn present_key(&mut self, k: Box<Snapshot>) {
        let id = k.target.id;
        if self.selected != Some(id) || !self.book.profiles.iter().any(|p| k.target.redis_scope(p))
        {
            return;
        }
        let (_, n) = self.key_tabs.activate(id, k.target.db_index(), &k.key);
        self.shell.tabs.open(Tab::Key(id, n));
        self.redis_key.clone_from(&k.key);
        self.report = Some(Report::Key(k));
    }
    pub(crate) fn focus_key(&mut self, id: u64, n: u64) {
        let slot = (id, n);
        if self.committing || self.saving.is_some() {
            return;
        }
        if !self
            .key_snapshot(slot)
            .is_some_and(|k| self.book.profiles.iter().any(|p| k.target.redis_scope(p)))
        {
            return;
        }
        self.leave_console();
        self.shell.audit = false;
        if self.key_tabs.active == Some(slot) {
            return;
        }
        self.select(Some(id));
        let Some(mut k) = self.key_tabs.parked.remove(&slot) else {
            return;
        };
        if let Some(tree) = &mut self.directory {
            tree.restore(n, &mut k);
        }
        self.key_tabs.active = Some(slot);
        self.redis_key.clone_from(&k.key);
        self.report = Some(Report::Key(k));
    }
    pub(crate) fn forget_key(&mut self, slot: Slot) {
        if self.key_tabs.active == Some(slot) {
            self.park_key();
        }
        if let Some(mut k) = self.key_tabs.parked.remove(&slot) {
            // A confirmed discard frees the directory link, including when
            // the user closed a background draft. Never grant it to another key.
            k.edit = None;
            let tree = if self.selected == Some(slot.0) {
                self.directory.as_mut()
            } else {
                self.key_tabs.directories.get_mut(&slot.0)
            };
            if let Some(page) = tree {
                page.park(slot.1, &mut k);
            }
        }
        if self.key_tabs.count(slot.0) == 0 {
            self.key_tabs.directories.remove(&slot.0);
        }
    }
    pub(crate) fn forget_keys(&mut self, id: u64) {
        // The console tab may outlive the directory. Release the old server
        // session without deleting its command history or unfinished input.
        if let Some(console) = self.consoles.get_mut(&id) {
            console.disconnect();
        }
        if self.key_tabs.active.is_some_and(|slot| slot.0 == id) {
            self.key_tabs.active = None;
            self.report = None;
            self.redis_key.clear();
            self.expiry_dialog = None;
        }
        if self.selected == Some(id) {
            self.directory = None;
        }
        self.key_tabs.directories.remove(&id);
        self.key_tabs.parked.retain(|slot, _| slot.0 != id);
        self.shell.tabs.forget_keys(id);
    }
    pub(crate) fn drop_failed_key(&mut self) {
        if let Some((id, n)) = self.key_tabs.active.take() {
            self.shell.tabs.close(Tab::Key(id, n));
        }
    }
    pub(crate) fn poll_inactive_keys(&mut self, ctx: &egui::Context) {
        for tree in self.key_tabs.directories.values_mut() {
            tree.expire(ctx);
        }
        for (&(id, n), k) in &mut self.key_tabs.parked {
            if k.poll_read().is_some() {
                let tree = if self.selected == Some(id) {
                    self.directory.as_mut()
                } else {
                    self.key_tabs.directories.get_mut(&id)
                };
                if let Some(page) = tree {
                    page.park(n, k);
                }
            }
            k.expire(ctx);
        }
    }
}
impl Snapshot {
    pub(crate) fn poll_read(&mut self) -> Option<(&'static str, bool)> {
        self.poll_page()
            .map(|ok| ("读取 Hash 字段", ok))
            .or_else(|| self.poll_string().map(|ok| ("读取字符串片段", ok)))
    }
    pub(crate) fn expire(&mut self, ctx: &egui::Context) {
        if self.connection.is_none() {
            return;
        }
        if let Some(left) = LEASE.checked_sub(self.started.elapsed()) {
            ctx.request_repaint_after(left);
        } else {
            self.connection = None;
            if let Some(edit) = &mut self.edit {
                edit.review = false;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn put(w: &mut Workspace, id: u64, name: &str) -> Slot {
        let slot = w.activate(id, 0, name);
        let mut target = crate::Profile::new("redis");
        target.id = id;
        w.parked.insert(
            slot,
            Box::new(Snapshot {
                temporary: None,
                key: name.into(),
                target,
                browsing: true,
                kind: "string".into(),
                ttl: 60,
                string: Some(crate::keys::string::Value::new(b"demo".to_vec(), 4096)),
                hash: None,
                members: None,
                edit: None,
                error: None,
                updated: None,
                started: std::time::Instant::now(),
                connection: None,
            }),
        );
        w.active = None;
        slot
    }
    #[test]
    fn identity_includes_owner_and_exact_key_bytes() {
        let mut w = Workspace::default();
        let first = put(&mut w, 1, "team:item");
        let second = put(&mut w, 2, "team:item");
        assert_ne!(first, second);
        assert_eq!(w.find(1, 0, "team:item"), Some(first.1));
        assert_eq!(w.find(1, 3, "team:item"), None);
        assert_eq!(w.find(1, 0, "team:Item"), None);
        assert_eq!(w.find(1, 0, "team:item "), None);
        assert_eq!(w.activate(1, 0, "team:item"), first);
        assert_eq!(w.count(1), 1);
        assert_eq!(w.count(2), 1);
        assert!(w.parked.contains_key(&second));
        assert!(!w.parked.contains_key(&first));
        assert_eq!(w.activate(1, 0, "team:item"), first);
    }
    #[test]
    fn many_key_tabs_preserve_snapshots_for_each_owner() {
        let mut w = Workspace::default();
        for id in 1..=3 {
            for i in 0..32 {
                put(&mut w, id, &i.to_string());
            }
            assert_eq!(w.count(id), 32);
        }
        w.activate(2, 0, "0");
        assert_eq!(w.count(2), 32);
        assert_eq!(w.find(1, 0, "0"), Some(1));
    }
}
