//! Recovery never edits the user's known_hosts. An independently confirmed
//! host key belongs to one saved connection. OpenSSH still verifies the key.
use super::*;
use base64::{
    Engine as _,
    engine::general_purpose::{STANDARD, STANDARD_NO_PAD},
};
use sha2::{Digest, Sha256};
use std::io::Write as _;
use std::path::Path;

type Result<T> = std::result::Result<T, &'static str>;
pub(crate) const STALE: &str = "地址或账号已变化，请重新核对主机指纹。";
pub(crate) const BLOCKED: &str = "主机记录受管理或无法安全读取，请联系管理员核实。";
pub(crate) const RETRY: &str = "无法核对当前指纹，请检查 VPN 与主机地址后重试。";
pub(crate) const FAILED: &str = "未绑定指纹。请重新读取并核对服务器指纹。";
pub(crate) const CACHE: &str = "专用主机记录不可用，已阻止连接。请检查本机 SSH 目录。";

#[derive(Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Pin {
    host: String,
    port: u16,
    user: String,
    public: String,
}
#[derive(Clone, PartialEq, Eq, Debug)]
pub(crate) struct Key {
    pub algorithm: String,
    pub hash: String,
}
impl Key {
    fn parse(pair: &str) -> Option<Self> {
        let (algorithm, body) = pair.split_once(' ')?;
        if pair.len() > 8192
            || !matches!(
                algorithm,
                "ssh-ed25519"
                    | "ssh-rsa"
                    | "ecdsa-sha2-nistp256"
                    | "ecdsa-sha2-nistp384"
                    | "ecdsa-sha2-nistp521"
            )
        {
            return None;
        }
        let data = STANDARD.decode(body).ok()?;
        let width = u32::from_be_bytes(data.get(..4)?.try_into().ok()?) as usize;
        if width != algorithm.len() || data.get(4..4 + width)? != algorithm.as_bytes() {
            return None;
        }
        Some(Self {
            algorithm: algorithm.into(),
            hash: format!("SHA256:{}", STANDARD_NO_PAD.encode(Sha256::digest(data))),
        })
    }
}

fn label(p: &Profile) -> String {
    if p.port == 22 {
        p.host.to_ascii_lowercase()
    } else {
        format!("[{}]:{}", p.host.to_ascii_lowercase(), p.port)
    }
}
fn home() -> Result<PathBuf> {
    #[cfg(test)]
    if let Some(dir) = crate::terminal::trust::lab::directory() {
        return Ok(dir);
    }
    Ok(PathBuf::from(std::env::var_os("USERPROFILE").ok_or(CACHE)?).join(".ssh"))
}

impl Pin {
    pub(crate) fn digest(&self) -> String {
        base64::engine::general_purpose::URL_SAFE_NO_PAD
            .encode(Sha256::digest(self.public.as_bytes()))
    }
    pub(crate) fn applies(&self, p: &Profile) -> bool {
        p.driver == "ssh"
            && p.host == self.host
            && p.port == self.port
            && p.user == self.user
            && self.key().is_some()
    }
    pub(crate) fn key(&self) -> Option<Key> {
        Key::parse(&self.public)
    }
    // This is a derived public-key cache, never an independent trust source.
    pub(super) async fn configure(&self, cmd: &mut Command, p: &Profile) -> Result<()> {
        if !self.applies(p) {
            return Err(STALE);
        }
        let home = home()?;
        let line = format!("{} {}\n", label(p), self.public);
        let name = format!(
            "fdshell-{}.hosts",
            base64::engine::general_purpose::URL_SAFE_NO_PAD
                .encode(Sha256::digest(line.as_bytes()))
        );
        let path = home.join(&name);
        let host = label(p);
        let file = name.clone();
        tokio::task::spawn_blocking(move || {
            guard(&home, &host)?;
            materialize(&path, &line)
        })
        .await
        .map_err(|_| CACHE)??;
        let arg = format!("UserKnownHostsFile=~/.ssh/{file}");
        #[cfg(test)]
        let arg = if crate::terminal::trust::lab::directory().is_some() {
            format!("UserKnownHostsFile={file}")
        } else {
            arg
        };
        cmd.arg("-o").arg(arg);
        Ok(())
    }
}

