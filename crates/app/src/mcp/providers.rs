//! Static provider registry. No dynamic loading, credentials or connection lookup on the wire.
//! All executors run only after connection policy validation and a durable audit write.
use super::consent::ReadLease;
use crate::{Profile, adapter};
use serde_json::{Value, json};
use std::{future::Future, pin::Pin};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
const FAILED: &str = "CONNECTION_FAILED: check connectivity, credentials and permissions in fdshell. Refresh with fdshell_connections. Verify the outcome before retrying.";
pub const EXEC: &str = "fdshell_ssh_exec";
pub const SQL: &str = "fdshell_sql_inspect";
pub const REDIS: &str = "fdshell_redis_inspect";

type Response<'a> = Pin<Box<dyn Future<Output = Result<String, &'static str>> + Send + 'a>>;
type Handler = for<'a> fn(&'a mut Profile, &'a str, &'a str) -> Response<'a>;
type Cases = &'static [(&'static str, &'static str)];
mod data;
#[cfg(test)]
mod sql_lab;
enum Commands {
    Data(data::Kind),
    Closed(Cases),
    Shell {
        known: Cases,
        fallback: &'static str,
    },
}
pub struct Tool {
    pub name: &'static str,
    pub drivers: &'static [&'static str],
    description: &'static str,
    read_only: bool,
    commands: Commands,
    handler: Handler,
}
/// Only summary providers backed by desktop memory belong here. Never
/// infer a permission from a display label or an otherwise unknown driver.
pub(super) fn snapshot_tool(driver: &str) -> Option<&'static str> {
    match driver {
        "ssh" => Some("fdshell_ssh_metrics"),
        "mysql" | "postgres" | "dm" => Some("fdshell_sql_summary"),
        "redis" => Some("fdshell_redis_summary"),
        _ => None,
    }
}
pub static TOOLS: &[Tool] = &[
    Tool {
        name: EXEC,
        drivers: &["ssh"],
        description: "Run a single non-interactive sh command using a handle from fdshell_connections. Respect its command list. Never replay automatically.",
        read_only: false,
        commands: Commands::Shell {
            known: &[
                ("docker images", "fdshell_ssh_exec(docker images)"),
                ("docker ps", "fdshell_ssh_exec(docker ps)"),
                ("df -h", "fdshell_ssh_exec(df -h)"),
                ("uptime", "fdshell_ssh_exec(uptime)"),
                ("pwd", "fdshell_ssh_exec(pwd)"),
                ("ls", "fdshell_ssh_exec(ls)"),
                ("free -h", "fdshell_ssh_exec(free -h)"),
            ],
            fallback: "fdshell_ssh_exec(…)",
        },
        handler: |p, password, line| Box::pin(ssh(p, password, line)),
    },
    data::Kind::SshMonitor.tool(),
    data::Kind::SshProcesses.tool(),
    data::Kind::SshStop.tool(),
    data::Kind::SftpList.tool(),
    data::Kind::SftpRead.tool(),
    data::Kind::SftpWrite.tool(),
    data::Kind::SftpManage.tool(),
    Tool {
        name: SQL,
        drivers: &["mysql", "postgres", "dm"],
        description: "List live databases (DM8 schemas) or server time using the saved transport. loaded_databases reads only the current desktop directory page.",
        read_only: true,
        commands: Commands::Closed(&[
            ("databases", "fdshell_sql_inspect(databases)"),
            ("time", "fdshell_sql_inspect(time)"),
            ("loaded_databases", "fdshell_sql_inspect(loaded_databases)"),
        ]),
        handler: |p, password, line| Box::pin(sql(p, password, line)),
    },
    Tool {
        name: REDIS,
        drivers: &["redis"],
        description: "Run diagnostics on Redis listed by fdshell_connections.",
        read_only: true,
        commands: Commands::Closed(&[
            ("PING", "fdshell_redis_inspect(PING)"),
            ("DBSIZE", "fdshell_redis_inspect(DBSIZE)"),
        ]),
        handler: |p, password, line| Box::pin(redis_query(p, password, line)),
    },
    Tool {
        name: "fdshell_mqtt_inspect",
        drivers: &["mqtt"],
        description: "Check MQTT authentication with a unique temporary client. No subscriptions or Will.",
        read_only: true,
        commands: Commands::Closed(&[("connect", "fdshell_mqtt_inspect(connect)")]),
        handler: |p, password, _| {
            Box::pin(async move {
                crate::mqtt::probe(p, password).await.map_err(|_| FAILED)?;
                Ok("CONNACK".into())
            })
        },
    },
    data::Kind::DockerList.tool(),
    data::Kind::DockerInspect.tool(),
    data::Kind::DockerLogs.tool(),
    data::Kind::DockerControl.tool(),
    data::Kind::DockerHub.tool(),
    data::Kind::DockerPlan.tool(),
    data::Kind::DockerDeploy.tool(),
    data::Kind::DockerEngine.tool(),
    data::Kind::DockerResource.tool(),
    data::Kind::DockerCreate.tool(),
    data::Kind::DockerRename.tool(),
    data::Kind::QueueProbe.tool(),
    data::Kind::KafkaList.tool(),
    data::Kind::KafkaBrokers.tool(),
    data::Kind::RocketLag.tool(),
    data::Kind::KafkaPartitions.tool(),
    data::Kind::KafkaGroups.tool(),
    data::Kind::KafkaLag.tool(),
    data::Kind::KafkaRead.tool(),
    data::Kind::KafkaPublish.tool(),
    data::Kind::KafkaCreate.tool(),
    data::Kind::RocketList.tool(),
    data::Kind::RocketRoute.tool(),
    data::Kind::RocketRead.tool(),
    data::Kind::RocketPublish.tool(),
    data::Kind::RabbitList.tool(),
    data::Kind::RabbitExchanges.tool(),
    data::Kind::RabbitBindings.tool(),
    data::Kind::RabbitPublish.tool(),
    data::Kind::RabbitRequeue.tool(),
    data::Kind::RabbitDeclare.tool(),
    data::Kind::RabbitExchange.tool(),
    data::Kind::RabbitBind.tool(),
    data::Kind::RabbitAck.tool(),
    data::Kind::Subscribe.tool(),
    data::Kind::Shared.tool(),
    data::Kind::Publish.tool(),
    data::Kind::Retain.tool(),
    data::Kind::ClearRetained.tool(),
    data::Kind::Query.tool(),
    data::Kind::Update.tool(),
    data::Kind::AddColumn.tool(),
    data::Kind::SqlCatalog.tool(),
    data::Kind::SqlManage.tool(),
    data::Kind::SqlInsert.tool(),
    data::Kind::Get.tool(),
    data::Kind::Set.tool(),
    data::Kind::RedisConsole.tool(),
    data::Kind::RedisScan.tool(),
    data::Kind::RedisRead.tool(),
    data::Kind::RedisHset.tool(),
    data::Kind::RedisExpire.tool(),
];
impl Tool {
    pub(super) fn presets(&self) -> impl Iterator<Item = &'static str> {
        let list: Cases = match self.commands {
            Commands::Shell { known, .. } => known,
            _ => &[],
        };
        list.iter().map(|(name, _)| *name)
    }
    pub(super) fn preset(&self, line: &str) -> Option<&'static str> {
        self.presets().find(|c| *c == line)
    }

    pub fn eligible(&self, p: &Profile) -> bool {
        p.mcp_endpoint()
            && self.drivers.contains(&p.driver.as_str())
            && !(matches!(self.commands, Commands::Data(data::Kind::Shared))
                && p.mqtt.as_deref().is_some_and(|cfg| !cfg.v5))
            && (!matches!(
                self.commands,
                Commands::Data(
                    data::Kind::Query
                        | data::Kind::Update
                        | data::Kind::AddColumn
                        | data::Kind::SqlCatalog
                        | data::Kind::SqlManage
                        | data::Kind::SqlInsert
                )
            ) || p.has_mcp_sql_scope())
    }
    pub fn permitted(&self, p: &Profile, line: &str) -> bool {
        self.eligible(p)
            && self.audit_command(line).is_some()
            && (!p.mcp_protected()
                || self.read_only
                || matches!(self.commands, Commands::Shell { .. }))
            && match self.commands {
                Commands::Shell { known, .. } if p.mcp_protected() => {
                    known.iter().any(|(c, _)| *c == line)
                }
                _ => true,
            }
    }
    pub fn describe(&self, p: &Profile, handle: String) -> Value {
        let commands = match self.commands {
            Commands::Data(_) => Value::Null,
            Commands::Shell { .. } if !p.mcp_protected() => Value::Null,
            Commands::Shell { known, .. } | Commands::Closed(known) => {
                json!(known.iter().map(|(c, _)| *c).collect::<Vec<_>>())
            }
        };
        let mut tools = TOOLS
            .iter()
            .filter(|t| t.eligible(p) && (!p.mcp_protected() || t.read_only || t.name == EXEC))
            .map(|t| t.name)
            .collect::<Vec<_>>();
        tools.extend(snapshot_tool(&p.driver));
        let read_only = p.mcp_protected()
            || (matches!(p.driver.as_str(), "mysql" | "postgres" | "dm")
                && !tools.contains(&"fdshell_sql_update"));
        let transport = match p.driver.as_str() {
            "ssh" => "ssh",
            "docker" if !p.tls => "local-pipe",
            _ if p.tls => "tls",
            _ => "plaintext",
        };
        let mut item = json!({"transport":transport,"approval":"desktop-on-first-use","connectionId":handle,"ref":p.id,"driver":p.driver,"readOnly":read_only,"tool":self.name,"commands":commands,"tools":tools});
        if matches!(p.driver.as_str(), "mysql" | "postgres" | "dm") && !p.has_mcp_sql_scope() {
            item["restriction"] = json!(
                "MCP_SCOPE_UNSET: select a database or schema in the desktop connection settings to enable table access."
            );
        }
        item
    }
    pub fn arguments(&self, v: &Value) -> Option<String> {
        if matches!(self.commands, Commands::Data(_)) {
            v.as_object()?;
            Some(v.to_string())
        } else {
            Some(v.as_str()?.into())
        }
    }
    pub fn audit_command(&self, line: &str) -> Option<&'static str> {
        if let Commands::Data(k) = self.commands {
            return k.audit(line);
        }
        if line.is_empty()
            || line.trim() != line
            || line.len() > 512
            || !line.bytes().all(|b| matches!(b, 32..=126))
        {
            return None;
        }
        let (cases, other) = match self.commands {
            Commands::Data(_) => return None,
            Commands::Closed(cases) => (cases, None),
            Commands::Shell { known, fallback } => (known, Some(fallback)),
        };
        cases
            .iter()
            .find(|(cmd, _)| *cmd == line)
            .map(|(_, audit)| *audit)
            .or(other)
    }
    pub fn schema(&self) -> Value {
        let command = match self.commands {
            Commands::Data(k) => k.schema(),
            Commands::Closed(cases) => {
                json!({"type":"string","enum":cases.iter().map(|(cmd,_)|cmd).collect::<Vec<_>>()})
            }
            Commands::Shell { .. } => {
                json!({"type":"string","minLength":1,"maxLength":512,"pattern":"^[!-~]([ -~]*[!-~])?$"})
            }
        };
        json!({"name":self.name,"description":self.description,
            "inputSchema":{"type":"object","properties":{"connectionId":{"type":"string"},"command":command},"required":["connectionId","command"],"additionalProperties":false},
            "annotations":{"readOnlyHint":self.read_only,"openWorldHint":true}})
    }
    pub async fn execute(&self, p: Profile, command: &str) -> Result<String, &'static str> {
        if !p.valid()
            || !self.permitted(&p, command)
            || (self.name == SQL && command == "loaded_databases")
        {
            return Err(FAILED);
        }
        let (mut p, password) = tokio::task::spawn_blocking(move || {
            let pass = p.password();
            (p, pass)
        })
        .await
        .map_err(|_| FAILED)?;
        let password = password.map_err(|_| "CREDENTIAL_UNAVAILABLE: update the saved connection in fdshell and call fdshell_connections again.")?;
        let output = zeroize::Zeroizing::new((self.handler)(&mut p, &password, command).await?);
        // The role and a database are frequently both called "postgres".
        // This typed projection has no user field. Keep the secret filter.
        let redact_user =
            if (self.name == SQL && command == "databases") || self.name == "fdshell_sql_catalog" {
                ""
            } else {
                &p.user
            };
        // Only decode our own envelopes. Raw logs and user JSON must keep
        // their key order, whitespace, duplicate fields and number precision.
        use data::Kind::*;
        if matches!(
            self.commands,
            Commands::Data(
                SshMonitor
                    | SshProcesses
                    | SftpList
                    | SftpRead
                    | SftpWrite
                    | SftpManage
                    | SqlCatalog
                    | RedisScan
                    | RedisRead
                    | RedisHset
                    | RedisExpire
                    | Subscribe
                    | Shared
                    | QueueProbe
                    | KafkaList
                    | KafkaBrokers
                    | KafkaPartitions
                    | KafkaGroups
                    | KafkaLag
                    | KafkaRead
                    | RocketList
                    | RocketLag
                    | RocketRoute
                    | RocketRead
                    | RabbitList
                    | RabbitExchanges
                    | RabbitBindings
                    | RabbitRequeue
                    | RabbitAck
                    | DockerList
                    | DockerEngine
                    | DockerResource
            )
        ) && output.starts_with(['{', '['])
            && let Ok(mut data @ (Value::Object(_) | Value::Array(_))) =
                serde_json::from_str::<Value>(&output)
        {
            // Keep object keys, counters and cursors intact even when a role is named "a".
            filter_values(&mut data, &password, redact_user);
            let body = data.to_string();
            if body.len() >= 5800 {
                return Err("RESULT_TOO_LARGE: narrow the selection or read a smaller page.");
            }
            return Ok(body);
        }
        Ok(filtered(&output, &password, redact_user))
    }
}
fn filter_values(value: &mut Value, password: &str, user: &str) {
    match value {
        Value::String(s) => *s = filtered(s, password, user),
        Value::Array(values) => values
            .iter_mut()
            .for_each(|v| filter_values(v, password, user)),
        Value::Object(fields) => fields
            .values_mut()
            .for_each(|v| filter_values(v, password, user)),
        _ => {}
    }
}
fn filtered(output: &str, password: &str, user: &str) -> String {
    // Strip invisible formatting before matching, so filtering cannot
    // concatenate separate pieces into a visible credential.
    let visible = |c: &char| {
        (!c.is_control() || matches!(c, '\n' | '\t'))
            && !matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}'|'\u{200b}'..='\u{200f}'|'\u{feff}')
    };
    let mut text = zeroize::Zeroizing::new(output.chars().filter(visible).collect::<String>());
    for raw in [password, user] {
        let secret = zeroize::Zeroizing::new(raw.chars().filter(visible).collect::<String>());
        if !secret.is_empty() && text.contains(secret.as_str()) {
            text = zeroize::Zeroizing::new(text.replace(secret.as_str(), "[redacted]"));
        }
    }
    let mut result = String::new();
    for ch in text.chars() {
        result.push(ch);
        if result.len() >= 5800 {
            result.push_str("\n[truncated]");
            break;
        }
    }
    result
}

