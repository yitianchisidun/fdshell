//! A verified helper owns the MSI across process exit. Only on_exit commits.
use super::{MISMATCH, Release, VERSION};
use crate::egui::Context;
use std::{
    io::{BufRead, BufReader, Write},
    process::{ChildStdin, Command, Stdio},
};
use tokio::{runtime::Runtime, sync::oneshot};

const FAILED: &str = "无法启动更新程序，请重试或手动安装";
pub(super) const MANUAL: &str = "未找到匹配的安装目录，请手动安装";
const CANCELLED: &str = "安装已取消，会话或编辑状态已变化，请重新确认。";
type Ready = Result<ChildStdin, &'static str>;

#[derive(Default)]
pub(super) struct Install {
    waiting: Option<oneshot::Receiver<Ready>>,
    armed: Option<ChildStdin>,
}

impl Install {
    #[cfg(test)]
    pub(super) fn ready_for_test(pipe: ChildStdin) -> Self {
        let (tx, rx) = oneshot::channel();
        assert!(tx.send(Ok(pipe)).is_ok());
        Self {
            waiting: Some(rx),
            ..Default::default()
        }
    }

    pub(super) fn armed(&self) -> bool {
        self.armed.is_some()
    }

    pub(super) fn busy(&self) -> bool {
        self.waiting.is_some() || self.armed()
    }

    pub(super) fn start(&mut self, rt: &Runtime, ctx: &Context, release: &Release) {
        if self.busy() || release.installer.is_none() {
            return;
        }
        let plan = serde_json::json!({
            "Current": VERSION, "Version": release.version,
            "Language": crate::locale::Language::active(),
            "Digest": release.digest, "Size": release.size,
        });
        let (tx, rx) = oneshot::channel();
        self.waiting = Some(rx);
        let ctx = ctx.clone();
        rt.spawn_blocking(move || {
            let _ = tx.send(prepare(plan));
            ctx.request_repaint();
        });
    }

    pub(super) fn poll(&mut self, status: &mut &'static str) -> bool {
        use oneshot::error::TryRecvError;
        let Some(rx) = self.waiting.as_mut() else {
            return false;
        };
        let result = match rx.try_recv() {
            Err(TryRecvError::Empty) => return false,
            Err(TryRecvError::Closed) => Err(FAILED),
            Ok(result) => result,
        };
        self.waiting = None;
        match result {
            Ok(pipe) => {
                self.armed = Some(pipe);
                true
            }
            Err(error) => {
                *status = error;
                false
            }
        }
    }

    pub(super) fn cancel(&mut self, status: &mut &'static str) {
        if self.busy() {
            *self = Self::default();
            *status = CANCELLED;
        }
    }

    pub(super) fn commit(&mut self) {
        if let Some(mut pipe) = self.armed.take()
            && pipe.write_all(b"commit\n").is_err()
        {
            eprintln!("Updater disconnected before desktop exit");
        }
    }
}

fn prepare(plan: serde_json::Value) -> Ready {
    let (path, _guard) = crate::queue::verified_bridge().map_err(|_| FAILED)?;
    let mut cmd = Command::new(&path);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let mut child = cmd
        .current_dir(path.parent().ok_or(FAILED)?)
        .arg("-install")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| FAILED)?;
    let mut input = child.stdin.take().ok_or(FAILED)?;
    writeln!(input, "{plan}").map_err(|_| FAILED)?;
    let mut reply = String::new();
    BufReader::new(child.stdout.take().ok_or(FAILED)?)
        .read_line(&mut reply)
        .map_err(|_| FAILED)?;
    match reply.trim_end() {
        "ready" => Ok(input),
        "portable" => Err(MANUAL),
        "digest" | "invalid" => Err(MISMATCH),
        _ => Err(FAILED),
    }
}

pub(super) fn open_cache() -> bool {
    let (Some(windows), Some(cache)) = (
        std::env::var_os("SystemRoot"),
        std::env::var_os("LOCALAPPDATA"),
    ) else {
        return false;
    };
    Command::new(std::path::PathBuf::from(windows).join("explorer.exe"))
        .arg(
            std::path::PathBuf::from(cache)
                .join("fdshell")
                .join("updates"),
        )
        .spawn()
        .is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_repaint_cannot_drop_or_repeat_the_quit_request() -> Result<(), Box<dyn std::error::Error>>
    {
        let mut child = Command::new(std::env::current_exe()?)
            .arg("--list")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()?;
        let mut state = Install::ready_for_test(child.stdin.take().ok_or("missing input")?);
        let mut status = "";
        assert!(state.poll(&mut status));
        for _ in 0..12 {
            assert!(!state.poll(&mut status));
            assert!(state.busy());
        }
        state.cancel(&mut status);
        assert_eq!(status, CANCELLED);
        assert!(!state.busy());
        assert!(child.wait()?.success());
        Ok(())
    }
}
