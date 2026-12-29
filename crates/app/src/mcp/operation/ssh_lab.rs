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
    meta: Option<Value>,
    id: u64,
}

impl Lab {
    async fn data(&mut self, name: &str, command: Value) -> TestResult<Value> {
        let result = self.call(name, command, false).await?;
        Ok(serde_json::from_str(&result)?)
    }

    async fn version(&mut self, parent: &str, name: &str) -> TestResult<Value> {
        let page = self
            .data(
                "fdshell_sftp_list",
                json!({"path":parent,"offset":"0","limit":"20"}),
            )
            .await?;
        let rows = page["rows"].as_array().ok_or("listing")?;
        assert!(rows.iter().all(|r| r["name"] != ".ssh"));
        let row = rows.iter().find(|r| r["name"] == name).ok_or("entry")?;
        Ok(row["version"].clone())
    }

    async fn stop_own_sleeper(&mut self) -> TestResult<()> {
        // This opt-in VM test must never select a target from the process
        // list alone. Capture both the PID and birth tick at creation.
        crate::adapter::ssh_vm::activate()?;
        let failed = self
            .call("fdshell_ssh_exec", json!("printf '告警' >&2; exit 7"), true)
            .await?;
        let failed: Value = serde_json::from_str(&failed)?;
        assert_eq!(failed["exitCode"], 7);
        assert_eq!(failed["stderr"], "告警");
        assert_eq!(failed["success"], false);
        let line =
            "sleep 90 </dev/null >/dev/null 2>&1 & p=$!; echo $p; cut -d ' ' -f22 /proc/$p/stat";
        let started = self.data("fdshell_ssh_exec", json!(line)).await?;
        assert_eq!(started["exitCode"], 0);
        let mut fields = started["stdout"].as_str().ok_or("sleep")?.lines();
        let pid = fields.next().ok_or("pid")?.parse::<u32>()?;
        let ticks = fields.next().ok_or("start ticks")?.parse::<u64>()?;
        assert!(fields.next().is_none() && pid > 1 && ticks > 0);
        let pid = pid.to_string();
        let procs = "fdshell_ssh_processes";
        let stop = "fdshell_ssh_stop";
        let lookup = json!({"pid":pid, "offset":"0", "limit":"1"});
        let owned = self.data(procs, lookup.clone()).await?;
        let row = &owned["rows"][0];
        assert_eq!(row["pid"], pid);
        assert_eq!(row["startTicks"], ticks.to_string());
        assert_eq!(row["process"], "sleep");
        assert_eq!(row["stoppable"], false);
        let mut offset = json!("0");
        let mut found = false;
        for _ in 0..8 {
            let page = self
                .data(procs, json!({"offset":offset,"limit":"100"}))
                .await?;
            let rows = page["rows"].as_array().ok_or("processes")?;
            if let Some(r) = rows.iter().find(|r| r["pid"] == pid) {
                assert_eq!(r["process"], "sleep");
                assert_eq!(r["startTicks"], ticks.to_string());
                assert_eq!(r["stoppable"], true);
                found = true;
                break;
            }
            offset = page["nextOffset"].clone();
            if offset.is_null() {
                break;
            }
        }
        assert!(found, "new sleeper not included in the VM sample");
        let request =
            json!({"pid":pid,"confirmPid":pid,"startTicks":ticks.to_string(),"process":"sleep"});
        let mut stale = request.clone();
        stale["startTicks"] = json!((ticks + 1).to_string());
        assert!(
            self.call(stop, stale, true)
                .await?
                .starts_with("PROCESS_CHANGED_OR_DENIED")
        );
        let still_live = self.data(procs, lookup.clone()).await?;
        assert_eq!(still_live["rows"][0]["startTicks"], ticks.to_string());
        let ack = self.call(stop, request, false).await?;
        assert!(ack.starts_with("SIGTERM sent"));
        let exited = self.data(procs, lookup).await?;
        assert_eq!(exited["rows"], json!([]));
        eprintln!(
            "SSH VM: owned test sleep, sampled process identity, stale stop rejection, one SIGTERM and exit readback verified"
        );
        Ok(())
    }

