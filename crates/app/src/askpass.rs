//! Single-use credential handoff to the system OpenSSH client, never to a shell.
//! Handles are local to this Windows account. A process already able to read our
//! memory or the SSH child's environment is outside this protection boundary.
use crate::model::Profile;
use std::{
    env,
    fs::{File, OpenOptions},
    io::{self, IsTerminal, Read, Seek, Write},
    os::windows::{
        fs::{MetadataExt, OpenOptionsExt},
        io::{AsHandle, AsRawHandle},
    },
    process::Command,
    sync::atomic::{AtomicU64, Ordering},
    time::Duration,
};
use tokio::net::windows::named_pipe::ServerOptions;
use windows_dpapi::{Scope, decrypt_data, encrypt_data};
use zeroize::Zeroizing;

const HOST_KEY: &str = "FDSHELL_APPROVED_HOST_KEY";
const TICKET: &str = "FDSHELL_ASKPASS_ONCE";
const TTL: Duration = Duration::from_secs(20);
const FAILED: &str = "无法建立安全的 SSH 密码通道，请手动登录。";
const MAX_FRAME: usize = 4096;
static NEXT: AtomicU64 = AtomicU64::new(1);

pub(crate) fn valid_password(value: &[u8]) -> bool {
    // OpenSSH reads a single line into a 1024-byte buffer.
    (1..=1022).contains(&value.len()) && !value.iter().any(|c| matches!(c, 0 | b'\r' | b'\n'))
}

fn entropy(ticket: &str, prompt: &str) -> String {
    format!(
        "fdshell.askpass.v1\n{ticket}\n{}",
        prompt.trim_end_matches(' ')
    )
}

fn pipe_name(ticket: &str) -> Option<String> {
    let (id, nonce) = ticket.split_once('.')?;
    if id.len() != 24
        || !(32..=2048).contains(&nonce.len())
        || !id
            .bytes()
            .chain(nonce.bytes())
            .all(|b| b.is_ascii_hexdigit())
    {
        return None;
    }
    Some(format!(r"\\.\pipe\fdshell-askpass-{id}"))
}

pub(crate) struct Lease(Option<tokio::sync::oneshot::Sender<()>>);

impl Lease {
    // An interactive console may continue authenticating after launch returns.
    pub(crate) fn detach(mut self) {
        self.0 = None;
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        if let Some(cancel) = self.0.take() {
            let _ = cancel.send(());
        }
    }
}

fn offer(password: &[u8], prompt: &str, ttl: Duration) -> Result<(String, Lease), &'static str> {
    if !valid_password(password) {
        return Err("SSH 密码不能包含换行或空字符，最多 1022 字节。");
    }
    // A randomized DPAPI blob for a fixed label supplies separate entropy.
    // Its contents are unrelated to the password and never enter the pipe name.
    let nonce = encrypt_data(b"fdshell-askpass", Scope::User, None).map_err(|_| FAILED)?;
    let mut ticket = format!(
        "{:08x}{:016x}.",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    );
    for b in nonce {
        use std::fmt::Write;
        write!(ticket, "{b:02x}").map_err(|_| FAILED)?;
    }
    let sealed = encrypt_data(
        password,
        Scope::User,
        Some(entropy(&ticket, prompt).as_bytes()),
    )
    .map_err(|_| FAILED)?;
    if sealed.len() > MAX_FRAME {
        return Err(FAILED);
    }
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_io()
        .enable_time()
        .build()
        .map_err(|_| FAILED)?;
    let mut server = {
        let _guard = runtime.enter();
        ServerOptions::new()
            .first_pipe_instance(true)
            .reject_remote_clients(true)
            .max_instances(1)
            .create(pipe_name(&ticket).ok_or(FAILED)?)
            .map_err(|_| FAILED)?
    };
    let deadline = tokio::time::Instant::now() + ttl;
    let (cancel, cancelled) = tokio::sync::oneshot::channel();
    std::thread::Builder::new()
        .name("ssh-handoff".into())
        .spawn(move || {
            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            runtime.block_on(async {
                // No retries. Wait for the receiver before closing the last handle.
                let transfer = async {
                    server.connect().await?;
                    server.write_u32(sealed.len() as u32).await?;
                    server.write_all(&sealed).await?;
                    server.read_u8().await
                };
                tokio::select! {
                    biased;
                    Ok(()) = cancelled => {}
                    _ = tokio::time::sleep_until(deadline) => {}
                    _ = transfer => {}
                }
            });
        })
        .map_err(|_| FAILED)?;
    Ok((ticket, Lease(Some(cancel))))
}

