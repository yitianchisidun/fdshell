//! One isolated, cancellable broker request. Credentials never enter argv or logs.
use crate::Profile;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{fs, io, process::Stdio, time::Duration};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use zeroize::Zeroizing;

// A single addressable array keeps different codegen units from embedding
// separate copies of the executable when hashing, writing and verifying it.
const BRIDGE_LEN: usize = include_bytes!(concat!(env!("OUT_DIR"), "/queuebridge.exe")).len();
static BRIDGE_BYTES: [u8; BRIDGE_LEN] =
    *include_bytes!(concat!(env!("OUT_DIR"), "/queuebridge.exe"));
const BRIDGE: &[u8] = &BRIDGE_BYTES;
const BRIDGE_HASH: &[u8; 32] = include_bytes!(concat!(env!("OUT_DIR"), "/queuebridge.sha256"));
const FAILED: &str = "消息队列请求失败，请检查地址、协议和权限。";
const UNKNOWN: &str = "操作结果未知，请先核实服务器状态。";
// Kafka 4.3 Topic.validate / Topic.isInternal and the KRaft metadata log.
pub const KAFKA_INTERNAL: [&str; 4] = [
    "__consumer_offsets",
    "__transaction_state",
    "__share_group_state",
    "__cluster_metadata",
];

pub fn kafka_topic(name: &str) -> bool {
    (1..=249).contains(&name.len())
        && !matches!(name, "." | "..")
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

#[derive(Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
#[serde(rename_all = "PascalCase")]
pub struct KafkaFields {
    pub key: Option<String>,
    pub headers: Vec<KafkaHeader>,
}
#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "PascalCase")]
pub struct KafkaHeader {
    pub name: String,
    pub value: Option<String>,
}

#[derive(Default, Clone, Serialize)]
pub struct Request {
    pub op: String,
    // A destructive delivery must fit its caller's response before basic.ack.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ack_limit: Option<usize>,
    pub target: String,
    pub timestamp: i64,
    pub broker: String,
    pub partition: u32,
    pub offset: i64,
    pub limit: u32,
    pub key: String,
    pub tags: String,
    pub exchange: String,
    pub payload: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kafka: Option<KafkaFields>,
    pub binary: bool,
}
impl Request {
    pub fn write(&self) -> bool {
        matches!(
            self.op.as_str(),
            "publish" | "requeue" | "ack" | "bind" | "declare" | "create" | "exchange"
        )
    }
}
#[derive(Serialize)]
struct Envelope<'a> {
    driver: &'a str,
    address: String,
    user: &'a str,
    password: &'a str,
    database: &'a str,
    tls: bool,
    writable: bool,
    management: u16,
    proxy: bool,
    namespace: &'a str,
    topic: &'a str,
    #[serde(flatten)]
    request: &'a Request,
}
#[derive(Clone, Copy, Deserialize, Serialize, Default)]
#[serde(rename_all = "PascalCase")]
pub struct Metrics {
    pub start: Option<i64>,
    pub end: Option<i64>,
    pub committed: Option<i64>,
    pub ready: Option<i64>,
    pub unacked: Option<i64>,
    pub consumers: Option<i64>,
}
#[derive(Clone, Deserialize, Serialize, Default)]
#[serde(rename_all = "PascalCase")]
pub struct Item {
    // Headers can contain private tracing and authentication data. Do not
    // add them to serialized tool results.
    #[serde(default, skip_serializing)]
    pub kafka: Option<KafkaFields>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub metrics: Option<Metrics>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub kind: String,
    pub name: String,
    pub info: String,
    pub key: String,
    pub partition: i32,
    pub offset: i64,
    pub body: Option<String>,
    pub time: i64,
}
#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
pub(crate) struct Reply {
    pub items: Option<Vec<Item>>,
    pub error: String,
}

#[cfg(windows)]
mod embedded;

pub(crate) fn verified_bridge() -> io::Result<(std::path::PathBuf, fs::File)> {
    static HASH: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    let hash = HASH.get_or_init(|| {
        use base64::Engine as _;
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(BRIDGE_HASH)
    });
    let dir =
        std::path::PathBuf::from(std::env::var_os("LOCALAPPDATA").ok_or(io::ErrorKind::NotFound)?)
            .join("fdshell")
            .join("protocols");
    let verified = verified_in(&dir, hash)?;
    // Never put old-cache hashing on the connection path. Test binaries
    // exercise the collector in an isolated directory only.
    if !cfg!(test) {
        static STARTED: std::sync::Once = std::sync::Once::new();
        STARTED.call_once(|| {
            let _ = std::thread::Builder::new()
                .name("protocol-cache".into())
                .spawn(move || {
                    retire_old_images(&dir, hash, Duration::from_secs(86400));
                });
        });
    }
    Ok(verified)
}

