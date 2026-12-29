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
pub(super) const AUTH: &str = "身份验证失败。请重新输入密码或检查账号权限。";
pub(crate) const DISCONNECTED: &str = "连接已中断。请检查网络或 VPN，确认服务可达后重新连接。";
pub(crate) const DATABASE: &str = "无法切换 Redis 逻辑库。请检查库编号、SELECT 权限和集群模式。";
const RESPONSE: &str = "Redis 响应异常。";
// Only a desktop directory, its key tabs and its console can retain this.
// Logical DB selection may change; switching endpoints or TLS settings may not.
#[derive(Clone)]
pub(crate) struct Temporary(Arc<crate::storage::ProtectedPassword>);
impl Temporary {
    fn binding(p: &Profile) -> String {
        format!(
            "fdshell/redis/session/v1/{}/{}/{}/{}/{}/{}/{}",
            p.id, p.driver, p.tls, p.protect, p.host, p.port, p.user
        )
    }
    pub(crate) fn matches(&self, p: &Profile) -> bool {
        self.0.bound_to(&Self::binding(p))
    }
}

pub(crate) struct Link {
    pub(super) temporary: Option<Temporary>,
    pub inner: MultiplexedConnection,
    driver: JoinHandle<()>,
    next: Arc<AtomicBool>,
}
impl Link {
    // This is a health check, not a substitute for an explicit PING command.
    pub(crate) async fn probe(&mut self) -> Result<(), &'static str> {
        use redis::Value;
        match redis::cmd("PING")
            .query_async::<Value>(&mut self.inner)
            .await
        {
            Ok(Value::SimpleString(reply)) if reply == "PONG" => Ok(()),
            Ok(_) => Err("Redis 响应异常。"),
            Err(e) if e.code() == Some("NOPERM") => {
                match redis::cmd("DBSIZE")
                    .query_async::<Value>(&mut self.inner)
                    .await
                {
                    Ok(Value::Int(n)) if n >= 0 => Ok(()),
                    Ok(_) => Err("Redis 响应异常。"),
                    Err(e) if e.code() == Some("NOPERM") => {
                        Err("Redis 无权执行 PING 和 DBSIZE，请检查访问权限。")
                    }
                    Err(e) => Err(probe_error(&e)),
                }
            }
            Err(e) => Err(probe_error(&e)),
        }
    }
    pub(crate) fn closed(&self) -> bool {
        self.driver.is_finished()
    }
    // Called only after a completed batch, while the sole connection is owned by its next reader.
    pub(crate) fn begin_batch(&self) {
        self.next.store(true, Ordering::Release);
    }
}
pub(crate) fn probe_error(err: &redis::RedisError) -> &'static str {
    if err.code() == Some("NOPERM") {
        return "读取失败，请检查权限或重新连接。";
    }
    read_error(err, RESPONSE)
}

pub(super) fn read_error(err: &redis::RedisError, fallback: &'static str) -> &'static str {
    if err.is_timeout() {
        "操作超时，请检查网络和服务器状态。"
    } else if err.is_connection_dropped() {
        DISCONNECTED
    } else if err.is_io_error() {
        // redis-rs 1.8 exposes its I/O source behind Arc<dyn Error>.
        // A missing route is not a stale socket eligible for another probe.
        let kind = std::error::Error::source(err)
            .and_then(|cause| {
                cause.downcast_ref::<io::Error>().or_else(|| {
                    cause
                        .downcast_ref::<Arc<dyn std::error::Error + Send + Sync>>()?
                        .downcast_ref::<io::Error>()
                })
            })
            .map(io::Error::kind);
        match kind {
            Some(
                io::ErrorKind::NetworkDown
                | io::ErrorKind::NetworkUnreachable
                | io::ErrorKind::HostUnreachable,
            ) => crate::adapter::UNREACHABLE,
            _ => RESPONSE,
        }
    } else if matches!(err.code(), Some("NOAUTH" | "WRONGPASS")) {
        AUTH
    } else {
        fallback
    }
}

impl Drop for Link {
    fn drop(&mut self) {
        self.driver.abort();
    }
}
pub(crate) async fn desktop(p: &Profile, secret: &str) -> Result<Link, &'static str> {
    let mut link = connect(p, secret).await?;
    if !secret.is_empty() && !p.has_password() {
        link.temporary = Some(Temporary(Arc::new(
            crate::storage::ProtectedPassword::seal(Temporary::binding(p), secret)?,
        )));
    }
    Ok(link)
}

