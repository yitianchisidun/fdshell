//! Only fixed Engine operations. Strip private fields before the tool can return any text.
use super::*;
use crate::docker::{Command, run};

pub(super) fn list(
    rows: &[crate::queue::Item],
    offset: Option<&str>,
) -> Result<String, &'static str> {
    let start = offset
        .unwrap_or("0")
        .parse::<usize>()
        .map_err(|_| INVALID)?;
    let mut entries = Vec::new();
    let mut size = 0;
    for item in rows.iter().skip(start) {
        let row = serde_json::to_value(item).map_err(|_| FAILED)?;
        size += row.to_string().len() + 1;
        if size > 5650 {
            if offset.is_none() {
                return Err("RESULT_TOO_LARGE: request the first page with offset '0'.");
            }
            if entries.is_empty() {
                return Err("RESULT_TOO_LARGE: inspect this resource in the desktop.");
            }
            break;
        }
        entries.push(row);
    }
    if offset.is_none() {
        return Ok(Value::Array(entries).to_string());
    }
    let end = start + entries.len();
    Ok(json!({"rows":entries,"nextOffset":(end < rows.len()).then(||end.to_string())}).to_string())
}

fn full_id(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

pub(super) fn resource_id(op: &str, s: &str) -> bool {
    match op {
        "network" => full_id(s),
        "history" => s.strip_prefix("sha256:").is_some_and(full_id),
        "volume" => {
            s.len() <= 255
                && s.as_bytes().first().is_some_and(u8::is_ascii_alphanumeric)
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
        }
        _ => false,
    }
}

// The desktop can show argv, file names, mount points and event command lines.
// None of those are necessary for resource diagnostics through MCP.
pub(super) fn project(op: &str, text: &str) -> Result<String, &'static str> {
    let data: Value = serde_json::from_str(text).map_err(|_| FAILED)?;
    let result = match op {
        "top" => {
            let header = data["Titles"].as_array().ok_or(FAILED)?;
            let pid = header.iter().position(|f| f == "PID").ok_or(FAILED)?;
            let processes = data["Processes"].as_array().ok_or(FAILED)?;
            let ids = processes
                .iter()
                .take(100)
                .map(|row| row[pid].as_str()?.trim().parse::<u64>().ok())
                .collect::<Option<Vec<_>>>()
                .ok_or(FAILED)?;
            json!({"total":processes.len(),"pids":ids})
        }
        "changes" => {
            let mut counts = [0usize; 3];
            if !data.is_null() {
                for row in data.as_array().ok_or(FAILED)? {
                    let kind = row["Kind"].as_u64().filter(|k| *k <= 2).ok_or(FAILED)?;
                    counts[kind as usize] += 1;
                }
            }
            json!({"modified":counts[0],"added":counts[1],"deleted":counts[2]})
        }
        "events" => {
            let events = data.as_array().ok_or(FAILED)?;
            let mut out = vec![];
            for row in events.iter().rev().take(24) {
                let action = row["action"]
                    .as_str()
                    .ok_or(FAILED)?
                    .split(':')
                    .next()
                    .ok_or(FAILED)?;
                let id = row["id"].as_str().filter(|id| full_id(id));
                out.push(json!({"time":row["time"],"type":row["type"],"action":action,"id":id}));
            }
            json!({"total":events.len(),"latestFirst":out})
        }
        "volume" => {
            json!({"name":data["Name"],"driver":data["Driver"],"scope":data["Scope"],"created":data["CreatedAt"]})
        }
        "network" => {
            let members = data["Containers"].as_object();
            let ids = members
                .into_iter()
                .flat_map(|m| m.keys())
                .filter(|id| full_id(id))
                .take(50)
                .collect::<Vec<_>>();
            let subnets = data["IPAM"]["Config"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|item| item["Subnet"].as_str())
                .take(16)
                .collect::<Vec<_>>();
            json!({"id":data["Id"],"name":data["Name"],"driver":data["Driver"],"scope":data["Scope"],"internal":data["Internal"],"subnets":subnets,"containerCount":members.map(|m|m.len()),"containerIds":ids})
        }
        "history" => {
            let layers = data.as_array().ok_or(FAILED)?;
            let items = layers
                .iter()
                .take(28)
                .map(|r| json!({"id":r["Id"],"created":r["Created"],"size":r["Size"]}))
                .collect::<Vec<_>>();
            json!({"total":layers.len(),"layers":items})
        }
        // Already projected by the same bridge as desktop.
        "info" | "disk" => data,
        _ => return Err(INVALID),
    };
    let result = result.to_string();
    if result.len() >= 5800 {
        return Err("RESULT_TOO_LARGE: inspect this resource in the desktop.");
    }
    Ok(result)
}