fn retire_old_images(dir: &std::path::Path, current: &str, age: Duration) {
    use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD as URL};
    let ordinary = |meta: &fs::Metadata| {
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            if meta.file_attributes() & 0x400 != 0 {
                return false;
            }
        }
        !meta.is_symlink()
    };
    if dir.ancestors().take(2).any(|p| {
        !p.symlink_metadata()
            .is_ok_and(|m| m.is_dir() && ordinary(&m))
    }) {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut images = Vec::new();
    for file in entries.flatten() {
        let name = file.file_name();
        let Some(tag) = name
            .to_str()
            .and_then(|n| n.strip_prefix("queue-"))
            .and_then(|n| n.strip_suffix(".exe"))
        else {
            continue;
        };
        if tag == current || tag.len() != 43 {
            continue;
        }
        let mut digest = [0; 32];
        if URL.decode_slice(tag, &mut digest) != Ok(32) {
            continue;
        }
        let Ok(meta) = file.metadata() else {
            continue;
        };
        if ordinary(&meta)
            && meta.is_file()
            && meta.len() <= 64 * 1024 * 1024
            && let Ok(date) = meta.modified()
        {
            images.push((date, file.path(), digest));
        }
    }
    if images.len() < 2 {
        return;
    }
    images.sort_unstable_by_key(|v| std::cmp::Reverse(v.0));
    // Preserve one previous version for rollback, as well as recent images.
    let mut reserved = false;
    for (date, path, digest) in images {
        let stale = date.elapsed().is_ok_and(|d| d >= age);
        if reserved && !stale {
            continue;
        }
        let mut opts = fs::OpenOptions::new();
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            opts.share_mode(0x1 | 0x4).custom_flags(0x00200000);
        }
        let Ok(file) = opts.read(true).open(&path) else {
            continue;
        };
        if !file
            .metadata()
            .is_ok_and(|m| m.is_file() && ordinary(&m) && m.modified().ok() == Some(date))
        {
            continue;
        }
        if helper_digest(&file, 64 * 1024 * 1024).is_ok_and(|value| value == digest) {
            if reserved && stale {
                let _ = fs::remove_file(path);
            }
            reserved = true;
        }
    }
}

fn helper_digest(file: &fs::File, limit: u64) -> io::Result<[u8; 32]> {
    use std::io::Read;
    let mut hash = Sha256::new();
    let mut reader = file.take(limit + 1);
    let mut buf = [0u8; 32768];
    loop {
        let n = reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hash.update(&buf[..n]);
    }
    Ok(hash.finalize().into())
}

fn verified_in(dir: &std::path::Path, hash: &str) -> io::Result<(std::path::PathBuf, fs::File)> {
    let path = dir.join(format!("queue-{hash}.exe"));
    if !path.try_exists()? {
        // All callers (terminal, installer, DM runtime and queue workers) share
        // the first extraction. Never replace a peer's image while it opens it.
        static FIRST: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _first = FIRST.lock().unwrap_or_else(|e| e.into_inner());
        if !path.try_exists()? {
            fs::create_dir_all(dir)?;
            let nonce = getrandom::u64().map_err(|_| io::ErrorKind::Other)?;
            let tmp = dir.join(format!("queue-{nonce:016x}.tmp"));
            let mut file = fs::File::create_new(&tmp)?;
            #[cfg(windows)]
            let written = embedded::write(&mut file);
            #[cfg(not(windows))]
            let written = std::io::Write::write_all(&mut file, BRIDGE);
            drop(file);
            if let Err(error) = written.and_then(|()| publish_image(&tmp, &path)) {
                let _ = fs::remove_file(&tmp);
                if !path.try_exists()? {
                    return Err(error);
                }
                // An independent instance may have won. Verify its file below.
            }
        }
    }
    let mut options = fs::OpenOptions::new();
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.share_mode(1);
    }
    let file = options.read(true).open(&path)?;
    if helper_digest(&file, BRIDGE.len() as u64)? != *BRIDGE_HASH {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok((path, file))
}

