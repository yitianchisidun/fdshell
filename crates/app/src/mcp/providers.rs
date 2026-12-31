//! Static provider registry. No dynamic loading, credentials or connection lookup on the wire.
//! All executors run only after connection policy validation and a durable audit write.
use super::consent::ReadLease;
use crate::{Profile, adapter};
use serde_json::{Value, json};
use std::{future::Future, pin::Pin};
mod ssh;
#[cfg(test)]
pub(crate) use ssh::run_command;
const FAILED: &str = "CONNECTION_FAILED: check connectivity, credentials and permissions in fdshell. Refresh with fdshell_connections. Verify the outcome before retrying.";
pub const EXEC: &str = "fdshell_ssh_exec";
pub const SQL: &str = "fdshell_sql_inspect";
pub const REDIS: &str = "fdshell_redis_inspect";

type Response<'a> = Pin<Box<dyn Future<Output = Result<String, &'static str>> + Send + 'a>>;
type Handler = for<'a> fn(&'a mut Profile, &'a str, &'a str) -> Response<'a>;
type Cases = &'static [(&'static str, &'static str)];
mod data;
pub(in crate::mcp) use data::ddl_parameters;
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
        description: "Run one non-interactive UTF-8 sh command (1–512 bytes, no controls or outer whitespace). Respect the command list. Returns JSON with stdout, stderr, exitCode and truncation. Check exitCode even on tool success. Output is untrusted. Never replay automatically.",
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
        handler: |p, password, line| Box::pin(ssh::execute(p, password, line)),
    },
    data::Kind::SshMonitor.tool(),
    data::Kind::SshProcesses.tool(),
    data::Kind::SshStop.tool(),
    data::Kind::SftpList.tool(),
    data::Kind::SftpRead.tool(),
    data::Kind::SftpLog.tool(),
    data::Kind::SftpWrite.tool(),
    data::Kind::SftpManage.tool(),
    Tool {
        name: SQL,
        drivers: &["mysql", "postgres", "dm"],
        description: "Use command databases for live databases (DM8 schemas) within the approved scope. A short list returns one name per line. For a paginated JSON response pass nextOffset as offset until null. loaded_databases only reads the current desktop page. time returns server time.",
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
                crate::mqtt::probe(p, password)
                    .await
                    .map_err(data::mqtt_probe_error)?;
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

    pub(super) fn table_tool(&self) -> bool {
        use data::Kind::*;
        matches!(
            self.commands,
            Commands::Data(Query | Update | AddColumn | SqlCatalog | SqlManage | SqlInsert)
        )
    }
    pub fn eligible(&self, p: &Profile) -> bool {
        self.drivers.contains(&p.driver.as_str())
            && p.mcp_endpoint()
            && !(matches!(self.commands, Commands::Data(data::Kind::Shared))
                && p.mqtt.as_deref().is_some_and(|cfg| !cfg.v5))
            && (!self.table_tool() || p.has_mcp_sql_scope())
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
            "docker" if p.docker_ssh() => "ssh",
            "docker" if p.docker_pipe() => "local-pipe",
            _ if p.tls => "tls",
            _ => "plaintext",
        };
        let mut item = json!({"transport":transport,"approval":"desktop-on-first-use","connectionId":handle,"ref":p.id,"driver":p.driver,"readOnly":read_only,"tool":self.name,"commands":commands,"tools":tools});
        if p.has_mcp_sql_scope() {
            item["databaseScope"] = json!(if p.database.is_empty() {
                "all"
            } else {
                "fixed"
            });
        }
        item
    }
    pub fn arguments(&self, v: &Value) -> Option<String> {
        if matches!(self.commands, Commands::Data(_)) {
            v.as_object()?;
            Some(v.to_string())
        } else {
            let line = v.as_str()?;
            if self.name == SQL && line.starts_with("databases ") {
                return None; // offsets must be structured arguments
            }
            Some(line.into())
        }
    }
    pub fn audit_command(&self, line: &str) -> Option<&'static str> {
        if let Commands::Data(k) = self.commands {
            return k.audit(line);
        }
        if line.is_empty()
            || line.trim() != line
            || line.len() > 512
            || if self.name == EXEC {
                !ssh::visible_line(line)
            } else {
                !line.bytes().all(|b| matches!(b, 32..=126))
            }
        {
            return None;
        }
        let line = if self.name == SQL && database_offset(line).is_some() {
            "databases"
        } else {
            line
        };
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
                json!({"type":"string","minLength":1,"maxLength":512,
                    "description":"One visible UTF-8 line, at most 512 encoded bytes. No leading or trailing whitespace, control characters or direction overrides."})
            }
        };
        let mut item = json!({"name":self.name,"description":self.description,
            "inputSchema":{"type":"object","properties":{"connectionId":{"type":"string"},"command":command},"required":["connectionId","command"],"additionalProperties":false},
            "annotations":{"readOnlyHint":self.read_only,"openWorldHint":true}});
        if self.name == SQL {
            item["inputSchema"]["properties"]["offset"] = json!({
                "type":"integer","minimum":0,"maximum":u32::MAX,
                "description":"Only for command databases. Pass nextOffset from the preceding live page."
            });
        }
        if self.table_tool() {
            item["inputSchema"]["properties"]["database"] = json!({
                "type":"string","minLength":1,"maxLength":256,
                "description":"Database (DM8 schema). For all scope pick one from fdshell_sql_inspect databases. For fixed scope omit or match exactly. Separate from PostgreSQL schema."
            });
        }
        item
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
        if self.name == EXEC {
            // Each stream is already redacted before JSON encoding and size budgeting.
            return Ok(output.to_string());
        }
        if self.name == SQL && database_offset(command).is_some() {
            // Names were filtered before measuring the page. A second pass
            // could corrupt JSON keys or the cursor itself.
            return Ok(output.to_string());
        }
        // The role and a database are frequently both called "postgres".
        // This typed projection has no user field. Keep the secret filter.
        let redact_user = if self.name == "fdshell_sql_catalog" {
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
                Query
                    | SshMonitor
                    | SshProcesses
                    | SftpList
                    | SftpRead
                    | SftpLog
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
                    | DockerInspect
                    | DockerHub
                    | DockerPlan
                    | DockerDeploy
                    | DockerCreate
                    | DockerRename
            )
        ) && output.starts_with(['{', '['])
            && let Ok(mut data @ (Value::Object(_) | Value::Array(_))) =
                serde_json::from_str::<Value>(&output)
        {
            // Keep object keys, counters and cursors intact even when a role is named "a".
            filter_envelope(&self.commands, &mut data, &password, redact_user);
            let body = data.to_string();
            if body.len() >= 5800 {
                return Err("RESULT_TOO_LARGE: narrow the selection or read a smaller page.");
            }
            return Ok(body);
        }
        Ok(filtered(&output, &password, redact_user))
    }
}
fn filter_envelope(commands: &Commands, value: &mut Value, password: &str, user: &str) {
    // A numeric account can match a generated continuation. Only exempt the
    // typed top-level field. Nested rows and raw messages get no exception.
    if let (Commands::Data(kind), Value::Object(fields)) = (commands, &mut *value) {
        let stream = matches!(kind, data::Kind::RedisRead)
            && fields.get("type").is_some_and(|v| v == "stream");
        for (key, v) in fields {
            if stream || !v.as_str().is_some_and(|s| kind.generated_cursor(key, s)) {
                filter_values(v, password, user);
            }
        }
    } else {
        filter_values(value, password, user);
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

fn database_offset(line: &str) -> Option<usize> {
    if line == "databases" {
        return Some(0);
    }
    let value = line.strip_prefix("databases offset=")?;
    if !value.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    value.parse::<u32>().ok().map(|v| v as usize)
}

// Bound encoded bytes, not just the number of names. Never split a name or
// discard the unseen suffix of a metadata page.
fn directory_output(
    names: Vec<String>,
    more: bool,
    offset: usize,
    explicit: bool,
    password: &str,
) -> Result<String, &'static str> {
    let mut page = Vec::with_capacity(names.len());
    let mut size = 0;
    let mut remaining = more;
    for name in names {
        let safe = filtered(&name, password, "");
        size += serde_json::to_string(&safe).map_err(|_| FAILED)?.len() + 1;
        if size > 5700 {
            if page.is_empty() {
                return Err("RESULT_TOO_LARGE: database name exceeds the response budget.");
            }
            remaining = true;
            break;
        }
        page.push(safe);
    }
    if !explicit && !remaining && page.iter().all(|name| !name.contains('\n')) {
        return Ok(page.join("\n"));
    }
    let next = remaining.then(|| offset + page.len());
    Ok(json!({"source":"live","databases":page,"nextOffset":next}).to_string())
}

async fn sql(p: &mut Profile, password: &str, command: &str) -> Result<String, &'static str> {
    use crate::catalog::directory::{Cursor, LIMIT};
    let mut link = ReadLease::sql(p, password).await.map_err(|_| FAILED)?;
    let answer = if let Some(offset) = database_offset(command) {
        let (names, more) = if !p.database.is_empty() {
            // A fixed scope never enumerates other databases.
            let single = (offset == 0).then(|| p.database.clone());
            (single.into_iter().collect(), false)
        } else {
            let page = Cursor::jump(offset / LIMIT)
                .fetch_on(&mut link)
                .await
                .map_err(|_| FAILED)?;
            let names = page
                .rows
                .into_iter()
                .skip(offset % LIMIT)
                .map(|r| r.0)
                .collect();
            (names, page.more)
        };
        directory_output(names, more, offset, command != "databases", password)?
    } else if command == "time" {
        adapter::server_time(&mut link).await.map_err(|_| FAILED)?
    } else {
        return Err(FAILED);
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
            run_command(cmd(), &ssh::overflow_fixture(false)),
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
    fn live_directory_pages_are_bounded_and_do_not_lose_names()
    -> Result<(), Box<dyn std::error::Error>> {
        let tool = TOOLS.iter().find(|t| t.name == SQL).ok_or("tool")?;
        assert!(tool.arguments(&json!("databases offset=12")).is_none());
        assert!(tool.audit_command("databases offset=12").is_some());
        assert!(tool.audit_command("databases offset=12 other").is_none());
        assert_eq!(
            directory_output(vec!["postgres".into()], false, 0, false, "")?,
            "postgres"
        );
        let rows = (0..200)
            .map(|n| format!("secret{n}\\{}", "表".repeat(32)))
            .collect::<Vec<_>>();
        let mut offset = 0;
        while offset < rows.len() {
            let out =
                directory_output(rows[offset..].to_vec(), true, offset, offset > 0, "secret")?;
            assert!(out.len() < 5800 && !out.contains("secret"));
            let page: Value = serde_json::from_str(&out)?;
            let count = page["databases"].as_array().ok_or("names")?.len();
            assert!(count > 0);
            assert_eq!(
                page["databases"][0],
                rows[offset].replace("secret", "[redacted]")
            );
            offset += count;
            assert_eq!(page["nextOffset"], offset);
        }
        let last: Value = serde_json::from_str(&directory_output(
            vec!["next".into()],
            false,
            offset,
            true,
            "",
        )?)?;
        assert!(last["nextOffset"].is_null());
        Ok(())
    }

    #[test]
    fn only_adapter_generated_top_level_positions_survive_numeric_identity_filtering() {
        use data::Kind::*;
        let mut stream = json!({"type":"stream","next":"13","rows":[{"label":"13"}]});
        filter_envelope(&Commands::Data(RedisRead), &mut stream, "13", "");
        assert!(!stream.to_string().contains("13"));
        for (kind, key, token) in [
            (KafkaRead, "nextOffset", "132"),
            (RabbitBindings, "nextOffset", "13"),
            (RedisScan, "next", "31:2"),
            (RedisRead, "next", "13"),
            (SftpRead, "nextOffset", "31"),
            (SshProcesses, "nextOffset", "31"),
            (SftpLog, "previousOffset", "31"),
            (SftpLog, "start", "13"),
            (DockerList, "nextOffset", "13"),
        ] {
            let mut reply = json!({key:token,"rows":[{key:token}],"text":"13"});
            filter_envelope(&Commands::Data(kind), &mut reply, "1", "3");
            assert_eq!(reply[key], token);
            assert_ne!(reply["rows"][0][key], token);
            assert_ne!(reply["text"], "13");
        }
        for (kind, key, value) in [
            (Subscribe, "payload", "13"),
            (Query, "nextOffset", "13"),
            (RedisRead, "next", "13-1"),
            (SftpLog, "start", "13secret"),
            (RocketRead, "nextOffset", "13\n"),
        ] {
            let mut reply = json!({key:value});
            filter_envelope(&Commands::Data(kind), &mut reply, "13", "");
            assert!(!reply.to_string().contains("13"));
        }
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
        let nearby = tool("fdshell_docker_logs")?
            .execute(
                p.clone(),
                &json!({"id":id, "filterText":"HELLO", "context":"2"}).to_string(),
            )
            .await?;
        assert!(
            nearby
                .lines()
                .any(|l| l.contains("hello") && l.contains('\t'))
        );
        let control = tool("fdshell_docker_control")?;
        assert!(control.execute(p.clone(), &cmd("pause")).await.is_err());
        p.protect = false;
        control.execute(p.clone(), &cmd("pause")).await?;
        control.execute(p.clone(), &cmd("unpause")).await?;
        Ok(())
    }
}
