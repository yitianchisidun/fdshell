//! In-memory MCP policy, evaluated by the trusted desktop before dispatch.
//! Pairing, resource resolution, approval and execution are separate boundaries.
//! Never derive an identity or operation class from a caller's self-description.

use super::{Action, Rejection, Session, Surface, Ticket};
use std::time::{Duration, Instant, SystemTime};

/// Local identifiers resolved by the desktop. Zero is reserved for unpaired targets.
#[derive(Clone, Copy, Eq, PartialEq)]
pub struct Binding {
    /// A verified pairing generation, invalidated on re-pairing.
    pub client: u64,
    /// Stable profile ID. Target or trust changes must also close the session.
    pub connection: u64,
}

/// A trusted, typed operation. SQL and task IDs refer to immutable catalog entries
/// binding exact scopes, templates and parameter constraints. Zero is invalid.
/// There is no raw SQL, terminal input, shell command or wildcard operation.
#[derive(Eq, PartialEq)]
pub enum Capability {
    /// Read an approved SQL projection.
    SqlRead(u64),
    /// Propose one typed SQL modification.
    SqlWrite(u64),
    /// Inspect one key. The grant holds a literal byte prefix, the request a full key.
    RedisRead(u32, Vec<u8>),
    /// Propose a change to one key in the designated database and prefix.
    RedisWrite(u32, Vec<u8>),
    /// Read bounded host metrics.
    HostStatus,
    /// Read one specific remote file using its canonical absolute path.
    FileRead(String),
    /// Propose writing one specific remote file. Read permission is separate.
    FileWrite(String),
    /// Propose one pre-registered host task.
    Task(u64),
}

impl Capability {
    fn operation(&self) -> (Surface, Action, Decision) {
        use Capability::*;
        match self {
            SqlRead(_) => (Surface::Relational, Action::Browse, Decision::Read),
            SqlWrite(_) => (Surface::Relational, Action::Modify, Decision::ConfirmEach),
            RedisRead(..) => (Surface::Keyspace, Action::Browse, Decision::Read),
            RedisWrite(..) => (Surface::Keyspace, Action::Modify, Decision::ConfirmEach),
            HostStatus | FileRead(_) => (Surface::Remote, Action::Browse, Decision::Read),
            // Browse checks SSH session liveness only. These separate typed
            // operations never confer terminal input or database permissions.
            FileWrite(_) | Task(_) => (Surface::Remote, Action::Browse, Decision::ConfirmEach),
        }
    }

    fn valid(&self) -> bool {
        use Capability::*;
        match self {
            SqlRead(id) | SqlWrite(id) | Task(id) => *id != 0,
            RedisRead(_, prefix) | RedisWrite(_, prefix) => {
                !prefix.is_empty() && prefix.len() <= 1024
            }
            HostStatus => true,
            FileRead(path) | FileWrite(path) => {
                path.len() <= 4096
                    && !path.contains('\\')
                    && !path.chars().any(char::is_control)
                    && path.strip_prefix('/').is_some_and(|rest| {
                        rest.split('/').all(|part| !matches!(part, "" | "." | ".."))
                    })
            }
        }
    }

    fn covers(&self, request: &Self) -> bool {
        use Capability::*;
        match (self, request) {
            (RedisRead(db, prefix), RedisRead(target, key))
            | (RedisWrite(db, prefix), RedisWrite(target, key)) => {
                db == target && key.starts_with(prefix)
            }
            _ => self == request,
        }
    }
}

/// A policy result, never an execution permit. Recheck at the point of use.
#[must_use]
#[derive(Debug, Default, Eq, PartialEq)]
pub enum Decision {
    /// No matching active authorization.
    #[default]
    Denied,
    /// Only a bounded, server-authorized read may proceed.
    Read,
    /// Require a separate local, one-use approval bound to the exact request.
    ConfirmEach,
}

struct Grant {
    binding: Binding,
    ticket: Ticket,
    capability: Capability,
    issued: Instant,
    wall_time: SystemTime,
    lifetime: Duration,
}

/// One revocable grant slot per approved capability. Empty slots deny all access.
/// Keep slots in the desktop owner and revoke on lock, unpair or loss of trust.
#[derive(Default)]
pub struct GrantSlot(Option<Grant>);

