use super::*;
use std::collections::{BTreeMap, BTreeSet};

pub(super) fn metadata(row: &Item) -> Value {
    serde_json::from_str(&decode(row)).unwrap_or_default()
}
fn group(row: &Item, project: &str) -> bool {
    metadata(row)["project"] == project
}
pub(super) fn ready(row: &Item, state: &str) -> bool {
    row.kind == "running" && !state.contains("(unhealthy)") && !state.contains("health: starting")
}

// Only the services in the reviewed model count. A project can also contain
// orphan containers from a previous configuration.
pub(super) fn status(rows: &[Item], project: &str, plan: &Plan) -> Result<Vec<Item>, &'static str> {
    let mut members = Vec::new();
    let mut counts = plan.expected.clone();
    for row in rows {
        let data = metadata(row);
        if data["project"] != project {
            continue;
        }
        let Some(service) = data["service"].as_str() else {
            continue;
        };
        let Some(left) = counts.get_mut(service) else {
            continue;
        };
        let state = data["status"].as_str().unwrap_or_default();
        if ready(row, state)
            || (plan.jobs.contains(service)
                && row.kind == "exited"
                && state.starts_with("Exited (0)"))
        {
            *left = left.saturating_sub(1);
            members.push(row.clone());
        }
    }
    if counts.values().any(|n| *n != 0) {
        return Err("服务未就绪，请在应用中检查状态与日志。");
    }
    Ok(members)
}
#[derive(Default, PartialEq)]
pub(super) struct Plan {
    pub services: Vec<(String, String, String)>,
    pub existing: BTreeMap<String, String>,
    expected: BTreeMap<String, u64>,
    jobs: BTreeSet<String>,
    pub public: bool,
    pub data: Vec<String>,
    pub engine: String,
}
fn plan(model: &Value, project: &str, apps: &[Item], info: &Value) -> Result<Plan, &'static str> {
    let mut out = Plan {
        existing: apps
            .iter()
            .filter(|r| group(r, project))
            .map(|r| (r.key.clone(), r.kind.clone()))
            .collect(),
        ..Default::default()
    };
    let cpu = info["NCPU"].as_u64().unwrap_or(0);
    let ram = info["MemTotal"].as_u64().unwrap_or(0);
    out.engine = format!(
        "{}/{}    {} CPU   ·   {} MiB",
        info["OperatingSystem"].as_str().unwrap_or_default(),
        info["Architecture"].as_str().unwrap_or_default(),
        cpu,
        ram >> 20
    );
    if model["volumes"].as_object().is_some_and(|vs| {
        vs.values().any(|v| {
            !v["driver_opts"].is_null() || v["driver"].as_str().is_some_and(|s| s != "local")
        })
    }) {
        return Err("高级宿主权限请使用可信的本地 Compose 文件");
    }
    let mut used = BTreeSet::new();
    for app in apps.iter().filter(|r| !group(r, project)) {
        if let Some(ports) = metadata(app)["ports"].as_array() {
            for p in ports {
                if let Some(n) = p["PublicPort"].as_u64().filter(|n| *n > 0) {
                    used.insert((n, p["Type"].as_str().unwrap_or("tcp").to_owned()));
                }
            }
        }
    }
    let services = model["services"]
        .as_object()
        .filter(|s| !s.is_empty())
        .ok_or(INVALID)?;
    for (name, s) in services {
        let image = s["image"].as_str().ok_or("部署需要已构建的镜像")?;
        if apps
            .iter()
            .any(|r| !group(r, project) && s["container_name"] == r.name)
        {
            return Err("容器名称已占用");
        }
        if s["privileged"] == true
            || s["network_mode"] == "host"
            || s["pid"] == "host"
            || s["ipc"] == "host"
            || !s["devices"].is_null()
            || !s["cap_add"].is_null()
            || s["security_opt"].as_array().is_some_and(|opts| {
                opts.iter().any(|opt| {
                    !matches!(
                        opt.as_str(),
                        Some(
                            "no-new-privileges:true"
                                | "no-new-privileges=true"
                                | "no-new-privileges"
                        )
                    )
                })
            })
        {
            return Err("高级宿主权限请使用可信的本地 Compose 文件");
        }
        if (cpu != 0
            && s["cpus"]
                .as_f64()
                .or_else(|| s["cpus"].as_str()?.parse().ok())
                .unwrap_or(0.)
                > cpu as f64)
            || (ram != 0
                && s["mem_limit"]
                    .as_u64()
                    .or_else(|| s["mem_limit"].as_str()?.parse().ok())
                    .unwrap_or(0)
                    > ram)
        {
            return Err("资源限制超过引擎容量");
        }
        let copies = s["scale"]
            .as_u64()
            .or_else(|| s["deploy"]["replicas"].as_u64())
            .unwrap_or(1);
        out.expected.insert(name.clone(), copies);
        let mut summary = vec![];
        if copies != 1 {
            summary.push(format!("× {copies}"));
        }
        for port in s["ports"].as_array().into_iter().flatten() {
            let ip = port["host_ip"].as_str().unwrap_or("0.0.0.0");
            out.public |= !matches!(ip, "127.0.0.1" | "::1");
            let n = port["published"].as_str().unwrap_or_default();
            let protocol = port["protocol"].as_str().unwrap_or("tcp");
            if !n.is_empty() && !used.insert((n.parse().map_err(|_| INVALID)?, protocol.into())) {
                return Err("映射端口已占用");
            }
            summary.push(format!("{ip}:{n} → {}/{protocol}", port["target"]));
        }
        for v in s["volumes"].as_array().into_iter().flatten() {
            if v["type"] == "bind" {
                return Err("高级宿主权限请使用可信的本地 Compose 文件");
            }
            out.data.push(format!(
                "{} → {}",
                v["source"].as_str().unwrap_or_default(),
                v["target"].as_str().unwrap_or_default()
            ));
        }
        if let Some(deps) = s["depends_on"].as_object() {
            for (service, rule) in deps {
                if rule["condition"] == "service_completed_successfully" {
                    out.jobs.insert(service.clone());
                }
            }
            summary.push(format!(
                "← {}",
                deps.keys().cloned().collect::<Vec<_>>().join(", ")
            ));
        }
        out.services
            .push((name.clone(), image.to_owned(), summary.join("  ·  ")));
    }
    Ok(out)
}
pub(super) async fn request(
    p: &Profile,
    op: &str,
    project: &str,
    doc: &str,
    policy: usize,
) -> Result<Vec<Item>, &'static str> {
    let mut cmd = Command::new(op, project);
    cmd.payload = doc.into();
    if op == "composeApply" {
        cmd.key = POLICIES[policy].into();
    }
    run(p, &p.password()?, &cmd).await
}
pub(super) async fn check(p: &Profile, name: &str, doc: &str) -> Result<Plan, &'static str> {
    if !project(name) {
        return Err(INVALID);
    }
    let (raw, apps, info) = tokio::try_join!(
        request(p, "composeReview", name, doc, 0),
        request(p, "apps", "", "", 0),
        request(p, "info", "", "", 0)
    )?;
    let model = metadata(raw.first().ok_or(INVALID)?);
    let host = metadata(info.first().ok_or(INVALID)?);
    plan(&model, name, &apps, &host)
}
pub(super) async fn github(url: String) -> Result<String, &'static str> {
    let url = url
        .trim()
        .replace("https://github.com/", "https://raw.githubusercontent.com/")
        .replacen("/blob/", "/", 1);
    let err = "请检查 GitHub 公开文件地址和网络";
    let data = serde_json::to_vec(&serde_json::json!({"Driver":"public-compose","Target":url}))
        .map_err(|_| err)?;
    let reply = crate::queue::exchange(Zeroizing::new(data))
        .await
        .map_err(|_| err)?;
    let items = reply.items.ok_or(err)?;
    Ok(decode(items.first().ok_or(err)?))
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn blocks_conflicts_and_risky_inline_mounts() {
        let mut v = serde_json::json!({"services":{"a":{"image":"a","ports":[{"published":"8080","target":80}]},"b":{"image":"b","ports":[{"published":"8080","target":80}]}}});
        assert!(plan(&v, "demo", &[], &Value::Null).is_err());
        v["services"]["b"]["ports"] = Value::Null;
        assert!(plan(&v, "demo", &[], &Value::Null).is_ok_and(|p| p.public));
        v["services"]["b"]["volumes"] = serde_json::json!([{"type":"bind"}]);
        assert!(plan(&v, "demo", &[], &Value::Null).is_err());
    }
    #[test]
    fn service_counts_and_rechecks_follow_the_reviewed_project() -> Result<(), &'static str> {
        use base64::Engine as _;
        let model = serde_json::json!({"services":{
            "web":{"image":"web","deploy":{"replicas":2},"depends_on":{"init":{"condition":"service_completed_successfully"}}},
            "init":{"image":"init"},
            "optional":{"image":"optional","scale":0}
        }});
        let item = |id: &str, service: &str, kind: &str, state: &str| Item {
            key: id.into(),
            kind: kind.into(),
            body: Some(
                base64::engine::general_purpose::STANDARD.encode(
                    serde_json::json!({
                        "project":"test","service":service,"status":state
                    })
                    .to_string(),
                ),
            ),
            ..Default::default()
        };
        let mut rows = vec![
            item("a", "web", "running", "Up"),
            item("b", "init", "exited", "Exited (0) 5 seconds ago"),
            item("c", "orphan", "exited", "Exited (1)"),
        ];
        let initial = plan(&model, "test", &rows, &Value::Null)?;
        assert!(status(&rows, "test", &initial).is_err());
        rows.reverse();
        assert!(plan(&model, "test", &rows, &Value::Null)? == initial);
        rows.push(item("d", "web", "running", "Up (health: starting)"));
        assert!(status(&rows, "test", &initial).is_err());
        rows[3] = item("d", "web", "running", "Up (healthy)");
        assert_eq!(status(&rows, "test", &initial)?.len(), 3);
        rows[1] = item("b", "init", "exited", "Exited (1) 5 seconds ago");
        assert!(status(&rows, "test", &initial).is_err());
        rows.pop();
        rows[2].key = "new-id".into();
        assert!(plan(&model, "test", &rows, &Value::Null)? != initial);
        Ok(())
    }
    #[tokio::test]
    #[ignore = "disposable local Docker lab only"]
    async fn deployment_lab() -> Result<(), Box<dyn std::error::Error>> {
        let _fixture = crate::docker::LAB.lock().await;
        let path = std::path::PathBuf::from(std::env::var_os("LOCALAPPDATA").ok_or("root")?)
            .join("fdshell-test-services/docker/client.pem");
        let mut p = Profile::new("docker");
        p.name = "lab".into();
        p.host = "127.0.0.1".into();
        p.port = 22376;
        p.protect = false;
        p.set_password(&Zeroizing::new(std::fs::read_to_string(path)?))?;
        let mut spec = Spec::new("lab/busybox:latest");
        spec.name = format!("fdcheck{:x}", getrandom::u64()?);
        spec.args = r#"["/bin/sh","-c","while true; do sleep 2; done"]"#.into();
        let name = &spec.name;
        let mut form = Spec::new("mysql:8.4");
        form.secret = Zeroizing::new("fake$$123".into());
        let raw = request(&p, "composeRender", name, &form.render()?, 0).await?;
        let model = metadata(raw.first().ok_or(INVALID)?);
        let restored = form.import(&model)?;
        assert_eq!(restored.render()?, form.render()?);
        let plan = check(&p, name, &form.document()?).await?;
        assert_eq!(plan.services.len(), 1);
        assert!(!plan.public);
        let doc = spec.document()?;
        let reviewed = check(&p, name, &doc).await?;
        assert!(reviewed.existing.is_empty());
        request(&p, "composeApply", name, &doc, 1).await?;
        let members = status(&request(&p, "apps", "", "", 0).await?, name, &reviewed)?;
        assert_eq!(members.len(), 1);
        for op in ["stop", "start", "stop", "rm"] {
            request(&p, op, &members[0].key, "", 0).await?;
        }
        let network = format!("{name}_default");
        for row in request(&p, "networks", "", "", 0).await? {
            if row.name == network {
                request(&p, "rmnet", &row.key, "", 0).await?;
            }
        }
        Ok(())
    }
}
