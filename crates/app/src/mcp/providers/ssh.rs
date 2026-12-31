//! The verified OpenSSH program receives the authorized line only on stdin.
//! Both output pipes must drain concurrently, with one combined byte budget.
use super::{Profile, adapter, filtered, json};
use crate::child_io::{Pipes, reader};
use std::{process::Command, time::Duration};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use zeroize::Zeroizing;

const LIMIT: usize = 64 * 1024;
const STREAM_ERROR: &str =
    "SSH_IO_ERROR: stream interrupted. Remote outcome unknown. Do not replay.";
const SPAWN_ERROR: &str =
    "SSH_CLIENT_UNAVAILABLE: check the Windows OpenSSH client and saved credentials.";
const OVERFLOW: &str =
    "SSH_OUTPUT_LIMIT: combined output exceeds 64 KiB. Remote outcome unknown. Do not replay.";

pub(super) fn visible_line(line: &str) -> bool {
    !line.chars().any(|c| {
        c.is_control()
            || matches!(c,
        '\u{ad}'|'\u{61c}'|'\u{180e}'|'\u{200b}'..='\u{200f}'|'\u{2028}'..='\u{202e}'|
        '\u{2060}'..='\u{206f}'|'\u{feff}'|'\u{fff9}'..='\u{fffb}'|'\u{e0000}'..='\u{e007f}')
    })
}

struct Output {
    stdout: Zeroizing<Vec<u8>>,
    stderr: Zeroizing<Vec<u8>>,
    code: i32,
}

// Transport errors may include local paths and remote banners. Never return
// their raw diagnostic. OpenSSH uses 255 for failure and for a remote exit 255.
fn transport(data: &[u8]) -> &'static str {
    let contains = |s: &[u8]| data.windows(s.len()).any(|w| w.eq_ignore_ascii_case(s));
    if contains(b"host key verification failed") || contains(b"host identification has changed") {
        "SSH_HOST_KEY: verify the host key in the desktop before reconnecting."
    } else if contains(b"permission denied") || contains(b"authentication failed") {
        "SSH_AUTHENTICATION_FAILED: check the remote account and authentication method."
    } else if contains(b"timed out") || contains(b"timeout") {
        "SSH_TIMEOUT: connection timed out. Verify the remote outcome before retrying."
    } else if contains(b"could not resolve hostname") {
        "SSH_RESOLUTION_FAILED: check the configured host."
    } else if contains(b"connection refused")
        || contains(b"connection reset")
        || contains(b"connection closed")
        || contains(b"no route to host")
    {
        "SSH_CONNECTION_FAILED: connection refused or interrupted. Check the remote outcome before retrying."
    } else {
        "SSH_EXIT_255: transport failure or remote exit 255. Check the remote outcome before retrying."
    }
}

async fn collect(mut cmd: Command, line: &str) -> Result<Output, &'static str> {
    let (mut errors, writer) = reader().await.map_err(|_| SPAWN_ERROR)?;
    cmd.stderr(writer);
    let Pipes {
        mut child,
        mut tx,
        mut rx,
    } = Pipes::spawn(cmd).await.map_err(|_| SPAWN_ERROR)?;
    let send = async move {
        tx.write_all(line.as_bytes()).await?;
        tx.write_all(b"\n").await
    };
    let recv = async move {
        let mut stdout = Zeroizing::new(Vec::new());
        let mut stderr = Zeroizing::new(Vec::new());
        let mut out = Zeroizing::new(vec![0; 4096]);
        let mut err = Zeroizing::new(vec![0; 4096]);
        let (mut open, mut open_err) = (true, true);
        while open || open_err {
            let (bytes, target) = tokio::select! {
                n=rx.read(&mut out),if open => {
                    let n=n.map_err(|_|STREAM_ERROR)?;
                    open=n!=0;
                    (&out[..n],&mut stdout)
                }
                n=errors.read(&mut err),if open_err => {
                    let n=n.map_err(|_|STREAM_ERROR)?;
                    open_err=n!=0;
                    (&err[..n],&mut stderr)
                }
            };
            target.extend_from_slice(bytes);
            if stdout.len() + stderr.len() > LIMIT {
                return Err(OVERFLOW);
            }
        }
        Ok((stdout, stderr))
    };
    // Keep a failed write until after status classification: authentication
    // can fail before the server has consumed any stdin.
    let ((stdout, stderr), status, sent) = tokio::try_join!(
        recv,
        async { child.wait().await.map_err(|_| STREAM_ERROR) },
        async { Ok(send.await) }
    )?;
    let code = status.code().ok_or(STREAM_ERROR)?;
    if code == 255 {
        return Err(transport(&stderr));
    }
    sent.map_err(|_| STREAM_ERROR)?;
    Ok(Output {
        stdout,
        stderr,
        code,
    })
}