impl GrantSlot {
    /// Replace the slot after explicit desktop consent. Invalid replacements
    /// invalidate the old grant. The maximum lifetime is fifteen minutes.
    ///
    /// # Errors
    /// Rejects missing identities, invalid scopes, incompatible or read-only
    /// sessions, stale tickets and lifetimes outside 1–900 seconds.
    pub fn replace(
        &mut self,
        binding: Binding,
        session: &Session,
        ticket: &Ticket,
        capability: Capability,
        lifetime: Duration,
    ) -> Result<(), Rejection> {
        self.revoke();
        let (surface, action, _) = capability.operation();
        if binding.client == 0
            || binding.connection == 0
            || surface != session.surface
            || !(Duration::from_secs(1)..=Duration::from_secs(900)).contains(&lifetime)
            || !capability.valid()
        {
            return Err(Rejection::Denied);
        }
        session.check(ticket, action)?;
        self.0 = Some(Grant {
            binding,
            ticket: ticket.clone(),
            capability,
            issued: Instant::now(),
            wall_time: SystemTime::now(),
            lifetime,
        });
        Ok(())
    }

    /// Invalidate this slot immediately, including for future queued checks.
    pub fn revoke(&mut self) {
        self.0 = None;
    }

    /// Check an operation using the authenticated peer and current connection.
    /// The file adapter must resolve links and verify file identity again at
    /// open time. A lexical path check alone cannot prevent replacement races.
    pub fn check(&self, binding: Binding, session: &Session, request: &Capability) -> Decision {
        let Some(grant) = &self.0 else {
            return Decision::Denied;
        };
        let (surface, action, decision) = request.operation();
        if grant.binding != binding
            || session.surface != surface
            || grant.issued.elapsed() >= grant.lifetime
            // Also expire across system sleep and fail closed on a clock rollback.
            || !grant.wall_time.elapsed().is_ok_and(|elapsed| elapsed < grant.lifetime)
            || session.check(&grant.ticket, action).is_err()
            || !request.valid()
            || !grant.capability.covers(request)
        {
            return Decision::Denied;
        }
        decision
    }
}

#[cfg(test)]
mod tests {
    use super::Capability::*;
    use super::Decision::*;
    use super::*;
    use fdshell_contracts::Access;

    const PAIR: Binding = Binding {
        client: 11,
        connection: 2,
    };
    const TTL: Duration = Duration::from_secs(60);

    #[test]
    fn bindings_session_and_revocation_are_independent() -> Result<(), Rejection> {
        let mut owner = Session::new(Surface::Relational);
        let ticket = owner.activate();
        let mut slot = GrantSlot::default();
        let request = SqlRead(1);
        assert_eq!(slot.check(PAIR, &owner, &request), Denied);
        slot.replace(PAIR, &owner, &ticket, SqlRead(1), TTL)?;
        assert_eq!(slot.check(PAIR, &owner, &request), Read);
        for other in [
            Binding { client: 12, ..PAIR },
            Binding {
                connection: 3,
                ..PAIR
            },
        ] {
            assert_eq!(slot.check(other, &owner, &request), Denied);
        }
        assert_eq!(slot.check(PAIR, &owner, &SqlRead(2)), Denied);
        assert_eq!(slot.check(PAIR, &owner, &SqlWrite(1)), Denied);
        let next = owner.activate();
        assert_eq!(slot.check(PAIR, &owner, &request), Denied);
        slot.replace(PAIR, &owner, &next, SqlRead(1), TTL)?;
        slot.revoke();
        assert_eq!(slot.check(PAIR, &owner, &request), Denied);
        Ok(())
    }

    #[test]
    fn writes_require_unprotected_session_and_confirmation_every_time() -> Result<(), Rejection> {
        for (surface, capability) in [
            (Surface::Relational, SqlWrite(3)),
            (Surface::Keyspace, RedisWrite(2, b"shop:".to_vec())),
        ] {
            let mut owner = Session::new(surface);
            let ticket = owner.activate();
            let mut slot = GrantSlot::default();
            let permission = || match surface {
                Surface::Keyspace => RedisWrite(2, b"shop:".to_vec()),
                _ => SqlWrite(3),
            };
            assert_eq!(
                slot.replace(PAIR, &owner, &ticket, permission(), TTL),
                Err(Rejection::Denied)
            );
            owner.set_database_access(Access::Account);
            let active = owner.activate();
            slot.replace(PAIR, &owner, &active, permission(), TTL)?;
            for _ in 0..2 {
                assert_eq!(slot.check(PAIR, &owner, &capability), ConfirmEach);
            }
            owner.set_database_access(Access::Protected);
            assert_eq!(slot.check(PAIR, &owner, &capability), Denied);
        }
        Ok(())
    }

