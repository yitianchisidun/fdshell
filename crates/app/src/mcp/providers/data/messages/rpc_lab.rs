//! Real tools/call requests, private journal and disposable loopback brokers only.
//! FDSHELL_MQ_RPC_FIXTURE must name an empty, dedicated RocketMQ topic, a Kafka
//! group with unrelated seed offsets, and *no* existing Kafka topic or AMQP object.
//! Discard the test services and their data directories after the run.
use super::*;
use crate::mcp::{consent, providers::sql_lab::Client};
use std::time::Duration;

type Check<T = ()> = Result<T, Box<dyn std::error::Error>>;

struct Lab {
    client: Client,
    connection: Value,
    target: u64,
}

impl Lab {
    async fn open(mut p: Profile) -> Check<Self> {
        p.protect = false;
        p.mcp_read_only = false;
        assert_eq!(p.host, "127.0.0.1");
        let mut client = Client::open()?;
        client.access.refresh(std::slice::from_ref(&p), |_| None);
        let listing = client.discover().await?;
        let connection = listing[0].clone();
        assert_eq!(connection["driver"], p.driver);
        let mut lab = Self {
            client,
            connection,
            target: p.id,
        };
        let (name, command, expected) = if p.driver == "mqtt" {
            ("fdshell_mqtt_inspect", json!("connect"), "CONNACK")
        } else {
            ("fdshell_queue_probe", json!({}), "OK probe")
        };
        assert_eq!(
            lab.invoke(name, command, Some(consent::options(&p)))
                .await?,
            expected
        );
        Ok(lab)
    }

    async fn invoke(
        &mut self,
        name: &str,
        command: Value,
        grant: Option<Vec<consent::Scope>>,
    ) -> Check<String> {
        assert!(
            self.connection["tools"]
                .as_array()
                .ok_or("tools")?
                .contains(&json!(name)),
            "{name}"
        );
        let args = json!({"connectionId":self.connection["connectionId"],"command":command});
        eprintln!("testing {name}");
        let result = self.client.call(name, args, grant, true).await?;
        let arg = if name == "fdshell_mqtt_inspect" {
            "connect"
        } else {
            "…"
        };
        self.client
            .audited(&format!("{name}({arg})"), self.target, true, "执行完成")?;
        Ok(result)
    }

    async fn call(&mut self, name: &str, command: Value) -> Check<String> {
        self.invoke(name, command, None).await
    }

    async fn rows(&mut self, name: &str, command: Value) -> Check<Vec<Value>> {
        Ok(serde_json::from_str(&self.call(name, command).await?)?)
    }
}

fn named(items: &[Value], name: &str) -> bool {
    items.iter().any(|row| row["Name"] == name)
}

fn fixture() -> Check<String> {
    let topic = std::env::var("FDSHELL_MQ_RPC_FIXTURE")?;
    let suffix = topic
        .strip_prefix("lab-")
        .ok_or("isolated service required")?;
    assert!(suffix.len() == 16 && suffix.bytes().all(|v| v.is_ascii_hexdigit()));
    Ok(topic)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "private Kafka with seed consumer group, FDSHELL_MQ_RPC_FIXTURE"]
