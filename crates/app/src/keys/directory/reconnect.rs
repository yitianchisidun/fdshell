use super::*;
use crate::keys::{self, respond, wire};
type Test = Result<(), Box<dyn std::error::Error>>;

fn local(port: u16) -> Profile {
    let mut p = Profile::new("redis");
    p.id = 7401;
    p.name = "isolated".into();
    p.host = "127.0.0.1".into();
    p.port = port;
    p.tls = false;
    p
}

#[tokio::test]
async fn redis_session_auth_shape() -> Test {
    use tokio::net::TcpListener;
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let mut p = local(listener.local_addr()?.port());
    let peer = tokio::spawn(async move {
        for cmd in ["AUTH synthetic", "AUTH synthetic", "AUTH named synthetic"] {
            let (mut stream, _) = listener.accept().await?;
            respond(&mut stream, cmd, "+OK\r\n").await?;
            respond(&mut stream, "PING", "+PONG\r\n").await?;
        }
        let (mut stream, _) = listener.accept().await?;
        respond(
            &mut stream,
            "AUTH named synthetic",
            "-ERR wrong number of arguments for 'auth' command\r\n",
        )
        .await?;
        use tokio::io::AsyncReadExt;
        let mut one = [0; 1];
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(2), stream.read(&mut one)).await??,
            0
        );
        Ok::<_, std::io::Error>(())
    });
    for user in ["", "default", "named"] {
        p.user = user.into();
        wire::connect(&p, "synthetic").await?.probe().await?;
    }
    assert!(wire::connect(&p, "synthetic").await.is_err());
    peer.await??;
    Ok(())
}

#[tokio::test]
async fn redis_login_preserves_transport_auth_and_select_failures() -> Test {
    for (user, secret, db, request, response, expected) in [
        ("", "fixture", "", "AUTH fixture", "", wire::DISCONNECTED),
        (
            "named",
            "fixture",
            "",
            "AUTH named fixture",
            "",
            wire::DISCONNECTED,
        ),
        ("", "", "4", "SELECT 4", "", wire::DISCONNECTED),
        (
            "default",
            "fixture",
            "4",
            "AUTH fixture;SELECT 4",
            "-WRONGPASS private\r\n-NOAUTH private\r\n",
            wire::AUTH,
        ),
        (
            "named",
            "fixture",
            "4",
            "AUTH named fixture;SELECT 4",
            "+OK\r\n-NOPERM private\r\n",
            wire::DATABASE,
        ),
        (
            "",
            "fixture",
            "4",
            "AUTH fixture;SELECT 4",
            "+OK\r\n-ERR private\r\n",
            wire::DATABASE,
        ),
        ("", "", "4", "SELECT 4", "-NOAUTH private\r\n", wire::AUTH),
        ("", "", "4", "SELECT 4", "+PONG\r\n", "Redis 响应异常。"),
        (
            "named",
            "fixture",
            "",
            "AUTH named fixture",
            "-LOADING private\r\n",
            "Redis 响应异常。",
        ),
    ] {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let mut p = local(listener.local_addr()?.port());
        p.user = user.into();
        p.database = db.into();
        let peer = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await?;
            respond(&mut stream, request, response).await
        });
        let result =
            tokio::time::timeout(Duration::from_secs(3), wire::connect(&p, secret)).await?;
        peer.await??;
        assert_eq!(result.err(), Some(expected), "{request}");
    }
    Ok(())
}

#[tokio::test]
async fn redis_idle_probe_only_reopens_a_dead_transport() -> Test {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let p = local(listener.local_addr()?.port());
    let peer = tokio::spawn(async move {
        let (mut first, _) = listener.accept().await?;
        respond(&mut first, "PING", "").await?;
        drop(first);
        let (mut second, _) = listener.accept().await?;
        respond(&mut second, "PING", "+PONG\r\n").await?;
        respond(&mut second, "PING", "-NOAUTH private\r\n").await
    });
    tokio::time::timeout(Duration::from_secs(4), async {
        let link = wire::connect(&p, "").await?;
        let mut live = resume(&p, Some(link), None, false, true).await?;
        live.probe().await?;
        assert_eq!(
            resume(&p, Some(live), None, false, true).await.err(),
            Some(wire::AUTH)
        );
        peer.await??;
        Ok::<_, Box<dyn std::error::Error>>(())
    })
    .await?
}

