//! User-requested probes only. Bound metadata, no raw SQL or shell interpolation.
use crate::model::Profile;
use sqlx::{
    ConnectOptions,
    mysql::{MySqlConnectOptions, MySqlSslMode},
    postgres::{PgConnectOptions, PgSslMode},
};
use std::{
    os::windows::process::CommandExt,
    path::PathBuf,
    process::{Command, Stdio},
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, BufReader},
    time::timeout,
};

pub(crate) enum Report {
    Tcp(u128),
    Databases(crate::catalog::directory::Page),
    Catalog(Box<crate::catalog::Browser>),
    Pong(u128),
    Directory(Box<crate::keys::directory::Page>),
    Key(Box<crate::keys::Snapshot>),
}
pub(crate) type Answer = Result<Report, &'static str>;
#[cfg(test)]
pub(crate) mod ssh_vm;
const AUTH: &str = "登录失败。请检查账号、权限、证书和加密设置，不会自动降级。";

#[cfg(test)]
tokio::task_local! {
    pub(crate) static SQL_LAB_CA: (u16, std::path::PathBuf);
}
async fn postgres(p: &Profile, secret: &str) -> Result<sqlx::PgConnection, &'static str> {
    if [
        "PGHOSTADDR",
        "PGOPTIONS",
        "PGSSLCERT",
        "PGSSLKEY",
        "PGSSLROOTCERT",
    ]
    .iter()
    .any(|name| std::env::var_os(name).is_some())
    {
        return Err("检测到外部 PostgreSQL 目标或证书设置，为防止错连已取消。");
    }
    let options = PgConnectOptions::new_without_pgpass();
    #[cfg(test)]
    let options = match SQL_LAB_CA.try_with(Clone::clone) {
        Ok((port, ca)) if p.host == "127.0.0.1" && p.port == port => options.ssl_root_cert(ca),
        _ => options,
    };
    options
        .host(&p.host)
        .port(p.port)
        .username(&p.user)
        .password(secret)
        .database(if p.database.is_empty() {
            "postgres"
        } else {
            &p.database
        })
        .ssl_mode(if p.tls {
            PgSslMode::VerifyFull
        } else {
            PgSslMode::Disable
        })
        .statement_cache_capacity(16)
        .disable_statement_logging()
        .connect()
        .await
        .map_err(|err| sql_error(&err))
}

pub(crate) const TLS_FAILED: &str = "TLS 握手失败。请检查主机名、证书信任和加密端口。";
pub(crate) const UNREACHABLE: &str = "无法建立 TCP 连接，请检查地址和端口。";
const CREDENTIALS: &str = "身份验证失败。请重新输入密码或检查账号权限。";
const DATABASE: &str = "无法打开数据库。请检查库名和账号权限。";

fn sql_error(err: &sqlx::Error) -> &'static str {
    // Display only local templates. Driver text can contain SQL or untrusted input.
    match err {
        sqlx::Error::Io(_) => UNREACHABLE,
        sqlx::Error::Tls(_) => TLS_FAILED,
        sqlx::Error::Database(db) => match db.code().as_deref() {
            Some("3D000" | "42501") => DATABASE,
            Some("28P01" | "28000") => CREDENTIALS,
            _ => AUTH,
        },
        _ => AUTH,
    }
}

async fn mysql(p: &Profile, secret: &str) -> Result<sqlx::MySqlConnection, &'static str> {
    let options = MySqlConnectOptions::new()
        .host(&p.host)
        .port(p.port)
        .username(&p.user)
        .password(secret);
    #[cfg(test)]
    let options = match SQL_LAB_CA.try_with(Clone::clone) {
        Ok((port, ca)) if p.host == "127.0.0.1" && p.port == port => options.ssl_ca(ca),
        _ => options,
    };
    let options = if p.database.is_empty() {
        options
    } else {
        options.database(&p.database)
    };
    options
        .ssl_mode(if p.tls {
            MySqlSslMode::VerifyIdentity
        } else {
            MySqlSslMode::Disabled
        })
        .statement_cache_capacity(16)
        .disable_statement_logging()
        .connect()
        .await
        .map_err(|err| mysql_error(p.tls, &err))
}