#[cfg(windows)]
fn publish_image(from: &std::path::Path, to: &std::path::Path) -> io::Result<()> {
    winsafe::MoveFile(
        from.to_str().ok_or(io::ErrorKind::InvalidInput)?,
        to.to_str().ok_or(io::ErrorKind::InvalidInput)?,
    )
    .map_err(|_| io::Error::other("Unable to publish the bundled helper"))
}

#[cfg(not(windows))]
fn publish_image(from: &std::path::Path, to: &std::path::Path) -> io::Result<()> {
    fs::hard_link(from, to)?;
    fs::remove_file(from)
}

pub(crate) fn launch(tty: bool) -> io::Result<tokio::process::Child> {
    let (path, _guard) = verified_bridge()?;
    let mut cmd = tokio::process::Command::new(path);
    if tty {
        cmd.arg("-tty");
    }
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000);
    cmd.kill_on_drop(true)
        .stdout(Stdio::piped())
        .stdin(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
}

pub(crate) async fn start_exchange(data: Zeroizing<Vec<u8>>) -> io::Result<tokio::process::Child> {
    let mut child = tokio::task::spawn_blocking(|| launch(false)).await??;
    let mut input = child.stdin.take().ok_or(io::ErrorKind::BrokenPipe)?;
    input.write_all(&data).await?;
    drop(input);
    Ok(child)
}