pub(crate) async fn run_command(
    cmd: std::process::Command,
    line: &str,
) -> Result<String, &'static str> {
    let crate::child_io::Pipes {
        mut child,
        mut tx,
        rx,
    } = crate::child_io::Pipes::spawn(cmd)
        .await
        .map_err(|_| FAILED)?;
    tx.write_all(line.as_bytes()).await.map_err(|_| FAILED)?;
    tx.write_all(b"\n").await.map_err(|_| FAILED)?;
    drop(tx);
    let mut buf = zeroize::Zeroizing::new(Vec::new());
    rx.take(65537)
        .read_to_end(&mut buf)
        .await
        .map_err(|_| FAILED)?;
    if buf.len() > 65536 {
        return Err("Output exceeds 64 KiB. Remote outcome unknown.");
    }
    let status = child.wait().await.map_err(|_| FAILED)?;
    if !status.success() {
        return Err("SSH command failed. Verify the remote state before retrying.");
    }
    Ok(String::from_utf8_lossy(&buf).into_owned())
}

async fn ssh(p: &mut Profile, password: &str, line: &str) -> Result<String, &'static str> {
    let (cmd, _lease) = adapter::approved_ssh(p, password)
        .await
        .map_err(|_| FAILED)?;
    run_command(cmd, line).await
}
async fn sql(p: &mut Profile, password: &str, command: &str) -> Result<String, &'static str> {
    // PostgreSQL roles may have CONNECT on the configured database only.
    if command == "databases" && p.driver != "postgres" {
        p.database.clear();
    }
    let mut link = ReadLease::sql(p, password).await.map_err(|_| FAILED)?;
    let answer = match command {
        "databases" => crate::catalog::directory::Cursor::default()
            .fetch_on(&mut link)
            .await
            .map_err(|_| FAILED)?
            .rows
            .into_iter()
            .map(|r| r.0)
            .collect::<Vec<_>>()
            .join("\n"),
        "time" => adapter::server_time(&mut link).await.map_err(|_| FAILED)?,
        _ => return Err(FAILED),
    };
    ReadLease::release_sql(p, link);
    Ok(answer)
}
async fn redis_query(
    p: &mut Profile,
    password: &str,
    command: &str,
) -> Result<String, &'static str> {
    let mut c = ReadLease::connect(p, password).await.map_err(|_| FAILED)?;
    let result = match command {
        "PING" => {
            let r = redis::cmd("PING")
                .query_async::<String>(&mut c.inner)
                .await
                .map_err(|_| FAILED)?;
            if r != "PONG" {
                return Err(FAILED);
            }
            Ok(r)
        }
        "DBSIZE" => redis::cmd("DBSIZE")
            .query_async::<u64>(&mut c.inner)
            .await
            .map(|n| n.to_string())
            .map_err(|_| FAILED),
        _ => Err(FAILED),
    };
    if result.is_ok() {
        ReadLease::release(p, c);
    }
    result
}
#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn large_command_output_stops_at_limit_and_next_call_works()
    -> Result<(), Box<dyn std::error::Error>> {
        use std::os::windows::process::CommandExt;
        let cmd = || {
            let mut c = std::process::Command::new("cmd.exe");
            c.args(["/D", "/Q"]).creation_flags(0x08000000);
            c
        };
        let answer = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            run_command(
                cmd(),
                "for /L %i in (1,1,1000000) do @echo 1234567890123456789012345678901234567890",
            ),
        )
        .await
        .map_err(|_| "timed out waiting for the 64 KiB output guard")?;
        assert!(answer.is_err_and(|s| s.contains("64 KiB")));
        let next = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            run_command(cmd(), "echo completed"),
        )
        .await
        .map_err(|_| "timed out waiting for the command after overflow")??;
        assert!(next.contains("completed"));
        Ok(())
    }
    #[test]
    fn output_redacts_local_identity_and_controls() {
        let mut data = json!({"data":["secret",{"count":2,"name":"a"}]});
        filter_values(&mut data, "secret", "a");
        assert_eq!(data["data"][1]["count"], 2);
        assert_eq!(data["data"][1]["name"], "[redacted]");
        assert!(!data.to_string().contains("secret"));
        assert_eq!(
            filtered("alice secret\u{202e}\u{1b}!", "secret", "alice"),
            "[redacted] [redacted]!"
        );
        assert_eq!(
            filtered("al\u{200b}ice sec\u{001b}ret", "secret", "alice"),
            "[redacted] [redacted]"
        );
        assert!(filtered(&"abc".repeat(4096), "", "").len() < 5900);
    }
}