fn mysql_error(tls: bool, err: &sqlx::Error) -> &'static str {
    // SQLx has no typed subtype for this local configuration error.
    // Never display a server message, trust unverified keys or retry with weaker settings.
    if !tls
        && let sqlx::Error::Configuration(reason) = err
        && reason.to_string().starts_with("RSA auth backend disabled;")
    {
        return "MySQL 需要完整身份验证。请开启 TLS 并使用可信证书后重试。";
    }
    if let sqlx::Error::Database(db) = err
        && let Some(mysql) = db.try_downcast_ref::<sqlx::mysql::MySqlDatabaseError>()
    {
        match mysql.number() {
            1044 | 1049 => return crate::catalog::catalog_error(err),
            1045 => return CREDENTIALS,
            _ => {}
        }
    }
    sql_error(err)
}

#[test]
fn mysql_login_hints_only_use_local_configuration_errors() {
    let reason = "RSA auth backend disabled; extra details";
    let local = sqlx::Error::Configuration(reason.into());
    assert!(mysql_error(false, &local).contains("TLS"));
    assert_eq!(mysql_error(true, &local), AUTH);
    assert_eq!(
        mysql_error(false, &sqlx::Error::Protocol(reason.into())),
        AUTH
    );
}

const SQL_TEST: &str = "数据库未返回预期的测试结果。";
const SSH_TEST: &str = "SSH 未能确认登录，请检查主机信任、账号与认证方式。";
const TIMEOUT: &str = "操作超时，请检查网络和服务器状态。";

fn connection_budget(p: &Profile) -> Duration {
    if p.driver == "dm" {
        crate::catalog::dm::SESSION_TIMEOUT
    } else {
        Duration::from_secs(10)
    }
}

/// Validate a draft without saving it, browsing metadata or opening a session.
pub(crate) async fn test_connection(
    p: &Profile,
    secret: &str,
    approved: Option<&str>,
) -> Result<Option<String>, &'static str> {
    if !p.valid() {
        return Err("目标无效，请编辑连接。");
    }
    timeout(connection_budget(p), async {
        let valid = match p.driver.as_str() {
            "dm" => crate::catalog::dm::Session::open(p, secret)
                .await?
                .ping()
                .await
                .is_ok(),
            "postgres" => {
                let mut c = postgres(p, secret).await?;
                matches!(
                    sqlx::query_scalar::<_, i32>("SELECT 1")
                        .fetch_one(&mut c)
                        .await,
                    Ok(1)
                )
            }
            "mysql" => {
                let mut c = mysql(p, secret).await?;
                matches!(
                    sqlx::query_scalar::<_, i64>("SELECT 1")
                        .fetch_one(&mut c)
                        .await,
                    Ok(1)
                )
            }
            "redis" => {
                if !p.user.is_empty() && secret.is_empty() {
                    return Err(AUTH);
                }
                return match request(p, secret, false, String::new()).await? {
                    Report::Pong(_) => Ok(None),
                    _ => Err(AUTH),
                };
            }
            "docker" => return crate::docker::probe(p, secret).await.map(|_| None),
            _ if p.queue() => return crate::queue::probe(p, secret).await.map(|_| None),
            "mqtt" => return crate::mqtt::probe(p, secret).await.map(|_| None),
            "ssh" => return test_ssh(p, secret, approved).await,
            _ => return Err("请选择支持的数据库。"),
        };
        if valid { Ok(None) } else { Err(SQL_TEST) }
    })
    .await
    .map_err(|_| TIMEOUT)?
}
pub(crate) async fn sql_link(
    p: &Profile,
    secret: &str,
) -> Result<crate::catalog::Link, &'static str> {
    match p.driver.as_str() {
        "dm" => Ok(crate::catalog::Link::Dm(
            crate::catalog::dm::Session::open(p, secret).await?,
        )),
        "postgres" => Ok(crate::catalog::Link::Pg(postgres(p, secret).await?)),
        "mysql" => Ok(crate::catalog::Link::My(mysql(p, secret).await?)),
        _ => Err("请选择支持的数据库。"),
    }
}
pub(crate) async fn run(p: &Profile, secret: &str, tcp: bool, key: String) -> Answer {
    if !p.valid() {
        return Err("目标无效，请编辑连接。");
    }
    timeout(
        if tcp {
            Duration::from_secs(10)
        } else {
            connection_budget(p)
        },
        request(p, secret, tcp, key),
    )
    .await
    .map_err(|_| TIMEOUT)?
}
pub(crate) async fn list_databases(
    p: &Profile,
    secret: &str,
    cursor: crate::catalog::directory::Cursor,
) -> Answer {
    if !p.valid() || !p.database.is_empty() {
        return Err("目标无效，请编辑连接。");
    }
    timeout(connection_budget(p), async {
        let link = match p.driver.as_str() {
            "postgres" | "mysql" | "dm" => sql_link(p, secret).await?,
            _ => return Err("请选择支持的数据库。"),
        };
        Ok(Report::Databases(cursor.fetch(link).await?))
    })
    .await
    .map_err(|_| TIMEOUT)?
}
async fn request(p: &Profile, secret: &str, tcp: bool, key: String) -> Answer {
    let start = Instant::now();
    if tcp {
        let stream = tokio::net::TcpStream::connect((p.host.as_str(), p.port))
            .await
            .map_err(|_| "无法建立 TCP 连接，请检查地址和端口。")?;
        drop(stream);
        return Ok(Report::Tcp(start.elapsed().as_millis()));
    }
    let link = match p.driver.as_str() {
        "postgres" | "mysql" | "dm" if p.database.is_empty() => {
            return list_databases(p, secret, Default::default()).await;
        }
        "postgres" | "mysql" | "dm" => sql_link(p, secret).await?,
        "redis" => {
            let mut c = crate::keys::wire::connect(p, secret).await?;
            if !key.is_empty() {
                return crate::keys::read(c, p, key).await;
            }
            let reply = redis::cmd("PING")
                .query_async::<String>(&mut c.inner)
                .await
                .map_err(|_| "Redis 未响应 PING，请检查访问权限。")?;
            if reply != "PONG" {
                return Err("Redis 响应异常。");
            }
            return Ok(Report::Pong(start.elapsed().as_millis()));
        }
        _ => return Err("请选择支持的数据库。"),
    };
    Ok(Report::Catalog(
        crate::catalog::Browser::new(link, p, start).await?,
    ))
}

