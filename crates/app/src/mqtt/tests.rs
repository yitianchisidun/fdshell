use super::*;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};

async fn read_small_packet(s: &mut TcpStream) -> std::io::Result<u8> {
    let kind = s.read_u8().await? >> 4;
    let length = s.read_u8().await?;
    assert!(length < 128);
    s.read_exact(&mut vec![0; length as usize]).await?;
    Ok(kind)
}

async fn answer(s: &mut TcpStream, v5: bool, code: u8) -> std::io::Result<()> {
    assert_eq!(read_small_packet(s).await?, 1);
    if v5 {
        s.write_all(&[0x20, 3, 0, code, 0]).await
    } else {
        s.write_all(&[0x20, 2, 0, code]).await
    }
}

#[tokio::test]
async fn connack_distinguishes_busy_protocol_and_credentials() -> std::io::Result<()> {
    for (v5, code, expected) in [
        (false, 1, VERSION),
        (false, 3, UNAVAILABLE),
        (false, 4, AUTH),
        (true, 0x84, VERSION),
        (true, 0x86, AUTH),
        (true, 0x88, UNAVAILABLE),
        (true, 0x89, UNAVAILABLE),
        (true, 0x9f, UNAVAILABLE),
        (true, 0x80, DENIED),
    ] {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
        let mut p = profile(listener.local_addr()?.port());
        p.mqtt.as_mut().ok_or(std::io::ErrorKind::InvalidInput)?.v5 = v5;
        let server = async {
            let (mut s, _) = listener.accept().await?;
            answer(&mut s, v5, code).await
        };
        let (reply, served) = tokio::join!(probe(&p, ""), server);
        served?;
        assert_eq!(reply, Err(expected), "{v5} {code}");
    }
    Ok(())
}

#[tokio::test]
#[ignore = "loopback CONNACK deliberately delayed beyond rumqttc's five-second default"]
async fn delayed_connack_uses_the_application_budget() -> std::io::Result<()> {
    async fn check(v5: bool) -> std::io::Result<()> {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
        let mut p = profile(listener.local_addr()?.port());
        p.mqtt.as_mut().ok_or(std::io::ErrorKind::InvalidInput)?.v5 = v5;
        let server = async {
            let (mut s, _) = listener.accept().await?;
            tokio::time::sleep(Duration::from_millis(5300)).await;
            answer(&mut s, v5, 0).await
        };
        let (reply, served) = tokio::join!(probe(&p, ""), server);
        served?;
        assert_eq!(reply, Ok(()));
        Ok(())
    }
    tokio::try_join!(check(false), check(true))?;
    Ok(())
}

#[tokio::test]
async fn failed_publish_teardown_never_redials_or_resends() -> std::io::Result<()> {
    for v5 in [false, true] {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
        let mut p = profile(listener.local_addr()?.port());
        p.mqtt.as_mut().ok_or(std::io::ErrorKind::InvalidInput)?.v5 = v5;
        p.mcp_access = true;
        let server = async {
            let (mut s, _) = listener.accept().await?;
            answer(&mut s, v5, 0).await?;
            assert_eq!(read_small_packet(&mut s).await?, 3);
            drop(s);
            assert!(
                tokio::time::timeout(Duration::from_millis(250), listener.accept())
                    .await
                    .is_err()
            );
            Ok::<_, std::io::Error>(())
        };
        let publish = Action::Publish(Message {
            topic: "lab/event".into(),
            body: vec![1],
            qos: 1,
            ..Default::default()
        });
        let (reply, served) = tokio::join!(once(&p, "", publish, None), server);
        served?;
        assert!(matches!(reply, Err(LOST)));
    }
    Ok(())
}

