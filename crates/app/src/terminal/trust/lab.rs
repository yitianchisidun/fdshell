//! Opt-in only. The synthetic server and all its known-host files are disposable.
use super::*;
use std::path::PathBuf;
use std::sync::OnceLock;

struct Fixture {
    port: u16,
    dir: PathBuf,
    app: PathBuf,
}

static LAB: OnceLock<Fixture> = OnceLock::new();

pub(crate) fn isolate(cmd: &mut Command, p: &Profile) -> Result<(), &'static str> {
    let Some(lab) = LAB.get() else { return Ok(()) };
    if p.host != "127.0.0.1" || p.port != lab.port || p.user != "fixture" || p.has_password() {
        return Err("invalid trust fixture");
    }
    cmd.current_dir(&lab.dir).args([
        "-o",
        "IdentitiesOnly=yes",
        "-o",
        "IdentityAgent=none",
        "-o",
        "GlobalKnownHostsFile=NUL",
        "-i",
        "identity",
        "-o",
        "UserKnownHostsFile=review_hosts",
    ]);
    Ok(())
}

pub(crate) fn askpass(cmd: &mut Command) {
    if let Some(lab) = LAB.get() {
        // libtest owns the test binary's entrypoint. Only the regular desktop
        // executable implements the askpass entrypoint for this round trip.
        cmd.env("SSH_ASKPASS", &lab.app);
    }
}

#[test]
#[ignore = "requires disposable SSH host key lab, isolated test process only"]
fn host_review_loopback() -> Result<(), Box<dyn std::error::Error>> {
    let port = std::env::var("FDSHELL_LOOP_PORT")?.parse::<u16>()?;
    let dir = PathBuf::from(std::env::var("FDSHELL_LOOP_DIR")?);
    let app = PathBuf::from(std::env::var("FDSHELL_TRUST_APP")?);
    let key = std::env::var("FDSHELL_TRUST_KEY")?;
    assert!(
        port >= 1024
            && dir.is_absolute()
            && dir
                .file_name()
                .is_some_and(|n| n.to_string_lossy().starts_with("fdshell-review-"))
    );
    assert!(app.is_absolute() && app.ends_with("fdshell-app.exe") && app.is_file());
    assert!(dir.join("identity").is_file() && !dir.join("review_hosts").exists());
    assert!(crate::askpass::valid_fingerprint(&key));
    assert!(
        LAB.set(Fixture {
            port,
            dir: dir.clone(),
            app
        })
        .is_ok()
    );
    let rt = tokio::runtime::Runtime::new()?;
    let ctx = egui::Context::default();
    let p = crate::Desktop::ssh_loopback_profile(port)?;
    let connect = || Terminal::connect(&rt, ctx.clone(), p.clone(), Zeroizing::default());
    let wait = |t: &Terminal| {
        let start = std::time::Instant::now();
        while t.status() == Status::Connecting && start.elapsed() < Duration::from_secs(18) {
            std::thread::sleep(Duration::from_millis(15));
        }
        if let Status::Failed(reason) = t.status() {
            eprintln!("trust stage {reason}");
        }
        t.status()
    };
    // The fixture swaps the host between review and confirmation. Nothing
    // must be trusted or authenticated even though the UI decision was valid.
    let mut swapped = connect();
    assert!(wait(&swapped) == Status::Failed(UNTRUSTED));
    assert_eq!(swapped.fingerprint(&p), Some(key.as_str()));
    swapped.trust_and_connect(&rt, &ctx, &p, &key);
    assert!(wait(&swapped) == Status::Failed(adapter::HOST_CHANGED));
    assert!(swapped.fingerprint(&p).is_none() && !dir.join("review_hosts").exists());
    drop(swapped);
    let mut first = connect();
    assert!(wait(&first) == Status::Failed(UNTRUSTED));
    assert_eq!(first.fingerprint(&p), Some(key.as_str()));
    assert!(!dir.join("review_hosts").exists());
    let mut other = p.clone();
    other.port = port.saturating_sub(1);
    assert!(first.fingerprint(&other).is_none());
    first.trust_and_connect(&rt, &ctx, &p, "SHA256:unapproved");
    assert_eq!(first.fingerprint(&p), Some(key.as_str()));
    first.trust_and_connect(&rt, &ctx, &p, &key);
    assert!(wait(&first) == Status::Interactive);
    assert!(first.fingerprint(&p).is_none());
    drop(first);
    let saved = std::fs::read(dir.join("review_hosts"))?;
    assert!(!saved.is_empty());
    let pinned = connect();
    assert!(wait(&pinned) == Status::Interactive);
    drop(pinned);
    let mut changed = connect();
    assert!(wait(&changed) == Status::Failed(adapter::HOST_CHANGED));
    assert!(changed.fingerprint(&p).is_none());
    assert_eq!(std::fs::read(dir.join("review_hosts"))?, saved);
    Ok(())
}