pub(super) async fn manage(
    p: &Profile,
    secret: &str,
    a: &Value,
    kind: Kind,
) -> Result<String, &'static str> {
    if p.mcp_protected() {
        return Err(INVALID);
    }
    let name = a["name"].as_str().ok_or(INVALID)?;
    let (list, cmd, driver) = match kind {
        Kind::DockerCreate if a["action"] == "network" => {
            ("networks", Command::new("newnet", name), "bridge")
        }
        Kind::DockerCreate if a["action"] == "volume" => {
            ("volumes", Command::new("newvol", name), "local")
        }
        Kind::DockerRename => {
            let mut cmd = Command::new("rename", a["id"].as_str().ok_or(INVALID)?);
            cmd.key = name.to_owned();
            ("containers", cmd, "")
        }
        _ => return Err(INVALID),
    };
    let query = Command::new(list, "");
    let before = run(p, secret, &query).await.map_err(|_| FAILED)?;
    if before.iter().any(|i| i.name == name) {
        return Err("NAME_IN_USE: select a new name.");
    }
    let previous = if matches!(kind, Kind::DockerRename) {
        Some(
            &before
                .iter()
                .find(|i| i.key == cmd.target)
                .ok_or(CONFLICT)?
                .name,
        )
    } else {
        None
    };
    if a["confirmName"] == "" {
        return Ok(
            json!({"preview":cmd.op,"name":name,"previous":previous,"id":a["id"],"applied":false})
                .to_string(),
        );
    }
    run(p, secret, &cmd).await.map_err(|_| UNKNOWN)?;
    let after = run(p, secret, &query).await.map_err(|_| UNKNOWN)?;
    let mut matches = after.iter().filter(|i| i.name == name);
    let row = matches.next().ok_or(UNKNOWN)?;
    if matches.next().is_some()
        || if previous.is_some() {
            row.key != cmd.target
        } else {
            row.kind != driver
        }
    {
        return Err(UNKNOWN);
    }
    Ok(json!({"applied":true,"id":row.key,"name":row.name,"kind":row.kind}).to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn docker_list_keeps_legacy_arrays_and_never_splits_a_row()
    -> Result<(), Box<dyn std::error::Error>> {
        let items = vec![
            crate::queue::Item {
                name: "網路".repeat(50),
                ..Default::default()
            };
            50
        ];
        assert!(list(&items, None).is_err());
        assert!(list(&items[..1], None)?.starts_with('['));
        let mut offset = Some("0".to_owned());
        let mut count = 0;
        while let Some(start) = offset {
            let text = list(&items, Some(&start))?;
            assert!(text.len() < 5800);
            let page: Value = serde_json::from_str(&text)?;
            let rows = page["rows"].as_array().ok_or("missing rows")?;
            assert!(!rows.is_empty());
            count += rows.len();
            offset = page["nextOffset"].as_str().map(str::to_owned);
        }
        assert_eq!(count, items.len());
        assert!(
            Kind::DockerList
                .parse(r#"{"resource":"images","offset":"-1"}"#)
                .is_none()
        );
        Ok(())
    }

    #[test]
    fn diagnostic_projections_remove_commands_and_paths() -> Result<(), &'static str> {
        for (op, sample, expected) in [
            (
                "top",
                json!({"Titles":["USER","PID","CMD"],"Processes":[["PRIVATE","123","PRIVATE"]]}),
                "123",
            ),
            (
                "history",
                json!([{"Id":"layer","CreatedBy":"PRIVATE","Comment":"PRIVATE"}]),
                "layer",
            ),
            ("changes", json!([{"Path":"PRIVATE","Kind":2}]), "deleted"),
            (
                "volume",
                json!({"Name":"demo","Mountpoint":"PRIVATE"}),
                "demo",
            ),
            (
                "network",
                json!({"Name":"demo","IPAM":{"Options":{"token":"PRIVATE"}}}),
                "demo",
            ),
            (
                "events",
                json!([{"action":"exec_create: PRIVATE","id":"PRIVATE","type":"container"}]),
                "exec_create",
            ),
        ] {
            let result = project(op, &sample.to_string())?;
            assert!(
                result.contains(expected) && !result.contains("PRIVATE"),
                "{op}"
            );
        }
        assert!(project("exec", "{}").is_err());
        Ok(())
    }

    #[test]
    fn docker_actions_check_identity_and_confirmation() {
        let id = "c".repeat(64);
        let mut p = Profile::new("docker");
        p.mcp_access = true;
        for (kind, args) in [
            (
                Kind::DockerResource,
                json!({"action":"history","resourceId":format!("sha256:{id}")}),
            ),
            (
                Kind::DockerResource,
                json!({"action":"volume","resourceId":"cache.data"}),
            ),
            (
                Kind::DockerResource,
                json!({"action":"network","resourceId":id}),
            ),
            (Kind::DockerEngine, json!({"action":"events"})),
            (Kind::DockerInspect, json!({"action":"changes","id":id})),
            (
                Kind::DockerCreate,
                json!({"action":"network","name":"lab","confirmName":"lab"}),
            ),
            (
                Kind::DockerCreate,
                json!({"action":"volume","name":"lab","confirmName":""}),
            ),
            (
                Kind::DockerRename,
                json!({"id":id,"name":"lab","confirmName":"lab"}),
            ),
        ] {
            let t = kind.tool();
            let line = args.to_string();
            assert_eq!(t.permitted(&p, &line), t.read_only);
            p.protect = false;
            assert!(t.permitted(&p, &line));
            p.tls = false;
            p.host = "localhost".into();
            assert!(t.permitted(&p, &line));
            p.host = "remote".into();
            assert!(!t.permitted(&p, &line));
            p.tls = true;
            p.protect = true;
            let mut invalid = args;
            invalid["confirmName"] = json!("wrong");
            assert!(kind.parse(&invalid.to_string()).is_none());
        }
        for name in ["../config", "C:/data", "demo?x", "-flag", "secret/path", ""] {
            assert!(!resource_id("volume", name));
        }
        for action in [
            "exec", "cpout", "cpin", "rm", "rmi", "run", "pull", "push", "build",
        ] {
            assert!(
                Kind::DockerInspect
                    .parse(&json!({"action":action,"id":id}).to_string())
                    .is_none()
            );
        }
    }

    #[tokio::test]
    #[ignore = "creates and removes test resources only in the disposable mTLS Docker VM"]
    async fn docker_engine_resources() -> Result<(), Box<dyn std::error::Error>> {
        let _fixture = crate::docker::LAB.lock().await;
        let root = std::path::PathBuf::from(std::env::var_os("LOCALAPPDATA").ok_or("lab")?);
        let mut p = Profile::new("docker");
        p.name = "lab".into();
        p.host = "127.0.0.1".into();
        p.port = 22376;
        p.mcp_access = true;
        p.protect = false;
        let secret = zeroize::Zeroizing::new(std::fs::read_to_string(
            root.join("fdshell-test-services/docker/client.pem"),
        )?);
        p.set_password(&secret)?;
        let name = format!("mcp-lab-{}", getrandom::u64()?);
        let renamed = format!("{name}-renamed");
        let json_call = |kind: Kind, args: Value| {
            let profile = p.clone();
            async move {
                let text = tokio::time::timeout(
                    std::time::Duration::from_secs(15),
                    kind.tool().execute(profile, &args.to_string()),
                )
                .await??;
                Ok::<Value, Box<dyn std::error::Error>>(serde_json::from_str(&text)?)
            }
        };
        let info = json_call(Kind::DockerEngine, json!({"action":"info"})).await?;
        eprintln!("Docker Engine {}", info["ServerVersion"]);
        let images = run(&p, &secret, &Command::new("images", "")).await?;
        let image = &images
            .iter()
            .find(|i| i.name.contains("lab/busybox:latest"))
            .ok_or("fixture image")?
            .key;
        let history = json_call(
            Kind::DockerResource,
            json!({"action":"history","resourceId":image}),
        )
        .await?;
        assert!(history["total"].as_u64().is_some_and(|n| n > 0));
        let mut cleanup = Vec::new();
        let check = async {
            for action in ["volume", "network"] {
                let mut args = json!({"name":name,"action":action,"confirmName":""});
                let preview = json_call(Kind::DockerCreate, args.clone()).await?;
                if preview["applied"] != false {
                    return Err("missing preview".into());
                }
                args["confirmName"] = json!(name);
                let result = json_call(Kind::DockerCreate, args).await?;
                let id = result["id"].as_str().ok_or("missing ID")?;
                cleanup.push(Command::new(
                    if action == "network" {
                        "rmnet"
                    } else {
                        "rmvol"
                    },
                    id,
                ));
                let details = json_call(
                    Kind::DockerResource,
                    json!({"action":action,"resourceId":id}),
                )
                .await?;
                if details["name"] != name || details.to_string().contains("Mountpoint") {
                    return Err("unexpected resource".into());
                }
            }
            let input = json!({"name":name,"image":image,"hostPort":"","containerPort":""});
            let deployed = json_call(Kind::DockerDeploy, input).await?;
            let id = deployed["id"].as_str().ok_or("container ID")?;
            cleanup.push(Command::new("rm", id));
            cleanup.push(Command::new("stop", id));
            let result = json_call(
                Kind::DockerRename,
                json!({"id":id,"name":renamed,"confirmName":renamed}),
            )
            .await?;
            if result["id"] != id || result["name"] != renamed {
                return Err("wrong container".into());
            }
            for (action, field) in [("top", "pids"), ("changes", "added")] {
                let result =
                    json_call(Kind::DockerInspect, json!({"id":id,"action":action})).await?;
                if result.get(field).is_none() {
                    return Err("container diagnostics".into());
                }
            }
            for action in ["disk", "events"] {
                json_call(Kind::DockerEngine, json!({"action":action})).await?;
            }
            Ok::<(), Box<dyn std::error::Error>>(())
        }
        .await;
        let mut clean = true;
        for cmd in cleanup.iter().rev() {
            clean &= run(&p, &secret, cmd).await.is_ok();
        }
        for op in ["containers", "networks", "volumes"] {
            let list = run(&p, &secret, &Command::new(op, "")).await?;
            clean &= !list.iter().any(|i| i.name == name || i.name == renamed);
        }
        assert!(clean, "verify disposable VM cleanup");
        check
    }

    #[tokio::test]
    #[ignore = "requires the disposable mTLS Engine stub on loopback"]
    async fn docker_mtls_stub() -> Result<(), Box<dyn std::error::Error>> {
        let mut p = Profile::new("docker");
        p.name = "test".into();
        p.host = "127.0.0.1".into();
        p.port = std::env::var("FDSHELL_STUB_PORT")?.parse()?;
        p.mcp_access = true;
        p.protect = false;
        let secret =
            zeroize::Zeroizing::new(std::fs::read_to_string(std::env::var("FDSHELL_STUB_PEM")?)?);
        p.set_password(&secret)?;
        let id = "c".repeat(64);
        for (kind, args, find) in [
            (
                Kind::DockerEngine,
                json!({"action":"info"}),
                "ServerVersion",
            ),
            (Kind::DockerEngine, json!({"action":"disk"}), "LayersSize"),
            (
                Kind::DockerEngine,
                json!({"action":"events"}),
                "exec_create",
            ),
            (
                Kind::DockerResource,
                json!({"action":"history","resourceId":format!("sha256:{id}")}),
                "layer",
            ),
            (
                Kind::DockerResource,
                json!({"action":"volume","resourceId":"empty"}),
                "empty",
            ),
            (
                Kind::DockerResource,
                json!({"action":"network","resourceId":id}),
                "bridge",
            ),
            (
                Kind::DockerInspect,
                json!({"action":"changes","id":id}),
                "deleted",
            ),
            (Kind::DockerInspect, json!({"action":"top","id":id}), "123"),
            (
                Kind::DockerCreate,
                json!({"action":"network","name":"lab","confirmName":""}),
                "preview",
            ),
            (
                Kind::DockerCreate,
                json!({"action":"network","name":"lab","confirmName":"lab"}),
                "bridge",
            ),
            (
                Kind::DockerCreate,
                json!({"action":"volume","name":"lab","confirmName":"lab"}),
                "local",
            ),
            (
                Kind::DockerRename,
                json!({"id":id,"name":"lab","confirmName":""}),
                "preview",
            ),
            (
                Kind::DockerRename,
                json!({"id":id,"name":"lab","confirmName":"lab"}),
                "lab",
            ),
        ] {
            let text = kind.tool().execute(p.clone(), &args.to_string()).await?;
            assert!(text.contains(find) && !text.contains("PRIVATE"), "{find}");
        }
        Ok(())
    }
}
