//! Coordinate desktop windows per local data directory, even before the vault
//! is unlocked. The OS releases the share reservation on process termination.
use std::{
    fs::{File, OpenOptions},
    io::Write,
    os::windows::fs::OpenOptionsExt,
};
use winsafe::{self as w, co};
fn activate(pid: Option<u32>) -> bool {
    let mut found = false;
    let _ = w::EnumWindows(|window| {
        if pid.is_none_or(|pid| pid == window.GetWindowThreadProcessId().1)
            && window.IsWindowVisible()
            && window.GetWindowText().is_ok_and(|t| t == "fdshell")
        {
            if window.IsIconic() {
                let _ = window.ShowWindowAsync(co::SW::RESTORE);
            }
            let _ = window.SetForegroundWindow();
            found = true;
            return false;
        }
        true
    });
    found
}
pub(crate) fn acquire() -> Option<Option<File>> {
    let Some(dir) = std::env::var_os("LOCALAPPDATA") else {
        return Some(None);
    };
    let dir = std::path::PathBuf::from(dir).join("fdshell");
    if std::fs::create_dir_all(&dir).is_err() {
        return Some(None);
    }
    let path = dir.join("desktop.pid");
    for _ in 0..80 {
        match OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .share_mode(1)
            .open(&path)
        {
            Ok(mut owner) => {
                // Older releases hold only writer.lock. This probe never reads the vault.
                if let Ok(writer) = OpenOptions::new().write(true).open(dir.join("writer.lock"))
                    && matches!(writer.try_lock(), Err(std::fs::TryLockError::WouldBlock))
                    && activate(None)
                {
                    return None;
                }
                let _ = owner.set_len(0);
                let _ = writeln!(owner, "{}", std::process::id());
                return Some(Some(owner));
            }
            Err(e) if e.raw_os_error() == Some(32) => {
                if let Some(pid) = std::fs::read_to_string(&path)
                    .ok()
                    .and_then(|id| id.trim().parse().ok())
                    && activate(Some(pid))
                {
                    return None;
                }
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            Err(_) => return Some(None),
        }
    }
    None
}