fn supports_askpass(version: &str) -> bool {
    let Some((major, minor)) = version
        .trim_start()
        .strip_prefix("OpenSSH_for_Windows_")
        .and_then(|rest| rest.split_once('.'))
    else {
        return false;
    };
    let minor = minor
        .split(|c: char| !c.is_ascii_digit())
        .next()
        .unwrap_or_default();
    matches!((major.parse::<u16>(),minor.parse::<u16>()),(Ok(a),Ok(b)) if (a,b) >= (8,4))
}

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Console,
    Sftp,
    Probe,
    Confirm,
    Terminal,
    Files,
    Processes,
    Approved,
}

pub(crate) async fn interactive(
    p: &Profile,
    password: &str,
) -> Result<(Command, Option<crate::askpass::Lease>), &'static str> {
    ssh_command(p, password, Mode::Terminal).await
}

pub(crate) async fn file_channel(
    p: &Profile,
    password: &str,
) -> Result<(Command, Option<crate::askpass::Lease>), &'static str> {
    ssh_command(p, password, Mode::Files).await
}

/// Fixed one-shot Linux monitor. No user data is part of the remote command.
pub(crate) async fn process_channel(
    p: &Profile,
    password: &str,
) -> Result<(Command, Option<crate::askpass::Lease>), &'static str> {
    ssh_command(p, password, Mode::Processes).await
}

// -V is local only. Windows OpenSSH may print its version on either stream.
// Bound both output and time and never pass credentials to a version probe.
async fn compatible_client(ssh: &std::path::Path) -> std::io::Result<bool> {
    let (rx, writer) = crate::child_io::reader().await?;
    let mut child = tokio::process::Command::new(ssh)
        .arg("-V")
        .creation_flags(0x0800_0000)
        .stdin(Stdio::null())
        .stdout(writer.try_clone()?)
        .stderr(writer)
        .kill_on_drop(true)
        .spawn()?;
    let mut data = Vec::new();
    const LIMIT: u64 = 4096;
    rx.take(LIMIT + 1).read_to_end(&mut data).await?;
    Ok(data.len() <= LIMIT as usize
        && child.wait().await?.success()
        && supports_askpass(&String::from_utf8_lossy(&data)))
}