pub(crate) fn configure(
    command: &mut Command,
    p: &Profile,
    password: &str,
) -> Result<Lease, &'static str> {
    let exe = env::current_exe().map_err(|_| FAILED)?;
    let prompt = format!("{}@{}'s password:", p.user, p.host.to_ascii_lowercase());
    let (ticket, lease) = offer(password.as_bytes(), &prompt, TTL)?;
    command
        .env("SSH_ASKPASS", exe)
        .env("SSH_ASKPASS_REQUIRE", "force")
        .env_remove("SSH_ASKPASS_PROMPT")
        .env_remove(HOST_KEY)
        .env(TICKET, ticket);
    #[cfg(test)]
    crate::terminal::trust::lab::askpass(command);
    Ok(lease)
}

fn receive(ticket: &str, prompt: &str) -> Option<Zeroizing<Vec<u8>>> {
    if prompt.len() > 550 || !prompt.trim_end_matches(' ').ends_with("'s password:") {
        return None;
    }
    // SECURITY_ANONYMOUS prevents a spoofed pipe from impersonating this client.
    let mut pipe = OpenOptions::new()
        .read(true)
        .write(true)
        .security_qos_flags(0)
        .open(pipe_name(ticket)?)
        .ok()?;
    let mut header = [0; 4];
    pipe.read_exact(&mut header).ok()?;
    let size = u32::from_be_bytes(header) as usize;
    if !(1..=MAX_FRAME).contains(&size) {
        return None;
    }
    let mut sealed = vec![0; size];
    pipe.read_exact(&mut sealed).ok()?;
    pipe.write_all(&[1]).ok()?;
    let value = Zeroizing::new(
        decrypt_data(
            &sealed,
            Scope::User,
            Some(entropy(ticket, prompt).as_bytes()),
        )
        .ok()?,
    );
    valid_password(&value).then_some(value)
}

fn redirected_output(mut writer: &File) -> bool {
    // On Windows anonymous pipes may report themselves as ordinary files.
    // They have no file times and reject file locking (ERROR_INVALID_FUNCTION).
    // Fail closed on any unrecognized destination.
    let pipe = match writer.metadata() {
        Ok(info) => {
            info.creation_time() == 0 && info.last_write_time() == 0 && info.last_access_time() == 0
        }
        // Windows OpenSSH 9.5 supplies a write-only pipe without FILE_READ_ATTRIBUTES.
        // Require both an invalid seek and the unsupported lock operation below.
        Err(e) if e.kind() == io::ErrorKind::PermissionDenied => {
            matches!(writer.stream_position(), Err(e) if e.raw_os_error()==Some(87))
        }
        Err(_) => false,
    };
    pipe && matches!(writer.try_lock(), Err(std::fs::TryLockError::Error(e)) if e.raw_os_error() == Some(1))
}

pub(crate) fn valid_fingerprint(key: &str) -> bool {
    key.strip_prefix("SHA256:").is_some_and(|hash| {
        hash.len() == 43
            && hash
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/'))
    })
}

pub(crate) fn approve_host(cmd: &mut Command, key: &str) -> Result<(), &'static str> {
    if !valid_fingerprint(key) {
        return Err(FAILED);
    }
    cmd.env("SSH_ASKPASS", env::current_exe().map_err(|_| FAILED)?)
        .env("SSH_ASKPASS_REQUIRE", "force")
        .env_remove("SSH_ASKPASS_PROMPT")
        .env(HOST_KEY, key);
    Ok(())
}

fn matches_host_prompt(prompt: &str, key: &str) -> bool {
    valid_fingerprint(key)
        && prompt.starts_with("The authenticity of host '")
        && prompt
            .lines()
            .nth(1)
            .and_then(|l| l.split_once(" key fingerprint is "))
            .is_some_and(|(_, value)| value.strip_suffix('.') == Some(key))
        && prompt.trim_end().ends_with("(yes/no/[fingerprint])?")
}

