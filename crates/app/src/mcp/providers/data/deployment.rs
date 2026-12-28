use super::*;
use crate::docker::{Command, decode, run};
pub(super) async fn execute(
    p: &Profile,
    secret: &str,
    a: &Value,
    kind: Kind,
) -> Result<String, &'static str> {
    if matches!(kind, Kind::DockerHub) {
        let data = json!({"Driver":"hub","Op":a["action"],"Target":a["target"],"Key":a["filterText"],"Partition":a["page"].as_str().and_then(|s|s.parse::<u32>().ok()).ok_or(INVALID)?});
        let r: Value = crate::queue::exchange_as(zeroize::Zeroizing::new(
            serde_json::to_vec(&data).map_err(|_| INVALID)?,
        ))
        .await
        .map_err(|_| FAILED)?;
        let mut hub = r["Hub"].clone();
        if !hub.is_object() {
            return Err(FAILED);
        }
        if a["action"] == "search"
            && a["filterText"] == "official"
            && let Some(rows) = hub["Entries"].as_array_mut()
        {
            rows.retain(|v| v["Official"] == true);
        }
        let output = hub.to_string();
        return if output.len() <= 65536 {
            Ok(output)
        } else {
            Err(FAILED)
        };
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
        .map_err(|_| FAILED)?;
    if !images.iter().any(|i| i.key == image) {
        return Err("IMAGE_NOT_LOCAL: select an ID from images.");
    }
    let list = Command::new("apps", "");
    for row in run(p, secret, &list).await.map_err(|_| FAILED)? {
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
    verified_deployment(&decode(rows.first().ok_or(UNKNOWN)?), &created.key, name)
}

fn verified_deployment(raw: &str, id: &str, name: &str) -> Result<String, &'static str> {
    let info: Value = serde_json::from_str(raw).map_err(|_| UNKNOWN)?;
    let actual = info["Name"].as_str().ok_or(UNKNOWN)?;
    if info["Id"] != id || actual.strip_prefix('/').unwrap_or(actual) != name {
        return Err(UNKNOWN);
    }
    let state = info["State"]["Status"].as_str().ok_or(UNKNOWN)?;
    Ok(json!({"id":id,"state":state,"name":name}).to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn deployment_rejects_a_reused_name_or_lost_identity() {
        let info = r#"{"Id":"first","Name":"/demo","State":{"Status":"exited"}}"#;
        assert!(verified_deployment(info, "first", "demo").is_ok_and(|r| r.contains("exited")));
        assert_eq!(verified_deployment(info, "second", "demo"), Err(UNKNOWN));
        assert_eq!(verified_deployment(info, "first", "renamed"), Err(UNKNOWN));
        assert_eq!(verified_deployment("{}", "first", "demo"), Err(UNKNOWN));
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
        let args=json!({"name":format!("fdcheckmcp{}",getrandom::u64()?),"image":image.key,"hostPort":"","containerPort":""}).to_string();
        let tool = |name: &str| TOOLS.iter().find(|t| t.name == name).ok_or("tool");
        let plan = tool("fdshell_docker_plan")?
            .execute(p.clone(), &args)
            .await?;
        assert!(plan.contains("loopbackTcp"));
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
        let hub = TOOLS
            .iter()
            .find(|t| t.name == "fdshell_docker_hub")
            .ok_or("tool")?
            .execute(
                p,
                r#"{"action":"tags","target":"library/nginx","filterText":"stable","page":"1"}"#,
            )
            .await?;
        assert!(hub.contains("stable"));
        Ok(())
    }
}
