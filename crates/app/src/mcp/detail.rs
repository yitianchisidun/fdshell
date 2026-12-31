//! Record the effective MCP command, never the profile, transport envelope,
//! credential store, stdin, program output or remote files. Every executed
//! command has already been bounded and validated by its provider.
use serde_json::Value;

pub(super) const LIMIT: usize = 8192;
const MASK: &str = "⟦…⟧";

fn sensitive(s: &str) -> bool {
    let text = s.to_ascii_lowercase();
    [
        "password",
        "passwd",
        "authorization:",
        "proxy-authorization",
        "cookie:",
        "api_key",
        "api-key",
        "apikey",
        "secret=",
        "secret:",
        "secret_key",
        "token=",
        "token:",
        "token ",
        "bearer ",
        "--secret",
        "--pass",
        "--auth",
        "--user ",
        "--header ",
        "sshpass ",
        " -h 'authorization",
        "---begin ",
        "private key",
        "pwd=",
        "accesskey",
        "signature=",
        "private_key",
        "-password",
        "auth=",
        "requirepass ",
    ]
    .iter()
    .any(|pattern| text.contains(pattern))
        || text
            .split_ascii_whitespace()
            .any(|word| word.contains("://") && word.contains('@'))
        || (text.contains("redis-cli ") && text.contains(" -a "))
        || (text.contains("curl ") && text.contains(" -u "))
        || (text.contains(" -e ") && text.contains("_key="))
        || text.contains("\"token\"")
        || text.contains("\"secret\"")
        || ([
            "mysql ",
            "mariadb ",
            "redis-cli ",
            "mongosh ",
            "docker login ",
            "psql ",
        ]
        .iter()
        .any(|program| text.contains(program))
            && text.contains(" -p"))
}

// A value can be a credential even if only its selector identifies it.
fn credential_selector(v: Option<&Value>) -> bool {
    v.and_then(Value::as_str).is_some_and(|s| {
        let name = s.to_ascii_lowercase();
        sensitive(s)
            || ["secret", "token", "credential", "privatekey", "access_key"]
                .iter()
                .any(|part| name.contains(part))
            || name
                .split(|c: char| !c.is_ascii_alphanumeric())
                .any(|part| matches!(part, "pwd" | "pass" | "auth"))
    })
}

fn displayable(s: &str) -> bool {
    !s.chars().any(|c| (c.is_control() && !matches!(c,'\n'|'\r'|'\t')) ||
        matches!(c, '\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}'|'\u{200b}'..='\u{200f}'|'\u{feff}'))
}
fn protected(len: usize) -> String {
    format!("{MASK} ({len} B)")
}
fn command(s: &str) -> String {
    if !displayable(s) || sensitive(s) {
        protected(s.len())
    } else {
        s.to_owned()
    }
}
pub(super) fn scoped(tool: &str, line: &str, database: Option<&str>) -> String {
    let body = describe(tool, line);
    let Some(db) = database else { return body };
    let value = serde_json::json!({"database":command(db),"command":body}).to_string();
    if value.len() > LIMIT {
        protected(value.len())
    } else {
        value
    }
}
pub(super) fn describe(tool: &str, line: &str) -> String {
    if line.len() > LIMIT {
        return protected(line.len());
    }
    if tool == super::providers::EXEC || !line.starts_with('{') {
        return command(line);
    }
    let Ok(Value::Object(mut fields)) = serde_json::from_str::<Value>(line) else {
        return protected(line.len());
    };
    if matches!(tool, "fdshell_sql_query" | "fdshell_sql_insert")
        && let Some(sql) = fields.get("sql").and_then(Value::as_str)
        && !sql.is_empty()
    {
        return command(sql);
    }
    let hide_values =
        credential_selector(fields.get("field")) || credential_selector(fields.get("key"));
    let hide_id = credential_selector(fields.get("primaryKey"));
    let mut changed = false;
    for (key, val) in &mut fields {
        if tool == "fdshell_sql_manage" && key == "value" {
            *val = Value::String(MASK.into());
            changed = true;
            continue;
        }
        let Some(s) = val.as_str() else {
            return protected(line.len());
        };
        if matches!(
            key.as_str(),
            "payload"
                | "filterText"
                | "headers"
                | "messageKey"
                | "properties"
                | "correlationBase64"
                | "password"
                | "token"
                | "secret"
                | "authorization"
                | "fileContent"
                | "privateKey"
        ) || (hide_values && matches!(key.as_str(), "expected" | "value"))
            || (hide_id && key == "id")
            || sensitive(s)
            || !displayable(s)
        {
            *val = Value::String(protected(s.len()));
            changed = true;
        }
    }
    if !changed {
        return line.to_owned();
    }
    let text = Value::Object(fields).to_string();
    if text.len() > LIMIT {
        protected(line.len())
    } else {
        text
    }
}

