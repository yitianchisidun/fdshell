//! One short-lived local rendezvous per Docker job. The bridge sees only a
//! pipe ticket. SSH login, pinned keys and cancellation remain in the app.
use crate::{Profile, adapter, child_io::Pipes};
use std::{io, time::Duration};
use tokio::{
    io::AsyncReadExt,
    net::windows::named_pipe::{NamedPipeServer, ServerOptions},
    task::{JoinHandle, JoinSet},
};
use zeroize::Zeroizing;

pub(crate) const FAILED: &str =
    "无法通过 SSH 连接 Docker，请检查主机指纹、登录权限、远端 Docker 命令和套接字权限。";
#[derive(serde::Serialize)]
pub(crate) struct Relay {
    name: String,
    ticket: String,
    pid: u32,
    #[serde(skip)]
    job: JoinHandle<()>,
}

fn nonce() -> Result<String, &'static str> {
    let mut data = [0; 16];
    getrandom::fill(&mut data).map_err(|_| FAILED)?;
    Ok(format!("{:032x}", u128::from_le_bytes(data)))
}

fn listener(name: &str, first: bool) -> io::Result<NamedPipeServer> {
    ServerOptions::new()
        .first_pipe_instance(first)
        .reject_remote_clients(true)
        .max_instances(17)
        .create(format!(r"\\.\pipe\fdshell-engine-{name}"))
}

impl Relay {
    pub(crate) fn start(p: &Profile, secret: &str) -> Result<Option<Self>, &'static str> {
        if !p.docker_ssh() {
            return Ok(None);
        }
        let mut ssh = p.ssh_transport();
        if ssh.name.trim().is_empty() {
            ssh.name.clone_from(&ssh.host);
        }
        if !ssh.valid() || (ssh.ssh_key_only() && !secret.is_empty()) {
            return Err(FAILED);
        }
        Self::start_server(ssh, Zeroizing::new(secret.to_owned())).map(Some)
    }
    fn start_server(ssh: Profile, secret: Zeroizing<String>) -> Result<Self, &'static str> {
        let name = nonce()?;
        let ticket = nonce()?;
        let mut pipe = listener(&name, true).map_err(|_| FAILED)?;
        let path = name.clone();
        let proof = ticket.clone();
        let job = tokio::spawn(async move {
            let mut clients = JoinSet::new();
            loop {
                tokio::select! {
                    _ = clients.join_next(), if !clients.is_empty() => {},
                    connected = pipe.connect(), if clients.len()<16 => {
                        if connected.is_err(){break;}
                        let Ok(next)=listener(&path,false) else {break};
                        let current=std::mem::replace(&mut pipe,next);
                        clients.spawn(serve(current,proof.clone(),ssh.clone(),secret.clone()));
                    }
                }
            }
        });
        Ok(Self {
            name,
            ticket,
            pid: std::process::id(),
            job,
        })
    }
}
impl Drop for Relay {
    fn drop(&mut self) {
        self.job.abort();
    }
}

async fn serve(mut pipe: NamedPipeServer, proof: String, ssh: Profile, secret: Zeroizing<String>) {
    let mut buf = [0; 32];
    if !matches!(
        tokio::time::timeout(Duration::from_secs(3), pipe.read_exact(&mut buf)).await,
        Ok(Ok(_))
    ) || buf != proof.as_bytes()
    {
        return;
    }
    let Ok((cmd, _lease)) = adapter::engine_channel(&ssh, &secret).await else {
        return;
    };
    drop(secret);
    let Ok(mut pipes) = Pipes::spawn(cmd).await else {
        return;
    };
    let (mut rx, mut tx) = tokio::io::split(pipe);
    // The owner cancels all attached sockets on timeout or tab close.
    // Dropping Pipes kills its individual OpenSSH process.
    tokio::select! {
        _ = tokio::io::copy(&mut rx,&mut pipes.tx) => {},
        _ = tokio::io::copy(&mut pipes.rx,&mut tx) => {},
    }
}

#[cfg(test)]
#[test]
#[ignore = "requires scripts/test_ssh_vm.py"]
fn ssh_engine_roundtrip() -> Result<(), Box<dyn std::error::Error>> {
    let port = crate::adapter::ssh_vm::activate()?;
    let mut ssh = Profile::new("ssh");
    ssh.name = "SSH lab".into();
    ssh.user = "fixture".into();
    ssh.host = "127.0.0.1".into();
    ssh.port = port;
    ssh.ssh = Some(Box::new(crate::model::SshSettings {
        auth: crate::model::SshAuth::IdentityFile(crate::adapter::ssh_vm::identity()?),
        keepalive: 30,
        connect_timeout: 12,
    }));
    let mut p = Profile::new("docker");
    p.use_docker_ssh(&ssh)?;
    p.name = "Remote Docker".into();
    let rt = tokio::runtime::Runtime::new()?;
    let rows = rt.block_on(super::run(&p, "", &super::Command::new("containers", "")))?;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].name, "ssh-lab");
    assert_eq!(
        rt.block_on(super::run(&p, "", &super::Command::new("rm", "")))
            .err(),
        Some("只读保护")
    );
    Ok(())
}
