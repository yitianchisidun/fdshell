//! Private, cancellable OpenSSH subsystem streams on Windows.
use std::{fs::OpenOptions, io, os::windows::fs::OpenOptionsExt, process::Command};
use tokio::{
    net::windows::named_pipe::{NamedPipeServer, ServerOptions},
    process::Child,
};

pub(crate) type Stream = NamedPipeServer;

pub(crate) struct Pipes {
    pub child: Child,
    pub rx: Stream,
    pub tx: Stream,
}

impl Pipes {
    // Don't let Tokio wrap a Windows overlapped ChildStdout in a blocking
    // std::fs::File. A still-pending synchronous read aborts the entire process.
    // Only the Tokio end uses overlapped I/O. The client handle is passed to
    // OpenSSH via stdio, never via command line, environment or a rendezvous.
    pub(crate) async fn spawn(mut command: Command) -> io::Result<Self> {
        let (rx, stdout) = reader().await?;
        let (tx, stdin) = pipe(false).await?;
        command.stdin(stdin).stdout(stdout);
        // Drop the builder's copies of both client handles immediately for EOF.
        let child = tokio::process::Command::from(command)
            .kill_on_drop(true)
            .spawn()?;
        Ok(Self { child, rx, tx })
    }
}

pub(crate) async fn reader() -> io::Result<(Stream, std::fs::File)> {
    pipe(true).await
}

async fn pipe(inbound: bool) -> io::Result<(Stream, std::fs::File)> {
    let mut bytes = [0; 16];
    getrandom::fill(&mut bytes).map_err(|_| io::Error::other("pipe entropy"))?;
    let nonce = u128::from_le_bytes(bytes);
    let name = format!(r"\\.\pipe\fdshell-io-{nonce:032x}");
    let server = ServerOptions::new()
        .first_pipe_instance(true)
        .max_instances(1)
        .reject_remote_clients(true)
        .access_inbound(inbound)
        .access_outbound(!inbound)
        .create(&name)?;
    // Open the only local client before spawning. Any collision fails closed.
    let client = OpenOptions::new()
        .security_qos_flags(0)
        .read(!inbound)
        .write(inbound)
        .open(&name)?;
    server.connect().await?;
    Ok((server, client))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{os::windows::process::CommandExt, path::PathBuf, time::Duration};
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        time::timeout,
    };

    fn fixture(script: &'static str) -> io::Result<Command> {
        let root = std::env::var_os("SystemRoot").ok_or(io::ErrorKind::NotFound)?;
        let mut command = Command::new(PathBuf::from(root).join(r"System32\cmd.exe"));
        command
            .creation_flags(0x0800_0000)
            .args(["/d", "/q", "/c", script]);
        Ok(command)
    }

    #[tokio::test]
    async fn early_exit_closes_stdout_without_a_hung_reader() -> io::Result<()> {
        let mut session = Pipes::spawn(fixture("exit /b 23")?).await?;
        assert!(session.child.stdout.is_none() && session.child.stdin.is_none());
        let mut byte = [0; 1];
        assert_eq!(
            timeout(Duration::from_secs(5), session.rx.read(&mut byte)).await??,
            0
        );
        assert_eq!(session.child.wait().await?.code(), Some(23));
        Ok(())
    }

    #[tokio::test]
    async fn cancelled_reads_do_not_cross_sessions() -> io::Result<()> {
        timeout(Duration::from_secs(15), async {
            for i in 0..24 {
                let mut session = Pipes::spawn(fixture("set /p value= && echo reply")?).await?;
                let mut byte=[0;1];
                tokio::select! {
                    biased;
                    _ = session.rx.read(&mut byte) => return Err(io::Error::other("unexpected data")),
                    _ = std::future::ready(()) => {}
                }
                if i % 2 == 0 {
                    // Close a connection while its child is still waiting for input.
                    continue;
                }
                session.tx.write_all(b"request\r\n").await?;
                let mut reply = Vec::new();
                session.rx.take(32).read_to_end(&mut reply).await?;
                assert_eq!(reply,b"reply\r\n");
                assert!(session.child.wait().await?.success());
            }
            Ok(())
        }).await?
    }
}
