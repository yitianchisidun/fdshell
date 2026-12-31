//! Persistent profiles carry only opaque, individually protected credentials.
use crate::storage::ProtectedPassword;
use fdshell_catalog::{Category, SERVICES};
use serde::{Deserialize, Serialize};
use std::net::IpAddr;
use zeroize::Zeroizing;

mod docker_endpoint;
pub(crate) use docker_endpoint::DockerTransport;

/// UI metadata only. It never participates in authentication or authorization.
#[derive(Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Environment {
    Dev,
    Test,
    Prod,
}
impl Environment {
    pub(crate) fn label(self) -> &'static str {
        crate::locale::localize(match self {
            Self::Dev => "开发",
            Self::Test => "测试",
            Self::Prod => "生产",
        })
    }
}

#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum SshAuth {
    // Existing profiles use their login password when supplied, or the
    // Windows OpenSSH defaults when the password is empty.
    Auto,
    IdentityFile(String),
    Agent,
}

#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct SshSettings {
    pub auth: SshAuth,
    pub connect_timeout: u32,
    pub keepalive: u32,
}

impl SshSettings {
    // Leave time for authentication within the short-lived askpass ticket.
    pub const TIMEOUT: std::ops::RangeInclusive<u32> = 1..=15;
    pub const KEEPALIVE: std::ops::RangeInclusive<u32> = 0..=3600;
    pub const DEFAULT: Self = Self {
        auth: SshAuth::Auto,
        connect_timeout: 10,
        keepalive: 15,
    };
}

#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct Profile {
    pub id: u64,
    pub driver: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub environment: Option<Environment>,
    pub host: String,
    pub port: u16,
    pub user: String,
    pub database: String,
    pub folder: String,
    pub tls: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    docker_ssh: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub dm_keystore: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ssh: Option<Box<SshSettings>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ssh_pin: Option<Box<crate::adapter::host::Pin>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    dm_password: Option<ProtectedPassword>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mqtt: Option<Box<crate::mqtt::Settings>>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub management: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub rocket_proxy: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub rocket_ns: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub rocket_topic: String,
    pub protect: bool,
    #[serde(default)]
    pub mcp_access: bool,
    // Additional ceiling for agents. Old profiles keep their existing policy.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub mcp_read_only: bool,
    // Accept old vaults, never re-enable or persist local command recording.
    #[serde(default, rename = "audit_commands", skip_serializing)]
    _legacy_audit: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    saved_password: Option<ProtectedPassword>,
}

pub(crate) fn port(driver: &str) -> u16 {
    match driver {
        "ssh" => 22,
        "mysql" => 3306,
        "postgres" => 5432,
        "dm" => 5236,
        "redis" => 6379,
        "mqtt" => 8883,
        "docker" => 2376,
        "kafka" => 9092,
        "rocketmq" => 9876,
        "rabbitmq" => 5671,
        _ => 0,
    }
}
fn host_valid(value: &str) -> bool {
    value.parse::<IpAddr>().is_ok()
        || (value.len() <= 253
            && value.split('.').all(|part| {
                !part.is_empty()
                    && part.len() <= 63
                    && !part.starts_with('-')
                    && !part.ends_with('-')
                    && part.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
            }))
}
pub(crate) const DM_STORE_PATH: &str = "请选择本机的 .keystore 文件。";
pub(crate) const SSH_KEY_PATH: &str = "请选择本机 SSH 私钥文件，路径不能包含 % 或环境变量。";

