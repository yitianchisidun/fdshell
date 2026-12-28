//! A dedicated RESP2 connection per request, retained only during a bounded key session.
//! Bound lengths before redis-rs allocates its decoded values.
use crate::Profile;
use redis::{RedisConnectionInfo, aio::MultiplexedConnection};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::{
    io,
    pin::Pin,
    task::{Context, Poll},
};
use tokio::{
    io::{AsyncRead, AsyncWrite, ReadBuf},
    net::TcpStream,
    task::JoinHandle,
};

const CAP: usize = 512 * 1024;
#[cfg(test)]
tokio::task_local! {
    pub(crate) static LOOPBACK_CA: (u16, tokio_native_tls::native_tls::Certificate);
}
const AUTH: &str = "登录失败。请检查账号、权限、证书和加密设置，不会自动降级。";
pub(crate) struct Link {
    pub inner: MultiplexedConnection,
    driver: JoinHandle<()>,
    next: Arc<AtomicBool>,
}
impl Link {
    pub(crate) fn closed(&self) -> bool {
        self.driver.is_finished()
    }
    // Called only after a completed batch, while the sole connection is owned by its next reader.
    pub(crate) fn begin_batch(&self) {
        self.next.store(true, Ordering::Release);
    }
}
impl Drop for Link {
    fn drop(&mut self) {
        self.driver.abort();
    }
}
pub(crate) async fn connect(p: &Profile, secret: &str) -> Result<Link, &'static str> {
    let mut opts = RedisConnectionInfo::default()
        .set_skip_set_lib_name()
        .set_db(if p.database.is_empty() {
            0
        } else {
            p.database.parse().map_err(|_| AUTH)?
        });
    if !p.user.is_empty() {
        opts = opts.set_username(&p.user);
    }
    if !secret.is_empty() {
        opts = opts.set_password(secret);
    }
    let socket = TcpStream::connect((p.host.as_str(), p.port))
        .await
        .map_err(|_| crate::adapter::UNREACHABLE)?;
    if p.tls {
        let tls = tokio_native_tls::native_tls::TlsConnector::new().map_err(|_| AUTH)?;
        #[cfg(test)]
        let tls = match LOOPBACK_CA.try_with(Clone::clone) {
            Ok((port, ca)) if p.host == "127.0.0.1" && p.port == port => {
                tokio_native_tls::native_tls::TlsConnector::builder()
                    .add_root_certificate(ca)
                    .build()
                    .map_err(|_| AUTH)?
            }
            _ => tls,
        };
        let stream = tokio_native_tls::TlsConnector::from(tls)
            .connect(&p.host, socket)
            .await
            .map_err(|_| crate::adapter::TLS_FAILED)?;
        start(stream, &opts).await
    } else {
        start(socket, &opts).await
    }
}
async fn start<S: AsyncRead + AsyncWrite + Unpin + Send + 'static>(
    socket: S,
    opts: &RedisConnectionInfo,
) -> Result<Link, &'static str> {
    let next = Arc::new(AtomicBool::new(false));
    let guarded = Limited {
        next: next.clone(),
        socket,
        budget: Budget::default(),
    };
    let (inner, driver) = MultiplexedConnection::new_with_config(
        opts,
        guarded,
        redis::AsyncConnectionConfig::default(),
    )
    .await
    .map_err(|_| AUTH)?;
    Ok(Link {
        inner,
        driver: tokio::spawn(driver),
        next,
    })
}

