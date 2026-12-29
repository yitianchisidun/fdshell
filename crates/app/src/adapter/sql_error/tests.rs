//! One loopback socket per handshake. No saved profile, real login or query.
use super::*;
use crate::{Profile, adapter};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
    time::{Duration, timeout},
};

type Test = Result<(), Box<dyn std::error::Error>>;

async fn rejected(driver: &str, tls: bool, packet: Vec<u8>, expected: &str) -> Test {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
    let mut p = Profile::new(driver);
    p.host = "127.0.0.1".into();
    p.port = listener.local_addr()?.port();
    p.user = "fixture".into();
    p.database = "fixture".into();
    p.tls = tls;
    let reply = async {
        let (mut socket, _) = listener.accept().await?;
        if driver == "postgres" {
            let size = socket.read_u32().await?;
            assert!((8..8192).contains(&size));
            let mut startup = vec![0; (size - 4) as usize];
            socket.read_exact(&mut startup).await?;
            if tls {
                assert_eq!(startup, 80_877_103_u32.to_be_bytes());
            }
        }
        socket.write_all(&packet).await?;
        socket.shutdown().await?;
        Ok::<_, std::io::Error>(())
    };
    let (sent, result) = timeout(Duration::from_secs(3), async {
        tokio::join!(reply, adapter::resume_catalog(&p, ""))
    })
    .await?;
    sent?;
    assert_eq!(result.err(), Some(expected), "{driver} tls={tls}");
    assert!(
        timeout(Duration::from_millis(20), listener.accept())
            .await
            .is_err()
    );
    Ok(())
}

#[tokio::test]
async fn postgres_distinguishes_password_source_limit_and_incomplete_tls() -> Test {
    for (state, expected) in [
        ("28P01", CREDENTIALS),
        ("28000", REJECTED),
        ("53300", BUSY),
        ("57P03", BUSY),
        ("08006", HANDSHAKE),
        ("3D000", crate::catalog::DATABASE_NOT_FOUND),
    ] {
        let message = format!("SFATAL\0C{state}\0Mprivate fixture message\0\0");
        let mut packet = vec![b'E'];
        packet.extend_from_slice(&(4 + message.len() as u32).to_be_bytes());
        packet.extend_from_slice(message.as_bytes());
        rejected("postgres", false, packet, expected).await?;
    }
    rejected("postgres", true, vec![b'N'], TLS_FAILED).await?;
    rejected("postgres", true, vec![b'X'], HANDSHAKE).await?;
    rejected("postgres", true, vec![], HANDSHAKE).await
}

#[tokio::test]
async fn mysql_distinguishes_access_host_limit_and_secure_transport() -> Test {
    for (number, expected) in [
        (1040_u16, BUSY),
        (1045, MYSQL_LOGIN),
        (1049, crate::catalog::DATABASE_NOT_FOUND),
        (1130, REJECTED),
        (3159, REQUIRE_TLS),
    ] {
        let mut reply = vec![0xff];
        reply.extend_from_slice(&number.to_le_bytes());
        reply.extend_from_slice(b"#HY000private fixture message");
        let mut packet = vec![reply.len() as u8, 0, 0, 0];
        packet.extend(reply);
        rejected("mysql", false, packet, expected).await?;
    }
    rejected("mysql", true, vec![], HANDSHAKE).await
}

#[test]
fn connect_errors_do_not_reveal_untrusted_diagnostics() {
    for (kind, expected) in [
        (ErrorKind::TimedOut, LOGIN_TIMEOUT),
        (ErrorKind::ConnectionRefused, UNREACHABLE),
        (ErrorKind::ConnectionReset, HANDSHAKE),
    ] {
        let error = sqlx::Error::Io(std::io::Error::new(kind, "private endpoint"));
        assert_eq!(sql_error(&error), expected);
        assert_eq!(mysql_error(true, &error), expected);
    }
}

#[tokio::test]
#[ignore = "isolated TLS lab with synthetic CA, test account and plaintext rejection"]
async fn tls_probe_always_checks_the_current_target() -> Test {
    use std::{env, fs, path::PathBuf};
    let driver = env::var("FDSHELL_SQL_FIXTURE")?;
    assert!(matches!(driver.as_str(), "mysql" | "postgres"));
    let mut p = Profile::new(&driver);
    p.name = "Isolated TLS probe".into();
    p.host = "127.0.0.1".into();
    p.port = env::var("LOOP_PORT")?.parse()?;
    p.user = "lab_user".into();
    p.database = "lab".into();
    p.tls = true;
    let root = PathBuf::from(env::var_os("FDSHELL_SQL_LAB").ok_or("lab directory")?);
    let key = zeroize::Zeroizing::new(fs::read_to_string(root.join("password"))?);
    let probe = async |p: Profile| adapter::test_connection(&p, &key, None, None).await;
    let ca = (p.port, root.join("ca.pem"));
    assert_eq!(probe(p.clone()).await, Err(TLS_FAILED));
    adapter::SQL_LAB_CA
        .scope(ca.clone(), probe(p.clone()))
        .await?;
    assert_eq!(probe(p.clone()).await, Err(TLS_FAILED));
    let mut plain = p.clone();
    plain.tls = false;
    let rejected = probe(plain).await;
    eprintln!("{driver} plaintext: {rejected:?}");
    if driver == "mysql" {
        assert!(
            matches!(rejected, Err(MYSQL_LOGIN | REQUIRE_TLS)),
            "{rejected:?}"
        );
    } else {
        assert_eq!(rejected, Err(REJECTED));
    }
    adapter::SQL_LAB_CA.scope(ca, probe(p)).await?;
    eprintln!(
        "{driver}: untrusted / trusted / untrusted CA, rejected plaintext and final verified login passed"
    );
    Ok(())
}