// Check the spelling without touching the filesystem. Loading the vault must
// still work if the user has moved or unplugged the drive.
fn dm_store_path(path: &str) -> bool {
    path.ends_with(r"\.keystore") && local_file_path(path)
}
fn local_file_path(path: &str) -> bool {
    let bytes = path.as_bytes();
    bytes.len() <= 32767
        && bytes.first().is_some_and(u8::is_ascii_alphabetic)
        && bytes.get(1..3) == Some(b":\\")
        && path[3..].split('\\').all(|part| {
            if part.is_empty()
                || part.ends_with([' ', '.'])
                || part
                    .chars()
                    .any(|c| c.is_control() || r#"<>:"/|?*"#.contains(c))
            {
                return false;
            }
            let device = part
                .split('.')
                .next()
                .unwrap_or("")
                .trim_end()
                .to_ascii_uppercase();
            !matches!(device.as_str(), "NUL" | "AUX" | "CON" | "PRN")
                && !device
                    .strip_prefix("COM")
                    .or_else(|| device.strip_prefix("LPT"))
                    .is_some_and(|n| n.chars().count() == 1 && "0123456789¹²³".contains(n))
        })
}
impl Profile {
    pub fn new(driver: &str) -> Self {
        Self {
            id: 0,
            driver: driver.into(),
            name: String::new(),
            environment: None,
            host: String::new(),
            port: port(driver),
            user: String::new(),
            database: if driver == "rabbitmq" {
                "/".into()
            } else {
                String::new()
            },
            folder: String::new(),
            tls: true,
            docker_ssh: false,
            dm_keystore: String::new(),
            ssh: None,
            ssh_pin: None,
            dm_password: None,
            management: String::new(),
            rocket_proxy: false,
            rocket_ns: String::new(),
            rocket_topic: String::new(),
            mqtt: (driver == "mqtt").then(Box::default),
            protect: true,
            mcp_access: false,
            mcp_read_only: false,
            _legacy_audit: false,
            saved_password: None,
        }
    }

    pub(crate) fn ssh_settings(&self) -> &SshSettings {
        static DEFAULT: SshSettings = SshSettings::DEFAULT;
        self.ssh.as_deref().unwrap_or(&DEFAULT)
    }

    pub(crate) fn ssh_key_only(&self) -> bool {
        self.ssh_settings().auth != SshAuth::Auto
    }

    // Moving an entry in the local tree doesn't change its open server session.
    pub fn same_target(&self, other: &Self) -> bool {
        if self.folder == other.folder {
            return self == other;
        }
        let mut snapshot = self.clone();
        snapshot.folder.clone_from(&other.folder);
        snapshot == *other
    }
    pub fn redis_scope(&self, base: &Self) -> bool {
        if self.driver != "redis" || !self.valid() {
            return false;
        }
        let mut p = self.clone();
        p.database.clone_from(&base.database);
        p.same_target(base)
    }
    pub fn db_index(&self) -> u32 {
        self.database.parse().unwrap_or_default()
    }
    pub(crate) fn topic_binding(&self) -> String {
        format!(
            "fdshell/topics/v1/{:?}/{}",
            self.mqtt.as_ref().map(|m| &m.client),
            self.password_binding()
        )
    }

    fn password_binding(&self) -> String {
        if self.docker_ssh() {
            // Keep the SSH account and host-key binding in a separate credential domain.
            let key = self
                .ssh_pin
                .as_ref()
                .map(|pin| pin.digest())
                .unwrap_or_default();
            return format!(
                "fdshell/docker-ssh/v1/{}/{}/{key}/{}/{}/{}",
                self.id, self.tls, self.host, self.port, self.user
            );
        }
        if self.driver == "ssh"
            && let Some(pin) = &self.ssh_pin
        {
            return format!(
                "fdshell/ssh/v2/{}/{}/{}/{}/{}",
                self.id,
                pin.digest(),
                self.host,
                self.port,
                self.user
            );
        }
        // Keep v1 for 0.1.35 profiles. Moving a configured DM credential
        // to a different trust store or plaintext requires fresh consent.
        if self.driver == "dm" && self.tls && !self.dm_keystore.is_empty() {
            use base64::Engine as _;
            use sha2::{Digest, Sha256};
            let store = base64::engine::general_purpose::URL_SAFE_NO_PAD
                .encode(Sha256::digest(self.dm_keystore.as_bytes()));
            return format!(
                "fdshell/dm-tls/v1/{store}/{}/{}/{}/{}",
                self.id, self.host, self.port, self.user
            );
        }
        if self.driver == "docker" {
            return format!(
                "fdshell/docker/v1/{}/{}/{}/{}",
                self.id, self.tls, self.host, self.port
            );
        }
        if self.queue() {
            let legacy = format!(
                "fdshell/queue/v1/{}/{}/{}/{}/{}/{}/{}/{}/{}",
                self.management,
                self.id,
                self.driver,
                self.host,
                self.port,
                self.tls,
                self.database.len(),
                self.database,
                self.user
            );
            if self.rocket_proxy || !self.rocket_ns.is_empty() {
                return format!(
                    "fdshell/queue/v2/{}/{}/{}/{}",
                    self.rocket_proxy,
                    self.rocket_ns.len(),
                    self.rocket_ns,
                    legacy
                );
            }
            return legacy;
        }
        if let Some(m) = &self.mqtt {
            use base64::Engine as _;
            use sha2::{Digest, Sha256};
            let ca = base64::engine::general_purpose::URL_SAFE_NO_PAD
                .encode(Sha256::digest(m.ca.as_bytes()));
            return format!(
                "fdshell/mqtt/v1/{ca}/{}/{}/{}/{}/{}/{}/{}/{}",
                self.id,
                self.host,
                self.port,
                self.tls,
                m.ws,
                m.v5,
                m.path.len(),
                m.path.clone() + &self.user
            );
        }
        // Valid driver and host names cannot contain '/', and the user is last.
        format!(
            "fdshell/password/v1/{}/{}/{}/{}/{}",
            self.id, self.driver, self.host, self.port, self.user
        )
    }

    pub(crate) fn sync_workspace(&mut self, original: &Self) -> bool {
        if !matches!(self.driver.as_str(), "mysql" | "postgres" | "dm") {
            return false;
        }
        // Do not carry a hidden previous server's database into a new target.
        // Reverting every endpoint field restores the original selection.
        let same = self.id == original.id
            && self.driver == original.driver
            && self.host == original.host
            && self.port == original.port
            && self.user == original.user;
        if same {
            self.database.clone_from(&original.database);
        } else {
            self.database.clear();
        }
        !same && !original.database.is_empty()
    }

    pub(crate) fn protected_mut(&mut self) -> Option<&mut ProtectedPassword> {
        self.saved_password.as_mut()
    }
    pub(crate) fn identity_mut(&mut self) -> Option<&mut ProtectedPassword> {
        if self.driver == "dm" {
            self.dm_password.as_mut()
        } else {
            self.mqtt.as_mut()?.identity.as_mut()
        }
    }
    fn dm_binding(&self) -> String {
        format!(
            "fdshell/dm-store/v1/{}/{}/{}",
            self.dm_keystore.len(),
            self.dm_keystore,
            self.password_binding()
        )
    }
    pub(crate) fn dm_store_valid(&self) -> bool {
        self.driver == "dm" && self.tls && dm_store_path(&self.dm_keystore)
    }
    pub(crate) fn has_dm_store_pass(&self) -> bool {
        self.dm_store_valid()
            && self
                .dm_password
                .as_ref()
                .is_some_and(|v| v.bound_to(&self.dm_binding()))
    }
    pub(crate) fn dm_store_pass(&self) -> Result<Zeroizing<String>, &'static str> {
        if !self.dm_store_valid() {
            return Err(DM_STORE_PATH);
        }
        self.dm_password
            .as_ref()
            .ok_or("请填写密钥库密码。")?
            .open(&self.dm_binding())
    }
    pub(crate) fn set_dm_store_pass(&mut self, pass: &str) -> Result<(), &'static str> {
        if pass.is_empty() {
            self.dm_password = None;
        } else if self.dm_store_valid() {
            self.dm_password = Some(ProtectedPassword::seal(self.dm_binding(), pass)?);
        } else {
            return Err(DM_STORE_PATH);
        }
        Ok(())
    }
    // Called by the adapter before opening JDBC. Reject mapped network drives
    // and reparse points in *each* component before traversing their children.
    pub(crate) fn verify_dm_keystore(&self) -> Result<(), &'static str> {
        if !self.dm_store_valid() {
            return Err(DM_STORE_PATH);
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt as _;
            use winsafe::co::DRIVE;
            let drive = &self.dm_keystore[..3];
            if !matches!(
                winsafe::GetDriveType(Some(drive)),
                DRIVE::FIXED | DRIVE::REMOVABLE | DRIVE::RAMDISK | DRIVE::CDROM
            ) {
                return Err(DM_STORE_PATH);
            }
            let mut path = std::path::PathBuf::from(drive);
            for part in self.dm_keystore[3..].split('\\') {
                path.push(part);
                let meta = path.symlink_metadata().map_err(|_| DM_STORE_PATH)?;
                if meta.file_attributes() & 0x400 != 0
                    || (path.as_os_str() == self.dm_keystore.as_str() && !meta.is_file())
                {
                    return Err(DM_STORE_PATH);
                }
            }
            Ok(())
        }
        #[cfg(not(windows))]
        Err(DM_STORE_PATH)
    }
    fn identity_binding(&self) -> String {
        format!("client-pem/{}", self.password_binding())
    }
    pub fn identity_valid(&self) -> bool {
        self.mqtt
            .as_ref()
            .and_then(|s| s.identity.as_ref())
            .is_none_or(|id| {
                self.driver == "mqtt" && self.tls && id.bound_to(&self.identity_binding())
            })
    }
    pub fn identity(&self) -> Result<Option<Zeroizing<String>>, &'static str> {
        self.mqtt
            .as_ref()
            .and_then(|s| s.identity.as_ref())
            .map(|id| id.open(&self.identity_binding()))
            .transpose()
    }
    pub fn set_identity(&mut self, pem: &str) -> Result<(), &'static str> {
        if self.driver != "mqtt" || !self.tls || !host_valid(&self.host) || self.port == 0 {
            return Err(crate::mqtt::INVALID);
        }
        let binding = self.identity_binding();
        self.mqtt.as_mut().ok_or(crate::mqtt::INVALID)?.identity =
            Some(ProtectedPassword::seal(binding, pem)?);
        Ok(())
    }
    pub(crate) fn credential_target(&self) -> String {
        // Include transport policy without changing historical vault bindings.
        format!("{}/{}", self.tls, self.password_binding())
    }
    pub(crate) fn restore_credential(&mut self, original: &Self) {
        if !self.ssh_key_only()
            && self.id == original.id
            && self.saved_password != original.saved_password
        {
            self.saved_password.clone_from(&original.saved_password);
        }
    }
    pub fn has_password(&self) -> bool {
        self.saved_password.as_ref().is_some_and(|saved| {
            !self.ssh_key_only()
                && port(&self.driver) != 0
                && saved.bound_to(&self.password_binding())
        })
    }

    pub fn set_password(&mut self, password: &str) -> Result<(), &'static str> {
        if password.is_empty() {
            self.saved_password = None;
        } else {
            if self.ssh_key_only() || port(&self.driver) == 0 {
                return Err("该连接类型不支持保存密码。");
            }
            if !host_valid(&self.host) || self.port == 0 || self.user.len() > 256 {
                return Err("目标无效，请编辑连接。");
            }
            self.saved_password = Some(ProtectedPassword::seal(self.password_binding(), password)?);
        }
        Ok(())
    }

    pub fn password(&self) -> Result<Zeroizing<String>, &'static str> {
        match &self.saved_password {
            Some(_) if self.ssh_key_only() => Err("该连接类型不支持保存密码。"),
            Some(saved) => saved.open(&self.password_binding()),
            None => Ok(Zeroizing::default()),
        }
    }

    pub fn label(&self) -> &'static str {
        SERVICES
            .iter()
            .find(|svc| svc.id == self.driver)
            .map_or("?", |s| s.label)
    }
    /// Use the saved transport exactly as configured. Never change a TLS
    /// connection to plaintext after a failed handshake. Docker uses mTLS,
    /// a fixed local pipe or an explicitly configured SSH transport.
    pub fn mcp_endpoint(&self) -> bool {
        self.mcp_access
            && (!self.docker_ssh || self.driver == "docker")
            && match self.driver.as_str() {
                "ssh" => self.tls,
                "docker" if self.docker_ssh() => self.validation_error().is_none(),
                "docker" => self.tls || self.docker_pipe(),
                "mysql" | "postgres" | "dm" | "redis" | "mqtt" | "kafka" | "rocketmq"
                | "rabbitmq" => true,
                _ => false,
            }
    }
    pub fn mcp_unencrypted(&self) -> bool {
        self.mcp_endpoint() && !self.tls && self.driver != "docker"
    }
    pub fn mcp_protected(&self) -> bool {
        self.protect || self.mcp_read_only
    }

    /// Blank permits per-call selection. An invalid stored name must never
    /// become an unrestricted profile after trimming.
    pub(crate) fn has_mcp_sql_scope(&self) -> bool {
        matches!(self.driver.as_str(), "mysql" | "postgres" | "dm")
            && self.database.trim() == self.database
    }

    pub fn queue(&self) -> bool {
        self.category() == Category::Queue
    }
    pub fn category(&self) -> Category {
        match self.driver.as_str() {
            "ssh" => Category::Ssh,
            "redis" => Category::Redis,
            "mqtt" => Category::Messaging,
            "kafka" | "rocketmq" | "rabbitmq" => Category::Queue,
            "docker" => Category::Docker,
            _ => Category::Database,
        }
    }
    pub fn target(&self) -> String {
        if self.host.contains(':') {
            format!("[{}]:{}", self.host, self.port)
        } else {
            format!("{}:{}", self.host, self.port)
        }
    }
    pub fn valid(&self) -> bool {
        !self.name.trim().is_empty() && self.validation_error().is_none()
    }
    /// Draft names may be empty. Book::put defaults them to the validated host.
    pub fn validation_error(&self) -> Option<&'static str> {
        if self.docker_ssh {
            if !self.docker_ssh() || self.tls || !self.database.is_empty() {
                return Some("目标无效，请编辑连接。");
            }
            if self.host.is_empty() || self.saved_password.is_some() && !self.has_password() {
                return Some("请选择已保存的 SSH 连接。");
            }
            return self.ssh_transport().validation_error();
        }
        if self.ssh_pin.as_ref().is_some_and(|v| !v.applies(self)) {
            return Some(crate::adapter::host::STALE);
        }
        if let Some(ssh) = &self.ssh {
            if self.driver != "ssh"
                || !SshSettings::TIMEOUT.contains(&ssh.connect_timeout)
                || !SshSettings::KEEPALIVE.contains(&ssh.keepalive)
            {
                return Some("目标无效，请编辑连接。");
            }
            if let SshAuth::IdentityFile(path) = &ssh.auth
                && (!local_file_path(path)
                    || path.contains('%')
                    || path.contains("${")
                    || path.to_ascii_lowercase().ends_with(".pub"))
            {
                return Some(SSH_KEY_PATH);
            }
        }
        if !host_valid(&self.host) {
            return Some("请填写有效的主机名或 IP 地址，端口请单独填写。");
        }
        if self.port == 0 {
            return Some("端口请输入 1 到 65535 的整数。");
        }
        if port(&self.driver) == 0 {
            return Some("目标无效，请编辑连接。");
        }
        if [&self.name, &self.user, &self.database, &self.folder]
            .iter()
            .any(|s| s.len() > 256 || s.chars().any(char::is_control))
        {
            return Some("字段不能包含控制字符或超过 256 字节。");
        }
        if (!self.dm_keystore.is_empty() && !self.dm_store_valid())
            || (self.dm_password.is_some() && !self.has_dm_store_pass())
        {
            return Some(DM_STORE_PATH);
        }
        if self.driver != "rocketmq"
            && (self.rocket_proxy || !self.rocket_ns.is_empty() || !self.rocket_topic.is_empty())
        {
            return Some("目标无效，请编辑连接。");
        }
        if self.rocket_proxy && self.rocket_topic.is_empty() {
            return Some("请填写用于验证路由的主题。");
        }
        if [&self.rocket_ns, &self.rocket_topic].iter().any(|s| {
            s.len() > 127
                || s.chars()
                    .any(|c| c.is_control() || c.is_whitespace() || "%/\\".contains(c))
        }) {
            return Some("请检查命名空间和主题名称。");
        }
        match self.driver.as_str() {
            "docker"
                if !self.user.is_empty()
                    || !self.database.is_empty()
                    || (!self.tls && !self.docker_pipe()) =>
            {
                Some("目标无效，请编辑连接。")
            }
            "mqtt"
                if !self.database.is_empty()
                    || !self.identity_valid()
                    || !self
                        .mqtt
                        .as_deref()
                        .is_some_and(crate::mqtt::Settings::valid) =>
            {
                Some("请检查 MQTT 参数。")
            }
            d if d != "mqtt" && self.mqtt.is_some() => Some("目标无效，请编辑连接。"),
            "ssh" if !self.tls => Some("目标无效，请编辑连接。"),
            "ssh"
                if self.user.is_empty()
                    || self.user.starts_with('-')
                    || !self
                        .user
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"_-.".contains(&b)) =>
            {
                Some("请填写 SSH 登录账号，仅支持英文字母、数字、点、下划线和非开头的短横线。")
            }
            "redis" if !self.database.is_empty() && self.database.parse::<u32>().is_err() => {
                Some("Redis 逻辑库请输入非负整数。")
            }
            _ if !self.management.is_empty()
                && (self.driver != "rabbitmq"
                    || !matches!(self.management.parse::<u16>(), Ok(1..))) =>
            {
                Some("端口请输入 1 到 65535 的整数。")
            }
            "kafka"
                if !matches!(
                    self.database.as_str(),
                    "" | "PLAIN" | "SCRAM-SHA-256" | "SCRAM-SHA-512"
                ) =>
            {
                Some("目标无效，请编辑连接。")
            }
            "rabbitmq" if self.user.trim().is_empty() => Some("请填写 RabbitMQ 账号。"),
            "mysql" | "postgres" | "dm" if self.user.trim().is_empty() => {
                Some("请填写数据库账号。")
            }
            _ => None,
        }
    }
    pub fn matches(&self, group: Category, term: &str) -> bool {
        (group == Category::All || group == self.category())
            && (term.is_empty()
                || [
                    self.name.as_str(),
                    self.label(),
                    self.environment.map_or("", Environment::label),
                    &self.host,
                    &self.database,
                    &self.folder,
                ]
                .iter()
                .any(|s| crate::search::contains(s, term)))
    }
}
#[derive(Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) enum MonoFont {
    #[default]
    Hack,
    Consolas,
    CourierNew,
    JetBrainsMono,
}
impl MonoFont {
    pub const ALL: [Self; 4] = [
        Self::Hack,
        Self::Consolas,
        Self::CourierNew,
        Self::JetBrainsMono,
    ];
    pub fn name(self) -> &'static str {
        match self {
            Self::Hack => "Hack",
            Self::Consolas => "Consolas",
            Self::CourierNew => "Courier New",
            Self::JetBrainsMono => "JetBrains Mono",
        }
    }
    pub fn file(self) -> Option<&'static str> {
        match self {
            Self::Hack => None,
            Self::Consolas => Some("consola.ttf"),
            Self::CourierNew => Some("cour.ttf"),
            Self::JetBrainsMono => Some("JetBrainsMono-Regular.ttf"),
        }
    }
}
/// Local rendering preferences. Pixels are never stored in the book.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Reading {
    pub hide_stripes: bool,
    pub color: Option<[u8; 3]>,
    pub swatches: Option<[[u8; 3]; 6]>,
    pub odd_color: Option<[u8; 3]>,
    pub odd_tint: u8,
    /// Normalized image focal point in ten-thousandths and a 1–4× zoom control.
    pub focal: [u16; 2],
    pub zoom: u8,
    pub tint: u8,
    pub wallpaper: Option<std::path::PathBuf>,
    // Old books used the presence of a file as the on/off switch.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wallpaper_enabled: Option<bool>,
    pub app_wallpaper: bool,
    pub opacity: u8,
    pub layout: u8,
    // Keep the old flag readable by previous desktop versions.
    pub blur: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub blur_amount: Option<u8>,
    pub protect: bool,
}
impl Default for Reading {
    fn default() -> Self {
        Self {
            hide_stripes: false,
            color: None,
            swatches: None,
            odd_color: None,
            odd_tint: 16,
            focal: [5000; 2],
            zoom: 0,
            tint: 16,
            wallpaper: None,
            wallpaper_enabled: None,
            app_wallpaper: false,
            opacity: 68,
            layout: 0,
            blur: false,
            blur_amount: None,
            protect: true,
        }
    }
}
impl Reading {
    pub(crate) fn blur_level(&self) -> u8 {
        self.blur_amount
            .unwrap_or(if self.blur { 50 } else { 0 })
            .min(100)
    }
    pub(crate) fn use_wallpaper(&self) -> bool {
        self.wallpaper_enabled.unwrap_or(self.wallpaper.is_some())
    }
    fn unchanged(&self) -> bool {
        self == &Self::default()
    }
}

