//! One idle, read-only transport per attached client. The watch channel
//! identifies one grant on one profile revision. Never cache replies or secrets.
use super::{Permit, Scope, Session, State};
use crate::catalog;
use crate::keys::wire::{self, Link};
use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::sync::watch;

// A DM link owns a JVM. Allow a short sequence of pages to share one
// authenticated process without keeping one per idle agent.
const DM_IDLE: Duration = Duration::from_secs(3);
static DM_SLOT: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(1);

enum Transport {
    Redis(u32, Link),
    Sql(String, Box<catalog::Link>),
}

struct Idle {
    grant: watch::Receiver<State>,
    link: Transport,
    saved: Instant,
    until: Instant,
    _alarm: Alarm,
    _dm: Option<tokio::sync::SemaphorePermit<'static>>,
}

struct Alarm(tokio::task::JoinHandle<()>);
impl Drop for Alarm {
    fn drop(&mut self) {
        self.0.abort();
    }
}

#[derive(Default, Clone)]
pub(super) struct Cache(Arc<Mutex<Option<Idle>>>);
impl Cache {
    pub(super) fn reset(&self) {
        if let Ok(mut slot) = self.0.lock() {
            *slot = None;
        }
    }
    pub(super) fn clear_for(&self, tx: &watch::Sender<State>) {
        if let Ok(mut slot) = self.0.lock()
            && slot
                .as_ref()
                .is_some_and(|v| v.grant.same_channel(&tx.subscribe()))
        {
            *slot = None;
        }
    }
}

pub(in crate::mcp) struct ReadLease {
    cache: Cache,
    grant: watch::Receiver<State>,
    scope: Scope,
    dm_schema: Option<Arc<std::sync::OnceLock<String>>>,
}

impl Session {
    #[cfg(test)]
    pub(in crate::mcp) fn idle_dm_pid(&self) -> Option<u32> {
        let slot = self.1.0.lock().ok()?;
        let Transport::Sql(_, c) = &slot.as_ref()?.link else {
            return None;
        };
        let catalog::Link::Dm(c) = c.as_ref() else {
            return None;
        };
        c.process_id()
    }
    pub(in crate::mcp) fn reads(&self, permit: &Permit) -> ReadLease {
        ReadLease {
            cache: self.1.clone(),
            grant: permit.rx.clone(),
            scope: permit.scope,
            dm_schema: permit.dm_schema.clone(),
        }
    }
}

tokio::task_local! {
    // Limited to the current tool future. Spawned jobs and other clients do not inherit it.
    static CURRENT: ReadLease;
}