// A terminal and its SFTP/monitor channels use the same system executable.
// Cache only a successful local capability check, never hosts, trust or auth.
async fn check_client(ssh: &std::path::Path) -> std::io::Result<bool> {
    type Stamp = (PathBuf, u64, std::time::SystemTime);
    static VERIFIED: tokio::sync::Mutex<Option<Stamp>> = tokio::sync::Mutex::const_new(None);
    let mut verified = VERIFIED.lock().await;
    let metadata = tokio::fs::metadata(ssh).await?;
    let stamp = (ssh.to_owned(), metadata.len(), metadata.modified()?);
    if verified.as_ref() == Some(&stamp) {
        return Ok(true);
    }
    if compatible_client(ssh).await? {
        *verified = Some(stamp);
        return Ok(true);
    }
    Ok(false)
}
async fn ssh_command(
    p: &Profile,
    password: &str,
    mode: Mode,
) -> Result<(Command, Option<crate::askpass::Lease>), &'static str> {
    if p.driver != "ssh" || !p.valid() {
        return Err("请检查 SSH 用户名与主机。");
    }
    let probe = matches!(mode, Mode::Probe | Mode::Confirm);
    let sftp = mode == Mode::Sftp;
    let root = PathBuf::from(std::env::var_os("SystemRoot").ok_or("无法定位系统目录。")?)
        .join("System32")
        .join("OpenSSH");
    let ssh = root.join("ssh.exe");
    let mut command = Command::new(if sftp {
        root.join("sftp.exe")
    } else {
        ssh.clone()
    });
    #[cfg(test)]
    ssh_vm::secure(&mut command, p)?;
    command.creation_flags(0x10).args([
        "-F",
        "NUL",
        "-o",
        if mode == Mode::Confirm
            || (matches!(mode, Mode::Sftp | Mode::Console) && password.is_empty())
        {
            "StrictHostKeyChecking=ask"
        } else {
            "StrictHostKeyChecking=yes"
        },
        "-o",
        "UpdateHostKeys=no",
        "-o",
        "ForwardAgent=no",
        "-o",
        "ConnectTimeout=10",
    ]);
    let mut lease = None;
    if !password.is_empty() {
        // SSH_ASKPASS_REQUIRE=force was introduced in OpenSSH 8.4.
        const UNSUPPORTED: &str = "系统 OpenSSH 不支持自动密码登录，请升级或清空密码后手动登录。";
        if !matches!(
            timeout(Duration::from_secs(4), check_client(&ssh)).await,
            Ok(Ok(true))
        ) {
            return Err(UNSUPPORTED);
        }
        command.args([
            "-o",
            "PreferredAuthentications=password",
            "-o",
            "PasswordAuthentication=yes",
            "-o",
            "NumberOfPasswordPrompts=1",
            "-o",
            "PubkeyAuthentication=no",
            "-o",
            "KbdInteractiveAuthentication=no",
            "-o",
            "ClearAllForwardings=yes",
            "-o",
            "ForwardX11=no",
        ]);
        let profile = p.clone();
        let secret = zeroize::Zeroizing::new(password.to_owned());
        let (configured, ticket) = tokio::task::spawn_blocking(move || {
            let ticket = crate::askpass::configure(&mut command, &profile, &secret)?;
            Ok::<_, &'static str>((command, ticket))
        })
        .await
        .map_err(|_| SSH_TEST)??;
        command = configured;
        lease = Some(ticket);
    }
    if sftp {
        command.arg("-S").arg(ssh);
    }
    let host = if sftp && p.host.contains(':') {
        format!("[{}]", p.host)
    } else {
        p.host.clone()
    };
    let embedded = matches!(
        mode,
        Mode::Terminal | Mode::Files | Mode::Processes | Mode::Approved
    );
    if embedded {
        command
            .creation_flags(0x0800_0000)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .env("TERM", "xterm-256color")
            .args([
                if mode == Mode::Terminal { "-tt" } else { "-T" },
                "-e",
                "none",
                "-o",
                "LogLevel=ERROR",
                "-o",
                "ClearAllForwardings=yes",
                "-o",
                "ForwardX11=no",
                "-o",
                "PermitLocalCommand=no",
                "-o",
                "ProxyCommand=none",
                "-o",
                "ServerAliveInterval=15",
                "-o",
                "ServerAliveCountMax=6",
                "-o",
                "TCPKeepAlive=yes",
            ]);
    }
    if probe {
        command
            .creation_flags(0x0800_0000)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .args([
                "-N",
                "-T",
                "-n",
                "-o",
                "LogLevel=QUIET",
                "-o",
                "LogVerbose=*:ssh_userauth2():*,*:verify_host_key():*,*:check_host_key():*",
                "-o",
                "PermitLocalCommand=no",
                "-o",
                "ProxyCommand=none",
            ]);
    }
    if mode == Mode::Files {
        command.arg("-s");
    }
    if (probe || embedded) && password.is_empty() {
        command
            .env_remove("SSH_ASKPASS")
            .env("SSH_ASKPASS_REQUIRE", "never")
            .args([
                "-o",
                if mode == Mode::Confirm {
                    "BatchMode=no"
                } else {
                    "BatchMode=yes"
                },
                "-o",
                "PreferredAuthentications=publickey",
                "-o",
                "PasswordAuthentication=no",
                "-o",
                "KbdInteractiveAuthentication=no",
                "-o",
                "ClearAllForwardings=yes",
                "-o",
                "ForwardX11=no",
            ]);
    }
    command
        .arg(if sftp { "-P" } else { "-p" })
        .arg(p.port.to_string())
        .arg(format!("{}@{host}", p.user));
    if mode == Mode::Files {
        command.arg("sftp");
    } else if mode == Mode::Approved {
        // The approved program is written on stdin, never interpolated into local arguments.
        command.arg("sh -s 2>&1");
    } else if mode == Mode::Processes {
        // Single-quoted literal only, never interpolate a name, PID or profile.
        let source = include_str!("files/processes.py");
        if source.contains(['\'', '\0']) {
            return Err("无法读取进程列表。");
        }
        command.arg(format!("/usr/bin/python3 -I -S -u -c '{source}'"));
    }
    Ok((command, lease))
}