    async fn files(&mut self, mut p: Profile) -> TestResult<()> {
        let read = "fdshell_sftp_read";
        let write = "fdshell_sftp_write";
        let manage = "fdshell_sftp_manage";
        let monitor = self.data("fdshell_ssh_monitor", json!({})).await?;
        assert!(
            monitor["memory"]["totalKiB"]
                .as_u64()
                .is_some_and(|n| n > 0)
        );
        assert!(monitor["cpuPercent"]["busy"].is_number());
        let extended = self.meta.is_some();
        if extended {
            let protected = self
                .data("fdshell_ssh_processes", json!({"offset":"0","limit":"20"}))
                .await?;
            let rows = protected["rows"].as_array().ok_or("read-only processes")?;
            assert!(!rows.is_empty() && rows.iter().all(|r| r["stoppable"] == false));
        }
        self.version(".", "README.md").await?;
        let file = self
            .data(read, json!({"path":"README.md","offset":"0"}))
            .await?;
        assert_eq!(file["text"], "Synthetic SSH host\n");
        let tail = "fdshell_sftp_log";
        let path = "check.log.1";
        let log = self.data(tail, json!({"path":path,"offset":"-1"})).await?;
        assert!(
            log["text"]
                .as_str()
                .is_some_and(|t| t.len() == 2048 && t.ends_with("last record\n"))
        );
        assert!(log.get("sha256").is_none());
        let earlier = self
            .data(tail, json!({"path":path,"offset":log["previousOffset"]}))
            .await?;
        assert_eq!(earlier["nextOffset"], log["start"]);
        let short = self.data(tail, json!({"path":path,"offset":"17"})).await?;
        let before = self
            .data(
                tail,
                json!({
                    "path":path,"offset":short["previousOffset"],"endBefore":short["start"]
                }),
            )
            .await?;
        assert_eq!(before["text"], "x".repeat(17));
        assert_eq!(before["nextOffset"], short["start"]);
        let idle = self
            .data(tail, json!({"path":path,"offset":log["nextOffset"]}))
            .await?;
        assert_eq!(idle["text"], "");
        assert!(
            self.call(tail, json!({"path":"link.log","offset":"-1"}), true)
                .await?
                .contains("LOG_UNAVAILABLE")
        );
        eprintln!(
            "SSH VM: MCP log >64 KiB, previous page, short endBefore window, structured response, EOF and symlink rejection verified"
        );
        let mkdir =
            json!({"path":"mcp","confirmPath":"mcp","action":"mkdir","input":"","version":""});
        assert!(
            self.call(manage, mkdir.clone(), true)
                .await?
                .starts_with("PERMISSION_DENIED")
        );
        p.protect = false;
        self.access.clear();
        self.access.refresh(&[p], |_| None);
        self.handle = self.data(LIST, Value::Null).await?["connections"][0]["connectionId"].clone();
        let session = self.peer.consent.clone();
        let approve = async {
            let prompt = session.pending().ok_or("missing write prompt")?;
            assert_eq!(prompt.need, Scope::FileManage);
            assert!(!session.decide(&prompt, Some((vec![Scope::FileManage], 15))));
            assert!(session.decide(&prompt, Some((prompt.choices.clone(), 15))));
            Ok::<_, &'static str>(())
        };
        let (result, granted) = tokio::join!(biased; self.data(manage, mkdir), approve);
        granted?;
        result?;
        if extended {
            self.stop_own_sleeper().await?;
        }
        let path = "mcp/文档.txt";
        let mut args =
            json!({"path":path,"confirmPath":path,"payload":"before\n","expectedSha256":""});
        let created = self.data(write, args.clone()).await?;
        assert!(
            self.call(write, args.clone(), true)
                .await?
                .starts_with("CONFLICT")
        );
        args["expectedSha256"] = created["sha256"].clone();
        args["payload"] = json!("after\n");
        self.data(write, args.clone()).await?;
        assert!(self.call(write, args, true).await?.starts_with("CONFLICT"));
        let file = self.data(read, json!({"path":path,"offset":"0"})).await?;
        assert_eq!(file["text"], "after\n");
        let version = self.version("mcp", "文档.txt").await?;
        let mut args = json!({"path":path,"confirmPath":path,"action":"chmod","input":"640","version": version});
        self.data(manage, args.clone()).await?;
        args["action"] = json!("rename");
        args["input"] = json!("done.txt");
        assert!(
            self.call(manage, args.clone(), true)
                .await?
                .starts_with("CONFLICT")
        );
        args["version"] = self.version("mcp", "文档.txt").await?;
        self.data(manage, args).await?;
        for (parent, name, path) in [("mcp", "done.txt", "mcp/done.txt"), (".", "mcp", "mcp")] {
            let version = self.version(parent, name).await?;
            self.data(manage, json!({"path":path,"confirmPath":path,"action":"remove","input":"","version": version})).await?;
        }
        eprintln!(
            "SSH VM: live metrics, SFTP listing, UTF-8 read/create/replace, chmod, rename, remove and stale writes verified"
        );
        Ok(())
    }