#[cfg(test)]
mod tests {
    use super::{super::providers::EXEC, *};
    #[test]
    fn ddl_literals_are_masked_independently_of_column_names() {
        for value in [r#""private""#, "67890", r#"["private", "hidden"]"#] {
            let line = format!(r#"{{"field":"status","value":{value}}}"#);
            let text = describe("fdshell_sql_manage", &line);
            assert_eq!(text, format!(r#"{{"field":"status","value":"{MASK}"}}"#));
        }
    }
    #[test]
    fn log_search_redacts_the_needle_only() {
        let shown = describe(
            "fdshell_docker_logs",
            r#"{"id":"container","filterText":"needle","context":"2"}"#,
        );
        assert!(
            !shown.contains("needle") && shown.contains("container") && shown.contains("context")
        );
    }

    #[test]
    fn paired_values_are_protected_without_hiding_unrelated_parameters() {
        let update = serde_json::json!({
            "table":"profiles","primaryKey":"apiKey","id":"hidden-id",
            "field":"password","expected":"hidden-old","value":"hidden-new"
        });
        let redis = serde_json::json!({
            "key":"users:3:access_token","expected":"hidden-old","value":"hidden-new"
        });
        for (tool, args) in [("fdshell_sql_update", update), ("fdshell_redis_set", redis)] {
            let detail = describe(tool, &args.to_string());
            assert!(!detail.contains("hidden"), "{tool}");
            assert!(detail.contains(MASK));
            if tool == "fdshell_sql_update" {
                assert!(detail.contains("profiles"));
            }
        }
    }
    #[test]
    fn exact_commands_are_not_limited_to_presets() {
        for cmd in [
            "ls -la /var/log | wc -l",
            "ls -a /tmp",
            "sort -u /tmp/example",
            "git diff --name-only | sort -u",
            "systemctl status app.service",
            "./custom.sh 'some data' > result.txt 2>&1",
            "printf '%s' \"$HOME\"",
        ] {
            assert_eq!(describe(EXEC, cmd), cmd);
        }
        let sql = "SELECT x FROM reports\nWHERE id=12 AND label='active' LIMIT 2";
        assert_eq!(
            describe(
                "fdshell_sql_query",
                &serde_json::json!({"sql":sql}).to_string()
            ),
            sql
        );
        let update = r#"{"expected":"on","key":"feature:preview","value":"off"}"#;
        assert_eq!(describe("fdshell_redis_set", update), update);
        for cmd in [
            "curl -H 'Authorization: Bearer private'",
            "PASSWORD=private cmd",
            "mysql -pprivate",
            "curl https://u:private@localhost",
            "redis-cli -a private ping",
        ] {
            assert!(!describe(EXEC, cmd).contains("private"));
        }
        let detail = describe(
            "fdshell_mqtt_publish",
            r#"{"topic":"sensor/a","payload":"private","qos":"1"}"#,
        );
        assert!(
            !detail.contains("private") && detail.contains("sensor/a") && detail.contains("7 B")
        );
        assert!(describe(EXEC, &"x".repeat(16 * 1024 * 1024)).len() < 64);
    }
}