pub(crate) async fn launch(p: &Profile, sftp: bool, password: &str) -> Result<(), &'static str> {
    let (mut command, lease) =
        ssh_command(p, password, if sftp { Mode::Sftp } else { Mode::Console }).await?;
    tokio::task::spawn_blocking(move || {
        let child = command
            .spawn()
            .map_err(|_| "无法打开系统 OpenSSH，请检查 Windows 可选功能。")?;
        if let Some(ticket) = lease {
            ticket.detach();
        }
        drop(child);
        Ok(())
    })
    .await
    .map_err(|_| SSH_TEST)?
}

// QUIET suppresses server banners. Targeted LogVerbose enables just the
// client's ssh_userauth2 diagnostic after SSH_MSG_USERAUTH_SUCCESS. Unknown
// formats, proxy paths, partial success and "none" authentication fail closed.
pub(crate) fn authenticated(line: &str, host: &str, port: u16, method: &str) -> bool {
    let Some((tag, body)) = line.split_once(": Authenticated to ") else {
        return false;
    };
    if !tag.contains(":ssh_userauth2():") {
        return false;
    }
    let Some((target, endpoint)) = body.split_once(" ([") else {
        return false;
    };
    let Some((address, details)) = endpoint.split_once("]:") else {
        return false;
    };
    target.eq_ignore_ascii_case(host)
        && address.parse::<std::net::IpAddr>().is_ok()
        && details == format!("{port}) using \"{method}\".")
}

