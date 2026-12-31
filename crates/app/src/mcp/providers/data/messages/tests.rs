use super::*;
use crate::mcp::{consent, detail};

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[test]
fn mutations_need_writable_profile_and_matching_target_on_both_transports() -> TestResult {
    for (kind, driver, input) in [
        (
            Kind::KafkaCreate,
            "kafka",
            json!({"target":"jobs","partitions":"3","confirmTarget":"jobs"}),
        ),
        (
            Kind::RabbitDeclare,
            "rabbitmq",
            json!({"target":"jobs","confirmTarget":"jobs"}),
        ),
        (
            Kind::RabbitExchange,
            "rabbitmq",
            json!({"target":"jobs","exchangeType":"direct","confirmTarget":"jobs"}),
        ),
        (
            Kind::RabbitBind,
            "rabbitmq",
            json!({"target":"jobs","exchange":"alerts","routingKey":"a","confirmTarget":"jobs"}),
        ),
        (
            Kind::RabbitAck,
            "rabbitmq",
            json!({"target":"jobs","confirmTarget":"jobs"}),
        ),
        (Kind::Shared, "mqtt", json!({"group":"g","filter":"a/+"})),
        (
            Kind::Retain,
            "mqtt",
            json!({"topic":"jobs","confirmTopic":"jobs","payload":"x","qos":"1"}),
        ),
        (
            Kind::ClearRetained,
            "mqtt",
            json!({"topic":"jobs","confirmTopic":"jobs","qos":"2"}),
        ),
    ] {
        let tool = kind.tool();
        let line = input.to_string();
        let mut p = Profile::new(driver);
        p.mcp_access = true;
        let scope = consent::scope(&tool, &line).ok_or(tool.name)?;
        assert!(!scope.read() && !tool.read_only && !tool.permitted(&p, &line));
        assert!(!consent::options(&p).contains(&scope));
        p.protect = false;
        p.mcp_read_only = true;
        assert!(!tool.permitted(&p, &line));
        p.mcp_read_only = false;
        assert!(tool.permitted(&p, &line), "{}", tool.name);
        assert!(consent::options(&p).contains(&scope));
        let mut changed = input;
        if matches!(kind, Kind::Shared) {
            changed["group"] = json!("a/b");
        } else if changed.get("topic").is_some() {
            changed["topic"] = json!("new");
        } else {
            changed["target"] = json!("new");
        }
        assert!(!tool.permitted(&p, &changed.to_string()));
        p.tls = false;
        assert!(tool.permitted(&p, &line));
        p.mcp_read_only = true;
        assert!(!tool.permitted(&p, &line));
        p.mcp_read_only = false;
        p.tls = true;
        p.mcp_access = false;
        assert!(!tool.permitted(&p, &line));
    }
    for driver in ["kafka", "rabbitmq", "rocketmq"] {
        let mut p = Profile::new(driver);
        p.mcp_access = true;
        assert!(Kind::QueueProbe.tool().permitted(&p, "{}"));
        p.tls = false;
        assert!(Kind::QueueProbe.tool().permitted(&p, "{}"));
    }
    Ok(())
}