fn profile(port: u16) -> Profile {
    let mut p = Profile::new("mqtt");
    p.name = "fixture".into();
    p.id = 7;
    p.host = "127.0.0.1".into();
    p.port = port;
    p.tls = false;
    p.protect = false;
    p
}
#[test]
fn topics_and_policy() {
    for f in [
        "#",
        "+/x",
        "a//b",
        "a/+/c/#",
        "$SYS/#",
        "$share/demo/+/传感器",
    ] {
        assert!(topic(f, true), "{f}")
    }
    for f in [
        "",
        "x#",
        "#/a",
        "a/+a",
        "a\0",
        "$share/+/a",
        "$share//a",
        "$share/g/",
        "a/#/b",
    ] {
        assert!(!topic(f, true));
    }
    assert!(!Action::Subscribe("$share/g/a".into(), 0).valid(true));
    assert!(
        !Action::Publish(Message {
            topic: "lab/temp".into(),
            ..Default::default()
        })
        .valid(true)
    );
    assert!(!topic("a/+", false));
    assert!(accepts("lab/+/state", "lab//state"));
    assert!(accepts("lab/#", "lab"));
    assert!(!accepts("lab/+", "lab"));
    assert!(!accepts("lab/+", "lab/x/extra"));
    assert!(!accepts("#", "$SYS/stats"));
    assert!(accepts("$SYS/#", "$SYS/stats"));
    assert!(topic("空 格/  ", false));
    let mut s = Settings::default();
    assert!(s.valid());
    s.clean = false;
    assert!(!s.valid());
    s.client = "test".into();
    s.path = "//user@other".into();
    assert!(!s.valid());
}
#[test]
fn old_vault_and_copy() -> Result<()> {
    let mut b = crate::model::Book::default();
    let mut p = profile(1883);
    p.id = 0;
    p.mcp_access = true;
    p.mqtt.as_mut().ok_or(INVALID)?.client = "test".into();
    let id = b.put(p).ok_or(INVALID)?;
    b.duplicate(id, " copy").ok_or(INVALID)?;
    assert!(!b.profiles[1].mcp_access);
    assert!(
        b.profiles[1]
            .mqtt
            .as_ref()
            .is_some_and(|s| s.client.is_empty())
    );
    let mut value = serde_json::to_value(&b).map_err(|_| INVALID)?;
    value["category_folders"] = serde_json::json!([[], [], [], []]);
    let restored: crate::model::Book = serde_json::from_value(value).map_err(|_| INVALID)?;
    assert!(restored.valid());
    assert_eq!(restored.category_folders.len(), 6);
    Ok(())
}
async fn recv(s: &mut Session) -> Result<Event> {
    let e = tokio::time::timeout(TIMEOUT, s.events.recv())
        .await
        .map_err(|_| PENDING)?
        .ok_or(LOST)?;
    if let Event::Error(e) = e {
        return Err(e);
    }
    Ok(e)
}
#[test]
#[ignore = "isolated Mosquitto only, scripts/test_mqtt.py"]
fn local_broker() -> std::result::Result<(), Box<dyn std::error::Error>> {
    let rt = tokio::runtime::Runtime::new()?;
    let ports = std::env::var("FDSHELL_MQTT_PORTS")?
        .split(',')
        .map(str::parse::<u16>)
        .collect::<std::result::Result<Vec<_>, _>>()?;
    assert_eq!(ports.len(), 7);
    let root =
        std::path::PathBuf::from(std::env::var("FDSHELL_TEST_CA")?).with_file_name("identity.pem");
    let pem = zeroize::Zeroizing::new(std::fs::read_to_string(&root)?);
    check_identity(&pem)?;
    let wrong = std::fs::read_to_string(root.with_file_name("server.pem"))? + &pem;
    assert!(check_identity(&wrong).is_err());
    let ca = std::fs::read_to_string(std::env::var("FDSHELL_TEST_CA")?)?;
    rt.block_on(async {
        for v5 in [false, true] {
            for (i, port) in ports.iter().enumerate().filter(|(i, _)| *i != 4) {
                let mut p = profile(*port);
                p.tls = i >= 2;
                let s = p.mqtt.as_mut().ok_or(INVALID)?;
                s.v5 = v5;
                s.ws = matches!(i, 1 | 3 | 6);
                if p.tls {
                    assert_eq!(probe(&p, "").await,Err(crate::adapter::TLS_FAILED));
                    p.mqtt.as_mut().ok_or(INVALID)?.ca = ca.clone();
                }
                if i >= 5 {
                    assert!(probe(&p, "").await.is_err());
                    p.set_identity(&pem)?;
                    assert!(
                        !serde_json::to_string(&p)
                            .map_err(|_| INVALID)?
                            .contains("PRIVATE KEY")
                    );
                }
                eprintln!("v5={v5} transport={i}");
                probe(&p, "").await?;
                let mut session = start(&rt, p.clone(), Default::default(), None, || {});
                assert!(matches!(recv(&mut session).await?, Event::Ready));
                let filter = "lab/+/state";
                session
                    .actions
                    .send(Action::Subscribe(filter.into(), 2))
                    .await
                    .map_err(|_| LOST)?;
                assert!(matches!(
                    recv(&mut session).await?,
                    Event::Done(Ok(Receipt::Subscribed(2)))
                ));
                for q in 0..=2 {
                    let mut msg = Message {
                        topic: "lab/设备/state".into(),
                        body: vec![0xff, 0, 1, q],
                        qos: q,
                        ..Default::default()
                    };
                    if v5 {
                        msg.content_type = "test/binary".into();
                        msg.response = "lab/reply".into();
                        msg.correlation = vec![0, 255, q];
                        msg.properties.push(("k".into(), "v".into()));
                    }
                    session
                        .actions
                        .send(Action::Publish(msg.clone()))
                        .await
                        .map_err(|_| LOST)?;
                    let mut received = false;
                    let mut done = false;
                    for _ in 0..2 {
                        match recv(&mut session).await? {
                            Event::Done(Ok(r)) => {
                                assert_eq!(
                                    r,
                                    if q == 0 {
                                        Receipt::Sent
                                    } else {
                                        Receipt::Confirmed
                                    }
                                );
                                done = true;
                            }
                            Event::Message(m) => {
                                assert_eq!(m, msg);
                                received = true;
                            }
                            _ => return Err(INVALID),
                        }
                    }
                    assert!(received && done);
                }
                session
                    .actions
                    .send(Action::Unsubscribe(filter.into()))
                    .await
                    .map_err(|_| LOST)?;
                assert!(matches!(
                    recv(&mut session).await?,
                    Event::Done(Ok(Receipt::Removed))
                ));
                if i==0 {
                    let topic="lab/retained/state";
                    for value in [b"hello".as_slice(),b"".as_slice()] {
                        let message=Message{topic:topic.into(),body:value.to_vec(),retain:true,qos:1,..Default::default()};
                        session.actions.send(Action::Publish(message)).await.map_err(|_|LOST)?;
                        assert!(matches!(recv(&mut session).await?,Event::Done(Ok(Receipt::Confirmed))));
                        if !value.is_empty() {
                            session.actions.send(Action::Subscribe(topic.into(),1)).await.map_err(|_|LOST)?;
                            assert!(matches!(recv(&mut session).await?,Event::Done(Ok(Receipt::Subscribed(1)))));
                            assert!(matches!(recv(&mut session).await?,Event::Message(m) if m.retain && m.body==value));
                            session.actions.send(Action::Unsubscribe(topic.into())).await.map_err(|_|LOST)?;
                            assert!(matches!(recv(&mut session).await?,Event::Done(Ok(Receipt::Removed))));
                        }
                    }
                }
                drop(session);
                if p.tls {
                    p.mcp_access = true;
                    let publish = Action::Publish(Message {
                        topic: "lab/test/state".into(),
                        body: b"ok".to_vec(),
                        qos: 1,
                        ..Default::default()
                    });
                    p.protect = true;
                    assert!(once(&p, "", publish.clone(), None).await.is_err());
                    p.protect = false;
                    let sample = once(&p, "", Action::Subscribe(filter.into(), 0), None);
                    let send = async {
                        tokio::time::sleep(Duration::from_millis(450)).await;
                        once(&p, "", publish, None).await
                    };
                    let (r, w) = tokio::join!(sample, send);
                    w?;
                    assert_eq!(r?.ok_or(INVALID)?.body, b"ok");
                }
            }
            assert!(probe(&profile(ports[4]), "").await.is_err());
        }
        Ok::<_, &'static str>(())
    })?;
    Ok(())
}
