//! Shared vocabulary for the offline workbench template.

/// A workspace's primary content. Protocol details stay in the adapter.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Surface {
    /// Relational object browser and SQL editor.
    Relational,
    /// Key browser with type-specific previews.
    Keyspace,
    /// Topic based messaging.
    Messaging,
    /// Partitioned logs and message brokers.
    Queue,
    /// Container engine resources.
    Containers,
    /// Terminal and file transfer panel.
    Remote,
}

/// Public presentation metadata, without addresses or credentials.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Service {
    /// Stable identifier used for local routing.
    pub id: &'static str,
    /// Display name in the connection picker.
    pub label: &'static str,
    /// Primary workspace to display.
    pub surface: Surface,
}

/// Explicit transport choice for a database endpoint. No automatic fallback.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Transport {
    /// Verify both the certificate chain and the original host name.
    #[default]
    VerifiedTls,
    /// Plain TCP chosen by the user for this endpoint.
    Plaintext,
}

/// Local safeguards are independent of the server's permission checks.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Access {
    /// Reject typed modification requests.
    #[default]
    Protected,
    /// Delegate allowed operations to the authenticated server account.
    Account,
}

/// Preferences for one database profile. These do not apply to SSH.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct DatabaseOptions {
    /// The only transport the client may attempt for this profile.
    pub transport: Transport,
    /// Local gate for typed changes.
    pub access: Access,
}

/// Operation classes used by the local policy. They do not classify arbitrary SQL.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Action {
    /// Built-in, bounded reads under a restricted server identity.
    Browse,
    /// Send input to an interactive remote terminal.
    TerminalInput,
    /// Change a remote resource.
    Modify,
}