#[test]
fn message_schemas_describe_protocol_limits_without_affecting_other_tools() {
    let create = Kind::KafkaCreate.schema();
    let props = &create["properties"];
    assert_eq!(props["target"]["maxLength"], 249);
    assert_eq!(props["target"], props["confirmTarget"]);
    for reserved in queue::KAFKA_INTERNAL {
        assert!(
            props["target"]["not"]["enum"]
                .as_array()
                .is_some_and(|a| a.contains(&json!(reserved)))
        );
        assert!(
            Kind::KafkaPartitions
                .parse(&json!({"target":reserved}).to_string())
                .is_some()
        );
    }
    for name in [
        ".",
        "..",
        "net/q",
        "消息",
        "queue a",
        &"x".repeat(250),
        "__share_group_state",
    ] {
        let create = json!({"target":name,"confirmTarget":name,"partitions":"1"});
        let send = json!({"target":name,"partition":"0","messageKey":"","payload":"ok"});
        assert!(Kind::KafkaCreate.parse(&create.to_string()).is_none());
        assert!(Kind::KafkaPublish.parse(&send.to_string()).is_none());
    }
    assert!(queue::kafka_topic(&"a".repeat(249)));
    assert!(queue::kafka_topic("..."));
    assert_eq!(
        Kind::RabbitPublish.schema()["properties"]["target"]["maxLength"],
        255
    );
    assert_eq!(
        Kind::RocketPublish.schema()["properties"]["target"]["maxLength"],
        512
    );
    assert_eq!(
        Kind::Shared.schema()["properties"]["group"]["pattern"],
        "^[^/+#]+$"
    );
    assert_eq!(
        Kind::ClearRetained.schema()["properties"]["qos"]["enum"],
        json!(["1", "2"])
    );
    assert_eq!(
        Kind::Retain.schema()["properties"]["correlationBase64"]["contentEncoding"],
        "base64"
    );
    assert_eq!(
        Kind::KafkaRead.schema()["properties"]["limit"],
        Kind::RabbitRequeue.schema()["properties"]["limit"]
    );
    let mut other = Kind::DockerList.schema()["properties"].clone();
    let expected = other.clone();
    schema(Kind::DockerList, &mut other);
    assert_eq!(other, expected);
}

#[test]
fn queue_request_limits_routes_and_timestamps() -> TestResult {
    let parse = |kind: Kind, op: &str, v: Value| request(kind, op, &kind.parse(&v.to_string())?);
    let create = |name: &str, count: &str| {
        parse(
            Kind::KafkaCreate,
            "create",
            json!({"target":name,"confirmTarget":name,"partitions":count}),
        )
    };
    assert_eq!(create("jobs", "256").ok_or("create")?.partition, 256);
    assert!(create("jobs", "257").is_none() && create("jobs", "0").is_none());
    assert!(create("__transaction_state", "3").is_none());
    let read = json!({"target":"events","partition":"2","offset":"-1","timestamp":"1735040123456","limit":"7"});
    let k = parse(Kind::KafkaRead, "read", read.clone()).ok_or("kafka")?;
    assert_eq!(
        (k.timestamp, k.partition, k.offset, k.limit),
        (1735040123456, 2, -1, 7)
    );
    for (field, value) in [
        ("partition", "-0"),
        ("partition", "2147483648"),
        ("timestamp", "0"),
        ("offset", "1"),
        ("limit", "101"),
        ("includeHeaders", "sometimes"),
    ] {
        let mut invalid = read.clone();
        invalid[field] = json!(value);
        assert!(parse(Kind::KafkaRead, "read", invalid).is_none());
    }
    let mut rocket = read;
    rocket["messageKey"] = json!("event-3");
    rocket["broker"] = json!("a");
    rocket["tags"] = json!("red || blue");
    let r = parse(Kind::RocketRead, "read", rocket).ok_or("rocket")?;
    assert_eq!(r.timestamp, k.timestamp);
    assert_eq!(r.key, "event-3");
    assert_eq!(r.tags, "red || blue");
    let mut input = json!({"target":"jobs","confirmTarget":"jobs"});
    let ack = parse(Kind::RabbitAck, "ack", input.clone()).ok_or("ack")?;
    assert_eq!((ack.limit, ack.ack_limit), (1, Some(LIMIT)));
    input["limit"] = json!("2");
    assert!(parse(Kind::RabbitAck, "ack", input).is_none());
    let bind = |key: &str| {
        parse(
            Kind::RabbitBind,
            "bind",
            json!({"target":"jobs","confirmTarget":"jobs","exchange":"news","routingKey":key}),
        )
    };
    assert_eq!(bind("x.*").ok_or("bind")?.key, "x.*");
    assert!(bind(&"名".repeat(86)).is_none());
    let exchange = |name: &str| {
        parse(
            Kind::RabbitExchange,
            "exchange",
            json!({"target":"jobs","confirmTarget":"jobs","exchangeType":name}),
        )
    };
    assert_eq!(exchange("fanout").ok_or("exchange")?.key, "fanout");
    assert!(exchange("unknown").is_none());
    Ok(())
}

