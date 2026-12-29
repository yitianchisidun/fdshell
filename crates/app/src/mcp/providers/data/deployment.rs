use super::*;
use crate::docker::{Command, decode, run};

// Hub documents page and page_size for tag listings. Enforce the requested
// prefix on this page even if the registry ignores the optional name hint.
fn hub_page(mut hub: Value, args: &Value) -> Result<String, &'static str> {
    let filter = args["filterText"].as_str().ok_or(INVALID)?;
    let offset = args["offset"].as_str();
    let start = offset
        .unwrap_or("0")
        .parse::<usize>()
        .map_err(|_| INVALID)?;
    let count = hub["Count"].as_u64().ok_or(FAILED)?;
    let entries = hub
        .get_mut("Entries")
        .and_then(Value::as_array_mut)
        .ok_or(FAILED)?;
    match args["action"].as_str() {
        Some("search") if filter == "official" => entries.retain(|v| v["Official"] == true),
        Some("tags") if !filter.is_empty() => {
            entries.retain(|v| {
                v["Name"]
                    .as_str()
                    .is_some_and(|name| name.starts_with(filter))
            });
        }
        Some("tags" | "search") => {}
        _ => return Err(INVALID),
    }
    if entries.len() > 20 {
        return Err(FAILED);
    }
    let rest = entries.get(start..).ok_or(CONFLICT)?;
    let mut used = 0;
    let mut bytes = 0;
    for entry in rest {
        bytes += entry.to_string().len() + 1;
        if bytes > 5650 {
            break;
        }
        used += 1;
    }
    if used == 0 && !rest.is_empty() {
        return Err("RESULT_TOO_LARGE: inspect this entry in the desktop.");
    }
    let end = start + used;
    let mut page = json!({"Count":count, "Entries":&rest[..used]});
    if end < entries.len() || offset.is_some() {
        page["nextOffset"] = json!((end < entries.len()).then(|| end.to_string()));
    }
    Ok(page.to_string())
}

pub(super) async fn execute(
    p: &Profile,
    secret: &str,
    a: &Value,
    kind: Kind,
) -> Result<String, &'static str> {
    if matches!(kind, Kind::DockerHub) {
        let data = json!({"Driver":"hub","Op":a["action"],"Target":a["target"],"Key":a["filterText"],"Partition":a["page"].as_str().and_then(|s|s.parse::<u32>().ok()).ok_or(INVALID)?});
        let mut r: Value = crate::queue::exchange_as(zeroize::Zeroizing::new(
            serde_json::to_vec(&data).map_err(|_| INVALID)?,
        ))
        .await
        .map_err(|_| FAILED)?;
        return hub_page(r.get_mut("Hub").ok_or(FAILED)?.take(), a);
    }
    let write = matches!(kind, Kind::DockerDeploy);
    if write && p.mcp_protected() {
        return Err(INVALID);
    }
    let name = a["name"].as_str().ok_or(INVALID)?;
    let image = a["image"].as_str().ok_or(INVALID)?;
    let host = a["hostPort"].as_str().ok_or(INVALID)?.parse::<u16>().ok();
    let images = run(p, secret, &Command::new("images", ""))
        .await
        .map_err(connection_error)?;
    if !images.iter().any(|i| i.key == image) {
        return Err("IMAGE_NOT_LOCAL: select an ID from images.");
    }
    let list = Command::new("apps", "");
    for row in run(p, secret, &list).await.map_err(connection_error)? {
        if row.name == name {
            return Err("CONTAINER_NAME_IN_USE");
        }
        let data: Value = serde_json::from_str(&decode(&row)).map_err(|_| FAILED)?;
        if let Some(port) = host
            && data["ports"].as_array().is_some_and(|ps| {
                ps.iter()
                    .any(|x| x["PublicPort"] == port && x["Type"] == "tcp")
            })
        {
            return Err("PORT_IN_USE");
        }
    }
    let mut cmd = Command::new("run", name);
    cmd.key = image.to_owned();
    if let Some(port) = host {
        cmd.tags = format!("{}:{}", port, a["containerPort"].as_str().ok_or(INVALID)?);
    }
    if !write {
        return Ok(
            json!({"image":image,"name":name,"loopbackTcp":cmd.tags,"mounts":[],"pull":false})
                .to_string(),
        );
    }
    let receipt = run(p, secret, &cmd).await.map_err(|_| UNKNOWN)?;
    let [created] = receipt.as_slice() else {
        return Err(UNKNOWN);
    };
    let rows = run(p, secret, &Command::new("inspect", &created.key))
        .await
        .map_err(|_| UNKNOWN)?;
    verified_deployment(
        &decode(rows.first().ok_or(UNKNOWN)?),
        &created.key,
        name,
        image,
    )
}

