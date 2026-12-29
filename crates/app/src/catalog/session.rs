use super::*;

fn refresh(b: &mut Browser, rt: &Runtime, p: &Profile) -> Result<()> {
    let ctx = egui::Context::default();
    b.browse(p, Request::Refresh, rt, &ctx);
    let start = Instant::now();
    loop {
        if let Some((ok, _)) = b.poll(&ctx) {
            assert!(ok && b.active());
            return Ok(());
        }
        if start.elapsed() > Duration::from_secs(20) {
            return Err("refresh did not complete");
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
#[ignore = "isolated PostgreSQL fixture on 127.0.0.1:25432"]
fn postgres_idle_disconnect_and_closed_session_reopen() -> Result<()> {
    let rt = Runtime::new().map_err(|_| FAIL)?;
    let mut p = loopback_profile("postgres")?;
    let secret = p.password()?;
    p.set_password("")?;
    let mut b = rt.block_on(crate::adapter::open_catalog(&p, &secret, false))?;
    assert!(!b.target().has_password() && b.authenticated().has_password());
    for age in [0, 4] {
        let Some(Link::Pg(link)) = &mut b.link else {
            return Err(FAIL);
        };
        rt.block_on(sqlx::query("SET idle_session_timeout = '100ms'").execute(link))
            .map_err(|_| "session timeout setup")?;
        std::thread::sleep(Duration::from_millis(350));
        b.stamp = Instant::now() - Duration::from_secs(age);
        refresh(&mut b, &rt, &p)?;
    }
    b.stamp = Instant::now() - IDLE - Duration::from_secs(1);
    b.poll(&egui::Context::default());
    assert!(b.link.is_none());
    refresh(&mut b, &rt, &p)
}

#[test]
#[ignore = "isolated PostgreSQL fixture and simulated connection stalls"]
fn postgres_stalled_handshake_reconnects_once() -> Result<()> {
    use tokio::net::{TcpListener, TcpStream};
    Runtime::new().map_err(|_| FAIL)?.block_on(async {
        let mut p = loopback_profile("postgres")?;
        let secret = p.password()?;
        p.set_password("")?;
        for resume in [false, true] {
            let listener = TcpListener::bind(("127.0.0.1", 0))
                .await
                .map_err(|_| FAIL)?;
            p.port = listener.local_addr().map_err(|_| FAIL)?.port();
            let relay = tokio::spawn(async move {
                let (stalled, _) = listener.accept().await?;
                let (mut fresh, _) = listener.accept().await?;
                drop(stalled);
                let mut upstream = TcpStream::connect(("127.0.0.1", 25432)).await?;
                tokio::io::copy_bidirectional(&mut fresh, &mut upstream).await
            });
            let start = Instant::now();
            if resume {
                let mut login = p.clone();
                login.set_password(&secret)?;
                let names =
                    tokio::time::timeout(TIME, directory::matching_names(login, "fd35".into()))
                        .await
                        .map_err(|_| "stalled lookup exceeded deadline")??;
                assert!(names.iter().any(|n| n == "fd35"));
            } else {
                let b = crate::adapter::open_catalog(&p, &secret, true).await?;
                assert!(b.active());
            }
            eprintln!("resume={resume} elapsed={:?}", start.elapsed());
            relay.abort();
        }
        Ok(())
    })
}

#[test]
fn postgres_rejected_login_is_not_retried() -> Result<()> {
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpListener,
    };
    Runtime::new().map_err(|_| FAIL)?.block_on(async {
        let listener = TcpListener::bind(("127.0.0.1", 0))
            .await
            .map_err(|_| FAIL)?;
        let mut p = Profile::new("postgres");
        p.host = "127.0.0.1".into();
        p.user = "fixture".into();
        p.database = "fixture".into();
        p.tls = false;
        p.port = listener.local_addr().map_err(|_| FAIL)?.port();
        let rejected = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await?;
            let len = stream.read_u32().await?;
            assert!((8..8192).contains(&len));
            let mut data = vec![0; (len - 4) as usize];
            stream.read_exact(&mut data).await?;
            let message = b"SFATAL\0C28P01\0Mfixture\0\0";
            stream.write_u8(b'E').await?;
            stream.write_u32(4 + message.len() as u32).await?;
            stream.write_all(message).await?;
            drop(stream);
            Ok::<_, std::io::Error>(listener)
        });
        let result = crate::adapter::resume_catalog(&p, "").await;
        assert!(matches!(result, Err(e) if e.contains("身份验证失败")));
        let listener = rejected.await.map_err(|_| FAIL)?.map_err(|_| FAIL)?;
        assert!(
            tokio::time::timeout(Duration::from_millis(20), listener.accept())
                .await
                .is_err()
        );
        Ok(())
    })
}

#[test]
#[ignore = "isolated DM8 on 127.0.0.1:25236"]
fn dm_login_distinguishes_closed_transport_from_authentication() -> Result<()> {
    Runtime::new().map_err(|_| FAIL)?.block_on(async {
        let mut p = loopback_profile("dm")?;
        p.set_password("")?;
        p.user = "FD_FIXTURE_NO_SUCH_USER".into();
        let unbound = std::net::TcpListener::bind(("127.0.0.1", 0)).map_err(|_| FAIL)?;
        p.port = unbound.local_addr().map_err(|_| FAIL)?.port();
        drop(unbound);
        let first = dm::Session::open(&p, "fixture").await;
        assert!(matches!(first, Err(crate::adapter::UNREACHABLE)));
        p.port = 25236;
        let second = dm::Session::open(&p, "fixture").await;
        assert!(matches!(
            second,
            Err("身份验证失败。请重新输入密码或检查账号权限。")
        ));
        Ok(())
    })
}