    #[test]
    fn redis_checks_binary_prefix_and_logical_database() -> Result<(), Rejection> {
        let mut owner = Session::new(Surface::Keyspace);
        let ticket = owner.activate();
        let mut slot = GrantSlot::default();
        slot.replace(PAIR, &owner, &ticket, RedisRead(0, b"a:".to_vec()), TTL)?;
        assert_eq!(
            slot.check(PAIR, &owner, &RedisRead(0, b"a:\xff".to_vec())),
            Read
        );
        for other in [
            RedisRead(0, b"ab:".to_vec()),
            RedisRead(1, b"a:b".to_vec()),
            RedisWrite(0, b"a:b".to_vec()),
            HostStatus,
        ] {
            assert_eq!(slot.check(PAIR, &owner, &other), Denied);
        }
        assert!(
            slot.replace(PAIR, &owner, &ticket, RedisRead(0, Vec::new()), TTL)
                .is_err()
        );
        assert_eq!(
            slot.check(PAIR, &owner, &RedisRead(0, b"a:b".to_vec())),
            Denied
        );
        Ok(())
    }

    #[test]
    fn host_status_file_permissions_and_tasks_are_separate() -> Result<(), Rejection> {
        let mut owner = Session::new(Surface::Remote);
        let ticket = owner.activate();
        let mut slot = GrantSlot::default();
        let path = "/srv/file";
        slot.replace(PAIR, &owner, &ticket, HostStatus, TTL)?;
        assert_eq!(slot.check(PAIR, &owner, &HostStatus), Read);
        assert_eq!(slot.check(PAIR, &owner, &FileRead(path.into())), Denied);
        for bad in [
            "/",
            "../file",
            "/srv/../file",
            "/srv//file",
            "/srv/./file",
            "/srv/file\0",
        ] {
            assert!(
                slot.replace(PAIR, &owner, &ticket, FileRead(bad.into()), TTL)
                    .is_err()
            );
        }
        slot.replace(PAIR, &owner, &ticket, FileRead(path.into()), TTL)?;
        assert_eq!(slot.check(PAIR, &owner, &FileRead(path.into())), Read);
        assert_eq!(
            slot.check(PAIR, &owner, &FileRead("/srv/file2".into())),
            Denied
        );
        assert_eq!(slot.check(PAIR, &owner, &FileWrite(path.into())), Denied);
        slot.replace(PAIR, &owner, &ticket, FileWrite(path.into()), TTL)?;
        assert_eq!(
            slot.check(PAIR, &owner, &FileWrite(path.into())),
            ConfirmEach
        );
        assert_eq!(slot.check(PAIR, &owner, &Task(3)), Denied);
        slot.replace(PAIR, &owner, &ticket, Task(3), TTL)?;
        assert_eq!(slot.check(PAIR, &owner, &Task(3)), ConfirmEach);
        assert_eq!(slot.check(PAIR, &owner, &Task(4)), Denied);
        Ok(())
    }

    #[test]
    fn lifetimes_are_bounded_and_expire_without_timers() -> Result<(), Rejection> {
        let mut owner = Session::new(Surface::Remote);
        let ticket = owner.activate();
        let mut slot = GrantSlot::default();
        for duration in [Duration::ZERO, Duration::from_secs(901)] {
            assert!(
                slot.replace(PAIR, &owner, &ticket, HostStatus, duration)
                    .is_err()
            );
        }
        slot.replace(PAIR, &owner, &ticket, HostStatus, TTL)?;
        slot.0.as_mut().ok_or(Rejection::Denied)?.issued -= TTL;
        assert_eq!(slot.check(PAIR, &owner, &HostStatus), Denied);
        slot.replace(PAIR, &owner, &ticket, HostStatus, TTL)?;
        slot.0.as_mut().ok_or(Rejection::Denied)?.wall_time -= TTL;
        assert_eq!(slot.check(PAIR, &owner, &HostStatus), Denied);
        Ok(())
    }
}