async fn test_ssh(
    p: &Profile,
    secret: &str,
    approved: Option<&str>,
) -> Result<Option<String>, &'static str> {
    let method = if secret.is_empty() {
        "publickey"
    } else {
        "password"
    };
    let mode = if approved.is_some() {
        Mode::Confirm
    } else {
        Mode::Probe
    };
    let (mut cmd, _lease) = ssh_command(p, secret, mode).await?;
    if let Some(key) = approved {
        crate::askpass::approve_host(&mut cmd, key)?;
    }
    read_probe(p, cmd, method).await
}

// Only recognize OpenSSH's targeted local diagnostics. Never put an arbitrary
// banner, endpoint or stderr line into the trust UI.
fn fingerprint(line: &str) -> Option<&str> {
    let (tag, body) = line.split_once(": Server host key: ")?;
    if !tag.contains(":verify_host_key():") {
        return None;
    }
    let (_, key) = body.split_once(' ')?;
    crate::askpass::valid_fingerprint(key).then_some(key)
}

async fn read_probe(
    p: &Profile,
    mut cmd: Command,
    method: &str,
) -> Result<Option<String>, &'static str> {
    let (rx, stderr) = crate::child_io::reader().await.map_err(|_| SSH_TEST)?;
    cmd.stderr(stderr);
    // -N never requests a remote shell. Whichever branch returns, including
    // outer timeout or task cancellation, owns and terminates the probe.
    let _child = tokio::process::Command::from(cmd)
        .kill_on_drop(true)
        .spawn()
        .map_err(|_| "无法打开系统 OpenSSH，请检查 Windows 可选功能。")?;
    let mut lines = BufReader::new(rx.take(16 * 1024)).lines();
    let mut key = None;
    let mut unknown = false;
    while let Some(line) = lines.next_line().await.map_err(|_| SSH_TEST)? {
        let line = line.trim_end_matches('\r');
        if authenticated(line, &p.host, p.port, method) {
            return Ok(None);
        }
        if let Some(hash) = fingerprint(line) {
            key = Some(hash.to_owned());
        }
        if line.contains(":check_host_key():") {
            if line.contains("REMOTE HOST IDENTIFICATION HAS CHANGED") {
                return Err("SSH 主机指纹已变更，已阻止连接。请联系管理员核实。");
            }
            unknown |= line.contains(": No ")
                && line.contains(" host key is known for ")
                && line.ends_with(" and you have requested strict checking.");
        }
    }
    if unknown && key.is_some() {
        return Ok(key);
    }
    Err(SSH_TEST)
}

#[cfg(test)]
pub(crate) async fn loopback_probe(
    p: &Profile,
    isolate: impl FnOnce(&Command) -> Result<Command, &'static str>,
) -> Result<(), &'static str> {
    let (cmd, _) = ssh_command(p, "", Mode::Probe).await?;
    let exe = std::path::Path::new(cmd.get_program());
    let compatible = timeout(Duration::from_secs(5), compatible_client(exe))
        .await
        .map_err(|_| SSH_TEST)?
        .map_err(|_| SSH_TEST)?;
    assert!(compatible, "loopback requires OpenSSH for Windows 8.4+");
    timeout(
        Duration::from_secs(8),
        read_probe(p, isolate(&cmd)?, "publickey"),
    )
    .await
    .map_err(|_| SSH_TEST)?
    .and_then(|key| if key.is_none() { Ok(()) } else { Err(SSH_TEST) })
}

