//! Cross-crate wiring checks for the four planned workspaces.

use fdshell_catalog::SERVICES;
use fdshell_contracts::{Access, Action, DatabaseOptions, Transport};
use fdshell_session::{Rejection, Session};

#[test]
fn transport_and_access_are_independent_per_profile() {
    let first = DatabaseOptions::default();
    assert_eq!(first.transport, Transport::VerifiedTls);
    let second = DatabaseOptions {
        transport: Transport::Plaintext,
        ..first
    };
    assert_eq!(second.access, Access::Protected);
    let third = DatabaseOptions {
        access: Access::Account,
        ..first
    };
    assert_eq!(third.transport, Transport::VerifiedTls);
    assert_eq!(first.access, Access::Protected);
}

#[test]
fn only_ssh_accepts_terminal_input_and_changes_default_to_denied() {
    for service in SERVICES {
        let mut session = Session::new(service.surface);
        let ticket = session.activate();
        let expected = if service.id == "ssh" {
            Ok(())
        } else {
            Err(Rejection::Denied)
        };
        assert_eq!(session.check(&ticket, Action::TerminalInput), expected);
        assert_eq!(
            session.check(&ticket, Action::Modify),
            Err(Rejection::Denied)
        );
    }
}
