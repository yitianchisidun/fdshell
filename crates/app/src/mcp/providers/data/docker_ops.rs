//! Only fixed Engine operations. Strip private fields before the tool can return any text.
use super::*;
use crate::docker::{Command, run};

fn id_field(kind: Kind) -> Option<&'static str> {
    match kind {
        Kind::DockerLogs | Kind::DockerInspect | Kind::DockerControl | Kind::DockerRename => {
            Some("id")
        }
        Kind::DockerPlan | Kind::DockerDeploy => Some("image"),
        _ => None,
    }
}

pub(super) fn schema(kind: Kind, props: &mut Value) {
    if id_field(kind) == Some("id") {
        props["id"] = json!({"type":"string","pattern":"^[0-9a-fA-F]{64}$"});
    }
    match kind {
        Kind::DockerLogs => {
            props["filterText"] = json!({"type":"string","minLength":1,"maxLength":256,"description":"Single line, up to 256 UTF-8 bytes."});
            props["context"] = json!({"type":"string","enum":["0","2"],"description":"Requires filterText. Default 0."});
        }
        Kind::DockerList => {
            props["offset"] =
                json!({"type":"string","pattern":"^(?:[0-9]{1,4}|[01][0-9]{4}|20000)$"});
        }
        Kind::DockerHub => {
            props["offset"] = json!({"type":"string","pattern":"^[01]?[0-9]$"});
            props["target"] = json!({"type":"string","maxLength":180,"pattern":"^[a-z0-9][a-z0-9_.-]*(?:/[a-z0-9][a-z0-9_.-]*)?$"});
            props["filterText"]["description"] = json!(
                "Filters each returned page. Count is the upstream total, so a filtered page can be empty."
            );
            props["page"]["pattern"] = json!(r"^\+?0*(?:[1-9][0-9]?|100)$");
        }
        Kind::DockerResource => {
            props["resourceId"] = json!({"type":"string","pattern":"^(?:sha256:[0-9a-f]{64}|[A-Za-z0-9][A-Za-z0-9_.-]{0,254})$",
                "description":"Use 64 lowercase hex digits for a network, sha256: plus 64 lowercase hex digits for history or an exact volume name."});
        }
        Kind::DockerRename | Kind::DockerCreate | Kind::DockerPlan | Kind::DockerDeploy => {
            props["name"] = json!({"type":"string","pattern":"^[a-z0-9][a-z0-9-]{0,62}$"});
            if matches!(kind, Kind::DockerCreate | Kind::DockerRename) {
                props["confirmName"] =
                    json!({"type":"string","pattern":"^(?:[a-z0-9][a-z0-9-]{0,62})?$"});
                return;
            }
            props["image"] = json!({"type":"string","pattern":"^sha256:[0-9a-fA-F]{64}$"});
            for field in ["hostPort", "containerPort"] {
                props[field]["pattern"] = json!("^(?:0*[1-9][0-9]{0,4})?$");
                props[field]["description"] = json!("1–65535, or empty for both ports");
            }
        }
        _ => {}
    }
}

pub(super) fn filter_logs(text: &str, query: &str, context: bool) -> Result<String, &'static str> {
    use std::fmt::Write;
    let lines: Vec<_> = text.lines().collect();
    let mut hits = Vec::new();
    let needle = query.to_lowercase();
    for (i, line) in lines.iter().enumerate() {
        if crate::search::contains(line, &needle) {
            crate::search::add_context(&mut hits, i, lines.len(), if context { 2 } else { 0 });
        }
    }
    let mut result = String::new();
    for i in hits {
        if result.len() + lines[i].len() > 65536 {
            return Err("RESULT_TOO_LARGE: narrow filterText or omit context.");
        }
        writeln!(result, "{}\t{}", i + 1, lines[i]).map_err(|_| FAILED)?;
    }
    result.pop();
    Ok(result)
}