fn answer() -> Option<()> {
    let mut args = env::args_os().skip(1);
    let prompt = args.next()?.into_string().ok()?;
    if args.next().is_some()
        || env::var_os("SSH_ASKPASS_PROMPT").is_some()
        || env::var("SSH_ASKPASS_REQUIRE").ok()? != "force"
        || env::var_os("SSH_ASKPASS")? != env::current_exe().ok()?.as_os_str()
    {
        return None;
    }
    // A GUI subsystem executable may have no stdout. Duplicate the redirected
    // handle, reject console and regular file destinations, never reopen CONOUT$.
    let out = io::stdout();
    if out.as_raw_handle().is_null() || out.as_raw_handle() as isize == -1 || out.is_terminal() {
        return None;
    }
    let mut writer = File::from(out.as_handle().try_clone_to_owned().ok()?);
    if !redirected_output(&writer) {
        return None;
    }
    // Return the exact user-approved fingerprint, never an unconditional "yes".
    // OpenSSH verifies it against the current handshake before authentication.
    if let Ok(key) = env::var(HOST_KEY)
        && matches_host_prompt(&prompt, &key)
    {
        writer.write_all(key.as_bytes()).ok()?;
        return writer.write_all(b"\n").ok();
    }
    let ticket = env::var(TICKET).ok()?;
    let secret = receive(&ticket, &prompt)?;
    writer.write_all(&secret).ok()?;
    writer.write_all(b"\n").ok()
}

/// Dispatch before GUI initialization. Fail closed without displaying any prompt.
pub(crate) fn run_if_requested() -> bool {
    if env::var_os(TICKET).is_none() && env::var_os(HOST_KEY).is_none() {
        return false;
    }
    if answer().is_none() {
        std::process::exit(1);
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn trust_cannot_be_reused_for_another_key_or_password() {
        let key = format!("SHA256:{}", "A".repeat(43));
        let prompt = format!(
            "The authenticity of host 'local' can't be established.\nRSA key fingerprint is {key}.\nAre you sure you want to continue connecting (yes/no/[fingerprint])? "
        );
        assert!(matches_host_prompt(&prompt, &key));
        assert!(!matches_host_prompt(&prompt, &key.replace("AAA", "BBB")));
        assert!(!matches_host_prompt("demo@host's password:", &key));
        assert!(!valid_fingerprint(&format!("{key}\n")));
    }

    #[test]
    fn accepts_windows_pipe_rejects_regular_files() -> io::Result<()> {
        let (_reader, writer) = io::pipe()?;
        let file = File::from(writer.as_handle().try_clone_to_owned()?);
        assert!(redirected_output(&file));
        assert!(!redirected_output(&File::open(env::current_exe()?)?));
        Ok(())
    }
    #[test]
    fn synthetic_password_is_bound_and_single_use() -> Result<(), &'static str> {
        let prompt = "demo@localhost's password: ";
        let (ticket, lease) = offer(b"synthetic", prompt, TTL)?;
        lease.detach();
        let secret = receive(&ticket, prompt).ok_or(FAILED)?;
        assert_eq!(&secret[..], b"synthetic");
        assert!(receive(&ticket, prompt).is_none());
        let (wrong, _lease) = offer(b"synthetic", prompt, TTL)?;
        assert!(receive(&wrong, "other@localhost's password: ").is_none());
        assert!(receive(&wrong, "Enter passphrase for key: ").is_none());
        Ok(())
    }
    #[test]
    fn rejects_invalid_or_expired_handoff() -> Result<(), &'static str> {
        for bad in [b"".as_slice(), b"a\n", b"b\r", b"x\0y", &[1; 1023]] {
            assert!(offer(bad, "prompt", TTL).is_err());
        }
        assert!(pipe_name("../path").is_none());
        let prompt = "demo@localhost's password: ";
        let (ticket, _lease) = offer(b"synthetic", prompt, Duration::from_millis(15))?;
        let (cancelled, lease) = offer(b"synthetic", prompt, TTL)?;
        drop(lease);
        std::thread::sleep(Duration::from_millis(120));
        assert!(receive(&ticket, prompt).is_none());
        assert!(receive(&cancelled, prompt).is_none());
        Ok(())
    }
}