impl ReadLease {
    pub(in crate::mcp) async fn run<F: std::future::Future>(self, task: F) -> F::Output {
        CURRENT.scope(self, task).await
    }
    fn left(&self) -> Duration {
        if matches!(
            self.scope,
            Scope::Get | Scope::Inspect | Scope::Query | Scope::RedisBrowse | Scope::SqlCatalog
        ) && self.grant.has_changed().is_ok()
            && let State::Allowed(scopes, window) = &*self.grant.borrow()
            && scopes.contains(&self.scope)
        {
            return window.left();
        }
        Duration::ZERO
    }
    fn take(&self) -> Option<(Transport, Duration)> {
        let mut slot = self.cache.0.lock().ok()?;
        if self.left().is_zero() || !slot.as_ref()?.grant.same_channel(&self.grant) {
            return None;
        }
        let Idle {
            link, until, saved, ..
        } = slot.take()?;
        if Instant::now() >= until {
            return None;
        }
        Some((link, saved.elapsed()))
    }
    pub(in crate::mcp) async fn connect(
        p: &crate::Profile,
        password: &str,
    ) -> Result<Link, &'static str> {
        if let Ok(Some((Transport::Redis(db, link), _))) = CURRENT.try_with(Self::take)
            && db == p.db_index()
            && !link.closed()
        {
            link.begin_batch();
            return Ok(link);
        }
        wire::connect(p, password).await
    }
    pub(in crate::mcp) async fn sql(
        p: &crate::Profile,
        password: &str,
    ) -> Result<catalog::Link, &'static str> {
        // A MySQL directory request can use the same grant as a query but
        // deliberately connects without selecting the configured database.
        if let Ok(Some((Transport::Sql(database, mut link),idle))) = CURRENT.try_with(Self::take)
            && database == p.database
            // Check a long-idle socket before handing it to a request. A
            // failed health check can reconnect without replaying any SQL.
            && (idle<Duration::from_secs(15) || catalog::alive(&mut link).await)
        {
            return Ok(*link);
        }
        crate::adapter::sql_link(p, password).await
    }
    /// Only for table operations on a request-local profile. Directory and
    /// clock probes never establish the target of a subsequent write.
    pub(in crate::mcp) async fn table_sql(
        p: &mut crate::Profile,
        password: &str,
    ) -> Result<catalog::Link, &'static str> {
        if p.database.is_empty() {
            match p.driver.as_str() {
                "postgres" => p.database = "postgres".into(),
                "dm" => {
                    let pin = CURRENT
                        .try_with(|lease| lease.dm_schema.clone())
                        .ok()
                        .flatten()
                        .ok_or(super::DENIED)?;
                    if let Some(name) = pin.get() {
                        p.database.clone_from(name);
                    } else {
                        let mut c = catalog::dm::Session::open(p, password).await?;
                        let name = c.current_schema().await?;
                        // Two simultaneous first requests may see different login
                        // defaults. Only the winning schema is authorized.
                        if pin.get_or_init(|| name.clone()) != &name {
                            return Err(super::DENIED);
                        }
                        p.database.clone_from(&name);
                        c.schema = name;
                        return Ok(catalog::Link::Dm(c));
                    }
                }
                _ => return Err(super::DENIED),
            }
        }
        Self::sql(p, password).await
    }
    pub(in crate::mcp) fn release_sql(p: &crate::Profile, link: catalog::Link) {
        if let catalog::Link::Dm(c) = &link
            && (p.database.is_empty() || c.schema != p.database)
        {
            return;
        }
        Self::save(Transport::Sql(p.database.clone(), Box::new(link)));
    }
    // Only after a complete successful, stateless read. Errors and cancellation
    // drop the owned link, and WATCH/SET always use a separate connection.
    pub(in crate::mcp) fn release(p: &crate::Profile, link: Link) {
        if !link.closed() {
            Self::save(Transport::Redis(p.db_index(), link));
        }
    }
    fn save(link: Transport) {
        let _ = CURRENT.try_with(|lease| {
            let Ok(mut slot) = lease.cache.0.lock() else {
                return;
            };
            let left = lease.left();
            if left.is_zero() {
                return;
            }
            let dm=if matches!(&link, Transport::Sql(_, c) if matches!(c.as_ref(), catalog::Link::Dm(_))) {
                let Ok(permit)=DM_SLOT.try_acquire() else {return;};
                Some(permit)
            }else{None};
            let until = Instant::now() + if dm.is_some(){left.min(DM_IDLE)}else{left};
            let weak = Arc::downgrade(&lease.cache.0);
            let alarm = Alarm(tokio::spawn(async move {
                tokio::time::sleep_until(until.into()).await;
                if let Some(cache) = weak.upgrade()
                    && let Ok(mut slot) = cache.lock()
                    && slot.as_ref().is_some_and(|v| v.until <= Instant::now())
                {
                    *slot = None;
                }
            }));
            *slot = Some(Idle {
                grant: lease.grant.clone(),
                link,
                saved: Instant::now(),
                until,
                _alarm: alarm,
                _dm:dm,
            });
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn browsing_needs_a_live_matching_grant_and_never_caches_writes() {
        let ttl = super::super::Window::new(Duration::from_secs(60));
        for scope in [
            Scope::RedisBrowse,
            Scope::SqlCatalog,
            Scope::Query,
            Scope::Get,
            Scope::Inspect,
            Scope::SqlManage,
            Scope::Set,
            Scope::Update,
        ] {
            let (tx, grant) = watch::channel(State::Allowed(vec![scope], ttl));
            let lease = ReadLease {
                cache: Cache::default(),
                grant,
                scope,
                dm_schema: None,
            };
            if scope.read() {
                assert!(lease.left() > Duration::from_secs(55));
                assert!(lease.left() <= Duration::from_secs(60));
            } else {
                assert!(lease.left().is_zero());
            }
            tx.send_replace(State::Allowed(vec![], ttl));
            assert!(lease.left().is_zero());
            tx.send_replace(State::Blocked);
            assert!(lease.left().is_zero());
            tx.send_replace(State::Allowed(vec![scope], ttl));
            drop(tx);
            assert!(lease.left().is_zero());
        }
    }
}