#[tokio::test]
async fn redis_session_ping_fallback_only_for_noperm() -> Test {
    for (reply, size, ok) in [
        ("-NOAUTH auth required", None, false),
        ("-LOADING busy", None, false),
        ("-ERR generic", None, false),
        ("+PONG", None, true),
        ("+unexpected", None, false),
        ("-NOPERM denied", Some(":0"), true),
        ("-NOPERM denied", Some(":-1"), false),
        ("-NOPERM denied", Some("-NOAUTH auth required"), false),
        ("-NOPERM denied", Some("-NOPERM denied"), false),
    ] {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let p = local(listener.local_addr()?.port());
        let peer = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await?;
            respond(&mut stream, "PING", &format!("{reply}\r\n")).await?;
            if let Some(size) = size {
                respond(&mut stream, "DBSIZE", &format!("{size}\r\n")).await?;
            }
            Ok::<_, std::io::Error>(())
        });
        let result = crate::adapter::test_connection(&p, "", None, None).await;
        assert_eq!(result.is_ok(), ok, "{reply} {size:?}");
        if reply.starts_with("-NOAUTH") || size.is_some_and(|s| s.starts_with("-NOAUTH")) {
            assert_eq!(result, Err(wire::AUTH));
        }
        peer.await??;
    }
    Ok(())
}

// Disposable loopback only. Supply a unique random instance password plus
// temporary count_only (+dbsize), denied (-@all) and reader (+@all -ping) ACLs.
#[test]
#[ignore = "requires isolated Redis with ACLs"]
fn redis_session_live() -> Test {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let mut p = local(std::env::var("FDSHELL_REDIS_TEST_PORT")?.parse()?);
    let secret = zeroize::Zeroizing::new(std::fs::read_to_string(std::env::var(
        "FDSHELL_REDIS_TEST_SECRET_FILE",
    )?)?);
    if secret.len() < 24 || p.port == 6379 {
        return Err("isolated fixture required".into());
    }
    rt.block_on(async {
        for user in ["", "default", "count_only", "reader"] {
            p.user = user.into();
            crate::adapter::test_connection(&p, &secret, None, None).await?;
            assert_eq!(
                crate::adapter::test_connection(&p, "wrong", None, None).await,
                Err(wire::AUTH)
            );
            let mut c = wire::connect(&p, &secret).await?;
            assert!(c.temporary.is_none());
            if user == "count_only" {
                let dbs = keys::logical::discover(&mut c, 0).await?;
                assert_eq!(dbs.count(0), "0");
            }
        }
        p.database = "9999".into();
        assert_eq!(
            crate::adapter::test_connection(&p, &secret, None, None).await,
            Err(wire::DATABASE)
        );
        p.database.clear();
        p.user = "denied".into();
        assert!(
            crate::adapter::test_connection(&p, &secret, None, None)
                .await
                .is_err()
        );
        p.user.clear();
        let mut unauth = wire::connect(&p, "").await?;
        assert_eq!(
            keys::logical::discover(&mut unauth, 0).await.err(),
            Some(wire::AUTH)
        );
        p.user = "reader".into();
        p.protect = false;
        let mut link = wire::desktop(&p, &secret).await?;
        let id = redis::cmd("CLIENT")
            .arg("ID")
            .query_async::<u64>(&mut link.inner)
            .await?;
        let mut link = resume(&p, Some(link), None, false, true).await?;
        assert_eq!(
            redis::cmd("CLIENT")
                .arg("ID")
                .query_async::<u64>(&mut link.inner)
                .await?,
            id
        );
        let Report::Directory(mut page) = browse(
            link,
            p.clone(),
            Request::Start,
            0,
            String::new(),
            Default::default(),
            vec![],
        )
        .await?
        else {
            return Err("directory".into());
        };
        assert!(!page.target.has_password() && !p.has_password());
        page.link = None;
        let tmp = page
            .temporary
            .clone()
            .ok_or("missing transient credential")?;
        for f in [
            |p: &mut Profile| p.user.clear(),
            |p: &mut Profile| p.id += 1,
            |p: &mut Profile| p.tls = true,
            |p: &mut Profile| p.port = 6379,
            |p: &mut Profile| p.host = "localhost".into(),
            |p: &mut Profile| p.protect = true,
        ] {
            let mut q = p.clone();
            f(&mut q);
            assert!(!tmp.matches(&q));
        }
        p.database = "1".into();
        let mut link = resume(&p, None, Some(tmp.clone()), false, true).await?;
        let key = format!("session-{:016x}", getrandom::u64().map_err(|_| "random")?);
        redis::cmd("SET")
            .arg(&key)
            .arg("before")
            .arg("EX")
            .arg(60)
            .arg("NX")
            .query_async::<()>(&mut link.inner)
            .await?;
        let Report::Key(mut k) = keys::read_key(link, &p, key, true).await? else {
            return Err("key".into());
        };
        k.connection = None;
        k.edit = Some(keys::Edit {
            text: zeroize::Zeroizing::new("after".into()),
            review: true,
            ttl: None,
        });
        let Report::Key(k) = keys::commit(p.clone(), k, keys::Change::Replace).await? else {
            return Err("commit".into());
        };
        assert_eq!(k.error, None);
        assert_eq!(k.original(), Some("after"));
        let ctx = egui::Context::default();
        let mut c = keys::console::Console::default();
        c.temporary = Some(tmp);
        *c.text = "DBSIZE".into();
        c.submit(&p, &ctx, &rt);
        c.wait_for_reply().await?;
        assert_eq!(c.poll(&ctx, true), Some(("DBSIZE", true)));
        c.cancel();
        assert!(c.temporary.is_none());
        Ok(())
    })
}