#[cfg(test)]
mod docker_tests {
    use super::*;
    use crate::mcp::consent::{Scope, options};
    #[test]
    fn docker_grants_are_distinct_and_reject_non_lifecycle_actions()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut p = Profile::new("docker");
        p.name = "lab".into();
        p.host = "127.0.0.1".into();
        let tool = TOOLS
            .iter()
            .find(|t| t.name == "fdshell_docker_control")
            .ok_or("tool")?;
        let cmd = |s: &str| json!({"id":"a".repeat(64),"action":s}).to_string();
        assert!(!tool.eligible(&p));
        p.mcp_access = true;
        assert_eq!(
            options(&p),
            vec![Scope::DockerRead, Scope::DockerLogs, Scope::DockerHub]
        );
        assert!(!tool.permitted(&p, &cmd("stop")));
        p.protect = false;
        assert!(options(&p).contains(&Scope::DockerControl));
        assert!(tool.permitted(&p, &cmd("pause")));
        assert_eq!(
            tool.audit_command(&cmd("pause")),
            Some("fdshell_docker_control(pause)")
        );
        for s in ["exec", "rm", "run", "pull", "start?", "delete"] {
            assert!(!tool.permitted(&p, &cmd(s)));
        }
        assert!(!tool.permitted(&p, r#"{"id":"lab","action":"start"}"#));
        p.tls = false;
        assert!(!tool.eligible(&p));
        Ok(())
    }
    #[tokio::test]
    #[ignore = "Only for the disposable Docker loopback lab. Pauses and resumes lab-hello."]
    async fn docker_lab_providers() -> Result<(), Box<dyn std::error::Error>> {
        let _fixture = crate::docker::LAB.lock().await;
        let mut p = Profile::new("docker");
        p.name = "lab".into();
        p.host = "127.0.0.1".into();
        p.port = 22376;
        p.mcp_access = true;
        let path = std::path::PathBuf::from(std::env::var_os("LOCALAPPDATA").ok_or("root")?)
            .join("fdshell-test-services/docker/client.pem");
        let secret = zeroize::Zeroizing::new(std::fs::read_to_string(path)?);
        crate::mqtt::check_identity(&secret)?;
        p.set_password(&secret)?;
        let tool = |name: &str| TOOLS.iter().find(|t| t.name == name).ok_or("tool");
        let text = tool("fdshell_docker_list")?
            .execute(p.clone(), r#"{"resource":"containers"}"#)
            .await?;
        let rows: Vec<crate::queue::Item> = serde_json::from_str(&text)?;
        let id = &rows
            .iter()
            .find(|r| r.name == "lab-hello")
            .ok_or("missing")?
            .key;
        let cmd = |action: &str| json!({"id":id,"action":action}).to_string();
        let info = tool("fdshell_docker_inspect")?
            .execute(p.clone(), &cmd("inspect"))
            .await?;
        assert!(info.contains("lab-hello") && !info.contains("Env"));
        let logs = tool("fdshell_docker_logs")?
            .execute(p.clone(), &json!({"id":id}).to_string())
            .await?;
        assert!(logs.contains("hello"));
        let control = tool("fdshell_docker_control")?;
        assert!(control.execute(p.clone(), &cmd("pause")).await.is_err());
        p.protect = false;
        control.execute(p.clone(), &cmd("pause")).await?;
        control.execute(p.clone(), &cmd("unpause")).await?;
        Ok(())
    }
}
