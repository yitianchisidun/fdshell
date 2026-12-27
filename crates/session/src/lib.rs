//! Process-local session routing. A ticket is neither authentication nor a server grant.

pub mod grants;

use fdshell_contracts::{Access, Action, Surface};
use std::sync::Arc;

/// Opaque identity for one connection generation. Never persisted or recycled.
#[derive(Clone, Debug)]
pub struct Ticket(Arc<()>);

/// Local rejection before dispatch to a protocol adapter.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Rejection {
    /// The owning session has closed.
    Closed,
    /// The request belongs to another session or a previous connection.
    WrongSession,
    /// The operation is unavailable in this workspace.
    Denied,
}

impl std::fmt::Display for Rejection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Closed => "session closed",
            Self::WrongSession => "session changed",
            Self::Denied => "action unavailable",
        })
    }
}

impl std::error::Error for Rejection {}

/// A single owner checks queued actions immediately before dispatch.
pub struct Session {
    surface: Surface,
    access: Access,
    current: Option<Ticket>,
}

impl Session {
    /// Create a disconnected workspace.
    #[must_use]
    pub const fn new(surface: Surface) -> Self {
        Self {
            surface,
            access: Access::Protected,
            current: None,
        }
    }

    /// Change local database protection. A real change invalidates queued work.
    /// SSH terminal permissions are separate from database access.
    pub fn set_database_access(&mut self, access: Access) {
        if self.surface != Surface::Remote && self.access != access {
            self.close();
            self.access = access;
        }
    }

    /// Start a new routing generation after external verification and authentication.
    /// Existing tickets become invalid. This method does not establish a connection.
    #[must_use]
    pub fn activate(&mut self) -> Ticket {
        let ticket = Ticket(Arc::new(()));
        self.current = Some(ticket.clone());
        ticket
    }

    /// Invalidate all outstanding requests. Repeated calls are harmless.
    pub fn close(&mut self) {
        self.current = None;
    }

    /// Check a typed operation against the current generation and local policy.
    ///
    /// # Errors
    /// Rejects closed sessions, stale or foreign tickets, and unsupported actions.
    pub fn check(&self, ticket: &Ticket, action: Action) -> Result<(), Rejection> {
        let current = self.current.as_ref().ok_or(Rejection::Closed)?;
        if !Arc::ptr_eq(&current.0, &ticket.0) {
            return Err(Rejection::WrongSession);
        }
        match (self.surface, action) {
            (_, Action::Browse) | (Surface::Remote, Action::TerminalInput) => Ok(()),
            (
                Surface::Relational
                | Surface::Keyspace
                | Surface::Messaging
                | Surface::Queue
                | Surface::Containers,
                Action::Modify,
            ) if self.access == Access::Account => Ok(()),
            _ => Err(Rejection::Denied),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reconnect_invalidates_queued_input() {
        let mut session = Session::new(Surface::Remote);
        let old = session.activate();
        let new = session.activate();
        assert_eq!(
            session.check(&old, Action::TerminalInput),
            Err(Rejection::WrongSession)
        );
        assert_eq!(session.check(&new, Action::TerminalInput), Ok(()));
    }

    #[test]
    fn two_tabs_never_share_tickets() {
        let mut left = Session::new(Surface::Relational);
        let mut right = Session::new(Surface::Relational);
        let ticket = left.activate();
        let _right_ticket = right.activate();
        assert_eq!(
            right.check(&ticket, Action::Browse),
            Err(Rejection::WrongSession)
        );
    }

    #[test]
    fn repeated_close_stays_closed() {
        let mut session = Session::new(Surface::Keyspace);
        let ticket = session.activate();
        session.close();
        session.close();
        assert_eq!(
            session.check(&ticket, Action::Browse),
            Err(Rejection::Closed)
        );
    }

    #[test]
    fn access_changes_invalidate_tickets_and_never_elevate_ssh() {
        for surface in [
            Surface::Relational,
            Surface::Keyspace,
            Surface::Messaging,
            Surface::Queue,
            Surface::Containers,
        ] {
            let mut session = Session::new(surface);
            let old = session.activate();
            session.set_database_access(Access::Account);
            assert_eq!(session.check(&old, Action::Modify), Err(Rejection::Closed));
            let active = session.activate();
            assert_eq!(session.check(&active, Action::Modify), Ok(()));
            session.set_database_access(Access::Protected);
            assert_eq!(
                session.check(&active, Action::Modify),
                Err(Rejection::Closed)
            );
            let protected = session.activate();
            assert_eq!(
                session.check(&protected, Action::Modify),
                Err(Rejection::Denied)
            );
        }
        let mut ssh = Session::new(Surface::Remote);
        let ticket = ssh.activate();
        ssh.set_database_access(Access::Account);
        assert_eq!(ssh.check(&ticket, Action::Modify), Err(Rejection::Denied));
    }

    #[test]
    fn protected_databases_reject_terminal_input_and_changes() {
        for surface in [
            Surface::Relational,
            Surface::Keyspace,
            Surface::Messaging,
            Surface::Queue,
            Surface::Containers,
        ] {
            let mut session = Session::new(surface);
            let ticket = session.activate();
            assert_eq!(session.check(&ticket, Action::Browse), Ok(()));
            for action in [Action::TerminalInput, Action::Modify] {
                assert_eq!(session.check(&ticket, action), Err(Rejection::Denied));
            }
        }
    }
}