#[test]
fn kafka_batch_filters_distinguish_omitted_null_and_empty_without_leaking_fields() -> TestResult {
    let read = |extra: Value| -> Option<Value> {
        let mut args = json!({"target":"events","partition":"0","offset":"-1","limit":"2"});
        args.as_object_mut()?.extend(extra.as_object()?.clone());
        Kind::KafkaRead.parse(&args.to_string())
    };
    let sample = |key: Option<&str>, offset| -> Result<queue::Item, &'static str> {
        let headers = r#"[["x",null],["x",""],["x",null]]"#;
        let mut fields = kafka_fields(&json!({"headers":headers})).ok_or("fields")?;
        fields.key = key.map(str::to_owned);
        Ok(queue::Item {
            kafka: Some(fields),
            key: "truncated".into(),
            offset,
            ..Default::default()
        })
    };
    let batch = vec![
        sample(None, 0)?,
        sample(Some(""), 1)?,
        sample(Some("AAE="), 2)?,
    ];
    for (filter, offsets) in [
        (json!({}), vec![0, 1, 2]),
        (json!({"messageKey":""}), vec![0]),
        (json!({"messageKey":"","keyEncoding":"base64"}), vec![1]),
        (json!({"messageKey":"AAE=","keyEncoding":"base64"}), vec![2]),
        (json!({"messageKey":"truncated"}), vec![]),
        (
            json!({"headers":r#"[["x",null],["x",null]]"#}),
            vec![0, 1, 2],
        ),
        (json!({"headers":r#"[["x",""],["x",""]]"#}), vec![]),
        (json!({"headers":r#"[["X",null]]"#}), vec![]),
    ] {
        let mut items = batch.clone();
        let args = read(filter).ok_or("read arguments")?;
        filter_kafka(&mut items, &args)?;
        assert_eq!(items.iter().map(|r| r.offset).collect::<Vec<_>>(), offsets);
        assert!(
            request(Kind::KafkaRead, "read", &args)
                .ok_or("request")?
                .key
                .is_empty()
        );
    }
    for invalid in [
        json!({"keyEncoding":"base64"}),
        json!({"messageKey":"!","keyEncoding":"base64"}),
        json!({"keyEncoding":"hex","messageKey":"AA"}),
        json!({"headers":"[]"}),
        json!({"headers":r#"[["x","!"]]"#}),
        json!({"headers":[]}),
    ] {
        assert!(read(invalid).is_none());
    }
    let args = read(json!({"messageKey":"private-key","headers":r#"[["private-header","AAE="]]"#}))
        .ok_or("args")?;
    let line = args.to_string();
    let summary = detail::describe("fdshell_kafka_read", &line);
    assert!(!summary.contains("private") && !summary.contains("AAE="));
    assert_eq!(Kind::KafkaRead.audit(&line), Some("fdshell_kafka_read(…)"));
    assert!(Kind::KafkaRead.schema()["properties"]["headers"]["description"].is_string());
    let mut batch = batch;
    batch[0].body = Some("x".repeat(LIMIT + 1));
    filter_kafka(&mut batch, &args)?;
    assert_eq!(read::queue_result(Kind::KafkaRead, batch, &args)?, "[]");
    Ok(())
}

#[test]
fn kafka_preserves_binary_null_empty_and_order_only_on_request() -> TestResult {
    let input = json!({"target":"orders","partition":"0","encoding":"base64","payload":"/wA=",
        "messageKey":"AQI=","keyEncoding":"base64","headers":r#"[["secretname",null],["x",""],["x","/w=="]]"#});
    let line = input.to_string();
    let args = Kind::KafkaPublish.parse(&line).ok_or("arguments")?;
    let r = request(Kind::KafkaPublish, "publish", &args).ok_or("record")?;
    assert!(r.binary && r.key.is_empty() && r.payload == "/wA=");
    let item = queue::Item {
        kafka: r.kafka,
        ..Default::default()
    };
    let hidden = read::queue_result(Kind::KafkaRead, vec![item.clone()], &json!({}))?;
    assert!(!hidden.contains("Kafka") && !hidden.contains("AQI="));
    let output: Value = serde_json::from_str(&read::queue_result(
        Kind::KafkaRead,
        vec![item],
        &json!({"includeHeaders":"true"}),
    )?)?;
    let kafka = &output[0]["Kafka"];
    assert_eq!(kafka["Key"], "AQI=");
    assert_eq!(
        kafka["Headers"],
        json!([
            {"Name":STANDARD.encode("secretname"),"Value":null},
            {"Name":"eA==","Value":""},
            {"Name":"eA==","Value":"/w=="}
        ])
    );
    let detail = detail::describe("fdshell_kafka_publish", &line);
    for secret in ["AQI=", "secretname", "/wA=", "/w=="] {
        assert!(!detail.contains(secret));
    }
    for (field, value) in [
        ("payload", "IA=="),
        ("payload", "_"),
        ("headers", r#"[["x","abc"]]"#),
        ("messageKey", "!"),
        ("encoding", "unknown"),
    ] {
        let mut bad = input.clone();
        bad[field] = json!(value);
        assert!(Kind::KafkaPublish.parse(&bad.to_string()).is_none());
    }
    assert_eq!(
        read::queue_result(
            Kind::KafkaRead,
            vec![queue::Item {
                body: Some("B".repeat(LIMIT)),
                ..Default::default()
            }],
            &json!({})
        ),
        Err(LARGE)
    );
    Ok(())
}

#[test]
fn mqtt_rejects_implicit_clear_and_masks_private_properties() -> TestResult {
    let input = json!({"topic":"a","confirmTopic":"a","qos":"2","payload":"ff 00","encoding":"hex","properties":r#"[["x","private"],["x","second"]]"#,"correlationBase64":"AAE=","responseTopic":"reply","contentType":"text/test","expiry":"15"});
    let line = input.to_string();
    let args = Kind::Retain.parse(&line).ok_or("arguments")?;
    let Action::Publish(m) = mqtt_action(Kind::Retain, &args).ok_or("publish")? else {
        return Err("action".into());
    };
    assert!(m.retain && m.qos == 2 && m.body == [255, 0] && m.correlation == [0, 1]);
    let hidden = sample(m.clone(), &json!({}))?;
    assert!(!hidden.contains("private"));
    let visible: Value = serde_json::from_str(&sample(m, &json!({"includeProperties":"true"}))?)?;
    assert_eq!(
        visible["properties"],
        json!([["x", "private"], ["x", "second"]])
    );
    assert_eq!(visible["payload"], "/wA=");
    let audit = detail::describe("fdshell_mqtt_retain", &line);
    assert!(!audit.contains("private") && !audit.contains("AAE=") && !audit.contains("ff 00"));
    for (field, value) in [
        ("qos", "3"),
        ("responseTopic", "a/#"),
        ("properties", "{}"),
        ("expiry", "4294967296"),
        ("expiry", "0"),
        ("payload", "20"),
        ("payload", "gg"),
        ("payload", ""),
        ("correlationBase64", "*"),
    ] {
        let mut bad = input.clone();
        bad[field] = json!(value);
        assert!(Kind::Retain.parse(&bad.to_string()).is_none());
    }
    assert!(Kind::ClearRetained.parse(&line).is_none());
    assert!(Kind::Publish.parse(&line).is_none());
    assert!(
        Kind::Subscribe
            .parse(r#"{"filter":"$share/g/a"}"#)
            .is_none()
    );
    Ok(())
}

#[tokio::test]
#[ignore = "only a fresh loopback Mosquitto from scripts/test_mqtt.py"]
async fn local_broker() -> TestResult {
    for tls in [true, false] {
        exercise_broker(tls).await?;
    }
    Ok(())
}
async fn exercise_broker(tls: bool) -> TestResult {
    let ports = std::env::var("FDSHELL_MQTT_PORTS")?;
    let mut p = Profile::new("mqtt");
    p.name = "mcp-messages".into();
    p.host = "127.0.0.1".into();
    p.tls = tls;
    p.port = ports
        .split(',')
        .nth(if tls { 2 } else { 0 })
        .ok_or("listener")?
        .parse()?;
    p.mcp_access = true;
    p.protect = false;
    if tls {
        p.mqtt.as_mut().ok_or("mqtt")?.ca =
            std::fs::read_to_string(std::env::var("FDSHELL_TEST_CA")?)?;
    }
    let probe = super::super::super::TOOLS
        .iter()
        .find(|t| t.name == "fdshell_mqtt_inspect")
        .ok_or("inspect")?;
    assert_eq!(probe.execute(p.clone(), "connect").await?, "CONNACK");
    if tls {
        let mut wrong = p.clone();
        wrong.mqtt.as_mut().ok_or("mqtt")?.ca.clear();
        assert!(
            probe
                .execute(wrong, "connect")
                .await
                .is_err_and(|e| e.starts_with("BROKER_TLS_FAILED:"))
        );
    }
    let send=json!({"topic":"mcp/test","confirmTopic":"mcp/test","payload":"/wA=","encoding":"base64","qos":"2",
        "properties":r#"[["color","red"],["color","blue"]]"#,"responseTopic":"mcp/response",
        "correlationBase64":"AAE=","contentType":"application/octet-stream","expiry":"90"}).to_string();
    let read = r#"{"filter":"mcp/test","qos":"2","includeProperties":"true"}"#;
    assert_eq!(
        Kind::Retain.tool().execute(p.clone(), &send).await?,
        "BROKER_ACK"
    );
    let reply: Value =
        serde_json::from_str(&Kind::Subscribe.tool().execute(p.clone(), read).await?)?;
    assert_eq!(reply["payload"], "/wA=");
    assert_eq!(reply["encoding"], "base64");
    assert_eq!(reply["qos"], 2);
    assert_eq!(reply["retained"], true);
    assert_eq!(reply["correlationBase64"], "AAE=");
    assert_eq!(reply["responseTopic"], "mcp/response");
    assert_eq!(reply["contentType"], "application/octet-stream");
    assert_eq!(
        reply["properties"],
        json!([["color", "red"], ["color", "blue"]])
    );
    let clear = r#"{"topic":"mcp/test","confirmTopic":"mcp/test","qos":"1"}"#;
    assert_eq!(
        Kind::ClearRetained.tool().execute(p.clone(), clear).await?,
        "BROKER_ACK"
    );
    let publish = Kind::Publish.tool();
    let receive = Kind::Shared.tool();
    let shared = receive.execute(
        p.clone(),
        r#"{"group":"fixtures","filter":"mcp/+","qos":"1"}"#,
    );
    let write = async {
        tokio::time::sleep(std::time::Duration::from_millis(450)).await;
        publish
            .execute(
                p.clone(),
                r#"{"topic":"mcp/test","payload":"new","qos":"0"}"#,
            )
            .await
    };
    let (message, sent) = tokio::join!(shared, write);
    assert_eq!(sent?, "SENT_NO_ACK");
    let delivered: Value = serde_json::from_str(&message?)?;
    assert_eq!(delivered["payload"], "new");
    assert!(
        Kind::Subscribe
            .tool()
            .execute(p.clone(), read)
            .await
            .is_err_and(|e| e.starts_with("NO_MESSAGE"))
    );
    p.mqtt.as_mut().ok_or("mqtt")?.v5 = false;
    assert!(!Kind::Shared.tool().eligible(&p));
    assert!(
        Kind::Retain
            .tool()
            .execute(p, &send)
            .await
            .is_err_and(|e| e.starts_with("MQTT_5_REQUIRED"))
    );
    Ok(())
}

#[tokio::test]
async fn sampling_requires_matching_suback_and_keeps_early_publish() -> TestResult {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;
    // Deliberately limited to short, local MQTT 5 packets.
    async fn exercise(
        ack: Option<u8>,
    ) -> Result<Result<String, &'static str>, Box<dyn std::error::Error>> {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
        let mut p = Profile::new("mqtt");
        p.name = "sample".into();
        p.host = "127.0.0.1".into();
        p.port = listener.local_addr()?.port();
        p.tls = false;
        p.mcp_access = true;
        p.protect = false;
        let broker = async move {
            let (mut stream, _) = listener.accept().await?;
            assert_eq!(stream.read_u8().await?, 0x10);
            let n = stream.read_u8().await?;
            assert!(n < 128);
            let mut body = vec![0; n as usize];
            stream.read_exact(&mut body).await?;
            stream.write_all(&[0x20, 3, 0, 0, 0]).await?;
            assert_eq!(stream.read_u8().await?, 0x82);
            let n = stream.read_u8().await?;
            assert!((4..128).contains(&n));
            let mut body = vec![0; n as usize];
            stream.read_exact(&mut body).await?;
            stream.write_all(&[0x30, 5, 0, 1, b'a', 0, b'x']).await?;
            if let Some(code) = ack {
                stream
                    .write_all(&[0x90, 4, body[0], body[1], 0, code])
                    .await?;
            }
            let _ = stream.read_u8().await;
            Ok::<(), std::io::Error>(())
        };
        let tool = Kind::Subscribe.tool();
        let (server, reply) = tokio::time::timeout(std::time::Duration::from_secs(8), async {
            tokio::join!(broker, tool.execute(p, r#"{"filter":"a","qos":"0"}"#))
        })
        .await?;
        server?;
        Ok(reply)
    }
    assert_eq!(
        serde_json::from_str::<Value>(&exercise(Some(0)).await??)?["payload"],
        "x"
    );
    assert_eq!(exercise(Some(0x87)).await?, Err("BROKER_DENIED"));
    assert!(
        exercise(None)
            .await?
            .is_err_and(|e| e.starts_with("SUBSCRIBE_TIMEOUT:"))
    );
    Ok(())
}

#[test]
fn queue_diagnostics_preserve_confirmed_replies_and_uncertain_writes() {
    for (error, write, code) in [
        (queue::ROUTING, true, "UNROUTABLE:"),
        (queue::DENIED, true, "BROKER_DENIED:"),
        (queue::UNSUPPORTED, false, "PROXY_UNSUPPORTED:"),
        (queue::MANAGEMENT, false, "MANAGEMENT_UNAVAILABLE:"),
        (queue::READ_TIMEOUT, false, "BROKER_TIMEOUT:"),
        (crate::adapter::TLS_FAILED, false, "BROKER_TLS_FAILED:"),
        (queue::NETWORK, false, "BROKER_CONNECTION_FAILED:"),
    ] {
        assert!(queue_error(error, write).starts_with(code));
    }
    assert_eq!(queue_error(queue::READ_TIMEOUT, true), UNKNOWN);
    assert_eq!(queue_error(crate::adapter::TLS_FAILED, true), UNKNOWN);
    assert_eq!(queue_error(queue::NETWORK, true), UNKNOWN);
    assert_eq!(queue_error("sensitive internal error", true), UNKNOWN);
    assert_eq!(queue_error("sensitive internal error", false), FAILED);
}
