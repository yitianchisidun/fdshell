//! DM connections use the bundled image, verified before each launch.
use super::{DRIVER, JVM, Result};
use std::{
    env,
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tokio::process::Command;

pub(super) const DIGEST: &str = "达梦组件缺失或损坏，请修复安装。";
pub(super) const LOCAL: &str = "无法准备达梦运行时，请检查本机目录权限和磁盘空间。";

pub(super) fn command(java: &Path) -> Command {
    let mut cmd = Command::new(java);
    #[cfg(windows)]
    cmd.creation_flags(0x08000000);
    cmd.env_clear();
    for key in ["SYSTEMROOT", "TEMP", "TMP", "USERPROFILE", "LOCALAPPDATA"] {
        if let Some(v) = env::var_os(key) {
            cmd.env(key, v);
        }
    }
    cmd.kill_on_drop(true);
    cmd
}

fn compatible(output: &[u8]) -> bool {
    let Some(text) = std::str::from_utf8(output).ok() else {
        return false;
    };
    let modules = text.lines().filter_map(|line| line.split_once('@'));
    let Some((_, version)) = modules.clone().find(|(name, _)| *name == "java.base") else {
        return false;
    };
    version
        .split(['.', '-', '+'])
        .next()
        .and_then(|v| v.parse::<u16>().ok())
        .is_some_and(|v| v >= 17)
        && [
            "java.sql.rowset",
            "java.desktop",
            "java.management",
            "jdk.crypto.ec",
            "jdk.charsets",
        ]
        .iter()
        .all(|wanted| modules.clone().any(|(name, _)| name == *wanted))
}

async fn probe(java: &Path) -> bool {
    let mut cmd = command(java);
    cmd.arg("--list-modules")
        .stdin(Stdio::null())
        .stderr(Stdio::null());
    let output = tokio::time::timeout(Duration::from_secs(3), cmd.output()).await;
    matches!(output, Ok(Ok(out)) if out.status.success() && compatible(&out.stdout))
}

async fn system() -> Option<PathBuf> {
    static FOUND: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    if let Some(path) = FOUND.get()
        && path.is_file()
    {
        return Some(path.clone());
    }
    let dirs = env::split_paths(&env::var_os("PATH").unwrap_or_default())
        .filter(|p| p.is_absolute())
        .collect::<Vec<_>>();
    let mut seen = std::collections::HashSet::new();
    for dir in env::var_os("JAVA_HOME")
        .map(|p| PathBuf::from(p).join("bin"))
        .into_iter()
        .chain(
            dirs.iter()
                .filter(|d| d.join("javac.exe").is_file())
                .cloned(),
        )
        .chain(dirs.iter().cloned())
    {
        let java = dir.join("java.exe");
        if java.is_absolute() && java.is_file() && seen.insert(java.clone()) && probe(&java).await {
            let _ = FOUND.set(java.clone());
            return Some(java);
        }
    }
    None
}

async fn private() -> Result<PathBuf> {
    // Serialize cold starts so parallel catalog requests share the installed image.
    static INSTALL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _guard = INSTALL.lock().await;
    let exe = env::current_exe().map_err(|_| LOCAL)?;
    let data = serde_json::json!({"Driver":"dm-runtime","Op":"prepare","Local":exe.parent().ok_or(LOCAL)?});
    let reply = crate::queue::exchange(zeroize::Zeroizing::new(data.to_string().into_bytes()))
        .await
        .map_err(|_| LOCAL)?;
    match reply.error.as_str() {
        "" => reply
            .items
            .and_then(|items| items.into_iter().next())
            .map(|item| PathBuf::from(item.name))
            .filter(|p| p.is_absolute() && p.is_file())
            .ok_or(LOCAL),
        // Unpackaged development builds can still use a compatible local JDK.
        "missing" if cfg!(debug_assertions) => {
            tokio::time::timeout(Duration::from_secs(7), system())
                .await
                .ok()
                .flatten()
                .ok_or(DIGEST)
        }
        "missing" | "digest" => Err(DIGEST),
        _ => Err(LOCAL),
    }
}

pub(super) async fn java() -> Result<PathBuf> {
    tokio::time::timeout(Duration::from_secs(60), private())
        .await
        .map_err(|_| LOCAL)?
}

// Never trust a preexisting jar or class. Publish a complete, verified file
// atomically and recheck the winner if another process installed it first.
pub(super) fn install(path: &Path, data: &[u8]) -> Result<()> {
    use std::io::{Read, Write};
    let matches = || {
        std::fs::File::open(path).is_ok_and(|f| {
            if !f
                .metadata()
                .is_ok_and(|meta| meta.len() == data.len() as u64)
            {
                return false;
            }
            let mut f = f;
            let mut buf = [0; 16 * 1024];
            data.chunks(buf.len()).all(|chunk| {
                let part = &mut buf[..chunk.len()];
                f.read_exact(part).is_ok() && part == chunk
            })
        })
    };
    if matches() {
        return Ok(());
    }
    static FIRST: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _first = FIRST.lock().unwrap_or_else(|e| e.into_inner());
    if matches() {
        return Ok(());
    }
    let tmp = path.with_extension(format!("{}.tmp", getrandom::u64().map_err(|_| JVM)?));
    let mut file = std::fs::File::create_new(&tmp).map_err(|_| DRIVER)?;
    let written = file.write_all(data);
    drop(file);
    if written.is_err() || std::fs::rename(&tmp, path).is_err() {
        let _ = std::fs::remove_file(tmp);
    }
    matches().then_some(()).ok_or(DRIVER)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    #[ignore = "two isolated loopback DM8 instances, one plaintext and one mutual TLS"]
    async fn dm_runtime_handshake_boundaries() -> std::result::Result<(), Box<dyn std::error::Error>>
    {
        use super::super::{Session, TLS_ERROR};
        use zeroize::Zeroizing;
        let mut p = crate::catalog::loopback_profile("dm")?;
        let secret = p.password()?;
        p.tls = true;
        p.dm_keystore = env::var("FDSHELL_DM_KEYSTORE")?;
        let pass = Zeroizing::new(std::fs::read_to_string(env::var(
            "FDSHELL_DM_KEYSTORE_PASSWORD_FILE",
        )?)?);
        p.set_dm_store_pass(&pass)?;
        p.set_password(&secret)?;
        assert!(matches!(Session::open(&p, &secret).await, Err(TLS_ERROR)));
        p.port = env::var("FDSHELL_MCP_DM_TLS_PORT")?.parse()?;
        p.set_dm_store_pass("untrusted-test-password")?;
        p.set_password(&secret)?;
        assert!(Session::open(&p, &secret).await.is_err());
        p.set_dm_store_pass(&pass)?;
        p.set_password(&secret)?;
        let start = std::time::Instant::now();
        let mut link = Session::open(&p, &secret).await?;
        let opened = start.elapsed();
        let start = std::time::Instant::now();
        for _ in 0..20 {
            link.ping().await?;
        }
        eprintln!("DM TLS open {opened:?}, 20 pings {:?}", start.elapsed());
        Ok(())
    }
    #[tokio::test]
    #[ignore = "requires a disposable loopback DM8 administrator fixture"]
    async fn dm_loopback_session_only() -> std::result::Result<(), Box<dyn std::error::Error>> {
        use super::super::{Session, Table, at, columns};
        let mut p = crate::catalog::loopback_profile("dm")?;
        let mut owner = Session::open(&p, &p.password()?).await?;
        let user = format!("QA_{:016X}", getrandom::u64()?);
        let pass = format!("Qa_{:016X}", getrandom::u64()?);
        let empty = format!("EMPTY_{user}");
        owner
            .exec(
                &format!(r#"CREATE USER {user} IDENTIFIED BY "{pass}""#),
                &[],
            )
            .await?;
        let result: Result<()> = async {
            owner.exec(&format!("GRANT CREATE SESSION TO {user}"), &[]).await?;
            owner.exec(&format!("CREATE SCHEMA {empty} AUTHORIZATION {user}"), &[]).await?;
            owner.exec(&format!(r#"CREATE TABLE {user}.PROBE (ID INT IDENTITY(1,1) PRIMARY KEY, "Name" VARCHAR(40))"#), &[]).await?;
            p.user.clone_from(&user);
            p.database.clone_from(&user);
            let mut c = Session::open(&p, &pass).await?;
            let schemas = c.schemas(None, false, &user).await?;
            let tables = c.tables(String::new(), "", false, 0).await?;
            let t = Table { schema: user.clone(), name: "PROBE".into(), base: true, comment: String::new() };
            let rows = columns(&mut c, &t).await?;
            if !schemas.contains(&user) || !schemas.contains(&empty)
                || !tables.iter().any(|t| t.1 == "PROBE") || rows.len() != 2
                || at(&rows[0], 8) != "1" || at(&rows[1], 8) != "0" || at(&rows[1], 0) != "Name" {
                return Err("limited catalog metadata mismatch");
            }
            Ok(())
        }.await;
        owner
            .exec(&format!("DROP USER {user} CASCADE"), &[])
            .await?;
        result?;
        Ok(())
    }
    #[test]
    fn reject_old_and_incomplete_java() {
        let good = "java.base@17.0.17\r\njava.sql.rowset@17\njava.desktop@17\njava.management@17\njdk.crypto.ec@17\njdk.charsets@17\n";
        assert!(compatible(good.as_bytes()));
        assert!(compatible(good.replace("17.0.17", "21-ea").as_bytes()));
        assert!(!compatible(good.replace("17.0.17", "11").as_bytes()));
        assert!(!compatible(
            good.replace("jdk.crypto.ec", "jdk.crypto.ecx").as_bytes()
        ));
        assert!(!compatible(b""));
    }

    #[test]
    fn replaces_corrupt_driver_without_touching_other_files()
    -> std::result::Result<(), Box<dyn std::error::Error>> {
        let root = env::temp_dir().join(format!("dm-{}", getrandom::u64()?));
        std::fs::create_dir(&root)?;
        let file = root.join("driver.jar");
        std::fs::write(&file, b"corrupt")?;
        install(&file, b"expected")?;
        install(&file, b"expected")?;
        assert_eq!(std::fs::read(&file)?, b"expected");
        assert_eq!(std::fs::read_dir(&root)?.count(), 1);
        std::fs::remove_file(file)?;
        std::fs::remove_dir(root)?;
        Ok(())
    }
}
