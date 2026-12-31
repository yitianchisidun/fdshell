//! Docker endpoints are fixed by the profile. No API paths come from a tool.
use crate::{
    Profile,
    queue::{self, Item},
};
use serde::Serialize;
pub(crate) mod transport;
use zeroize::Zeroizing;
// The loopback fixtures share lab-hello. Its lifecycle tests suspend that container.
#[cfg(test)]
pub(crate) static LAB: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
#[derive(Clone, Default, Serialize)]
pub struct Command {
    pub op: String,
    pub target: String,
    pub key: String,
    pub tags: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timestamp: Option<i64>,
    pub payload: String,
    pub network: String,
    pub volume: String,
    pub mount: String,
    pub restart: String,
    pub local: String,
    pub user: String,
}
impl Command {
    pub fn new(op: &str, target: &str) -> Self {
        Self {
            op: op.into(),
            target: target.into(),
            ..Default::default()
        }
    }
    pub fn cli(&self) -> bool {
        self.op.starts_with("compose")
            || matches!(
                self.op.as_str(),
                "cpout" | "cpin" | "saveimage" | "loadimage" | "build" | "exportfs" | "push"
            )
    }
    pub fn write(&self) -> bool {
        !matches!(
            self.op.as_str(),
            "probe"
                | "apps"
                | "containers"
                | "images"
                | "networks"
                | "volumes"
                | "info"
                | "inspect"
                | "logs"
                | "stats"
                | "top"
                | "history"
                | "network"
                | "volume"
                | "changes"
                | "events"
                | "disk"
        )
    }
}
#[derive(Serialize)]
struct Envelope<'a> {
    relay: Option<&'a transport::Relay>,
    tools: String,
    driver: &'a str,
    address: String,
    tls: bool,
    password: &'a str,
    writable: bool,
    #[serde(flatten)]
    request: &'a Command,
}
pub fn decode(row: &Item) -> String {
    use base64::Engine as _;
    row.body
        .as_ref()
        .and_then(|b| base64::engine::general_purpose::STANDARD.decode(b).ok())
        .map(|v| String::from_utf8_lossy(&v).into_owned())
        .unwrap_or_default()
}
pub async fn run(p: &Profile, password: &str, r: &Command) -> Result<Vec<Item>, &'static str> {
    const FAILED: &str = "无法连接 Docker，请检查引擎与证书。";
    if p.driver == "docker" && p.tls && password.is_empty() {
        return Err("PEM 需包含客户端证书、私钥和 CA 证书。");
    }
    if p.driver != "docker"
        || p.validation_error().is_some()
        || (p.docker_pipe() && !password.is_empty())
        || r.payload.len()
            > if r.op.starts_with("compose") {
                256 << 10
            } else {
                8192
            }
    {
        return Err(FAILED);
    }
    if p.protect && r.write() {
        return Err("只读保护");
    }
    let relay = transport::Relay::start(p, password)?;
    let data = Zeroizing::new(
        serde_json::to_vec(&Envelope {
            relay: relay.as_ref(),
            tools: if r.cli() {
                let path = if cfg!(debug_assertions) {
                    std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../bin")
                } else {
                    std::env::current_exe()
                        .map_err(|_| FAILED)?
                        .parent()
                        .ok_or(FAILED)?
                        .to_path_buf()
                };
                path.to_str().ok_or(FAILED)?.to_owned()
            } else {
                String::new()
            },
            driver: "docker",
            address: if relay.is_some() {
                "ssh".into()
            } else {
                p.target()
            },
            tls: p.tls,
            password: if relay.is_some() { "" } else { password },
            writable: !p.protect,
            request: r,
        })
        .map_err(|_| FAILED)?,
    );
    let err = if r.write() {
        "操作结果未知，请先核实服务器状态。"
    } else {
        FAILED
    };
    let reply = tokio::time::timeout(
        std::time::Duration::from_secs(if r.cli() || r.op == "pull" { 305 } else { 44 }),
        queue::exchange(data),
    )
    .await
    .map_err(|_| err)?
    .map_err(|_| err)?;
    match reply.error.as_str() {
        "" => reply.items.ok_or(err),
        "tool" => Err("Docker 工具未完成操作，请检查项目和引擎状态。"),
        "local" => Err("请检查本地路径，导出时请选择新文件。"),
        "input" => Err("请检查资源名、端口和命令参数。"),
        "missing" => Err("资源不存在，请刷新。"),
        "conflict" => Err("资源正在使用、重名或状态已变化。"),
        "unsupported" => Err("当前引擎版本不支持此操作。"),
        "denied" if p.docker_ssh() => Err(transport::FAILED),
        "denied" => Err("请检查客户端证书与操作权限。"),
        "connection" if p.docker_ssh() && !r.write() => Err(transport::FAILED),
        "tls" if !r.write() => Err(crate::adapter::TLS_FAILED),
        "connection" if p.tls && !r.write() => {
            Err("连接已中断。请检查网络或 VPN，确认服务可达后重新连接。")
        }
        "timeout" if !r.write() => Err("请求超时"),
        "size" if !r.write() => Err("结果过大，请减少读取条数。"),
        _ if p.docker_ssh() && !r.write() => Err(transport::FAILED),
        _ => Err(err),
    }
}
pub async fn probe(p: &Profile, password: &str) -> Result<(), &'static str> {
    run(p, password, &Command::new("probe", "")).await.map(drop)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    #[ignore = "disposable loopback mTLS Engine endpoints only"]
    async fn docker_transport_failures_are_not_authentication_errors()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut p = Profile::new("docker");
        p.host = "127.0.0.1".into();
        p.name = "loopback".into();
        p.tls = true;
        let secret = Zeroizing::new(std::fs::read_to_string(std::env::var(
            "FDSHELL_TEST_ENGINE_PEM",
        )?)?);
        for (endpoint, expected) in [
            ("TLS", Err(crate::adapter::TLS_FAILED)),
            ("DENIED", Err("请检查客户端证书与操作权限。")),
            (
                "LOST",
                Err("连接已中断。请检查网络或 VPN，确认服务可达后重新连接。"),
            ),
            ("READY", Ok(())),
        ] {
            p.port = std::env::var(format!("FDSHELL_TEST_ENGINE_{endpoint}"))?.parse()?;
            assert_eq!(probe(&p, &secret).await, expected, "{endpoint}");
        }
        p.protect = false;
        let stop = Command::new("stop", &"a".repeat(64));
        assert_eq!(
            run(&p, &secret, &stop).await.err(),
            Some("操作结果未知，请先核实服务器状态。")
        );
        Ok(())
    }

    #[tokio::test]
    #[ignore = "Needs the isolated Docker fixture and pinned tools"]
    async fn docker_cli_lab() -> Result<(), Box<dyn std::error::Error>> {
        let _fixture = crate::docker::LAB.lock().await;
        let path = std::path::PathBuf::from(std::env::var_os("LOCALAPPDATA").ok_or("root")?)
            .join("fdshell-test-services/docker");
        let secret = Zeroizing::new(std::fs::read_to_string(path.join("client.pem"))?);
        let mut p = Profile::new("docker");
        p.host = "127.0.0.1".into();
        p.port = 22376;
        p.protect = false;
        p.name = "lab".into();
        let mut cmd = Command::new("composeCheck", "");
        cmd.local = path
            .join("examples/compose.yaml")
            .to_str()
            .ok_or("path")?
            .to_owned();
        let result = run(&p, &secret, &cmd).await?;
        assert_eq!(
            result.first().map(decode).unwrap_or_default().trim(),
            "demo"
        );
        Ok(())
    }
    #[tokio::test]
    async fn read_only_rejects_mutations_before_contact() {
        let mut p = Profile::new("docker");
        p.host = "localhost".into();
        p.tls = false;
        assert!(p.validation_error().is_none());
        for op in [
            "start",
            "stop",
            "restart",
            "pause",
            "unpause",
            "exec",
            "run",
            "pull",
            "tag",
            "rename",
            "connect",
            "disconnect",
            "newvol",
            "rm",
            "rmvol",
            "newnet",
            "rmnet",
            "rmi",
            "unknown",
            "composeCheck",
            "composeDown",
            "composeUp",
            "composeList",
            "composeLogs",
            "composeStart",
            "composeStop",
            "build",
            "push",
            "saveimage",
            "loadimage",
            "cpout",
            "cpin",
            "exportfs",
        ] {
            assert_eq!(
                run(&p, "", &Command::new(op, "")).await.err(),
                Some("只读保护")
            );
        }
        p.host = "example.org".into();
        assert!(p.validation_error().is_some());
    }
}