async fn isolated_kafka_rpc() -> Check {
    let topic = fixture()?;
    let mut c = Lab::open(queue_lab::profile("kafka", 19092)).await?;
    let brokers = c.rows("fdshell_kafka_brokers", json!({})).await?;
    assert!(named(&brokers, "127.0.0.1:19092"));
    let groups = c.rows("fdshell_kafka_groups", json!({})).await?;
    assert!(named(&groups, &topic));
    assert!(!named(
        &c.rows("fdshell_kafka_list", json!({})).await?,
        &topic
    ));
    let create = json!({"target":topic,"partitions":"2","confirmTarget":topic});
    assert_eq!(c.call("fdshell_kafka_create", create).await?, "OK create");
    let parts = c
        .rows("fdshell_kafka_detail", json!({"target":topic}))
        .await?;
    assert_eq!(parts.len(), 2);
    assert!(
        parts
            .iter()
            .all(|r| r["Metrics"]["End"] == 0 && r["Metrics"]["Start"] == 0)
    );
    let publish = json!({"target":topic,"partition":"1","messageKey":"/wA=","keyEncoding":"base64",
        "payload":"AQI=","encoding":"base64","headers":r#"[["x",null],["x",""],["x","/wA="]]"#});
    let sent = c.rows("fdshell_kafka_publish", publish).await?;
    assert_eq!(sent[0]["Offset"], 0);
    assert_eq!(sent[0]["Partition"], 1);
    assert!(sent[0].get("Kafka").is_none());
    let lag = json!({"target":topic,"group":topic});
    let before = c.rows("fdshell_kafka_lag", lag.clone()).await?;
    assert!(before.iter().any(|r| r["Partition"] == 1
        && r["Metrics"]["End"] == 1
        && r["Metrics"]["Committed"] == -1));
    let read =
        json!({"target":topic,"partition":"1","offset":"0","limit":"1","includeHeaders":"true"});
    let rows = c.rows("fdshell_kafka_read", read).await?;
    assert_eq!(rows[0]["Body"], "AQI=");
    assert_eq!(
        rows[0]["Kafka"],
        json!({"Key":"/wA=","Headers":[
        {"Name":"eA==","Value":null},{"Name":"eA==","Value":""},{"Name":"eA==","Value":"/wA="}]})
    );
    let other = json!({"target":topic,"partition":"1","messageKey":"other","payload":"other",
        "headers":r#"[["x","/wA="],["x",null]]"#});
    let sent = c.rows("fdshell_kafka_publish", other).await?;
    assert_eq!(sent[0]["Offset"], 1);
    let before = c.rows("fdshell_kafka_lag", lag.clone()).await?;
    let mut filter = json!({"target":topic,"partition":"1","offset":"0","limit":"2",
        "headers":r#"[["x",null],["x","/wA="]]"#});
    let rows = c.rows("fdshell_kafka_read", filter.clone()).await?;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["Offset"], 0);
    assert!(rows[0].get("Kafka").is_none());
    filter["messageKey"] = json!("/wA=");
    filter["keyEncoding"] = json!("base64");
    assert_eq!(c.rows("fdshell_kafka_read", filter.clone()).await?, rows);
    filter["keyEncoding"] = json!("utf8");
    assert!(c.rows("fdshell_kafka_read", filter).await?.is_empty());
    let second =
        json!({"target":topic,"partition":"1","offset":"0","limit":"1","messageKey":"other"});
    assert!(c.rows("fdshell_kafka_read", second).await?.is_empty());
    let mut progress = json!({"target":topic,"partition":"1","offset":"0","limit":"2",
        "filterText":"missing","metadataOnly":"true","withProgress":"true"});
    let page: Value = serde_json::from_str(&c.call("fdshell_kafka_read", progress.clone()).await?)?;
    assert_eq!(page, json!({"rows":[],"scanned":2,"nextOffset":"2"}));
    progress["filterText"] = json!("the");
    let hit: Value = serde_json::from_str(&c.call("fdshell_kafka_read", progress).await?)?;
    assert_eq!(hit["rows"][0]["Offset"], 1);
    assert_eq!(hit["rows"][0]["BodyBytes"], 5);
    assert!(hit["rows"][0].get("Body").is_none());
    assert_eq!(before, c.rows("fdshell_kafka_lag", lag).await?);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "private RocketMQ Remoting with empty topic, FDSHELL_MQ_RPC_FIXTURE"]
async fn isolated_rocketmq_rpc() -> Check {
    let topic = fixture()?;
    let mut c = Lab::open(queue_lab::profile("rocketmq", 19876)).await?;
    assert!(named(
        &c.rows("fdshell_rocketmq_list", json!({})).await?,
        &topic
    ));
    let route = c
        .rows("fdshell_rocketmq_detail", json!({"target":topic}))
        .await?;
    assert!(
        route
            .iter()
            .any(|r| r["Key"] == "local-broker" && r["Partition"] == 1)
    );
    let lag = json!({"target":topic,"broker":"local-broker","partition":"1","group":topic});
    let empty = c.rows("fdshell_rocketmq_lag", lag.clone()).await?;
    assert_eq!(empty[0]["Metrics"]["End"], 0);
    let send = json!({"target":topic,"broker":"local-broker","partition":"1",
        "messageKey":"event","tags":"green","payload":"hello"});
    let sent = c.rows("fdshell_rocketmq_publish", send).await?;
    assert_eq!(sent[0]["Offset"], 0);
    assert!(!sent[0]["Info"].as_str().ok_or("message id")?.is_empty());
    let read = json!({"target":topic,"broker":"local-broker","partition":"1","offset":"0",
        "limit":"1","tags":"green","messageKey":"event"});
    let rows = c.rows("fdshell_rocketmq_read", read.clone()).await?;
    assert_eq!(rows[0]["Body"], STANDARD.encode("hello"));
    assert_eq!(rows[0]["Key"], "event");
    assert_eq!(rows[0]["Info"], "green");
    let mut filtered = read;
    filtered["filterText"] = json!("ell");
    filtered["withProgress"] = json!("true");
    let page: Value = serde_json::from_str(&c.call("fdshell_rocketmq_read", filtered).await?)?;
    assert_eq!(page, json!({"rows":rows,"scanned":1,"nextOffset":"1"}));
    let after = c.rows("fdshell_rocketmq_lag", lag).await?;
    assert_eq!(after[0]["Metrics"]["End"], 1);
    assert_eq!(
        after[0]["Metrics"]["Committed"],
        empty[0]["Metrics"]["Committed"]
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "private RabbitMQ + management, FDSHELL_MQ_RPC_FIXTURE"]
async fn isolated_rabbitmq_rpc() -> Check {
    let queue = fixture()?;
    let exchange = format!("{queue}-x");
    let mut p = queue_lab::profile("rabbitmq", 15673);
    p.user = "guest".into();
    p.management = "15674".into();
    p.set_password("guest")?;
    let mut c = Lab::open(p).await?;
    assert!(!named(
        &c.rows("fdshell_rabbitmq_list", json!({})).await?,
        &queue
    ));
    assert!(!named(
        &c.rows("fdshell_rabbitmq_exchanges", json!({})).await?,
        &exchange
    ));
    let declare = json!({"target":queue,"confirmTarget":queue});
    assert_eq!(
        c.call("fdshell_rabbitmq_declare", declare.clone()).await?,
        "OK declare"
    );
    let create = json!({"target":exchange,"confirmTarget":exchange,"exchangeType":"direct"});
    assert_eq!(
        c.call("fdshell_rabbitmq_exchange", create).await?,
        "OK exchange"
    );
    let bind =
        json!({"target":queue,"confirmTarget":queue,"exchange":exchange,"routingKey":"event"});
    assert_eq!(c.call("fdshell_rabbitmq_bind", bind).await?, "OK bind");
    let links = c.rows("fdshell_rabbitmq_bindings", json!({})).await?;
    let path = format!("{exchange} → {queue}");
    let selection = json!({"offset":"0","filterText":exchange});
    let page: Value = serde_json::from_str(&c.call("fdshell_rabbitmq_bindings", selection).await?)?;
    assert_eq!(page["rows"][0]["Name"], path);
    assert!(page["nextOffset"].is_null());
    assert!(
        links
            .iter()
            .any(|r| r["Name"] == path && r["Info"] == "event")
    );
    let send = json!({"exchange":exchange,"target":"event","payload":"hello"});
    let sent = c.rows("fdshell_rabbitmq_publish", send).await?;
    assert_eq!(sent[0]["Key"], "event");
    let read = json!({"target":queue,"limit":"1"});
    let received = c.rows("fdshell_rabbitmq_requeue", read.clone()).await?;
    assert_eq!(received[0]["Body"], STANDARD.encode("hello"));
    assert_eq!(received[0]["Info"], exchange);
    let ack = c.rows("fdshell_rabbitmq_ack", declare).await?;
    assert_eq!(ack[0]["Body"], received[0]["Body"]);
    assert!(c.rows("fdshell_rabbitmq_requeue", read).await?.is_empty());
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "only a fresh loopback Mosquitto from scripts/test_mqtt.py"]
async fn isolated_mqtt_rpc() -> Check {
    let ports = std::env::var("FDSHELL_MQTT_PORTS")?;
    let tls = ports.split(',').nth(2).ok_or("TLS listener")?.parse()?;
    let mut p = queue_lab::profile("mqtt", tls);
    p.tls = true;
    p.mqtt.as_mut().ok_or("MQTT settings")?.ca =
        std::fs::read_to_string(std::env::var("FDSHELL_TEST_CA")?)?;
    let mut writer = Lab::open(p.clone()).await?;
    let mut reader = Lab::open(p).await?;
    let retain = json!({"topic":"rpc-messages/m","confirmTopic":"rpc-messages/m","payload":"ff00","encoding":"hex",
        "qos":"2","contentType":"application/octet-stream","properties":r#"[["k","a"],["k","b"]]"#});
    assert_eq!(
        writer.call("fdshell_mqtt_retain", retain).await?,
        "BROKER_ACK"
    );
    let read = json!({"filter":"rpc-messages/m","qos":"2","includeProperties":"true"});
    let result: Value = serde_json::from_str(&reader.call("fdshell_mqtt_subscribe", read).await?)?;
    assert_eq!(result["payload"], "/wA=");
    assert_eq!(result["properties"], json!([["k", "a"], ["k", "b"]]));
    assert_eq!(result["retained"], true);
    let metadata = json!({"filter":"rpc-messages/m","metadataOnly":"true"});
    let info: Value =
        serde_json::from_str(&reader.call("fdshell_mqtt_subscribe", metadata).await?)?;
    assert_eq!(info["payloadBytes"], 2);
    assert_eq!(info["retained"], true);
    assert!(info.get("payload").is_none() && info.get("properties").is_none());
    let clear = json!({"topic":"rpc-messages/m","confirmTopic":"rpc-messages/m","qos":"1"});
    assert_eq!(
        writer.call("fdshell_mqtt_clear_retained", clear).await?,
        "BROKER_ACK"
    );
    let shared = reader.call(
        "fdshell_mqtt_shared",
        json!({"filter":"rpc-messages/+","group":"lab","qos":"1"}),
    );
    let publish = async {
        tokio::time::sleep(Duration::from_millis(500)).await;
        writer
            .call(
                "fdshell_mqtt_publish",
                json!({"topic":"rpc-messages/m","qos":"1","payload":"live"}),
            )
            .await
    };
    let (receive, send) = tokio::join!(shared, publish);
    assert_eq!(send?, "BROKER_ACK");
    assert_eq!(serde_json::from_str::<Value>(&receive?)?["payload"], "live");
    Ok(())
}