    async fn call(&mut self, name: &str, command: Value, error: bool) -> TestResult<String> {
        self.id += 1;
        let mut args = json!({});
        if name != LIST {
            args["connectionId"] = self.handle.clone();
        }
        if !command.is_null() {
            args["command"] = command;
        }
        let mut packet = json!({"jsonrpc":"2.0","id":self.id,"method":"tools/call","params":{"name":name,"arguments":args}});
        if let Some(meta) = &self.meta {
            packet["params"]["_meta"] = meta.clone();
        }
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
        if self.meta.is_some() {
            assert_eq!(v["result"]["resultType"], "complete");
        }
        assert_eq!(
            v["result"]["isError"], error,
            "{name}: {}",
            v["result"]["content"][0]["text"]
        );
        let text = v["result"]["content"][0]["text"].as_str().ok_or("text")?;
        if name == "fdshell_sftp_log" && !error {
            assert_eq!(
                v["result"]["structuredContent"],
                serde_json::from_str::<Value>(text)?
            );
        }
        Ok(text.to_owned())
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
        meta: env::var_os("FDSHELL_SSH_VM_EXPECT_PROC").map(|_| {
            json!({
                "io.modelcontextprotocol/protocolVersion":"2026-07-28",
                "io.modelcontextprotocol/clientInfo":{"name":"codex","version":"1"},
                "io.modelcontextprotocol/clientCapabilities":{}
            })
        }),
        id: 1,
    };
    if let Some(meta) = &lab.meta {
        let query = json!({"jsonrpc":"2.0","id":1,"method":"tools/list","params":{"_meta":meta}});
        let response = lab
            .peer
            .handle(&serde_json::to_vec(&query)?)
            .ok_or("tools")?;
        let discovered: Value = serde_json::from_slice(&response)?;
        assert_eq!(discovered["result"]["resultType"], "complete");
        let tools = discovered["result"]["tools"].as_array().ok_or("tools")?;
        assert!(
            tools.iter().any(
                |t| t["name"] == "fdshell_sftp_log" && t["annotations"]["readOnlyHint"] == true
            )
        );
        assert!(
            tools
                .iter()
                .any(|t| t["name"] == "fdshell_ssh_stop"
                    && t["annotations"]["readOnlyHint"] == false)
        );
        eprintln!("SSH VM: 2026-07-28 tool discovery and access hints verified");
    } else {
        let init = json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","clientInfo":{"name":"codex","version":"1"},"capabilities":{}}});
        lab.peer.handle(&serde_json::to_vec(&init)?).ok_or("init")?;
        assert!(
            lab.peer
                .handle(br#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#)
                .is_none()
        );
    }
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
                    Scope::Monitor,
                    Scope::Processes,
                    Scope::FileList,
                    Scope::FileRead,
                    Scope::LogRead,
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
    lab.files(p).await?;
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