// Only track framing and quotas. Authentication, decoding and transactions use redis-rs.
#[derive(Default)]
struct Budget {
    received: usize,
    body: usize,
    prefix: u8,
    header: usize,
    number: usize,
    negative: bool,
    cr: bool,
    items: usize,
    outstanding: usize,
}
impl Budget {
    fn accept(&mut self, mut buf: &[u8]) -> bool {
        if buf.len() > CAP - self.received {
            return false;
        }
        self.received += buf.len();
        while !buf.is_empty() {
            if self.body != 0 {
                let n = buf.len().min(self.body);
                buf = &buf[n..];
                self.body -= n;
                continue;
            }
            let b = buf[0];
            buf = &buf[1..];
            if self.prefix == 0 {
                if !matches!(b, b'+' | b'-' | b':' | b'$' | b'*') {
                    return false;
                }
                self.outstanding = self.outstanding.saturating_sub(1);
                self.prefix = b;
                self.header = 0;
                self.number = 0;
                self.negative = false;
                continue;
            }
            let sized = matches!(self.prefix, b'$' | b'*');
            if self.cr {
                if b != b'\n'
                    || sized
                        && (self.header == 0
                            || self.negative && (self.header != 2 || self.number != 1))
                {
                    return false;
                }
                if !self.negative {
                    if self.prefix == b'$' {
                        self.body = self.number + 2;
                    }
                    if self.prefix == b'*' {
                        self.items += self.number;
                        self.outstanding += self.number;
                        if self.items > 4096 {
                            return false;
                        }
                    }
                }
                self.cr = false;
                self.prefix = 0;
                continue;
            }
            if b == b'\r' {
                self.cr = true;
                continue;
            }
            self.header += 1;
            if b == b'\n' || self.header > 4096 {
                return false;
            }
            if sized {
                if b == b'-' && self.header == 1 {
                    self.negative = true;
                    continue;
                }
                if !b.is_ascii_digit() || self.header > 10 {
                    return false;
                }
                self.number = self.number * 10 + usize::from(b - b'0');
                if self.number > 65537 || self.prefix == b'*' && self.number > 2048 {
                    return false;
                }
            }
        }
        true
    }
}
struct Limited<S> {
    socket: S,
    budget: Budget,
    next: Arc<AtomicBool>,
}
impl<S: AsyncRead + Unpin> AsyncRead for Limited<S> {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        let before = buf.filled().len();
        std::task::ready!(Pin::new(&mut this.socket).poll_read(cx, buf))?;
        if this.next.swap(false, Ordering::AcqRel) {
            if this.budget.prefix != 0 || this.budget.body != 0 || this.budget.outstanding != 0 {
                buf.set_filled(before);
                return Poll::Ready(Err(io::ErrorKind::InvalidData.into()));
            }
            this.budget = Budget::default();
        }
        if !this.budget.accept(&buf.filled()[before..]) {
            buf.set_filled(before);
            return Poll::Ready(Err(io::ErrorKind::InvalidData.into()));
        }
        Poll::Ready(Ok(()))
    }
}
impl<S: AsyncWrite + Unpin> AsyncWrite for Limited<S> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.socket).poll_write(cx, buf)
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.socket).poll_flush(cx)
    }
    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.socket).poll_shutdown(cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn renew_budget_at_completed_reply_only() -> io::Result<()> {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        for (initial, ok) in [
            ("+OK\r\n", true),
            ("$2\r\na", false),
            ("*2\r\n+OK\r\n", false),
            ("$123", false),
        ] {
            let (socket, mut sender) = tokio::io::duplex(64);
            let mut stream = Limited {
                socket,
                budget: Budget::default(),
                next: Arc::new(AtomicBool::new(true)),
            };
            assert!(stream.budget.accept(initial.as_bytes()));
            stream.budget.received = CAP;
            sender.write_all(b"+OK\r\n").await?;
            let mut buf = [0; 5];
            assert_eq!(stream.read_exact(&mut buf).await.is_ok(), ok);
        }
        Ok(())
    }
    #[test]
    fn fragment_and_reject_before_bulk_allocation() {
        let mut b = Budget::default();
        for chunk in b"*2\r\n$5\r\nx\r\n$*\r\n*-1\r\n$-1\r\n:42\r\n+OK\r\n-ERR test\r\n".chunks(1) {
            assert!(b.accept(chunk));
        }
        assert!(b.accept(b"$65536\r\n"));
        assert!(b.accept(&[b'a'; 65536]));
        assert!(b.accept(b"\r\n$65"));
        assert!(!b.accept(b"538"));
        for bad in [
            "$536870912\r\n",
            "*200000\r\n",
            "$-2\r\n",
            "%999999\r\n",
            "*0\r\n*2048\r\n*2048\r\n*1\r\n",
        ] {
            assert!(!Budget::default().accept(bad.as_bytes()));
        }
        assert!(!Budget::default().accept(&vec![0; CAP + 1]));
    }
}
