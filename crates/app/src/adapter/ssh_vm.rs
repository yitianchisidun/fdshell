//! Test-only bootstrap for scripts/test_ssh_vm.py. Never load the user's SSH files.
use super::*;
use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};

const ERROR: &str = "Missing or expired SSH fixture";
struct Fixture {
    root: PathBuf,
    port: u16,
    until: u64,
}
static LAB: OnceLock<Fixture> = OnceLock::new();

fn now() -> Result<u64, &'static str> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .map_err(|_| ERROR)
}

pub(crate) fn activate() -> Result<u16, &'static str> {
    let area = PathBuf::from(std::env::var_os("LOCALAPPDATA").ok_or(ERROR)?);
    let root = area
        .parent()
        .filter(|p| {
            p.is_absolute()
                && p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.starts_with("fdshell-ssh-"))
        })
        .ok_or(ERROR)?;
    if !matches!(
        area.file_name().and_then(|n| n.to_str()),
        Some("test" | "desk")
    ) {
        return Err(ERROR);
    }
    let read = |name: &str| std::fs::read_to_string(root.join(name)).map_err(|_| ERROR);
    let port: u16 = read("port")?.trim().parse().map_err(|_| ERROR)?;
    let until: u64 = read("expires")?.trim().parse().map_err(|_| ERROR)?;
    if port < 1024 || until <= now()? || until > now()? + 14400 || !root.join("identity").is_file()
    {
        return Err(ERROR);
    }
    let key = read("known_hosts")?;
    if key.lines().count() != 1 || !key.starts_with(&format!("[127.0.0.1]:{port} ssh-ed25519 ")) {
        return Err(ERROR);
    }
    let lab = LAB.get_or_init(|| Fixture {
        root: root.into(),
        port,
        until,
    });
    if lab.port != port || lab.root != root || lab.until != until {
        return Err(ERROR);
    }
    Ok(port)
}

pub(crate) fn identity() -> Result<String, &'static str> {
    LAB.get()
        .ok_or(ERROR)?
        .root
        .join("identity")
        .into_os_string()
        .into_string()
        .map_err(|_| ERROR)
}

pub(super) fn secure(command: &mut Command, p: &Profile) -> Result<(), &'static str> {
    let Some(lab) = LAB.get() else { return Ok(()) };
    if p.host != "127.0.0.1" || p.user != "fixture" || p.port != lab.port || now()? >= lab.until {
        return Err(ERROR);
    }
    command.current_dir(&lab.root).args([
        "-o",
        "StrictHostKeyChecking=yes",
        "-o",
        "UserKnownHostsFile=known_hosts",
        "-o",
        "GlobalKnownHostsFile=NUL",
        "-o",
        "IdentitiesOnly=yes",
        "-o",
        "IdentityAgent=none",
    ]);
    match &p.ssh_settings().auth {
        crate::model::SshAuth::Auto => {
            command.args(["-i", "identity"]);
        }
        // Exercise the real profile option without also supplying a fallback.
        crate::model::SshAuth::IdentityFile(path) if *path == identity()? => {}
        _ => return Err(ERROR),
    }
    Ok(())
}
