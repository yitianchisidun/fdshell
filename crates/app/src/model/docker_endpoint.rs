//! Docker owns its login and permissions. The source SSH profile is read only
//! when explicitly selected. No saved ID can silently redirect the engine.
use super::Profile;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum DockerTransport {
    Pipe,
    Mtls,
    Ssh,
}

impl Profile {
    pub fn docker_ssh(&self) -> bool {
        self.driver == "docker" && self.docker_ssh
    }

    pub fn docker_pipe(&self) -> bool {
        self.driver == "docker"
            && !self.tls
            && !self.docker_ssh
            && self.host == "localhost"
            && self.port == 2376
            && self.user.is_empty()
    }

    pub fn docker_endpoint(&self) -> String {
        if self.docker_ssh() {
            format!("ssh://{}@{}", self.user, self.target())
        } else if self.docker_pipe() {
            r"\\.\pipe\docker_engine".into()
        } else {
            self.target()
        }
    }

    /// Only OpenSSH transport settings. The caller opens the Docker credential
    /// separately and passes it directly to the existing SSH login path.
    pub fn ssh_transport(&self) -> Self {
        let mut ssh = self.clone();
        ssh.driver = "ssh".into();
        ssh.tls = true;
        ssh.docker_ssh = false;
        ssh.saved_password = None;
        ssh.mcp_access = false;
        ssh.mcp_read_only = false;
        ssh.protect = true;
        ssh
    }

    /// A mode change starts with no reusable login or agent grant.
    pub fn reset_docker_transport(&mut self, mode: DockerTransport) {
        self.docker_ssh = mode == DockerTransport::Ssh;
        self.tls = mode == DockerTransport::Mtls;
        self.user.clear();
        self.host = if mode == DockerTransport::Pipe {
            "localhost".into()
        } else {
            String::new()
        };
        self.port = super::port(if self.docker_ssh { "ssh" } else { "docker" });
        self.ssh_pin = None;
        self.ssh = None;
        self.saved_password = None;
        self.mcp_access = false;
        self.mcp_read_only = false;
        self.protect = true;
    }

    pub fn use_docker_ssh(&mut self, source: &Self) -> Result<(), &'static str> {
        if self.driver != "docker" || source.driver != "ssh" || !source.valid() {
            return Err("请选择已保存的 SSH 连接。");
        }
        let password = source.password()?;
        if !password.is_empty() && !crate::askpass::valid_password(password.as_bytes()) {
            return Err("SSH 密码不能包含换行或空字符，最多 1022 字节。");
        }
        let mut next = self.clone();
        next.reset_docker_transport(DockerTransport::Ssh);
        next.host.clone_from(&source.host);
        next.port = source.port;
        next.user.clone_from(&source.user);
        next.ssh_pin.clone_from(&source.ssh_pin);
        next.ssh.clone_from(&source.ssh);
        next.set_password(&password)?;
        *self = next;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Book, SshAuth, SshSettings};

    fn source() -> Profile {
        let mut ssh = Profile::new("ssh");
        ssh.id = 91;
        ssh.name = "lab".into();
        ssh.host = "::1".into();
        ssh.user = "operator".into();
        ssh.port = 2022;
        ssh.protect = false;
        ssh.mcp_access = true;
        ssh
    }

    #[test]
    fn docker_ssh_reseals_for_each_profile_and_never_reuses_mtls()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut ssh = source();
        ssh.ssh_pin = Some(serde_json::from_value(serde_json::json!({
            "host":ssh.host,"port":ssh.port,"user":ssh.user,
            "public":"ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA"
        }))?);
        ssh.set_password("fixture-password")?;
        let mut p = Profile::new("docker");
        p.name = "lab engine".into();
        p.host = "example.org".into();
        p.set_password("old-pem")?;
        p.use_docker_ssh(&ssh)?;
        assert!(p.valid() && p.protect && !p.mcp_access && !p.docker_pipe());
        assert_eq!(p.docker_endpoint(), "ssh://operator@[::1]:2022");
        let transport = p.ssh_transport();
        assert!(transport.valid() && !transport.has_password() && !transport.mcp_access);
        assert!(transport.ssh_pin == ssh.ssh_pin);
        assert_eq!(p.password()?.as_str(), "fixture-password");
        assert!(p.saved_password != ssh.saved_password);
        ssh.set_password("changed")?;
        let mut book = Book::default();
        let id = book.put(p).ok_or("put")?;
        book.duplicate(id, " copy").ok_or("duplicate")?;
        assert!(book.valid());
        assert!(!serde_json::to_string(&book)?.contains("fixture-password"));
        for saved in &book.profiles {
            assert_eq!(saved.password()?.as_str(), "fixture-password");
            for i in 0..7 {
                let mut changed = saved.clone();
                match i {
                    0 => changed.user.push('x'),
                    1 => changed.port += 1,
                    2 => changed.host = "other.lab".into(),
                    3 => changed.id += 1,
                    4 => changed.tls = true,
                    5 => changed.ssh_pin = None,
                    _ => changed.driver = "ssh".into(),
                }
                assert!(!changed.has_password() && changed.password().is_err());
                assert!(!changed.valid());
            }
        }
        let mut edited = book.profiles[0].clone();
        edited.reset_docker_transport(DockerTransport::Pipe);
        assert!(edited.docker_pipe() && edited.valid() && !edited.has_password());
        assert!(edited.ssh_pin.is_none() && !edited.docker_ssh());
        let raw = serde_json::to_string(&edited)?;
        assert!(!raw.contains("docker_ssh"));
        assert!(serde_json::from_str::<Profile>(&raw)?.docker_pipe());
        Ok(())
    }

    #[test]
    fn docker_ssh_preserves_key_only_settings_and_rejects_mixed_modes()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut source = source();
        for auth in [SshAuth::Agent, SshAuth::IdentityFile(r"C:\keys\lab".into())] {
            source.ssh = Some(Box::new(SshSettings {
                auth,
                ..SshSettings::DEFAULT
            }));
            let mut p = Profile::new("docker");
            p.use_docker_ssh(&source)?;
            p.name = "engine".into();
            assert!(p.valid() && p.ssh_transport().ssh == source.ssh);
            assert!(p.set_password("must-not-save").is_err());
            p.mcp_access = true;
            assert!(p.mcp_endpoint() && !p.mcp_unencrypted());
            p.tls = true;
            assert!(!p.valid() && !p.mcp_endpoint());
            p.tls = false;
            p.user.clear();
            assert!(!p.valid() && !p.mcp_endpoint());
        }
        Ok(())
    }
}