pub(crate) async fn approved_ssh(
    p: &Profile,
    password: &str,
) -> Result<(Command, Option<crate::askpass::Lease>), &'static str> {
    ssh_command(p, password, Mode::Approved).await
}
pub(crate) async fn server_time(p: &Profile, password: &str) -> Result<String, &'static str> {
    if p.driver == "dm" {
        return crate::catalog::dm::Session::open(p, password)
            .await?
            .rows("SELECT CURRENT_TIMESTAMP FROM DUAL", &[])
            .await?
            .into_iter()
            .next()
            .and_then(|row| row.into_iter().next().flatten())
            .filter(|stamp| !stamp.is_empty())
            .ok_or(AUTH);
    }
    if p.driver == "postgres" {
        sqlx::query_scalar::<_, String>("SELECT CURRENT_TIMESTAMP::text")
            .fetch_one(&mut postgres(p, password).await?)
            .await
    } else if p.driver == "mysql" {
        sqlx::query_scalar::<_, String>("SELECT CAST(CURRENT_TIMESTAMP AS CHAR)")
            .fetch_one(&mut mysql(p, password).await?)
            .await
    } else {
        return Err(AUTH);
    }
    .map_err(|_| AUTH)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn ssh_probe_has_no_remote_session_or_forwarding() -> Result<(), &'static str> {
        let mut p = Profile::new("ssh");
        p.host = "localhost".into();
        p.user = "demo".into();
        p.name = "local".into();
        let (cmd, lease) = ssh_command(&p, "", Mode::Probe).await?;
        assert!(lease.is_none());
        let args: Vec<_> = cmd.get_args().filter_map(|arg| arg.to_str()).collect();
        for flag in [
            "-N",
            "-T",
            "-n",
            "BatchMode=yes",
            "StrictHostKeyChecking=yes",
            "ClearAllForwardings=yes",
            "LogLevel=QUIET",
            "ForwardAgent=no",
            "PermitLocalCommand=no",
        ] {
            assert!(args.contains(&flag));
        }
        assert_eq!(args.last(), Some(&"demo@localhost"));
        Ok(())
    }
    #[test]
    fn host_key_must_be_from_targeted_openssh_diagnostic() {
        let key = format!("SHA256:{}", "x".repeat(43));
        let line = format!(
            "debug1: sshconnect.c:verify_host_key():123 (pid=1): Server host key: ssh-ed25519 {key}"
        );
        assert_eq!(fingerprint(&line), Some(key.as_str()));
        assert_eq!(
            fingerprint(&line.replace("verify_host_key", "untrusted")),
            None
        );
        assert_eq!(fingerprint(&format!("{line} unexpected")), None);
    }
    #[test]
    fn ssh_requires_exact_authenticated_method_and_target() {
        let line = r#"sshconnect2.c:ssh_userauth2():456 (bin=ssh, pid=1234): Authenticated to local ([127.0.0.1]:2222) using "password"."#;
        let valid = |s: &str| authenticated(s, "local", 2222, "password");
        assert!(valid(line));
        assert!(!valid(&line.replace("2222", "22")));
        assert!(!valid(&line.replace("local", "remote")));
        assert!(!valid(&line.replace("password", "none")));
        assert!(!valid(&line.replace("password", "publickey")));
        assert!(!valid(
            &line.replace("ssh_userauth2", "input_userauth_banner")
        ));
        assert!(!valid(
            "Authenticated to local ([127.0.0.1]:2222) using \"password\"."
        ));
        assert!(!valid(
            "Authenticated using \"password\" with partial success."
        ));
    }
    #[test]
    fn reject_unknown_or_old_ssh() {
        assert!(supports_askpass(
            "OpenSSH_for_Windows_9.5p1, LibreSSL 3.8.2"
        ));
        assert!(supports_askpass("OpenSSH_for_Windows_10.0p1"));
        assert!(!supports_askpass("OpenSSH_for_Windows_8.1p1"));
        assert!(!supports_askpass("unknown"));
    }
    #[test]
    fn local_redis_roundtrip() -> Result<(), Box<dyn std::error::Error>> {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        rt.block_on(async {
            let l = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
            let mut p = Profile::new("redis");
            p.name = "test".into();
            p.host = "127.0.0.1".into();
            p.port = l.local_addr()?.port();
            p.tls = false;
            let server = tokio::spawn(async move {
                use tokio::io::{AsyncReadExt, AsyncWriteExt};
                for reply in [b"+PONG\r\n", b"+PONG\r\n", b"+NOPE\r\n"] {
                    let (mut s, _) = l.accept().await?;
                    let mut buf = [0; 14];
                    s.read_exact(&mut buf).await?;
                    assert_eq!(&buf, b"*1\r\n$4\r\nPING\r\n");
                    s.write_all(reply).await?;
                }
                Ok::<(), std::io::Error>(())
            });
            assert!(matches!(
                run(&p, "", false, String::new()).await,
                Ok(Report::Pong(_))
            ));
            assert!(test_connection(&p, "", None).await.is_ok());
            assert!(test_connection(&p, "", None).await.is_err());
            server.await??;
            Ok(())
        })
    }
}
