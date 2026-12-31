//! Exercise the same command builder used by every SSH operation, without
//! opening a socket, loading an actual key, or contacting the user's agent.
use super::*;
use crate::model::{SSH_KEY_PATH, SshAuth, SshSettings};

fn profile() -> Profile {
    let mut p = Profile::new("ssh");
    p.name = "local".into();
    p.host = "localhost".into();
    p.user = "demo".into();
    p
}

#[test]
fn legacy_profiles_keep_defaults_and_key_only_modes_reject_passwords()
-> Result<(), Box<dyn std::error::Error>> {
    let mut p = profile();
    p.set_password("synthetic-password")?;
    let old = serde_json::to_value(&p)?;
    assert!(old.get("ssh").is_none());
    let mut p: Profile = serde_json::from_value(old)?;
    assert!(p.has_password() && p.ssh_settings() == &SshSettings::DEFAULT);
    p.ssh = Some(Box::new(SshSettings {
        connect_timeout: 15,
        keepalive: 0,
        ..SshSettings::DEFAULT
    }));
    assert!(p.has_password() && p.valid());
    p.ssh.as_mut().ok_or("settings")?.auth = SshAuth::Agent;
    assert!(!p.has_password() && p.password().is_err());
    assert!(p.set_password("synthetic-password").is_err());
    p.set_password("")?;
    let copy: Profile = serde_json::from_slice(&serde_json::to_vec(&p)?)?;
    assert!(copy == p && copy.password()?.is_empty());
    p.driver = "mysql".into();
    assert!(!p.valid());
    Ok(())
}

#[test]
fn ssh_files_and_times_are_validated_before_any_io() {
    let mut p = profile();
    for path in [
        "",
        r"\\host\share\key",
        r"C:relative",
        r"C:\private\..\key",
        r"C:\NUL.key",
        r"C:\key:stream",
        r"C:\key.PUB",
        r"C:\%h\key",
        r"C:\${USER}\key",
        "C:\\key\nIdentityAgent=none",
        "C:\\key\" #",
    ] {
        p.ssh = Some(Box::new(SshSettings {
            auth: SshAuth::IdentityFile(path.into()),
            ..SshSettings::DEFAULT
        }));
        assert_eq!(p.validation_error(), Some(SSH_KEY_PATH));
    }
    for (connect_timeout, keepalive, valid) in [
        (1, 0, true),
        (15, 3600, true),
        (0, 30, false),
        (16, 30, false),
        (10, 3601, false),
    ] {
        p.ssh = Some(Box::new(SshSettings {
            auth: SshAuth::IdentityFile(r"C:\密钥 目录\id_ed25519".into()),
            connect_timeout,
            keepalive,
        }));
        assert_eq!(p.valid(), valid);
    }
}

#[tokio::test]
async fn key_modes_are_exclusive_across_ssh_channels() -> Result<(), Box<dyn std::error::Error>> {
    let mut p = profile();
    // Only metadata is inspected. The empty test fixture is never opened by SSH.
    let file = std::env::temp_dir().join(format!("fdshell 密钥-{:016x}", getrandom::u64()?));
    std::fs::File::create_new(&file)?;
    let path = file.to_str().ok_or("fixture path")?.to_owned();
    let identity = format!(r#"IdentityFile="{}""#, path.replace('\\', "/"));
    for auth in [SshAuth::Agent, SshAuth::IdentityFile(path.clone())] {
        let agent = auth == SshAuth::Agent;
        p.ssh = Some(Box::new(SshSettings {
            auth,
            connect_timeout: 14,
            keepalive: 0,
        }));
        assert!(connection_budget(&p) > Duration::from_secs(14));
        for mode in [
            Mode::Probe,
            Mode::Terminal,
            Mode::Files,
            Mode::Processes,
            Mode::Approved,
            Mode::Docker,
            Mode::Console,
            Mode::Sftp,
        ] {
            assert!(ssh_command(&p, "forbidden", mode).await.is_err());
            let (cmd, lease) = ssh_command(&p, "", mode).await?;
            assert!(lease.is_none());
            let args: Vec<_> = cmd.get_args().filter_map(|arg| arg.to_str()).collect();
            for flag in [
                "ConnectTimeout=14",
                "ServerAliveInterval=0",
                "ServerAliveCountMax=6",
                "ForwardAgent=no",
                "PreferredAuthentications=publickey",
                "PasswordAuthentication=no",
                "KbdInteractiveAuthentication=no",
                if agent {
                    "IdentityFile=none"
                } else {
                    &identity
                },
                if agent {
                    "IdentitiesOnly=no"
                } else {
                    "IdentitiesOnly=yes"
                },
            ] {
                assert!(args.contains(&flag), "{flag}");
            }
            assert_eq!(args.contains(&"IdentityAgent=none"), !agent);
            assert_eq!(
                cmd.get_envs()
                    .any(|(k, v)| k == "SSH_AUTH_SOCK" && v.is_none()),
                agent
            );
            if !matches!(mode, Mode::Console | Mode::Sftp) {
                assert!(args.contains(&"StrictHostKeyChecking=yes"));
                assert!(args.contains(&"BatchMode=yes"));
            }
        }
    }
    std::fs::remove_file(file)?;
    assert!(ssh_command(&p, "", Mode::Terminal).await.is_err());
    for mode in [Mode::InspectHost, Mode::Enroll("ssh-ed25519")] {
        let (cmd, lease) = ssh_command(&p, "", mode).await?;
        assert!(lease.is_none());
        assert!(cmd.get_args().any(|arg| arg == "IdentityFile=none"));
        assert!(cmd.get_args().any(|arg| arg == "IdentityAgent=none"));
        assert!(!cmd.get_args().any(|arg| arg == identity.as_str()));
    }
    Ok(())
}