fn verified_deployment(
    raw: &str,
    id: &str,
    name: &str,
    image: &str,
) -> Result<String, &'static str> {
    let info: Value = serde_json::from_str(raw).map_err(|_| UNKNOWN)?;
    let actual = info["Name"].as_str().ok_or(UNKNOWN)?;
    if info["Id"] != id
        || actual.strip_prefix('/').unwrap_or(actual) != name
        || info["Config"]["Image"] != image
    {
        return Err(UNKNOWN);
    }
    let state = info["State"]["Status"].as_str().ok_or(UNKNOWN)?;
    Ok(json!({"id":id,"state":state,"name":name}).to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hub_pages_preserve_complete_rows() -> Result<(), Box<dyn std::error::Error>> {
        let entries = (0..20)
            .map(|i| json!({"Name":format!("stable-{i}"),"Platforms":["x".repeat(900)]}))
            .collect::<Vec<_>>();
        let page = json!({"Count":55,"Entries":entries});
        let mut args =
            json!({"action":"tags","filterText":"stable","target":"library/nginx","page":"1"});
        let mut seen = Vec::new();
        for _ in 0..20 {
            let command = Kind::DockerHub.parse(&args.to_string()).ok_or(INVALID)?;
            let text = hub_page(page.clone(), &command)?;
            assert!(text.len() < 5800);
            let result: Value = serde_json::from_str(&text)?;
            assert_eq!(result["Count"], 55);
            seen.extend(
                result["Entries"]
                    .as_array()
                    .ok_or("entries")?
                    .iter()
                    .cloned(),
            );
            if result["nextOffset"].is_null() {
                break;
            }
            args["offset"] = result["nextOffset"].clone();
        }
        assert_eq!(seen, entries);
        for invalid in ["-1", "+1", "20", "123"] {
            args["offset"] = json!(invalid);
            assert!(Kind::DockerHub.parse(&args.to_string()).is_none());
        }
        Ok(())
    }
    #[test]
    fn hub_filters_each_page_and_keeps_upstream_count() -> Result<(), Box<dyn std::error::Error>> {
        let page = json!({"Count":42,"Entries":[
            {"Name":"stable-1","Official":false},
            {"Name":"unstable","Official":true},
            {"Name":"Stable","Official":false}
        ]});
        for (action, filter, index) in [("tags", "stable", 0), ("search", "official", 1)] {
            let args =
                json!({"action":action,"filterText":filter,"target":"library/nginx","page":"2"});
            let args = Kind::DockerHub.parse(&args.to_string()).ok_or(INVALID)?;
            let result: Value = serde_json::from_str(&hub_page(page.clone(), &args)?)?;
            assert_eq!(
                result,
                json!({"Count":42,"Entries":[page["Entries"][index]]})
            );
            assert_eq!(hub_page(json!({}), &args), Err(FAILED));
        }
        Ok(())
    }

    #[test]
    fn deployment_rejects_a_reused_name_or_lost_identity() {
        let info = r#"{"Id":"first","Name":"/demo","Config":{"Image":"local"},"State":{"Status":"exited"}}"#;
        assert!(
            verified_deployment(info, "first", "demo", "local").is_ok_and(|r| r.contains("exited"))
        );
        assert_eq!(
            verified_deployment(info, "second", "demo", "local"),
            Err(UNKNOWN)
        );
        assert_eq!(
            verified_deployment(info, "first", "renamed", "local"),
            Err(UNKNOWN)
        );
        assert_eq!(
            verified_deployment(info, "first", "demo", "other"),
            Err(UNKNOWN)
        );
        assert_eq!(
            verified_deployment("{}", "first", "demo", "local"),
            Err(UNKNOWN)
        );
    }
    #[test]
    fn reject_unbounded_requests() {
        let mut a = json!({"image":format!("sha256:{}","a".repeat(64)),"name":"demo","hostPort":"","containerPort":""});
        let valid = |v: &Value| Kind::DockerDeploy.parse(&v.to_string()).is_some();
        assert!(valid(&a));
        a["hostPort"] = json!("8080");
        assert!(!valid(&a));
        a["containerPort"] = json!("80");
        assert!(valid(&a));
        for (k, v) in [
            ("hostPort", "65536"),
            ("name", "--foo"),
            ("image", "latest"),
            ("command", "sh"),
        ] {
            let mut b = a.clone();
            b[k] = json!(v);
            assert!(!valid(&b));
        }
    }
    #[tokio::test]
    #[ignore = "disposable docker lab only"]
    async fn deploy_lab() -> Result<(), Box<dyn std::error::Error>> {
        let _fixture = crate::docker::LAB.lock().await;
        let mut p = Profile::new("docker");
        p.name = "lab".into();
        p.host = "127.0.0.1".into();
        p.port = 22376;
        p.mcp_access = true;
        p.protect = false;
        let path = std::path::PathBuf::from(std::env::var_os("LOCALAPPDATA").ok_or("root")?)
            .join("fdshell-test-services/docker/client.pem");
        let secret = zeroize::Zeroizing::new(std::fs::read_to_string(path)?);
        p.set_password(&secret)?;
        let image = run(&p, &secret, &Command::new("images", ""))
            .await?
            .into_iter()
            .find(|x| x.name.contains("lab/busybox:latest"))
            .ok_or("lab image")?;
        let digest = image.key.strip_prefix("sha256:").ok_or("local image ID")?;
        let input = format!("sha256:{}", digest.to_ascii_uppercase());
        let args=json!({"name":format!("fdcheckmcp{}",getrandom::u64()?),"image":input,"hostPort":"","containerPort":""}).to_string();
        let tool = |name: &str| TOOLS.iter().find(|t| t.name == name).ok_or("tool");
        let plan = tool("fdshell_docker_plan")?
            .execute(p.clone(), &args)
            .await?;
        let plan: Value = serde_json::from_str(&plan)?;
        assert_eq!(plan["image"], image.key);
        assert_eq!(plan["loopbackTcp"], "");
        let res = tool("fdshell_docker_deploy")?
            .execute(p.clone(), &args)
            .await?;
        let data: Value = serde_json::from_str(&res)?;
        let id = data["id"].as_str().ok_or("id")?;
        let _ = run(&p, &secret, &Command::new("stop", id)).await;
        run(&p, &secret, &Command::new("rm", id)).await?;
        Ok(())
    }
    #[tokio::test]
    #[ignore = "public Docker Hub"]
    async fn public_hub_provider() -> Result<(), Box<dyn std::error::Error>> {
        let mut p = Profile::new("docker");
        p.name = "public".into();
        p.host = "localhost".into();
        p.tls = true;
        p.mcp_access = true;
        let tool = TOOLS
            .iter()
            .find(|t| t.name == "fdshell_docker_hub")
            .ok_or("tool")?;
        let mut args = json!({"action":"tags","target":"library/nginx","filterText":"stable","page":"1","offset":"0"});
        let mut seen = std::collections::HashSet::new();
        for _ in 0..20 {
            let text = tool.execute(p.clone(), &args.to_string()).await?;
            let page: Value = serde_json::from_str(&text)?;
            let rows = page["Entries"].as_array().ok_or("entries")?;
            assert!(!rows.is_empty() && text.len() < 5800);
            for row in rows {
                let name = row["Name"].as_str().ok_or("name")?;
                assert!(name.starts_with("stable") && seen.insert(name.to_owned()));
                assert!(row["Platforms"].is_array());
            }
            eprintln!(
                "Hub tags offset {} rows {} bytes {} next {}",
                args["offset"],
                rows.len(),
                text.len(),
                page["nextOffset"]
            );
            if page["nextOffset"].is_null() {
                break;
            }
            assert_eq!(page["nextOffset"], seen.len().to_string());
            args["offset"] = page["nextOffset"].clone();
        }
        assert!(!seen.is_empty() && seen.len() <= 20);
        let text = tool
            .execute(
                p,
                r#"{"action":"search","target":"nginx","filterText":"official","page":"1"}"#,
            )
            .await?;
        let page: Value = serde_json::from_str(&text)?;
        let rows = page["Entries"].as_array().ok_or("entries")?;
        assert!(!rows.is_empty() && rows.iter().all(|r| r["Official"] == true));
        eprintln!(
            "Hub official search rows {} bytes {}",
            rows.len(),
            text.len()
        );
        Ok(())
    }
}