fn present(data: Output, password: &str, user: &str) -> String {
    // Filter the entire stream before cutting it so a byte boundary cannot
    // expose a partial secret. Reserve room for both streams and JSON escapes.
    let clean = |bytes: &[u8]| filtered(&String::from_utf8_lossy(bytes), password, user);
    let mut stdout = clean(&data.stdout);
    let mut stderr = clean(&data.stderr);
    let len = |c: char| {
        if matches!(c, '"' | '\\' | '\n' | '\t') {
            2
        } else {
            c.len_utf8()
        }
    };
    let size = |s: &str| s.chars().map(len).sum::<usize>();
    let out = size(&stdout);
    let err = size(&stderr);
    let budget = 5500_usize;
    let out_limit = (budget - err.min(budget / 2)).min(out);
    let err_limit = budget - out_limit;
    let trim = |s: &mut String, cap: usize| {
        let mut remaining = cap;
        if let Some((at, _)) = s.char_indices().find(|(_, c)| {
            let n = len(*c);
            if n > remaining {
                true
            } else {
                remaining -= n;
                false
            }
        }) {
            s.truncate(at);
        }
    };
    if out > out_limit {
        trim(&mut stdout, out_limit);
    }
    if err > err_limit {
        trim(&mut stderr, err_limit);
    }
    json!({"stdout":stdout,"stderr":stderr,"exitCode":data.code,"success":data.code==0,
        "truncated":out>out_limit||err>err_limit,"stdoutTruncated":out>out_limit,"stderrTruncated":err>err_limit}).to_string()
}

pub(super) async fn execute(
    p: &Profile,
    password: &str,
    line: &str,
) -> Result<String, &'static str> {
    let (cmd, _lease) = adapter::approved_ssh(p, password)
        .await
        .map_err(|e| match e {
            adapter::host::BLOCKED
            | adapter::host::CACHE
            | adapter::host::STALE
            | adapter::HOST_CHANGED => {
                "SSH_HOST_KEY: verify the host key in the desktop before reconnecting."
            }
            _ => SPAWN_ERROR,
        })?;
    let output = tokio::time::timeout(Duration::from_secs(30), collect(cmd, line))
        .await
        .map_err(|_| "SSH_TIMEOUT: command timed out. Remote outcome unknown. Do not replay.")??;
    Ok(present(output, password, &p.user))
}

// Emit in blocks so the wall-clock guard tests the pipe, not thousands
// of cmd.exe formatting and stderr redirection operations on a busy host.
#[cfg(test)]
pub(super) fn overflow_fixture(stderr: bool) -> String {
    let suffix = if stderr { " 1>&2" } else { "" };
    let command = format!(
        "for /L %i in (1,1,100000) do @echo {}{suffix}",
        "1234567890".repeat(44)
    );
    assert!(command.len() <= 512);
    command
}