#[derive(Clone, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub(crate) struct Book {
    #[serde(default, skip_serializing_if = "Reading::unchanged")]
    pub reading: Reading,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub queries: Vec<crate::query::Document>,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub query_serial: u64,
    pub profiles: Vec<Profile>,
    pub folders: Vec<String>,
    // Category trees store placements only. Credentials, permissions and sessions
    // are always bound to the single profile in the main list.
    #[serde(
        default,
        deserialize_with = "load_categories",
        skip_serializing_if = "no_categories"
    )]
    pub category_folders: [Vec<String>; 6],
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub placements: std::collections::BTreeMap<u64, String>,
    pub serial: u64,
    pub dark: Option<bool>,
    #[serde(default)]
    pub language: crate::locale::Language,
    #[serde(default)]
    pub mono_font: MonoFont,
    #[serde(default)]
    pub reduce_motion: bool,
    // Older versions omitted this field when glass was the default.
    // Only a saved false now opts in. Keep the wire key for older clients.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disable_glass: Option<bool>,
    #[serde(default)]
    pub hide_latency: bool,
    #[serde(default)]
    pub disable_updates: bool,
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub shortcuts: std::collections::BTreeMap<String, String>,
    // Old books omitted zero. Persist explicit "never" from now on.
    #[serde(
        default,
        rename = "ssh_idle_minutes",
        skip_serializing_if = "Option::is_none"
    )]
    idle_preference: Option<u64>,
    #[serde(default)]
    pub manual_ssh: bool,
    // Old versions always stored hide_monitor=false, even without a user choice.
    #[serde(default, rename = "hide_monitor", skip_serializing)]
    _legacy_hide_monitor: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub show_monitor: bool,
    #[serde(default)]
    pub hide_schema: bool,
    #[serde(default)]
    pub hide_preview: bool,
    #[serde(default)]
    pub notes: Vec<crate::reference::Note>,
}
fn load_categories<'de, D: serde::Deserializer<'de>>(d: D) -> Result<[Vec<String>; 6], D::Error> {
    let mut dirs = Vec::<Vec<String>>::deserialize(d)?;
    if matches!(dirs.len(), 4 | 5) {
        dirs.resize_with(6, Vec::new);
    }
    dirs.try_into()
        .map_err(|_| serde::de::Error::custom("invalid directory count"))
}
fn no_categories(v: &[Vec<String>; 6]) -> bool {
    v.iter().all(Vec::is_empty)
}
pub(crate) fn category_slot(group: Category) -> usize {
    match group {
        Category::All => 0,
        Category::Ssh => 1,
        Category::Database => 2,
        Category::Redis => 3,
        Category::Docker => 4,
        Category::Messaging => 5,
        Category::Queue => 6,
    }
}
fn is_zero(n: &u64) -> bool {
    *n == 0
}
impl Book {
    pub const SSH_IDLE_DEFAULT: u64 = 60;
    pub fn directories(&self, group: Category) -> &Vec<String> {
        match category_slot(group) {
            0 => &self.folders,
            i => &self.category_folders[i - 1],
        }
    }
    pub fn directories_mut(&mut self, group: Category) -> &mut Vec<String> {
        match category_slot(group) {
            0 => &mut self.folders,
            i => &mut self.category_folders[i - 1],
        }
    }
    pub fn placement<'a>(&'a self, group: Category, p: &'a Profile) -> &'a str {
        if group == Category::All {
            &p.folder
        } else {
            self.placements.get(&p.id).map_or("", String::as_str)
        }
    }
    pub fn ssh_idle_minutes(&self) -> u64 {
        self.idle_preference.unwrap_or(Self::SSH_IDLE_DEFAULT)
    }
    pub fn set_ssh_idle_minutes(&mut self, minutes: u64) {
        self.idle_preference = Some(minutes);
    }