#[tokio::test]
#[ignore = "same disposable fixture as redis_large_loopback"]
async fn redis_parallel_previews() -> Test {
    use futures_util::future::try_join_all;
    let p = local(std::env::var("LOOP_PORT")?.parse()?);
    let secret = zeroize::Zeroizing::new(std::env::var("LOOP_PASS")?);
    if let Ok(user) = std::env::var("LOOP_SIZE_USER") {
        let mut restricted = p.clone();
        restricted.user = user;
        let mut c = wire::connect(&restricted, &secret).await?;
        let details = keys::logical::metadata(
            &mut c,
            &["big".into(), "fields".into(), "users:item:1".into()],
        )
        .await?;
        let protected = keys::hash::read_fields(&mut c, "fields", vec!["field1".into()]).await?;
        assert_eq!(protected[0].bytes, Some(4));
        assert!(protected[0].text.is_none());
        assert_eq!(
            details.iter().map(|r| r.length).collect::<Vec<_>>(),
            [Some(134217728), None, Some(4)]
        );
    }
    for count in [1, 15, 32] {
        let mut links = try_join_all((0..count).map(|_| wire::connect(&p, &secret))).await?;
        let mut samples = Vec::new();
        for pass in 0..32 {
            let start = Instant::now();
            let requests = links.into_iter().enumerate().map(|(i, link)| {
                link.begin_batch();
                let key = if (pass + i) % 2 == 0 { "big" } else { "fields" };
                keys::read_key(link, &p, key.into(), true)
            });
            // Keep all the previews live together until the last one arrives.
            let result = try_join_all(requests).await?;
            samples.push(start.elapsed().as_micros());
            links = Vec::with_capacity(count);
            for reply in result {
                let Report::Key(mut k) = reply else {
                    return Err("preview".into());
                };
                if let Some(s) = &k.string {
                    assert!(s.full.is_none() && s.part.more && s.part.end == keys::PREVIEW_LIMIT);
                } else {
                    assert!(k.hash.as_ref().is_some_and(|h| h.more()
                        && !h.rows.is_empty()
                        && h.rows.len() <= keys::hash::LIMIT));
                }
                links.push(k.connection.take().ok_or("missing link")?);
            }
        }
        samples.sort_unstable();
        eprintln!(
            "REDIS joined sessions={count} batches=32 p50={} p95={} us",
            samples[15], samples[30]
        );
    }
    Ok(())
}
