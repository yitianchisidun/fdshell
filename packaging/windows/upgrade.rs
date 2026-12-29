//! Stage package-owned files in their own directory for transactional replacement.
//! Never follow a file junction, overwrite a backup or remove a directory tree.
#![forbid(unsafe_code)]
#![windows_subsystem = "windows"]

use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::{env, fs, io, path::Path, process::ExitCode};

/// Transparent file compression is optional. Only attempt it for the
/// executables in this MSI, never the install directory or a wildcard.
fn compact(file: &Path) -> io::Result<()> {
    use std::{os::windows::process::CommandExt, process::Command};
    let root = env::var_os("SystemRoot").ok_or(io::ErrorKind::NotFound)?;
    let tool = Path::new(&root).join("System32").join("compact.exe");
    let dir = file.parent().ok_or(io::ErrorKind::InvalidInput)?;
    if !tool.is_absolute()
        || !file.is_absolute()
        || file.file_name().is_none_or(|s| s != "fdshell.exe")
        || dir.ancestors().any(|p| {
            !p.symlink_metadata()
                .is_ok_and(|m| m.is_dir() && m.file_attributes() & 0x400 == 0)
        })
    {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let mut paths = env!("FDSHELL_MSI_FILES")
        .split(';')
        .filter(|name| name.ends_with(".exe"))
        .map(|name| dir.join(name))
        .filter(|p| {
            p.symlink_metadata()
                .is_ok_and(|m| m.is_file() && m.file_attributes() & 0x400 == 0)
        })
        .peekable();
    if paths.peek().is_some() {
        Command::new(tool)
            .creation_flags(0x08000000)
            .args(["/C", "/I", "/Q", "/EXE:XPRESS8K"])
            .args(paths)
            .status()?;
    }
    Ok(())
}

fn run() -> io::Result<()> {
    let args: Vec<_> = env::args_os().collect();
    if let [_, op, file] = args.as_slice()
        && op == "compact"
    {
        return compact(Path::new(file));
    }
    let (op, mode, file, code, menu, desktop, enabled) = match args.as_slice() {
        [_, op, file, code, menu, desktop, enabled] => {
            (op, None, file, code, menu, desktop, enabled)
        }
        [_, op, mode, file, code, menu, desktop, enabled] => (
            op,
            Some(mode.to_string_lossy().to_ascii_lowercase()),
            file,
            code,
            menu,
            desktop,
            enabled,
        ),
        _ => return Err(io::ErrorKind::InvalidInput.into()),
    };
    let file = Path::new(file);
    let id = code.to_string_lossy();
    if !file.is_absolute()
        || file.file_name().is_none_or(|f| f != "fdshell.exe")
        || id.len() != 38
        || !id
            .chars()
            .all(|c| c.is_ascii_hexdigit() || "{}-".contains(c))
    {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let action = op.to_str().ok_or(io::ErrorKind::InvalidInput)?;
    let uninstall = action.starts_with("uninstall-");
    let repair = action.starts_with("repair-");
    let previous = mode.as_deref().and_then(|m| m.strip_prefix("old-"));
    if repair && previous.is_some() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let mode = if previous.is_some() {
        None
    } else {
        mode.as_deref()
    };
    if repair != mode.is_some() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let action = action
        .strip_prefix("uninstall-")
        .or_else(|| action.strip_prefix("repair-"))
        .unwrap_or(action);
    let directory = file.parent().ok_or(io::ErrorKind::InvalidInput)?;
    // Freeze the WiX file list at build time. Never infer ownership from
    // directory contents or trust a list supplied at installation time.
    let names: Vec<_> = env!("FDSHELL_MSI_FILES").split(';').collect();
    // When changing editions the old MSI removes its runtime component.
    // Protect only the registered archive, never a user-provided offline ZIP.
    if let Some(old) = previous.filter(|s| !s.is_empty() && !names.contains(s)) {
        if !old.starts_with("fdshell-dm-runtime-")
            || !old.ends_with("-x64.zip")
            || old.len() > 100
            || !old
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._+-".contains(&b))
        {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let target = directory.join(old);
        let backup = directory.join(format!(".{old}-{id}.rollback"));
        transfer(&target, &backup, action, true)?;
    }
    // A major upgrade installs the whole feature. Staging just the first
    // executable lets MSI move a changed bridge or tool into Config.Msi,
    // where a per-user install may be unable to apply rollback permissions.
    // A selective repair such as /fs must leave all payloads in place.
    let files = if mode.as_ref().is_some_and(|m| !m.contains('a')) {
        &names[..0]
    } else {
        &names[..]
    };
    for name in files {
        let target = directory.join(name);
        let backup = directory.join(format!(".{name}-{id}.rollback"));
        transfer(&target, &backup, action, uninstall)?;
    }
    if mode.as_ref().is_some_and(|m| !m.contains('s')) {
        return Ok(());
    }
    let menu = Path::new(menu);
    let desktop = Path::new(desktop);
    for link in [Some(menu), (enabled == "1").then_some(desktop)]
        .into_iter()
        .flatten()
    {
        let name = link
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or(io::ErrorKind::InvalidInput)?;
        if !link.is_absolute()
            || !(name == "fdshell.lnk"
                || (name.starts_with("fdshell-test-") && name.ends_with(".lnk")))
        {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let backup = link.with_file_name(format!(".{name}-{id}.rollback"));
        transfer(link, &backup, action, uninstall)?;
    }
    if uninstall && action == "commit" {
        // A user-supplied directory may contain unrelated files. Never remove recursively.
        let _ = fs::remove_dir(directory);
    }
    Ok(())
}
fn transfer(file: &Path, backup: &Path, op: &str, uninstall: bool) -> io::Result<()> {
    let regular = |p: &Path| -> io::Result<bool> {
        match p.symlink_metadata() {
            Ok(m) if m.is_file() && m.file_attributes() & 0x400 == 0 => Ok(true),
            Ok(_) => Err(io::ErrorKind::InvalidData.into()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(e),
        }
    };
    match op {
        "stage" if regular(file)? => {
            // Deny write sharing during the handoff. The old file is never copied across volumes.
            let _guard = fs::OpenOptions::new()
                .read(true)
                .share_mode(0x1 | 0x4)
                .open(file)?;
            fs::hard_link(file, backup)?;
            if let Err(err) = fs::remove_file(file) {
                fs::remove_file(backup)?;
                return Err(err);
            }
        }
        "restore" if regular(backup)? && !file.try_exists()? => {
            fs::hard_link(backup, file)?;
            fs::remove_file(backup)?;
        }
        "commit" if regular(backup)? && (uninstall || regular(file)?) => fs::remove_file(backup)?,
        "stage" | "restore" | "commit" => (),
        _ => return Err(io::ErrorKind::InvalidInput.into()),
    }
    Ok(())
}
fn main() -> ExitCode {
    if run().is_ok() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}