    // serial assigns a stable, monotonically increasing id even to a duplicate.
    // Sort once on publication so all filtered views retain the same order.
    pub fn order_connections(&mut self) {
        fn rank(driver: &str) -> u8 {
            match driver {
                "ssh" => 0,
                "mysql" => 1,
                "postgres" => 2,
                "dm" => 3,
                "redis" => 4,
                _ => 5,
            }
        }
        self.profiles.sort_unstable_by(|a, b| {
            (rank(&a.driver), &a.driver, a.id, &a.name).cmp(&(
                rank(&b.driver),
                &b.driver,
                b.id,
                &b.name,
            ))
        });
    }

    pub fn valid(&self) -> bool {
        if self.shortcuts.len() > 64
            || self
                .shortcuts
                .iter()
                .any(|(name, value)| name.len() > 48 || value.len() > 48)
            || self.folders.len() > 500
            || self.profiles.len() > 10000
            || self.placements.len() > self.profiles.len()
            || self.category_folders.iter().any(|list| {
                list.len() > 500
                    || list
                        .iter()
                        .any(|n| n.trim().is_empty() || n.len() > 256 || n.split('/').count() > 3)
            })
        {
            return false;
        }
        let mut ids = std::collections::HashSet::with_capacity(self.profiles.len());
        let folders: std::collections::HashSet<_> =
            self.folders.iter().map(String::as_str).collect();
        let sets = self
            .category_folders
            .each_ref()
            .map(|dirs| dirs.iter().collect::<std::collections::HashSet<_>>());
        let mut assigned = 0;
        matches!(self.ssh_idle_minutes(), 0 | 15 | 30 | 60 | 120)
            && crate::query::valid(self)
            && self.notes.len() <= 500
            && self.notes.iter().all(crate::reference::Note::valid)
            && self
                .folders
                .iter()
                .all(|x| !x.trim().is_empty() && x.len() <= 256)
            && self.profiles.iter().all(|p| {
                if let Some(path) = self.placements.get(&p.id) {
                    assigned += 1;
                    let i = category_slot(p.category());
                    if i == 0 || !sets[i - 1].contains(path) {
                        return false;
                    }
                }
                p.id > 0
                    && p.id <= self.serial
                    && ids.insert(p.id)
                    && p.valid()
                    && (p.saved_password.is_none() || p.has_password())
                    && (p.folder.is_empty() || folders.contains(p.folder.as_str()))
            })
            && assigned == self.placements.len()
    }
    pub fn duplicate(&mut self, id: u64, suffix: &str) -> Option<u64> {
        if self.profiles.len() >= 10000 || suffix.is_empty() {
            return None;
        }
        let mut copy = self.profiles.iter().find(|p| p.id == id)?.clone();
        copy.mcp_access = false;
        copy.mcp_read_only = false;
        if let Some(m) = &mut copy.mqtt {
            m.client.clear();
            m.clean = true;
            m.expiry = 0;
        }
        let base = copy
            .name
            .rsplit_once(suffix)
            .filter(|(_, end)| {
                end.is_empty()
                    || end
                        .strip_prefix(' ')
                        .is_some_and(|v| v.parse::<usize>().is_ok())
            })
            .map_or(copy.name.as_str(), |(name, _)| name);
        let names: std::collections::HashSet<_> = self
            .profiles
            .iter()
            .map(|p| p.name.to_lowercase())
            .collect();
        for i in 1..=names.len() + 1 {
            let label = if i == 1 {
                suffix.to_owned()
            } else {
                format!("{suffix} {i}")
            };
            let mut name = base.to_owned();
            while !name.is_empty() && name.len() + label.len() > 256 {
                name.pop();
            }
            name.push_str(&label);
            if !names.contains(&name.to_lowercase()) {
                copy.name = name;
                // Keep the source identity until put has opened the bound password.
                let new_id = self.store_profile(copy, true)?;
                if let Some(folder) = self.placements.get(&id).cloned() {
                    self.placements.insert(new_id, folder);
                }
                return Some(new_id);
            }
        }
        None
    }
    pub fn put(&mut self, p: Profile) -> Option<u64> {
        self.store_profile(p, false)
    }
    fn store_profile(&mut self, mut p: Profile, duplicate: bool) -> Option<u64> {
        p.name = p.name.trim().to_owned();
        if p.name.is_empty() {
            p.name = p.host.clone();
        }
        if !p.valid() {
            return None;
        }
        if !p.has_password() {
            p.saved_password = None;
        }
        let existing = if p.id == 0 || duplicate {
            // New drafts have no ID. Seal them against the allocated ID before
            // mutating the book; failure must leave the stored profiles intact.
            let secret = p
                .saved_password
                .as_ref()
                .map(|_| p.password())
                .transpose()
                .ok()?;
            let identity = p.identity().ok()?;
            let dm_pass = p
                .dm_password
                .as_ref()
                .map(|_| p.dm_store_pass())
                .transpose()
                .ok()?;
            p.id = self.serial.checked_add(1)?;
            if let Some(pass) = dm_pass {
                p.set_dm_store_pass(&pass).ok()?;
            }
            if let Some(pem) = identity {
                p.set_identity(&pem).ok()?;
            }
            if let Some(secret) = secret {
                p.set_password(&secret).ok()?;
            }
            None
        } else {
            Some(self.profiles.iter().position(|item| item.id == p.id)?)
        };
        if !p.folder.is_empty() && !self.folders.contains(&p.folder) {
            self.folders.push(p.folder.clone());
        }
        let id = p.id;
        if let Some(index) = existing {
            self.profiles[index] = p;
        } else {
            self.serial = id;
            self.profiles.push(p);
        }
        Some(id)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn dm_store_rejects_remote_and_ambiguous_windows_paths() {
        for path in [
            r"\\server\share\.keystore",
            r"\\?\C:\dm\.keystore",
            r"\\.\C:\dm\.keystore",
            r"C:\..\dm\.keystore",
            r"C:\dm\.\.keystore",
            r"C:\dm\NUL.txt\.keystore",
            r"C:\COM1\.keystore",
            r"C:\dm\foo.keystore",
            r"C:\dm\file:stream\.keystore",
            r"C:/dm/.keystore",
            r"C:dm\.keystore",
            r"\dm\.keystore",
            r"C:\dm\\.keystore",
            r"C:\dm.\.keystore",
            r"C:\dm \.keystore",
        ] {
            assert!(!dm_store_path(path));
        }
        assert!(dm_store_path(r"C:\.keystore"));
        assert!(dm_store_path(r"D:\密钥 库\client\.keystore"));
    }
    #[test]
    fn dm_secret_is_bound_to_both_connection_and_keystore() -> Result<(), Box<dyn std::error::Error>>
    {
        let mut p = Profile::new("dm");
        p.host = "localhost".into();
        p.user = "demo".into();
        let legacy = serde_json::to_string(&p)?;
        assert!(!legacy.contains("dm_keystore") && !legacy.contains("dm_password"));
        let mut p: Profile = serde_json::from_str(&legacy)?;
        assert!(p.dm_store_pass().is_err());
        p.dm_keystore = r"C:\dm\.keystore".into();
        assert!(p.dm_store_pass().is_err());
        p.set_dm_store_pass("synthetic-keystore-password")?;
        p.set_password("synthetic-login-password")?;
        assert!(!serde_json::to_string(&p)?.contains("synthetic-keystore-password"));
        p.database = "other_schema".into();
        assert_eq!(p.dm_store_pass()?.as_str(), "synthetic-keystore-password");
        for i in 0..7 {
            let mut changed = p.clone();
            match i {
                0 => changed.dm_keystore = r"C:\other\.keystore".into(),
                1 => changed.host = "changed".into(),
                2 => changed.port += 1,
                3 => changed.id += 1,
                4 => changed.driver = "mysql".into(),
                5 => changed.tls = false,
                _ => changed.user = "other".into(),
            }
            assert!(changed.dm_store_pass().is_err());
            assert!(!changed.has_password());
            assert!(changed.validation_error().is_some());
        }
        p.set_dm_store_pass("")?;
        assert!(!p.has_dm_store_pass() && p.dm_store_pass().is_err());
        Ok(())
    }

    #[test]
    fn environment_is_optional_and_does_not_change_password_binding()
    -> Result<(), Box<dyn std::error::Error>> {
        let original = Profile::new("ssh");
        let mut json = serde_json::to_value(&original)?;
        assert!(json.get("environment").is_none());
        let mut p: Profile = serde_json::from_value(json.clone())?;
        assert!(p.environment.is_none());
        for env in [Environment::Dev, Environment::Test, Environment::Prod] {
            p.environment = Some(env);
            let copy: Profile = serde_json::from_value(serde_json::to_value(&p)?)?;
            assert!(copy.environment == Some(env));
            assert!(copy.matches(Category::Ssh, &env.label().to_lowercase()));
            assert_eq!(copy.password_binding(), original.password_binding());
        }
        json["environment"] = "invalid".into();
        assert!(serde_json::from_value::<Profile>(json).is_err());
        Ok(())
    }
    #[test]
    fn glass_requires_an_explicit_opt_in_and_preserves_old_opt_out() -> Result<(), serde_json::Error>
    {
        let legacy = serde_json::to_value(Book::default())?;
        assert!(legacy.get("disable_glass").is_none());
        let mut restored: Book = serde_json::from_value(legacy)?;
        assert!(restored.disable_glass.unwrap_or(true));
        restored.disable_glass = Some(false);
        let saved: Book = serde_json::from_value(serde_json::to_value(restored)?)?;
        assert_eq!(saved.disable_glass, Some(false));
        let mut legacy = serde_json::to_value(saved)?;
        legacy["disable_glass"] = true.into();
        assert_eq!(
            serde_json::from_value::<Book>(legacy)?.disable_glass,
            Some(true)
        );
        Ok(())
    }
    #[test]
    fn ssh_idle_default_and_explicit_never_round_trip() -> Result<(), serde_json::Error> {
        let mut book = Book::default();
        assert_eq!(book.ssh_idle_minutes(), 60);
        for n in [0, 15, 30, 60, 120] {
            book.set_ssh_idle_minutes(n);
            let saved: Book = serde_json::from_value(serde_json::to_value(&book)?)?;
            assert_eq!(saved.ssh_idle_minutes(), n);
        }
        Ok(())
    }
    #[test]
    fn status_is_opt_in_even_for_old_saved_connections() -> Result<(), Box<dyn std::error::Error>> {
        let mut value = serde_json::to_value(Book::default())?;
        for previous in [true, false] {
            value["hide_monitor"] = previous.into();
            let mut book: Book = serde_json::from_value(value.clone())?;
            assert!(!book.show_monitor);
            book.show_monitor = true;
            let saved = serde_json::to_value(book)?;
            assert!(saved.get("hide_monitor").is_none());
            assert!(serde_json::from_value::<Book>(saved)?.show_monitor);
        }
        Ok(())
    }
    #[test]
    fn changing_target_invalidates_hidden_workspace() {
        for driver in ["mysql", "postgres"] {
            let mut original = Profile::new(driver);
            original.database = "sales".into();
            let mut draft = original.clone();
            draft.user = "other".into();
            assert!(draft.sync_workspace(&original));
            assert!(draft.database.is_empty());
            draft.user.clear();
            assert!(!draft.sync_workspace(&original));
            assert_eq!(draft.database, "sales");
            draft.port += 1;
            assert!(draft.sync_workspace(&original));
            draft.port -= 1;
            draft.host = "example.invalid".into();
            assert!(draft.sync_workspace(&original));
        }
    }

    #[test]
    fn sql_drafts_can_defer_database_selection() {
        for driver in ["mysql", "postgres"] {
            let mut p = Profile::new(driver);
            p.user = "demo".into();
            p.name = "dev".into();
            p.host = "localhost".into();
            assert!(p.valid() && p.database.is_empty());
        }
    }
    #[test]
    fn draft_errors_are_protocol_specific() {
        for driver in ["ssh", "mysql", "postgres", "redis"] {
            let mut p = Profile::new(driver);
            assert_eq!(
                p.validation_error(),
                Some("请填写有效的主机名或 IP 地址，端口请单独填写。")
            );
            p.host = "localhost".into();
            p.database = "-1".into();
            let error = p.validation_error().unwrap_or_default();
            assert_eq!(error.contains("Redis"), driver == "redis");
            assert_eq!(error.contains("SSH"), driver == "ssh");
            p.user = "demo".into();
            p.database = "0".into();
            assert_eq!(p.validation_error(), None);
            assert!(!p.valid());
        }
    }
    #[test]
    fn rocket_credentials_follow_protocol_and_namespace() -> Result<(), Box<dyn std::error::Error>>
    {
        let mut p = Profile::new("rocketmq");
        p.host = "mq.example".into();
        p.user = "ak".into();
        p.set_password("test-only")?;
        let old = serde_json::to_string(&p)?;
        assert!(!old.contains("rocket_proxy"));
        let mut p: Profile = serde_json::from_str(&old)?;
        assert!(p.has_password());
        p.rocket_proxy = true;
        assert!(!p.has_password() && p.validation_error().is_some());
        p.rocket_topic = "orders".into();
        p.rocket_ns = "tenant-a".into();
        assert!(p.validation_error().is_none());
        p.set_password("test-only")?;
        p.rocket_ns = "tenant-b".into();
        assert!(!p.has_password());
        p.driver = "kafka".into();
        assert!(p.validation_error().is_some());
        Ok(())
    }
    #[test]
    fn passwords_follow_identity_not_labels() -> Result<(), Box<dyn std::error::Error>> {
        const SECRET: &str = "test-only-not-a-real-password";
        for driver in ["redis", "mysql", "postgres", "ssh"] {
            let mut draft = Profile::new(driver);
            draft.host = "server.example".into();
            draft.user = "dev".into();
            if driver != "redis" {
                draft.database = "sales".into();
            }
            let legacy = serde_json::to_string(&draft)?;
            assert!(!legacy.contains("saved_password"));
            let mut draft: Profile = serde_json::from_str(&legacy)?;
            assert!(!draft.has_password());
            assert!(draft.password()?.is_empty());

            draft.set_password(SECRET)?;
            let mut book = Book::default();
            assert_eq!(book.put(draft), Some(1));
            assert!(book.valid());
            let mut stored = book.profiles[0].clone();
            stored.name = "alias".into();
            assert!(stored.has_password());
            assert_eq!(stored.password()?.as_str(), SECRET);
            assert!(!serde_json::to_string(&book)?.contains(SECRET));
            for field in 0..5 {
                let mut changed = stored.clone();
                match field {
                    0 => changed.host = "other.example".into(),
                    1 => changed.port += 1,
                    2 => changed.user.push('2'),
                    3 => {
                        changed.driver = if driver == "mysql" {
                            "postgres"
                        } else {
                            "mysql"
                        }
                        .into()
                    }
                    _ => changed.id += 1,
                }
                assert!(!changed.has_password());
                assert!(changed.password().is_err());
                let mut edited = book.clone();
                edited.serial = 2;
                edited.profiles[0] = changed;
                assert!(!edited.valid());
            }
            let mut moved = stored.clone();
            moved.host = "other.example".into();
            assert_eq!(book.put(moved), Some(1));
            assert!(book.valid());
            assert!(book.profiles[0].password()?.is_empty());
            stored.set_password("")?;
            assert!(stored.password()?.is_empty());
            assert!(!stored.has_password());
        }
        Ok(())
    }

    #[test]
    fn no_ssh_options_or_shell_fragments() {
        let mut p = Profile::new("ssh");
        p.user = "dev".into();
        p.name = "host".into();
        for h in [
            "-oProxyCommand=foo",
            "a b",
            "bad@host",
            "a;ls",
            "host/dir",
            "",
            "a..b",
        ] {
            p.host = h.into();
            assert!(!p.valid());
        }
        p.host = "::1".into();
        assert!(p.valid());
        assert_eq!(p.target(), "[::1]:22");
        p.user = "-F".into();
        assert!(!p.valid());
    }
    #[test]
    fn aliases_do_not_own_identity() {
        let mut b = Book::default();
        let mut p = Profile::new("redis");
        p.host = "localhost".into();
        p.name = "测试-Cache".into();
        assert_eq!(b.put(p.clone()), Some(1));
        assert_eq!(b.put(p), Some(2));
        assert!(b.valid());
        assert!(b.profiles[0].matches(Category::Redis, "cache"));
        assert!(!b.profiles[0].matches(Category::Database, "cache"));
        b.profiles[0].id = 2;
        assert!(!b.valid());
    }
}

#[test]
fn connection_order_is_by_kind_then_creation_then_name() {
    let mut book = Book::default();
    for (kind, id, name) in [
        ("redis", 1, "a"),
        ("mysql", 3, "z"),
        ("ssh", 7, "c"),
        ("postgres", 4, "d"),
        ("mysql", 5, "a"),
        ("mysql", 3, "b"),
    ] {
        let mut p = Profile::new(kind);
        p.id = id;
        p.name = name.into();
        book.profiles.push(p);
    }
    book.order_connections();
    assert_eq!(
        book.profiles
            .iter()
            .map(|p| p.name.as_str())
            .collect::<Vec<_>>(),
        ["c", "b", "z", "a", "d", "a"]
    );
}