#[cfg(test)]
pub(crate) async fn run_command(cmd: Command, line: &str) -> Result<String, &'static str> {
    let output = collect(cmd, line).await?;
    if output.code != 0 {
        return Err(STREAM_ERROR);
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

#[cfg(test)]
mod tests {
    use super::super::{EXEC, TOOLS};
    use super::*;
    use serde_json::Value;
    use std::os::windows::process::CommandExt;

    type TestResult = Result<(), Box<dyn std::error::Error>>;
    fn client() -> Command {
        let mut cmd = Command::new("cmd.exe");
        cmd.args(["/D", "/Q"]).creation_flags(0x08000000);
        cmd
    }

    #[test]
    fn visible_utf8_keeps_limits_and_approval() -> TestResult {
        let tool = TOOLS.iter().find(|t| t.name == EXEC).ok_or("exec")?;
        let mut p = Profile::new("ssh");
        p.mcp_access = true;
        assert!(!tool.permitted(&p, "echo 中文"));
        assert!(tool.permitted(&p, "ls"));
        p.protect = false;
        assert!(tool.permitted(&p, "printf '中文 λ 🎈'"));
        assert!(tool.permitted(&p, &"字".repeat(170)));
        for line in [
            " pwd",
            "pwd ",
            "pwd\r",
            "pwd\nls",
            "pwd\t",
            "a\u{202e}b",
            "a\u{2028}b",
            "a\u{200b}b",
            "a\u{85}b",
            "\0",
            &"字".repeat(171),
        ] {
            assert!(!tool.permitted(&p, line));
        }
        Ok(())
    }

    #[test]
    fn diagnostics_and_multibyte_output_are_bounded() -> TestResult {
        let reply = present(
            Output {
                stdout: Zeroizing::new(("secret\"字".repeat(1600)).into_bytes()),
                stderr: Zeroizing::new(("fixture\\\n🎁".repeat(1400)).into_bytes()),
                code: 7,
            },
            "secret",
            "fixture",
        );
        assert!(reply.len() < 5800 && !reply.contains("secret") && !reply.contains("fixture"));
        let v: Value = serde_json::from_str(&reply)?;
        assert_eq!(v["truncated"], true);
        assert_eq!(v["exitCode"], 7);
        assert_eq!(v["success"], false);
        assert!(v["stdout"].as_str().is_some_and(|s| s.contains('字')));
        assert!(v["stderr"].as_str().is_some_and(|s| s.contains('🎁')));
        for (text, code) in [
            ("Permission denied", "SSH_AUTHENTICATION_FAILED"),
            ("Host key verification failed.", "SSH_HOST_KEY"),
            ("Connection refused", "SSH_CONNECTION_FAILED"),
            ("Connection timed out", "SSH_TIMEOUT"),
            ("Could not resolve hostname", "SSH_RESOLUTION_FAILED"),
            ("", "SSH_EXIT_255"),
        ] {
            assert!(transport(text.as_bytes()).starts_with(code));
        }
        Ok(())
    }

    #[tokio::test]
    async fn stderr_limit_does_not_block_or_hide_status() -> TestResult {
        let command = overflow_fixture(true);
        let result =
            tokio::time::timeout(Duration::from_secs(8), collect(client(), &command)).await?;
        assert!(matches!(result, Err(OVERFLOW)));
        let raw = collect(client(), "echo good&echo diagnostic 1>&2&exit /b 9").await?;
        assert_eq!(raw.code, 9);
        assert!(String::from_utf8_lossy(&raw.stdout).contains("good"));
        assert!(!String::from_utf8_lossy(&raw.stdout).contains("diagnostic"));
        assert!(String::from_utf8_lossy(&raw.stderr).contains("diagnostic"));
        Ok(())
    }

    #[test]
    fn owned_pid_is_canonical_and_read_only() -> TestResult {
        let tool = TOOLS
            .iter()
            .find(|t| t.name == "fdshell_ssh_processes")
            .ok_or("processes")?;
        let mut p = Profile::new("ssh");
        p.mcp_access = true;
        for (pid, offset, ok) in [
            ("123", "0", true),
            ("123", "1", false),
            ("01", "0", false),
            ("1", "0", false),
            ("+2", "0", false),
            ("4194305", "0", false),
            ("2\n", "0", false),
        ] {
            let command = json!({"pid":pid,"offset":offset,"limit":"1"}).to_string();
            assert_eq!(tool.permitted(&p, &command), ok);
        }
        Ok(())
    }

    #[tokio::test]
    #[ignore = "Requires disposable SSH loopback fixture with Python 3"]
    async fn ssh_mcp_isolated_exec_and_sample() -> TestResult {
        let port = adapter::ssh_vm::activate()?;
        let mut p = Profile::new("ssh");
        p.name = "local SSH fixture".into();
        p.host = "127.0.0.1".into();
        p.user = "fixture".into();
        p.port = port;
        p.mcp_access = true;
        let tool = TOOLS.iter().find(|t| t.name == EXEC).ok_or("exec")?;
        assert!(tool.execute(p.clone(), "echo 中文").await.is_err());
        p.protect = false;
        for code in [0, 7, 9] {
            let line = format!("printf '中文'; printf '告警' >&2; exit {code}");
            let output = tool.execute(p.clone(), &line).await?;
            let result: Value = serde_json::from_str(&output)?;
            assert_eq!(result["stdout"], "中文");
            assert_eq!(result["stderr"], "告警");
            assert_eq!(result["exitCode"], code);
            assert_eq!(result["success"], code == 0);
            eprintln!("fixture UTF-8 split streams / exit {code} verified");
        }
        let code = tool.execute(p.clone(), "exit 255").await;
        assert!(code.is_err_and(|msg| msg.starts_with("SSH_EXIT_255:")));
        let staged=tool.execute(p.clone(),"mkdir -p mcp-filter && touch mcp-filter/first.log mcp-filter/second.log mcp-filter/other.txt").await?;
        assert_eq!(serde_json::from_str::<Value>(&staged)?["exitCode"], 0);
        let listing = TOOLS
            .iter()
            .find(|t| t.name == "fdshell_sftp_list")
            .ok_or("list")?;
        let mut names = Vec::new();
        for offset in ["0", "1"] {
            let args = json!({"path":"mcp-filter","filterText":".log","limit":"1","offset":offset});
            let data: Value =
                serde_json::from_str(&listing.execute(p.clone(), &args.to_string()).await?)?;
            assert_eq!(data["rows"].as_array().ok_or("files")?.len(), 1);
            assert_eq!(
                data["nextOffset"],
                if offset == "0" {
                    json!("1")
                } else {
                    Value::Null
                }
            );
            names.push(data["rows"][0]["name"].as_str().ok_or("file")?.to_string());
        }
        names.sort();
        assert_eq!(names, ["first.log", "second.log"]);
        // Compare the actual desktop sample (including CPU and memory sorts)
        // to the read-only PID lookup before creating more than one page.
        use crate::files::processes::{self, Processes};
        let probe = tool
            .execute(p.clone(), "sleep 45 </dev/null >/dev/null 2>&1 & echo $!")
            .await?;
        let pid = serde_json::from_str::<Value>(&probe)?["stdout"]
            .as_str()
            .ok_or("no test PID")?
            .trim()
            .parse::<u32>()?;
        let mut view = Processes::default();
        view.rows = processes::agent(&p, "", None).await?;
        view.filter = pid.to_string();
        let direct = processes::inspect(&p, "", Some(pid)).await?;
        let entry = direct.rows.first().ok_or("missing direct process")?;
        assert_eq!(entry.name, "sleep");
        assert_eq!(entry.pid, pid);
        for memory in [false, true] {
            view.by_memory = memory;
            let indices = view.sorted_indices().to_vec();
            assert!(
                indices
                    .iter()
                    .any(|&i| view.rows[i].pid == pid
                        && view.rows[i].start_ticks == entry.start_ticks)
            );
        }
        // The guest's PID 2 is never the fixture account's process.
        assert!(processes::inspect(&p, "", Some(2)).await?.rows.is_empty());
        eprintln!(
            "desktop CPU/RSS filter and lookup agree on owned PID and start ticks; foreign UID excluded"
        );
        // Synthetic sleepers live only in the disposable guest. Exceed the
        // sample limit without signalling any process, including at teardown.
        let output = tool
            .execute(
                p.clone(),
                "for i in $(seq 1 132); do sleep 45 </dev/null >/dev/null 2>&1 & done; echo $!",
            )
            .await?;
        let result: Value = serde_json::from_str(&output)?;
        assert_eq!(result["exitCode"], 0);
        let pid = result["stdout"]
            .as_str()
            .ok_or("no PID")?
            .trim()
            .parse::<u32>()?;
        p.protect = true;
        let procs = TOOLS
            .iter()
            .find(|t| t.name == "fdshell_ssh_processes")
            .ok_or("processes")?;
        let batch = procs
            .execute(p.clone(), &json!({"offset":"0","limit":"100"}).to_string())
            .await?;
        let batch: Value = serde_json::from_str(&batch)?;
        eprintln!("bounded sample: {}", batch["sample"]);
        assert_eq!(batch["sample"]["sampleLimit"], 128);
        assert_eq!(batch["sample"]["truncated"], true);
        assert!(batch["nextOffset"].is_string());
        let hidden=procs.execute(p.clone(),&json!({"offset":"0","limit":"1","pid":pid.to_string(),"filterText":"unmatched-test-process-name"}).to_string()).await?;
        let hidden: Value = serde_json::from_str(&hidden)?;
        assert_eq!(hidden["rows"], json!([]));
        assert_eq!(hidden["sample"]["sampled"], 1);
        assert_eq!(hidden["sample"]["matched"], 0);
        let exact = procs
            .execute(
                p.clone(),
                &json!({"offset":"0","limit":"1","pid":pid.to_string()}).to_string(),
            )
            .await?;
        let result: Value = serde_json::from_str(&exact)?;
        assert_eq!(result["rows"][0]["pid"], pid.to_string());
        assert_eq!(result["rows"][0]["stoppable"], false);
        assert_eq!(result["sample"]["truncated"], false);
        eprintln!("same UID lookup returned the synthetic process");
        Ok(())
    }
}
