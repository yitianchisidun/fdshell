//! Synthetic loopback only. No desktop processes or saved profiles.
use super::*;
use crate::{Profile, mcp::Peer};
use eframe::egui::Context;
use std::{env, fs};

type TestResult<T> = Result<T, Box<dyn std::error::Error>>;

struct Lab {
    peer: Peer,
    db: Journal,
    ctx: Context,
    access: Access,
    handle: Value,
    id: u64,
}

impl Lab {
    async fn call(&mut self, name: &str, command: Value, error: bool) -> TestResult<String> {
        self.id += 1;
        let mut args = json!({});
        if name != LIST {
            args["connectionId"] = self.handle.clone();
        }
        if !command.is_null() {
            args["command"] = command;
        }
        let packet = json!({"jsonrpc":"2.0","id":self.id,"method":"tools/call","params":{"name":name,"arguments":args}});
        let reply = self
            .peer
            .handle(&serde_json::to_vec(&packet)?)
            .ok_or("reply")?;
        assert!(self.db.persist(std::mem::take(&mut self.peer.queue)).await);
        let bytes = if let Some(req) = self.peer.wait.take() {
            req.complete(
                &self.db,
                reply,
                self.access.clone(),
                &self.peer.consent,
                &self.ctx,
            )
            .await
            .ok_or("incomplete call")?
        } else {
            reply
        };
        let v: Value = serde_json::from_slice(&bytes)?;
        assert_eq!(v["id"], self.id);
        assert_eq!(
            v["result"]["isError"], error,
            "{name}: {}",
            v["result"]["content"][0]["text"]
        );
        Ok(v["result"]["content"][0]["text"]
            .as_str()
            .ok_or("text")?
            .to_owned())
    }
}

pub(crate) async fn exercise(p: Profile, source: Stats) -> TestResult<()> {
    let Stats::Ssh { cores, memory_kib } = source else {
        return Err("ssh stats".into());
    };
    assert_eq!(cores, 2);
    assert!(memory_kib > 0);
    let suffix = getrandom::u64().map_err(|_| "random")?;
    let ctx = Context::default();
    let root = env::temp_dir().join(format!("ssh-mcp-{suffix}"));
    fs::create_dir(&root)?;
    let path = root.join("mcp-audit.sqlite3");
    let db = Journal::open(path.clone(), ctx.clone()).ok_or("journal")?;
    let access = Access::default();
    access.refresh(std::slice::from_ref(&p), |_| Some(source));
    let mut lab = Lab {
        peer: Peer::default(),
        ctx,
        db,
        access,
        handle: Value::Null,
        id: 1,
    };
    let init = json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","clientInfo":{"name":"codex","version":"1"},"capabilities":{}}});
    lab.peer.handle(&serde_json::to_vec(&init)?).ok_or("init")?;
    assert!(
        lab.peer
            .handle(br#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#)
            .is_none()
    );
    let list: Value = serde_json::from_str(&lab.call(LIST, Value::Null, false).await?)?;
    lab.handle = list["connections"][0]["connectionId"].clone();
    assert!(lab.handle.is_string());
    let session = lab.peer.consent.clone();
    let approve = async {
        let prompt = session.pending().ok_or("missing prompt")?;
        assert_eq!(prompt.need, Scope::Snapshot);
        assert!(session.decide(
            &prompt,
            Some((
                vec![
                    Scope::Snapshot,
                    Scope::Command("pwd"),
                    Scope::Command("ls"),
                    Scope::Command("free -h"),
                    Scope::Command("df -h"),
                    Scope::Command("uptime")
                ],
                15
            ))
        ));
        Ok::<_, &'static str>(())
    };

    let summary = "fdshell_ssh_metrics";
    let (result, granted) = tokio::join!(biased;lab.call(summary,Value::Null,false),approve);
    granted?;
    assert_eq!(
        serde_json::from_str::<Value>(&result?)?,
        json!({"cores":cores,"usedMemoryKiB":memory_kib})
    );
    eprintln!("SSH VM: live snapshot {} cores {} KiB", cores, memory_kib);
    let cmd = "fdshell_ssh_exec";
    for (line, expected) in [
        ("pwd", "/home/[redacted]"),
        ("ls", "README.md"),
        ("free -h", "Mem:"),
        ("df -h", "tmpfs"),
        ("uptime", "load average"),
    ] {
        let reply = lab.call(cmd, json!(line), false).await?;
        assert!(
            reply.contains(expected) && !reply.contains("fixture"),
            "response: {line}"
        );
        eprintln!("SSH VM: allowed command {line} matched");
    }
    assert!(
        lab.call(cmd, json!("id -u"), true)
            .await?
            .starts_with("PERMISSION_DENIED")
    );
    lab.access.refresh(std::slice::from_ref(&p), |_| None);
    assert!(
        lab.call(summary, Value::Null, true)
            .await?
            .starts_with("METRICS_UNAVAILABLE")
    );
    let rows = lab
        .db
        .page(None, "", None, String::new())
        .recv_timeout(Duration::from_secs(3))?
        .ok_or("page")?
        .0;
    for name in [
        "fdshell_ssh_metrics()",
        "fdshell_ssh_exec(pwd)",
        "fdshell_ssh_exec(ls)",
        "fdshell_ssh_exec(free -h)",
        "fdshell_ssh_exec(df -h)",
        "fdshell_ssh_exec(uptime)",
    ] {
        assert!(
            rows.iter().any(|(_, r)| r.command == Some(name)
                && r.ok
                && matches!(r.action, "工具调用" | "执行完成")),
            "{name}"
        );
    }
    eprintln!(
        "SSH VM: denied unlisted command and missing metrics, {} audit rows",
        rows.len()
    );
    drop(lab);
    for _ in 0..50 {
        if fs::remove_file(&path).is_ok() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let _ = fs::remove_file(root.join("mcp-session.bin"));
    fs::remove_dir(root)?;
    Ok(())
}