fn materialize(path: &Path, line: &str) -> Result<()> {
    use std::fs;
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _lock = LOCK.lock().map_err(|_| CACHE)?;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|_| CACHE)?;
    }
    match fs::File::create_new(path) {
        Ok(mut f) => f.write_all(line.as_bytes()).map_err(|_| CACHE)?,
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(_) => return Err(CACHE),
    }
    let meta = fs::symlink_metadata(path).map_err(|_| CACHE)?;
    if !meta.is_file()
        || meta.len() != line.len() as u64
        || fs::read(path).map_err(|_| CACHE)? != line.as_bytes()
    {
        return Err(CACHE);
    }
    Ok(())
}

fn sources(home: &Path) -> Vec<(PathBuf, bool)> {
    #[cfg(test)]
    if crate::terminal::trust::lab::directory().is_some() {
        return vec![(home.join("review_hosts"), false)];
    }
    let mut paths = vec![
        (home.join("known_hosts"), false),
        (home.join("known_hosts2"), false),
    ];
    if let Some(program) = std::env::var_os("ProgramData") {
        for name in ["ssh_known_hosts", "ssh_known_hosts2"] {
            paths.push((PathBuf::from(&program).join("ssh").join(name), true));
        }
    }
    paths
}
// Managed and revoked entries must not be superseded by a profile. Only
// invoke keygen when listing history or checking an exceptional policy file.
fn guard(home: &Path, host: &str) -> Result<()> {
    for (path, system) in sources(home) {
        if !path.try_exists().map_err(|_| BLOCKED)? {
            continue;
        }
        let meta = std::fs::metadata(&path).map_err(|_| BLOCKED)?;
        if !meta.is_file() || meta.len() > 16 * 1024 * 1024 {
            return Err(BLOCKED);
        }
        if system
            || std::fs::read(&path)
                .map_err(|_| BLOCKED)?
                .split(|b| *b == b'\n')
                .any(|line| line.trim_ascii_start().starts_with(b"@"))
        {
            let rows = matching(&path, host)?;
            if rows
                .lines()
                .map(str::trim)
                .any(|s| !s.is_empty() && !s.starts_with('#') && (system || s.starts_with('@')))
            {
                return Err(BLOCKED);
            }
        }
    }
    Ok(())
}
fn matching(path: &Path, host: &str) -> Result<String> {
    let exe = PathBuf::from(std::env::var_os("SystemRoot").ok_or(BLOCKED)?)
        .join("System32/OpenSSH/ssh-keygen.exe");
    let output = Command::new(exe)
        .args(["-F", host, "-f"])
        .arg(path)
        .creation_flags(0x0800_0000)
        .stdin(Stdio::null())
        .output()
        .map_err(|_| BLOCKED)?;
    if !matches!(output.status.code(), Some(0 | 1))
        || !output.stderr.is_empty()
        || output.stdout.len() > 256 * 1024
    {
        return Err(BLOCKED);
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}
fn previous(p: &Profile) -> Result<Vec<Key>> {
    let home = home()?;
    let host = label(p);
    guard(&home, &host)?;
    if let Some(pin) = &p.ssh_pin {
        return Ok(vec![pin.key().ok_or(CACHE)?]);
    }
    let mut result = Vec::new();
    for (file, _) in sources(&home) {
        if !file.try_exists().map_err(|_| BLOCKED)? {
            continue;
        }
        for line in matching(&file, &host)?.lines() {
            let mut fields = line.split_whitespace();
            if fields.next().is_none_or(|s| s.starts_with('#')) {
                continue;
            }
            if let (Some(a), Some(b)) = (fields.next(), fields.next())
                && let Some(key) = Key::parse(&format!("{a} {b}"))
                && !result.contains(&key)
            {
                result.push(key)
            }
        }
    }
    Ok(result)
}
pub(crate) struct Review {
    pub old: Vec<Key>,
    pub current: Key,
    target: (String, u16, String),
    at: Instant,
}
impl Review {
    pub(crate) fn remaining(&self) -> Duration {
        Duration::from_secs(180).saturating_sub(self.at.elapsed())
    }
    pub(crate) fn expired(&self) -> bool {
        self.remaining().is_zero()
    }

    pub fn accepts(&self, p: &Profile, proof: &str) -> bool {
        !self.expired()
            && p.driver == "ssh"
            && p.host == self.target.0
            && p.port == self.target.1
            && p.user == self.target.2
            && proof.trim() == self.current.hash
    }
}
pub(crate) async fn inspect(p: Profile) -> Result<Review> {
    if p.driver != "ssh" || !p.valid() {
        return Err(STALE);
    }
    let original = p.clone();
    let old = tokio::task::spawn_blocking(move || previous(&original))
        .await
        .map_err(|_| BLOCKED)??;
    if old.is_empty() {
        return Err("未找到可比对的旧指纹。请确认 VPN 和地址，返回后重新测试。");
    }
    let (mut cmd, _) = ssh_command(&p, "", Mode::InspectHost).await?;
    let (rx, stderr) = crate::child_io::reader().await.map_err(|_| RETRY)?;
    cmd.stderr(stderr);
    let _child = tokio::process::Command::from(cmd)
        .kill_on_drop(true)
        .spawn()
        .map_err(|_| RETRY)?;
    let mut lines = BufReader::new(rx.take(16 * 1024)).lines();
    timeout(Duration::from_secs(13), async {
        let mut found = None;
        while let Some(line) = lines.next_line().await.map_err(|_| RETRY)? {
            if let Some(hash) = fingerprint(&line)
                && let Some((_, pair)) = line.split_once(": Server host key: ")
                && let Some((algorithm, _)) = pair.split_once(' ')
            {
                found = Some(Key {
                    algorithm: algorithm.into(),
                    hash: hash.into(),
                });
            }
            if changed(&line) {
                let current = found.ok_or(RETRY)?;
                if old.contains(&current) || check_command(&current.algorithm).is_none() {
                    return Err(BLOCKED);
                }
                return Ok(Review {
                    old,
                    current,
                    target: (p.host, p.port, p.user),
                    at: Instant::now(),
                });
            }
        }
        Err(RETRY)
    })
    .await
    .map_err(|_| RETRY)?
}

struct Scratch(PathBuf);
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(self.0.join("verified_host"));
        let _ = std::fs::remove_dir(&self.0);
    }
}
// Only emit fixed local instructions. Never interpolate server-provided text.
pub(crate) fn check_command(algorithm: &str) -> Option<&'static str> {
    match algorithm {
        "ssh-ed25519" => Some("ssh-keygen -lf /etc/ssh/ssh_host_ed25519_key.pub -E sha256"),
        "ssh-rsa" => Some("ssh-keygen -lf /etc/ssh/ssh_host_rsa_key.pub -E sha256"),
        "ecdsa-sha2-nistp256" | "ecdsa-sha2-nistp384" | "ecdsa-sha2-nistp521" => {
            Some("ssh-keygen -lf /etc/ssh/ssh_host_ecdsa_key.pub -E sha256")
        }
        _ => None,
    }
}
// Only the specific fingerprint confirmed by the user can authorize
// this fresh negotiation. No session, password, agent or user identity.
pub(crate) async fn enroll(p: Profile, review: Review, proof: String) -> Result<Box<Pin>> {
    if !review.accepts(&p, &proof) {
        return Err(FAILED);
    }
    let nonce = getrandom::u64().map_err(|_| FAILED)?;
    let dir = std::env::temp_dir().join(format!("fdshell-host-{nonce:016x}"));
    std::fs::create_dir(&dir).map_err(|_| FAILED)?;
    let scratch = Scratch(dir);
    let algorithm = match review.current.algorithm.as_str() {
        "ssh-rsa" => "rsa-sha2-512,rsa-sha2-256",
        "ssh-ed25519" => "ssh-ed25519",
        "ecdsa-sha2-nistp256" => "ecdsa-sha2-nistp256",
        "ecdsa-sha2-nistp384" => "ecdsa-sha2-nistp384",
        "ecdsa-sha2-nistp521" => "ecdsa-sha2-nistp521",
        _ => return Err(FAILED),
    };
    let (mut cmd, _) = ssh_command(&p, "", Mode::Enroll(algorithm)).await?;
    cmd.current_dir(&scratch.0);
    crate::askpass::approve_host(&mut cmd, &review.current.hash)?;
    #[cfg(test)]
    crate::terminal::trust::lab::askpass(&mut cmd);
    let mut process = tokio::process::Command::from(cmd)
        .kill_on_drop(true)
        .spawn()
        .map_err(|_| FAILED)?;
    timeout(Duration::from_secs(14), process.wait())
        .await
        .map_err(|_| FAILED)?
        .map_err(|_| FAILED)?;
    let entry = std::fs::read_to_string(scratch.0.join("verified_host")).map_err(|_| FAILED)?;
    let (addr, public) = entry.trim_end().split_once(' ').ok_or(FAILED)?;
    if addr != label(&p) || Key::parse(public).as_ref() != Some(&review.current) {
        return Err(FAILED);
    }
    Ok(Box::new(Pin {
        host: p.host,
        port: p.port,
        user: p.user,
        public: public.into(),
    }))
}