pub(crate) async fn exchange(data: Zeroizing<Vec<u8>>) -> io::Result<Reply> {
    exchange_as(data).await
}
pub(crate) async fn exchange_as<T: serde::de::DeserializeOwned>(
    data: Zeroizing<Vec<u8>>,
) -> io::Result<T> {
    let mut child = start_exchange(data).await?;
    let mut bytes = Zeroizing::new(Vec::new());
    child
        .stdout
        .take()
        .ok_or(io::ErrorKind::BrokenPipe)?
        .take((8 << 20) + 1)
        .read_to_end(&mut bytes)
        .await?;
    if bytes.len() > 8 << 20 || !child.wait().await?.success() {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(serde_json::from_slice(&bytes)?)
}
pub async fn run(p: &Profile, password: &str, r: &Request) -> Result<Vec<Item>, &'static str> {
    if !p.queue()
        || p.validation_error().is_some()
        || p.protect && r.write()
        || (p.driver == "kafka"
            && matches!(r.op.as_str(), "publish" | "create")
            && (!kafka_topic(&r.target) || KAFKA_INTERNAL.contains(&r.target.as_str())))
        || r.partition > i32::MAX as u32
        || (r.kafka.is_some() && (p.driver != "kafka" || r.op != "publish" || !r.key.is_empty()))
        || (r.binary && r.kafka.is_none())
        || r.payload.len()
            > if r.binary {
                (1usize << 20).div_ceil(3) * 4
            } else {
                1 << 20
            }
    {
        return Err(FAILED);
    }
    let data = Zeroizing::new(
        serde_json::to_vec(&Envelope {
            driver: &p.driver,
            address: p.target(),
            user: &p.user,
            password,
            database: &p.database,
            tls: p.tls,
            writable: !p.protect,
            management: p.management.parse().unwrap_or_default(),
            proxy: p.rocket_proxy,
            namespace: &p.rocket_ns,
            topic: &p.rocket_topic,
            request: r,
        })
        .map_err(|_| FAILED)?,
    );
    let err = if r.write() { UNKNOWN } else { FAILED };
    let reply = tokio::time::timeout(Duration::from_secs(12), exchange(data))
        .await
        .map_err(|_| if r.write() { UNKNOWN } else { READ_TIMEOUT })?
        .map_err(|_| err)?;
    match reply.error.as_str() {
        "" => reply.items.ok_or(err),
        "unsupported" => Err(UNSUPPORTED),
        "denied" => Err(DENIED),
        "tls" if !r.write() => Err(crate::adapter::TLS_FAILED),
        "connection" if !r.write() => Err(NETWORK),
        "timeout" if !r.write() => Err(READ_TIMEOUT),
        "management" => Err(MANAGEMENT),
        "routing" => Err(ROUTING),
        "size" => Err(TOO_LARGE),
        _ => Err(err),
    }
}
pub(crate) const UNSUPPORTED: &str = "此 Proxy 不支持该操作，请改用 Remoting。";
pub(crate) const DENIED: &str = "请检查凭据、命名空间和资源权限。";
pub(crate) const READ_TIMEOUT: &str = "请求超时";
pub(crate) const NETWORK: &str = "无法连接消息服务，请检查 VPN、网络和服务端口。";
pub(crate) const MANAGEMENT: &str = "无法读取管理 API，可直接输入队列名。";
pub(crate) const ROUTING: &str = "未确认路由，请检查交换机和路由键。";
pub(crate) const TOO_LARGE: &str = "结果过大，请减少读取条数。";
pub async fn probe(p: &Profile, password: &str) -> Result<(), &'static str> {
    run(
        p,
        password,
        &Request {
            op: "probe".into(),
            limit: 1,
            ..Default::default()
        },
    )
    .await
    .map(drop)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn protocol_cache_only_retires_verified_older_images() -> io::Result<()> {
        use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD as URL};
        let dir = std::env::temp_dir().join(format!(
            "fdshell-cache-{}-{}",
            std::process::id(),
            getrandom::u64().map_err(|_| io::ErrorKind::Other)?
        ));
        fs::create_dir(&dir)?;
        let tag = |content: &str| URL.encode(Sha256::digest(content.as_bytes()));
        let path = |content: &str| dir.join(format!("queue-{}.exe", tag(content)));
        for key in ["current", "stale", "previous", "older"] {
            fs::write(path(key), key)?;
        }
        fs::write(path("changed"), "unrelated")?;
        fs::write(dir.join("queue-other.exe"), "unrelated")?;
        retire_old_images(&dir, &tag("current"), Duration::from_secs(86400));
        assert_eq!(fs::read_dir(&dir)?.count(), 6);
        retire_old_images(&dir, &tag("current"), Duration::ZERO);
        assert!(
            path("current").is_file()
                && path("changed").is_file()
                && dir.join("queue-other.exe").is_file()
        );
        assert_eq!(fs::read_dir(&dir)?.count(), 4);
        for item in fs::read_dir(&dir)? {
            fs::remove_file(item?.path())?;
        }
        fs::remove_dir(dir)
    }
    #[tokio::test]
    async fn embedded_protocol_routes_virtual_host_and_blocks_writes()
    -> Result<(), Box<dyn std::error::Error>> {
        use tokio::net::TcpListener;
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let mut p = Profile::new("rabbitmq");
        p.host = "127.0.0.1".into();
        p.name = "lab".into();
        p.user = "local".into();
        p.tls = false;
        p.management = listener.local_addr()?.port().to_string();
        for op in [
            "ack", "requeue", "bind", "create", "declare", "exchange", "publish",
        ] {
            assert!(
                run(
                    &p,
                    "",
                    &Request {
                        op: op.into(),
                        limit: 1,
                        ..Default::default()
                    }
                )
                .await
                .is_err()
            );
        }
        let mock = tokio::spawn(async move {
            let (mut c, _) = listener.accept().await?;
            let mut buf = [0u8; 2048];
            let n = c.read(&mut buf).await?;
            assert!(buf[..n].starts_with(b"GET /api/queues/%2F?columns=name,type,"));
            c.write_all(b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n[{\"name\":\"events\"}]")
                .await
        });
        let rows = run(
            &p,
            "test",
            &Request {
                op: "list".into(),
                limit: 10,
                ..Default::default()
            },
        )
        .await?;
        mock.await??;
        assert_eq!(rows[0].name, "events");
        Ok(())
    }
    #[test]
    fn loaders_preserve_old_directories() -> Result<(), Box<dyn std::error::Error>> {
        let mut b = crate::model::Book::default();
        b.category_folders[4].push("mqtt-test".into());
        let mut value = serde_json::to_value(b)?;
        value["category_folders"]
            .as_array_mut()
            .ok_or("folders")?
            .pop();
        let book: crate::model::Book = serde_json::from_value(value)?;
        assert_eq!(book.category_folders[4], ["mqtt-test"]);
        assert!(book.category_folders[5].is_empty());
        for driver in ["kafka", "rabbitmq", "rocketmq"] {
            let p = Profile::new(driver);
            assert!(p.queue() && p.protect && p.tls && !p.mcp_access);
        }
        Ok(())
    }
}

#[test]
fn helper_hash_tracks_the_exact_embedded_program() {
    assert_eq!(Sha256::digest(BRIDGE)[..], BRIDGE_HASH[..]);
}