pub(super) async fn reopen(
    p: &Profile,
    temporary: Option<Temporary>,
) -> Result<Link, &'static str> {
    let secret = match &temporary {
        Some(v) => v.0.open(&Temporary::binding(p))?,
        None => p.password()?,
    };
    let mut link = connect(p, &secret).await?;
    link.temporary = temporary;
    Ok(link)
}

pub(crate) async fn connect(p: &Profile, secret: &str) -> Result<Link, &'static str> {
    let db = if p.database.is_empty() {
        0u32
    } else {
        p.database.parse().map_err(|_| DATABASE)?
    };
    let named = !p.user.is_empty() && p.user != "default";
    if named && secret.is_empty() {
        return Err(AUTH);
    }
    let opts = RedisConnectionInfo::default().set_skip_set_lib_name();
    let socket = TcpStream::connect((p.host.as_str(), p.port))
        .await
        .map_err(|_| crate::adapter::UNREACHABLE)?;
    let mut link = if p.tls {
        let tls = tokio_native_tls::native_tls::TlsConnector::new()
            .map_err(|_| crate::adapter::TLS_FAILED)?;
        #[cfg(test)]
        let tls = match LOOPBACK_CA.try_with(Clone::clone) {
            Ok((port, ca)) if p.host == "127.0.0.1" && p.port == port => {
                tokio_native_tls::native_tls::TlsConnector::builder()
                    .add_root_certificate(ca)
                    .build()
                    .map_err(|_| crate::adapter::TLS_FAILED)?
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
    }?;
    if secret.is_empty() && db == 0 {
        return Ok(link);
    }
    // Keep the replies separate in one round trip. redis-rs can otherwise
    // retry AUTH without a rejected username or hide a failed SELECT.
    let mut setup = redis::pipe();
    if !secret.is_empty() {
        setup.cmd("AUTH");
        if named {
            setup.arg(&p.user);
        }
        setup.arg(secret);
    }
    if db != 0 {
        setup.cmd("SELECT").arg(db);
    }
    let redis::Value::Array(replies) = setup
        .ignore_errors()
        .query_async::<redis::Value>(&mut link.inner)
        .await
        .map_err(|e| probe_error(&e))?
    else {
        return Err(RESPONSE);
    };
    if replies.len() != usize::from(!secret.is_empty()) + usize::from(db != 0) {
        return Err(RESPONSE);
    }
    for (i, reply) in replies.iter().enumerate() {
        match reply {
            redis::Value::Okay => {}
            redis::Value::ServerError(error) => match error.code() {
                "NOAUTH" | "WRONGPASS" => return Err(AUTH),
                "ERR" | "NOPERM" if i == 0 && !secret.is_empty() => return Err(AUTH),
                "ERR" | "NOPERM" => return Err(DATABASE),
                _ => return Err(RESPONSE),
            },
            _ => return Err(RESPONSE),
        }
    }
    Ok(link)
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
    .map_err(|e| probe_error(&e))?;
    Ok(Link {
        temporary: None,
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
    #[test]
    fn lost_route_is_distinct_from_a_dropped_socket_or_invalid_reply() {
        use io::ErrorKind::*;
        for (kind, expected) in [
            (NetworkDown, crate::adapter::UNREACHABLE),
            (NetworkUnreachable, crate::adapter::UNREACHABLE),
            (HostUnreachable, crate::adapter::UNREACHABLE),
            (ConnectionReset, DISCONNECTED),
            (InvalidData, RESPONSE),
        ] {
            assert_eq!(probe_error(&io::Error::from(kind).into()), expected);
        }
    }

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