#[cfg(test)]
impl Review {
    pub(crate) fn fixture(p: &Profile) -> Self {
        let key = |seed| Key {
            algorithm: "ssh-ed25519".into(),
            hash: format!("SHA256:{}", STANDARD_NO_PAD.encode(Sha256::digest([seed]))),
        };
        Self {
            old: vec![key(42)],
            current: key(79),
            target: (p.host.clone(), p.port, p.user.clone()),
            at: Instant::now(),
        }
    }
}
#[cfg(test)]
#[test]
fn identity_must_match_review_and_fresh_endpoint() {
    assert_eq!(check_command("forged"), None);
    for (algorithm, suffix) in [
        ("ssh-ed25519", "ed25519"),
        ("ssh-rsa", "rsa"),
        ("ecdsa-sha2-nistp384", "ecdsa"),
    ] {
        assert!(
            check_command(algorithm)
                .is_some_and(|cmd| cmd.contains(&format!("/ssh_host_{suffix}_key.pub")))
        );
    }
    let mut p = Profile::new("ssh");
    p.host = "example.org".into();
    p.user = "operator".into();
    let mut review = Review::fixture(&p);
    assert!(review.accepts(&p, &review.current.hash));
    assert!(!review.accepts(&p, &review.old[0].hash));
    p.port = 2222;
    assert!(!review.accepts(&p, &review.current.hash));
    p.port = 22;
    review.at -= Duration::from_secs(181);
    assert!(!review.accepts(&p, &review.current.hash));
}
#[cfg(test)]
pub(crate) async fn check_modes(p: &Profile) -> Result<()> {
    for mode in [
        Mode::Console,
        Mode::Sftp,
        Mode::Terminal,
        Mode::TrustedTerminal,
        Mode::Probe,
        Mode::Files,
        Mode::Processes,
        Mode::Approved,
        Mode::InspectHost,
    ] {
        let (cmd, lease) = ssh_command(p, "", mode).await?;
        assert!(lease.is_none());
        let args: Vec<_> = cmd.get_args().filter_map(|a| a.to_str()).collect();
        assert!(args.contains(&"StrictHostKeyChecking=yes"));
        assert!(
            args.iter()
                .find(|a| a.starts_with("UserKnownHostsFile="))
                .is_some_and(|a| a.contains("fdshell-"))
        );
        assert!(!args.contains(&"StrictHostKeyChecking=ask"));
    }
    Ok(())
}
