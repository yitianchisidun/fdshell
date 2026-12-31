//! Local programs are a closed set. No path, command or credential comes from a profile.
pub(super) const START_FAILURE: &str = "无法启动本地终端，请检查系统版本和所选 Shell。";
pub(super) const FAILURE: &str = "本地终端异常退出。";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum LocalShell {
    PowerShell,
    Cmd,
}

// The local child shares the caller's token. Query it once, without
// requesting elevation, reading account names or launching another shell.
#[cfg(windows)]
fn elevated(process: &winsafe::HPROCESS) -> Option<bool> {
    use winsafe::{TokenInfo, co};
    let token = process.OpenProcessToken(co::TOKEN::QUERY).ok()?;
    let info = token
        .GetTokenInformation(co::TOKEN_INFORMATION_CLASS::Elevation)
        .ok()?;
    match info {
        TokenInfo::Elevation(value) => Some(value.TokenIsElevated()),
        _ => None,
    }
}

impl LocalShell {
    pub(crate) fn privilege() -> Option<bool> {
        #[cfg(windows)]
        {
            static ELEVATED: std::sync::OnceLock<Option<bool>> = std::sync::OnceLock::new();
            *ELEVATED.get_or_init(|| elevated(&winsafe::HPROCESS::GetCurrentProcess()))
        }
        #[cfg(not(windows))]
        None
    }
    pub(crate) fn privilege_hint() -> &'static str {
        crate::locale::localize(match Self::privilege() {
            Some(true) => "将使用当前应用的管理员权限打开终端。",
            Some(false) => "使用当前用户权限，不自动请求管理员权限。",
            None => "终端使用当前应用权限，无法确定是否已提升。",
        })
    }
    pub(crate) fn title(self, id: u64) -> String {
        let label = self.label();
        if Self::privilege() == Some(true) {
            format!("{} · {label} · {id}", crate::locale::localize("管理员"))
        } else {
            format!("{label} · {id}")
        }
    }

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::PowerShell => crate::locale::localize("本地 PowerShell"),
            Self::Cmd => crate::locale::localize("本地 CMD"),
        }
    }

    #[cfg(windows)]
    pub(super) fn command(self) -> Result<processkit::Command, &'static str> {
        let system =
            std::path::PathBuf::from(winsafe::GetSystemDirectory().map_err(|_| START_FAILURE)?);
        let home = std::env::home_dir()
            .filter(|p| p.is_absolute())
            .ok_or(START_FAILURE)?;
        let program = match self {
            Self::PowerShell => system.join(r"WindowsPowerShell\v1.0\powershell.exe"),
            Self::Cmd => system.join("cmd.exe"),
        };
        let mut command = processkit::Command::new(program).current_dir(home);
        // Don't execute profile scripts or CMD AutoRun on opening a tab.
        command = match self {
            Self::PowerShell => command.args(["-NoLogo", "-NoProfile"]),
            Self::Cmd => command.arg("/d"),
        };
        for (key, _) in std::env::vars_os() {
            if key
                .to_string_lossy()
                .to_ascii_uppercase()
                .starts_with("FDSHELL_")
            {
                command = command.env_remove(key);
            }
        }
        Ok(command
            .env_remove("SSH_ASKPASS")
            .env_remove("SSH_ASKPASS_REQUIRE"))
    }

    #[cfg(not(windows))]
    pub(super) fn command(self) -> Result<processkit::Command, &'static str> {
        Err(START_FAILURE)
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use crate::terminal::{Status, Terminal};
    use std::time::{Duration, Instant};

    fn until(t: &Terminal, test: impl Fn(&str) -> bool) -> Result<(), &'static str> {
        wait_for(t, |screen| test(&screen.contents()))
    }

    fn wait_for(t: &Terminal, test: impl Fn(&vt100::Screen) -> bool) -> Result<(), &'static str> {
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(20) {
            if let Status::Failed(e) = t.status() {
                return Err(e);
            }
            if t.screen.try_lock().is_ok_and(|s| test(s.screen())) {
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(15));
        }
        Err("local shell response timeout")
    }

    #[test]
    fn local_terminal_uses_system_executables_only() -> Result<(), &'static str> {
        let system = winsafe::GetSystemDirectory().map_err(|_| START_FAILURE)?;
        for (shell, path, options) in [
            (
                LocalShell::PowerShell,
                r"WindowsPowerShell\v1.0\powershell.exe",
                &["-NoLogo", "-NoProfile"][..],
            ),
            (LocalShell::Cmd, "cmd.exe", &["/d"][..]),
        ] {
            let cmd = shell.command()?;
            assert_eq!(
                cmd.program(),
                std::path::Path::new(&system).join(path).as_os_str()
            );
            assert_eq!(cmd.working_dir(), std::env::home_dir().as_deref());
            assert!(
                cmd.arguments()
                    .iter()
                    .map(|s| s.to_str())
                    .eq(options.iter().copied().map(Some))
            );
            assert!(cmd.env_overrides().iter().all(|(_, value)| value.is_none()));
        }
        Ok(())
    }

    #[test]
    #[ignore = "runs Windows PowerShell and CMD in real ConPTY sessions"]
    fn local_terminal_live_conpty() -> Result<(), Box<dyn std::error::Error>> {
        let rt = tokio::runtime::Runtime::new()?;
        let ctx = crate::egui::Context::default();
        // cmd.exe has no built-in PID variable. Query the process started by
        // our normal command builder without running account lookup utilities.
        let parent = LocalShell::privilege().ok_or("parent token")?;
        rt.block_on(async {
            let cmd = LocalShell::Cmd
                .command()?
                .use_pty()
                .pty_size(90, 30)
                .keep_stdin_open()
                .start()
                .await?;
            let process = winsafe::HPROCESS::OpenProcess(
                winsafe::co::PROCESS::QUERY_LIMITED_INFORMATION,
                false,
                cmd.pid().ok_or("missing CMD PID")?,
            )?;
            assert_eq!(elevated(&process), Some(parent));
            eprintln!("CMD and fdShell have the same elevation status: elevated={parent}");
            cmd.shutdown(std::time::Duration::from_millis(250)).await?;
            Ok::<(), Box<dyn std::error::Error>>(())
        })?;
        let mut cmd = Terminal::local(&rt, ctx.clone(), LocalShell::Cmd, "cmd".into());
        until(&cmd, |s| s.contains('>'))?;
        assert!(cmd.file_identity().is_none());
        assert!(cmd.send(b"set FD_LOCAL=761\r".to_vec()));
        assert!(cmd.send(b"echo READY_%FD_LOCAL%\r".to_vec()));
        until(&cmd, |s| s.contains("READY_761"))?;
        cmd.set_visible(false);
        assert!(cmd.send(b"echo BACKGROUND_%FD_LOCAL%\r".to_vec()));
        until(&cmd, |s| s.contains("BACKGROUND_761"))?;
        assert!(cmd.send(b"exit 0\r".to_vec()));
        until(&cmd, |_| cmd.status() == Status::Closed)?;
        assert!(!cmd.send(vec![3]));

        let mut ps = Terminal::local(&rt, ctx, LocalShell::PowerShell, "ps".into());
        until(&ps, |s| s.contains("PS ") && s.contains('>'))?;
        assert!(ps.file_identity().is_none());
        assert!(ps.send(b"$n=775\r".to_vec()));
        assert!(ps.send(b"\"READY_$n\"\r".to_vec()));
        until(&ps, |s| s.contains("READY_775"))?;
        ps.fit(31, 91);
        wait_for(&ps, |s| s.size().0.get() == 31 && s.size().1.get() == 91)?;
        assert!(ps.send(b"\"WIDTH_$([Console]::WindowWidth)\"\r".to_vec()));
        until(&ps, |s| s.contains("WIDTH_91"))?;
        assert!(ps.send(b"\"BUSY_$n\"; Start-Sleep -Seconds 30\r".to_vec()));
        until(&ps, |s| s.contains("BUSY_775"))?;
        assert!(ps.send(vec![3]));
        until(&ps, |s| s.trim_end().ends_with('>'))?;
        assert!(ps.send(b"\"PID_$PID\"\r".to_vec()));
        let pid = |s: &str| {
            s.lines()
                .find_map(|line| line.trim().strip_prefix("PID_")?.parse::<u32>().ok())
        };
        until(&ps, |s| pid(s).is_some())?;
        let id = pid(&ps.screen.lock().map_err(|_| FAILURE)?.screen().contents())
            .ok_or("missing PID")?;
        let process = winsafe::HPROCESS::OpenProcess(
            winsafe::co::PROCESS::SYNCHRONIZE | winsafe::co::PROCESS::QUERY_LIMITED_INFORMATION,
            false,
            id,
        )?;
        assert_eq!(elevated(&process), Some(parent));
        eprintln!("PowerShell and fdShell have the same elevation status: elevated={parent}");
        drop(ps);
        assert!(process.WaitForSingleObject(Some(5000))? == winsafe::co::WAIT::OBJECT_0);
        Ok(())
    }
}