// The Engine bridge and local image list use lowercase IDs. Volume names
// and other providers' IDs are case-sensitive and must remain unchanged.
pub(super) fn normalize_ids(kind: Kind, args: &mut Value) {
    if let Some(field) = id_field(kind)
        && let Some(Value::String(id)) = args.get_mut(field)
    {
        id.make_ascii_lowercase();
    }
}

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
    let (list, cmd) = match kind {
        Kind::DockerCreate if a["action"] == "network" => {
            ("networks", Command::new("newnet", name))
        }
        Kind::DockerCreate if a["action"] == "volume" => ("volumes", Command::new("newvol", name)),
        Kind::DockerRename => {
            let mut cmd = Command::new("rename", a["id"].as_str().ok_or(INVALID)?);
            cmd.key = name.to_owned();
            ("containers", cmd)
        }
        _ => return Err(INVALID),
    };
    let query = Command::new(list, "");
    let before = run(p, secret, &query).await.map_err(connection_error)?;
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
    let verified = match list {
        "containers" => row.key == cmd.target,
        "networks" => row.kind == "bridge" && full_id(&row.key),
        "volumes" => row.kind == "local" && row.key == name,
        _ => false,
    };
    if matches.next().is_some() || !verified {
        return Err(UNKNOWN);
    }
    Ok(json!({"applied":true,"id":row.key,"name":row.name,"kind":row.kind}).to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tail_filter_deduplicates_context_and_never_expands_the_request() -> Result<(), &'static str>
    {
        let id = "0".repeat(64);
        let input = json!({"id":id,"filterText":"超时","context":"2"});
        Kind::DockerLogs.parse(&input.to_string()).ok_or(INVALID)?;
        for invalid in [
            json!({"id":id,"context":"2"}),
            json!({"id":id,"filterText":"x\ny"}),
            json!({"id":id,"filterText":"  "}),
            json!({"id":id,"filterText":"x","context":"4"}),
        ] {
            assert!(Kind::DockerLogs.parse(&invalid.to_string()).is_none());
        }
        let log = "Error 超时\r\na\r\nb\nerrOR 超时\nc\nd\ne\n";
        assert_eq!(
            filter_logs(log, "error", false)?,
            "1\tError 超时\n4\terrOR 超时"
        );
        assert_eq!(
            filter_logs(log, "超时", true)?,
            "1\tError 超时\n2\ta\n3\tb\n4\terrOR 超时\n5\tc\n6\td"
        );
        assert_eq!(filter_logs(log, "none", true)?, "");
        assert!(filter_logs(&"x".repeat(65537), "x", false).is_err());
        Ok(())
    }

    #[test]
    fn docker_only_normalizes_valid_hex_ids() -> Result<(), &'static str> {
        let raw = "Ab01".repeat(16);
        let id = raw.to_ascii_lowercase();
        for (kind, args) in [
            (Kind::DockerLogs, json!({"id":raw})),
            (Kind::DockerInspect, json!({"id":raw,"action":"inspect"})),
            (Kind::DockerControl, json!({"id":raw,"action":"stop"})),
            (
                Kind::DockerRename,
                json!({"id":raw,"name":"new","confirmName":""}),
            ),
        ] {
            assert_eq!(
                kind.schema()["properties"]["id"]["pattern"],
                "^[0-9a-fA-F]{64}$"
            );
            assert_eq!(kind.parse(&args.to_string()).ok_or(INVALID)?["id"], id);
        }
        for kind in [Kind::DockerPlan, Kind::DockerDeploy] {
            let mut args = json!({"name":"app","image":format!("sha256:{raw}"),"hostPort":"","containerPort":""});
            assert_eq!(
                kind.parse(&args.to_string()).ok_or(INVALID)?["image"],
                format!("sha256:{id}")
            );
            args["image"] = json!(format!("SHA256:{raw}"));
            assert!(kind.parse(&args.to_string()).is_none());
        }
        let volume = json!({"action":"volume","resourceId":raw});
        assert_eq!(
            Kind::DockerResource.parse(&volume.to_string()),
            Some(volume)
        );
        let invalid = json!({"id":format!("{raw}0")});
        assert!(Kind::DockerLogs.parse(&invalid.to_string()).is_none());
        Ok(())
    }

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
                json!({"id":id.to_ascii_uppercase(),"name":renamed,"confirmName":renamed}),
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

    fn stub_profile() -> Result<Profile, Box<dyn std::error::Error>> {
        let mut p = Profile::new("docker");
        p.id = 39;
        p.name = "test".into();
        p.host = "127.0.0.1".into();
        p.port = std::env::var("FDSHELL_STUB_PORT")?.parse()?;
        p.tls = true;
        p.mcp_access = true;
        p.protect = false;
        let secret =
            zeroize::Zeroizing::new(std::fs::read_to_string(std::env::var("FDSHELL_STUB_PEM")?)?);
        p.set_password(&secret)?;
        Ok(p)
    }

    #[tokio::test]
    #[ignore = "disposable loopback mTLS stub with interleaved matching and unrelated images"]
    async fn docker_mtls_rpc() -> Result<(), Box<dyn std::error::Error>> {
        use crate::mcp::{consent::Scope, providers::sql_lab::Client};
        let p = stub_profile()?;
        let mut client = Client::open()?;
        client.access.refresh(std::slice::from_ref(&p), |_| None);
        let handle = &client.discover().await?[0]["connectionId"];
        let args = |cmd: Value| json!({"connectionId":handle,"command":cmd});
        let list = "fdshell_docker_list";
        let mut grant = Some(vec![Scope::DockerRead, Scope::DockerManage]);
        for resource in ["containers", "apps", "networks", "volumes"] {
            let text = client
                .call(list, args(json!({"resource":resource})), grant.take(), true)
                .await?;
            let rows: Vec<crate::queue::Item> = serde_json::from_str(&text)?;
            assert!(!rows.is_empty() && !text.contains("PRIVATE"));
            if resource == "apps" {
                let attrs: Value = serde_json::from_str(&crate::docker::decode(&rows[0]))?;
                assert_eq!(attrs["project"], "workbench");
                assert_eq!(attrs["service"], "worker");
                assert!(!attrs.to_string().contains("PRIVATE"));
            }
        }
        let id = "c".repeat(64);
        for needle in [id.as_str(), "lab/probe"] {
            let cmd = args(json!({"resource":"containers","filterText":needle}));
            let page: Value = serde_json::from_str(&client.call(list, cmd, None, true).await?)?;
            assert_eq!(page["rows"][0]["Key"], id);
            assert!(page["nextOffset"].is_null());
        }
        let mut cmd = args(json!({"resource":"images","filterText":"-match-"}));
        let mut names = Vec::new();
        let mut pages = 0;
        loop {
            let text = client.call(list, cmd.clone(), None, true).await?;
            let page: Value = serde_json::from_str(&text)?;
            let rows = page["rows"].as_array().ok_or("rows")?;
            assert!(!rows.is_empty() && text.len() < 5800);
            for row in rows {
                names.push(row["Name"].as_str().ok_or("name")?.to_owned());
            }
            pages += 1;
            let Some(next) = page["nextOffset"].as_str() else {
                break;
            };
            assert_eq!(next.parse::<usize>()?, names.len());
            assert!(names.len() < 60);
            cmd["command"]["offset"] = json!(next);
        }
        assert!(pages > 1);
        assert_eq!(
            names,
            (0..60)
                .map(|i| format!("repo/{i:03}-match-image:latest"))
                .collect::<Vec<_>>()
        );
        for (tool, mut cmd) in [
            (
                "fdshell_docker_create",
                json!({"action":"network","name":"lab"}),
            ),
            (
                "fdshell_docker_create",
                json!({"action":"volume","name":"lab"}),
            ),
            ("fdshell_docker_rename", json!({"id":id,"name":"lab"})),
        ] {
            cmd["confirmName"] = json!("lab");
            let confirm = args(cmd.clone());
            let denied = client.call(tool, confirm.clone(), None, false).await?;
            assert!(denied.starts_with("PREVIEW_REQUIRED:"));
            cmd["confirmName"] = json!("");
            let preview: Value =
                serde_json::from_str(&client.call(tool, args(cmd), None, true).await?)?;
            assert_eq!(preview["applied"], false);
            let mut changed = confirm.clone();
            if tool == "fdshell_docker_rename" {
                changed["command"]["id"] = json!("b".repeat(64));
            } else {
                changed["command"]["name"] = json!("different");
                changed["command"]["confirmName"] = json!("different");
            }
            let denied = client.call(tool, changed, None, false).await?;
            assert!(denied.starts_with("PREVIEW_REQUIRED:"));
            let result: Value =
                serde_json::from_str(&client.call(tool, confirm.clone(), None, true).await?)?;
            assert_eq!(result["applied"], true);
            assert_eq!(result["name"], "lab");
            let denied = client.call(tool, confirm, None, false).await?;
            assert!(denied.starts_with("PREVIEW_REQUIRED:"));
        }
        client.audited("fdshell_docker_create(…)", p.id, true, "执行完成")?;
        client.audited("fdshell_docker_rename(…)", p.id, true, "执行完成")?;
        Ok(())
    }

    #[tokio::test]
    #[ignore = "requires the disposable mTLS Engine stub on loopback"]
    async fn docker_mtls_stub() -> Result<(), Box<dyn std::error::Error>> {
        let p = stub_profile()?;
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
