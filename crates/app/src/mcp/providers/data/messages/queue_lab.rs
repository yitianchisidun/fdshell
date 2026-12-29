//! Plaintext is explicit and loopback-only in these tests. Run mq/start.ps1
//! with the synthetic fdshell-demo P1/Q1 samples. RabbitMQ additionally needs
//! an empty, expiring queue named lab-<16 lowercase hex> in FDSHELL_SERVICE_FIXTURE.
use super::super::super::{TOOLS, Tool};
use super::*;

type Check<T = ()> = Result<T, Box<dyn std::error::Error>>;
const DEMO: &str = "fdshell-demo";

pub(super) fn profile(driver: &str, port: u16) -> Profile {
    let mut p = Profile::new(driver);
    p.id = 1;
    p.name = format!("loopback-{driver}");
    p.host = "127.0.0.1".into();
    p.port = port;
    p.tls = false;
    p.mcp_access = true;
    p.mcp_read_only = true;
    p
}

fn registered(kind: Kind) -> Check<&'static Tool> {
    let name = kind.tool().name;
    Ok(TOOLS.iter().find(|t| t.name == name).ok_or(name)?)
}

async fn run(p: &Profile, kind: Kind, input: Value) -> Check<Vec<Value>> {
    let tool = registered(kind)?;
    let line = tool.arguments(&input).ok_or(tool.name)?;
    assert!(tool.permitted(p, &line), "{}", tool.name);
    let raw = tool.execute(p.clone(), &line).await?;
    let rows: Vec<Value> = serde_json::from_str(&raw)?;
    eprintln!("{} {} rows={}", p.driver, tool.name, rows.len());
    Ok(rows)
}

async fn probe(p: &Profile, operation: Kind, args: Value) -> Check {
    let probe = registered(Kind::QueueProbe)?;
    assert_eq!(probe.name, "fdshell_queue_probe");
    assert!(p.valid() && p.mcp_unencrypted() && p.mcp_protected());
    assert_eq!(probe.execute(p.clone(), "{}").await?, "OK probe");
    let write = registered(operation)?;
    let line = write.arguments(&args).ok_or(write.name)?;
    let mut check = p.clone();
    for (protect, read_only) in [(false, true), (true, false)] {
        check.protect = protect;
        check.mcp_read_only = read_only;
        let desc = probe.describe(&check, "lab".into());
        assert_eq!(desc["transport"], "plaintext");
        assert_eq!(desc["readOnly"], true);
        let tools = desc["tools"].as_array().ok_or("tools")?;
        assert!(tools.iter().any(|t| t == probe.name));
        assert!(!tools.iter().any(|t| t == write.name));
        assert!(!write.permitted(&check, &line));
        assert_eq!(write.execute(check.clone(), &line).await, Err(FAILED));
    }
    // Prove that protection, rather than an invalid request, blocked each write.
    check.protect = false;
    assert!(write.permitted(&check, &line));
    check.mcp_access = false;
    assert_eq!(probe.execute(check, "{}").await, Err(FAILED));
    Ok(())
}

#[tokio::test]
#[ignore = "Only isolated loopback Kafka and RocketMQ, synthetic fdshell-demo"]
async fn plaintext_partition_reads() -> Check {
    for kafka in [true, false] {
        let (p, list, detail, publish, read) = if kafka {
            (
                profile("kafka", 19092),
                Kind::KafkaList,
                Kind::KafkaPartitions,
                Kind::KafkaPublish,
                Kind::KafkaRead,
            )
        } else {
            (
                profile("rocketmq", 19876),
                Kind::RocketList,
                Kind::RocketRoute,
                Kind::RocketPublish,
                Kind::RocketRead,
            )
        };
        let mut send =
            json!({"target":DEMO,"partition":"1","messageKey":"test","payload":"blocked"});
        let mut request = json!({"target":DEMO,"partition":"1","offset":"-1","limit":"1"});
        if kafka {
            request["includeHeaders"] = json!("true");
        } else {
            for args in [&mut send, &mut request] {
                args["broker"] = json!("local-broker");
                args["tags"] = json!("");
            }
        }
        probe(&p, publish, send).await?;
        let topics = run(&p, list, json!({})).await?;
        assert!(topics.iter().any(|r| r["Name"] == DEMO));
        let route = run(&p, detail, json!({"target":DEMO})).await?;
        assert!(route.iter().any(|r| r["Partition"] == 1));
        let rows = run(&p, read, request).await?;
        assert_eq!(rows.len(), 1);
        let row = &rows[0];
        assert!(row["Name"] == DEMO && row["Partition"] == 1);
        let body = STANDARD.decode(row["Body"].as_str().ok_or("missing wire body")?)?;
        let payload: Value = serde_json::from_slice(&body)?;
        if kafka {
            assert!(row["Kafka"].is_object());
            assert_eq!(payload["event"], "status");
        } else {
            assert_eq!(payload["message"], "hello");
        }
    }
    Ok(())
}

#[tokio::test]
#[ignore = "Isolated loopback RabbitMQ and disposable FDSHELL_SERVICE_FIXTURE only"]
async fn plaintext_rabbit_round_trip() -> Check {
    let name = std::env::var("FDSHELL_SERVICE_FIXTURE")?;
    let suffix = name.strip_prefix("lab-").ok_or("isolated queue required")?;
    assert!(suffix.len() == 16 && suffix.bytes().all(|v| v.is_ascii_hexdigit()));
    let mut p = profile("rabbitmq", 15673);
    p.user = "guest".into();
    p.management = "15674".into();
    p.set_password("guest")?;
    let send = json!({"exchange":"","target":name,"payload":"synthetic round trip"});
    probe(&p, Kind::RabbitPublish, send.clone()).await?;
    let queues = run(&p, Kind::RabbitList, json!({})).await?;
    assert!(queues.iter().any(|q| q["Name"] == name));
    let get = json!({"target":name,"limit":"1"});
    let requeue = registered(Kind::RabbitRequeue)?;
    assert!(!requeue.permitted(&p, &get.to_string()));
    p.protect = false;
    p.mcp_read_only = false;
    let published = run(&p, Kind::RabbitPublish, send).await?;
    assert_eq!(published.len(), 1);
    let missing = format!("{name}-missing");
    assert!(!queues.iter().any(|q| q["Name"] == missing));
    let publish = registered(Kind::RabbitPublish)?;
    let args = json!({"exchange":"","target":missing,"payload":"synthetic unroutable"});
    let line = publish.arguments(&args).ok_or(publish.name)?;
    assert!(publish.permitted(&p, &line));
    assert!(
        publish
            .execute(p.clone(), &line)
            .await
            .is_err_and(|e| e.starts_with("UNROUTABLE:"))
    );
    let received = run(&p, Kind::RabbitRequeue, get).await?;
    assert_eq!(received.len(), 1);
    assert_eq!(received[0]["Name"], name);
    assert_eq!(received[0]["Body"], STANDARD.encode("synthetic round trip"));
    Ok(())
}
