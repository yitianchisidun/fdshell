//! Full-duplex Docker exec over the local bridge. No host shell or transcript.
use super::*;
use std::num::NonZeroU16;
use tokio::io::AsyncWriteExt;

const LOST: &str = "容器终端连接中断";
const NO_SHELL: &str = "无法启动终端，请检查容器状态、Shell 路径和用户。";

pub(super) async fn run(
    (p, cmd): (Profile, crate::docker::Command),
    mut input: mpsc::Receiver<Bytes>,
    mut sizes: watch::Receiver<(u16, u16)>,
    out: Arc<Mutex<vt100::Parser<location::Location>>>,
    state: &watch::Sender<Status>,
    ctx: &egui::Context,
    visible: &AtomicBool,
) -> Result<(), &'static str> {
    if p.driver != "docker" || p.protect || p.validation_error().is_some() || cmd.op != "shell" {
        return Err("只读保护");
    }
    let posix = matches!(
        cmd.key.rsplit('/').next(),
        Some("sh" | "bash" | "ash" | "dash" | "zsh" | "ksh" | "fish")
    );
    let (p, secret) = tokio::task::spawn_blocking(move || p.password().map(|s| (p, s)))
        .await
        .map_err(|_| NO_SHELL)??;
    if !p.docker_ssh() && p.tls == secret.is_empty() {
        return Err(NO_SHELL);
    }
    let relay = crate::docker::transport::Relay::start(&p, &secret)?;
    #[derive(serde::Serialize)]
    struct Login<'a> {
        relay: Option<&'a crate::docker::transport::Relay>,
        driver: &'static str,
        address: String,
        tls: bool,
        password: &'a str,
        writable: bool,
        op: &'static str,
        target: String,
        key: String,
        user: String,
    }
    let login = Login {
        driver: "docker",
        relay: relay.as_ref(),
        address: if relay.is_some() {
            "ssh".into()
        } else {
            p.target()
        },
        tls: p.tls,
        password: if relay.is_some() { "" } else { &secret },
        writable: true,
        op: "shell",
        target: cmd.target,
        key: cmd.key,
        user: cmd.tags,
    };
    let header = Zeroizing::new(serde_json::to_vec(&login).map_err(|_| NO_SHELL)?);
    drop(secret);
    let mut child = tokio::task::spawn_blocking(|| crate::queue::launch(true))
        .await
        .map_err(|_| NO_SHELL)?
        .map_err(|_| NO_SHELL)?;
    let mut writer = child.stdin.take().ok_or(LOST)?;
    let mut reader = child.stdout.take().ok_or(LOST)?;
    writer
        .write_u32(header.len() as u32)
        .await
        .map_err(|_| NO_SHELL)?;
    writer.write_all(&header).await.map_err(|_| NO_SHELL)?;
    drop(header);
    if tokio::time::timeout(Duration::from_secs(24), reader.read_u8())
        .await
        .ok()
        .and_then(Result::ok)
        != Some(b'T')
    {
        return Err(NO_SHELL);
    }
    state.send_replace(Status::Interactive);
    ctx.request_repaint();
    sizes.mark_changed();
    let result = {
        let send = async {
            loop {
                tokio::select! {
                    chunk=input.recv()=>{
                        let Some(chunk)=chunk else{return Ok::<(),&'static str>(())};
                        if !chunk.is_empty(){
                            for part in chunk.chunks(4096) {
                                writer.write_u32(part.len() as u32).await.map_err(|_|LOST)?;
                                writer.write_all(part).await.map_err(|_|LOST)?;
                            }
                        }
                    }
                    event=sizes.changed()=>{
                        event.map_err(|_|LOST)?;
                        let (rows,cols)=*sizes.borrow_and_update();
                        let (Some(r),Some(c))=(NonZeroU16::new(rows),NonZeroU16::new(cols)) else{continue};
                        out.lock().map_err(|_|LOST)?.set_size(r,c);
                        let frame=[0,0,0,0,(rows>>8) as u8,rows as u8,(cols>>8) as u8,cols as u8];
                        writer.write_all(&frame).await.map_err(|_|LOST)?;
                        tokio::time::sleep(Duration::from_millis(35)).await;
                    }
                }
            }
        };
        let receive = async {
            let mut buf = Zeroizing::new([0u8; 8192]);
            loop {
                let n = reader.read(&mut *buf).await.map_err(|_| LOST)?;
                if n == 0 {
                    return if child.wait().await.is_ok_and(|s| s.success()) {
                        Ok(())
                    } else {
                        Err(LOST)
                    };
                }
                viewport::feed(&mut *out.lock().map_err(|_| LOST)?, &buf[..n]);
                if visible.load(Ordering::Relaxed) {
                    ctx.request_repaint_after(Duration::from_millis(16));
                }
            }
        };
        tokio::select! { biased; _=state.closed()=>Ok(()),r=send=>r,r=receive=>r}
    };
    // Closing an attached socket alone can leave a shell parked in the container.
    // Cancel the partial line, then send EOF. Never submit a line or signal a PID.
    if state.is_closed() && posix {
        let _ = tokio::time::timeout(Duration::from_secs(1), async {
            for key in [3u8, 4] {
                writer.write_all(&[0, 0, 0, 1, key]).await?;
                tokio::time::sleep(Duration::from_millis(80)).await;
            }
            child.wait().await
        })
        .await;
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    #[ignore = "Requires the local Docker mTLS lab"]
    async fn docker_tty_lab() -> Result<(), Box<dyn std::error::Error>> {
        let _fixture = crate::docker::LAB.lock().await;
        use crate::docker::{Command, run};
        let path = std::path::PathBuf::from(std::env::var_os("LOCALAPPDATA").ok_or("root")?)
            .join("fdshell-test-services/docker/client.pem");
        let secret = Zeroizing::new(std::fs::read_to_string(path)?);
        let mut p = Profile::new("docker");
        p.host = "127.0.0.1".into();
        p.port = 22376;
        p.name = "lab".into();
        p.set_password(&secret)?;
        let rows = run(&p, &secret, &Command::new("containers", "")).await?;
        let row = rows
            .iter()
            .find(|v| v.name == "lab-hello")
            .ok_or("no lab container")?;
        let mut cmd = Command::new("shell", &row.key);
        cmd.key = "/bin/sh".into();
        let ctx = egui::Context::default();
        let check = async |p: Profile, cmd: Command| {
            let (tx, input) = mpsc::channel(4);
            let (_sz, sizes) = watch::channel((38, 105));
            let (status, mut rx) = watch::channel(Status::Connecting);
            let out = Arc::new(Mutex::new(vt100::Parser::new_with_callbacks(
                vt100::Parser::DEFAULT_ROWS,
                vt100::Parser::DEFAULT_COLS,
                500,
                location::Location::new("localhost"),
            )));
            let test = async {
                rx.changed().await.map_err(|_| LOST)?;
                tokio::time::sleep(Duration::from_millis(450)).await;
                for s in [
                    "cd /bin\r",
                    "export FDS_TEST=good\r",
                    "\x03",
                    "echo $FDS_TEST-shell; pwd; busybox stty size; exit\r",
                ] {
                    tx.send(Zeroizing::new(s.as_bytes().to_vec()))
                        .await
                        .map_err(|_| LOST)?;
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
                std::future::pending::<Result<(), &'static str>>().await
            };
            let visible = AtomicBool::new(false);
            tokio::select! {r=super::run((p,cmd),input,sizes,out.clone(),&status,&ctx,&visible)=>r?,r=test=>r?}
            let text = out.lock().map_err(|_| LOST)?.screen().contents();
            Ok::<_, &'static str>(text)
        };
        p.protect = true;
        assert_eq!(check(p.clone(), cmd.clone()).await, Err("只读保护"));
        p.protect = false;
        let result =
            tokio::time::timeout(Duration::from_secs(16), check(p.clone(), cmd.clone())).await??;
        assert!(
            ["good-shell", "/bin", "38 105"]
                .iter()
                .all(|v| result.contains(v)),
            "{result}"
        );
        let (tx, input) = mpsc::channel(1);
        let (_sz, sizes) = watch::channel((24, 80));
        let (status, mut rx) = watch::channel(Status::Connecting);
        let out = Arc::new(Mutex::new(vt100::Parser::new_with_callbacks(
            vt100::Parser::DEFAULT_ROWS,
            vt100::Parser::DEFAULT_COLS,
            500,
            location::Location::new("localhost"),
        )));
        let visible = AtomicBool::new(false);
        let close = async move {
            let _ = tokio::time::timeout(Duration::from_secs(20), rx.changed()).await;
            tokio::time::sleep(Duration::from_millis(600)).await;
            drop(rx);
            drop(tx);
        };
        let (r, ()) = tokio::join!(
            super::run(
                (p.clone(), cmd.clone()),
                input,
                sizes,
                out,
                &status,
                &ctx,
                &visible
            ),
            close
        );
        r?;
        cmd.key = "/missing-shell".into();
        let missing = tokio::time::timeout(Duration::from_secs(16), check(p, cmd)).await?;
        assert!(missing.is_err() || missing.is_ok_and(|s| s.contains("missing-shell")));
        Ok(())
    }
}
