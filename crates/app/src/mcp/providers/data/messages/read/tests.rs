use super::*;
use crate::mcp::detail;

type Check = Result<(), Box<dyn std::error::Error>>;

#[test]
fn resource_pages_filter_before_slicing_and_keep_broker_request_unchanged() -> Check {
    use Kind::*;
    for (kind, required) in [
        (KafkaList, json!({})),
        (KafkaBrokers, json!({})),
        (KafkaGroups, json!({})),
        (KafkaPartitions, json!({"target":"events"})),
        (KafkaLag, json!({"target":"events","group":"monitor"})),
        (RocketList, json!({})),
        (RocketRoute, json!({"target":"events"})),
        (RabbitList, json!({})),
        (RabbitExchanges, json!({})),
        (RabbitBindings, json!({})),
    ] {
        let mut args = required;
        let tool = kind.tool();
        assert!(kind.parse(&args.to_string()).is_some());
        args["offset"] = json!("3");
        args["filterText"] = json!("needle");
        let line = args.to_string();
        let parsed = kind.parse(&line).ok_or(tool.name)?;
        assert_eq!(request(kind, "list", &parsed).ok_or("request")?.offset, -1);
        assert!(tool.read_only && kind.schema()["properties"]["offset"].is_object());
        assert!(!detail::describe(tool.name, &line).contains("needle"));
    }
    for offset in ["-1", "+1", "00", "1.0", "1000000000"] {
        assert!(
            KafkaList
                .parse(&json!({"offset":offset}).to_string())
                .is_none()
        );
    }
    for filter in ["", " ", "a\n", &"账".repeat(86)] {
        assert!(
            RabbitList
                .parse(&json!({"filterText":filter}).to_string())
                .is_none()
        );
    }
    let mut items = (0..140)
        .rev()
        .map(|n| Item {
            name: format!("q{n:03}"),
            key: if n % 2 == 0 {
                "blue".into()
            } else {
                String::new()
            },
            info: if n % 2 == 1 {
                "blue".into()
            } else {
                String::new()
            },
            ..Default::default()
        })
        .collect::<Vec<_>>();
    items.push(Item {
        name: "Blue".into(),
        ..Default::default()
    });
    assert!(queue_result(RabbitList, items.clone(), &json!({})).is_err());
    let mut args = json!({"filterText":"blue"});
    let mut seen = 0;
    loop {
        let text = queue_result(RabbitList, items.clone(), &args)?;
        assert!(text.len() <= LIMIT);
        let page: Value = serde_json::from_str(&text)?;
        let rows = page["rows"].as_array().ok_or("rows")?;
        assert!(!rows.is_empty());
        for row in rows {
            assert_eq!(row["Name"], format!("q{seen:03}"));
            seen += 1;
        }
        if page["nextOffset"].is_null() {
            break;
        }
        assert_eq!(page["nextOffset"], seen.to_string());
        args["offset"] = page["nextOffset"].clone();
    }
    assert_eq!(seen, 140);
    Ok(())
}

fn record(offset: i64, bytes: &[u8]) -> Item {
    Item {
        offset,
        body: Some(STANDARD.encode(bytes)),
        ..Default::default()
    }
}

#[tokio::test]
async fn rabbit_binding_filter_and_offset_stay_in_the_mcp_adapter() -> Check {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;
    let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
    let port = listener.local_addr()?.port();
    let mut p = queue_lab::profile("rabbitmq", port);
    p.user = "probe".into();
    p.management = port.to_string();
    let mock = async move {
        let (mut stream, _) = listener.accept().await?;
        let mut request = Vec::new();
        while !request.ends_with(b"\r\n\r\n") && request.len() < 2048 {
            request.push(stream.read_u8().await?);
        }
        assert!(
            request
                .starts_with(b"GET /api/bindings/%2F?columns=source,destination,routing_key HTTP/")
        );
        let body = r#"[{"source":"e","destination":"z","routing_key":"blue"},{"source":"e","destination":"a","routing_key":"red"},{"source":"e","destination":"b","routing_key":"blue"}]"#;
        stream
            .write_all(b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n")
            .await?;
        stream.write_all(body.as_bytes()).await
    };
    let tool = Kind::RabbitBindings.tool();
    let line = r#"{"offset":"1","filterText":"blue"}"#;
    assert!(p.mcp_protected() && tool.permitted(&p, line));
    let (server, reply) = tokio::time::timeout(std::time::Duration::from_secs(15), async {
        tokio::join!(mock, tool.execute(p, line))
    })
    .await?;
    server?;
    let page: Value = serde_json::from_str(&reply?)?;
    assert_eq!(page["rows"].as_array().ok_or("rows")?.len(), 1);
    assert_eq!(page["rows"][0]["Name"], "e → z");
    assert!(page["nextOffset"].is_null());
    Ok(())
}

#[test]
fn body_filters_and_metadata_observe_the_batch_without_leaking_the_body() -> Check {
    let mut args = json!({"target":"events","partition":"0","offset":"0","limit":"10",
        "withProgress":"true","metadataOnly":"true","filterText":"密文"});
    let items = vec![
        record(2, "密文".as_bytes()),
        record(7, &[255, 0]),
        record(9, b""),
        Item {
            offset: 11,
            ..Default::default()
        },
    ];
    for kind in [Kind::KafkaRead, Kind::RocketRead] {
        if matches!(kind, Kind::RocketRead) {
            args["broker"] = json!("broker-a");
            args["tags"] = json!("*");
        }
        assert!(kind.parse(&args.to_string()).is_some());
        assert!(!detail::describe(kind.tool().name, &args.to_string()).contains("密文"));
        let v: Value = serde_json::from_str(&queue_result(kind, items.clone(), &args)?)?;
        assert_eq!(v["scanned"], 4);
        assert_eq!(v["nextOffset"], "12");
        assert_eq!(v["rows"].as_array().ok_or("rows")?.len(), 1);
        assert_eq!(v["rows"][0]["BodyBytes"], 6);
        assert!(v["rows"][0].get("Body").is_none());
    }
    let rows: Value = serde_json::from_str(&queue_result(
        Kind::KafkaRead,
        items.clone(),
        &json!({"metadataOnly":"true"}),
    )?)?;
    assert_eq!(rows[1]["BodyBytes"], 2);
    assert_eq!(rows[2]["BodyBytes"], 0);
    assert_eq!(rows[3].get("BodyBytes"), Some(&Value::Null));
    let empty: Value = serde_json::from_str(&queue_result(
        Kind::RocketRead,
        items,
        &json!({"filterText":"missing","withProgress":"true"}),
    )?)?;
    assert_eq!(empty, json!({"scanned":4,"rows":[],"nextOffset":"12"}));
    Ok(())
}

#[test]
fn progress_stops_before_the_first_match_that_does_not_fit() -> Check {
    let args = json!({"withProgress":"true"});
    let body = vec![0_u8; 2500];
    let items = vec![record(5, &body), record(23, &body)];
    let result = queue_result(Kind::KafkaRead, items, &args)?;
    assert!(result.len() <= LIMIT);
    let v: Value = serde_json::from_str(&result)?;
    assert_eq!(v["scanned"], 1);
    assert_eq!(v["nextOffset"], "23");
    assert_eq!(v["rows"][0]["Offset"], 5);
    let oversized = record(7, &vec![1; LIMIT]);
    assert_eq!(
        queue_result(Kind::KafkaRead, vec![oversized], &args),
        Err(LARGE)
    );
    let last = record(i64::MAX, b"ok");
    let v: Value = serde_json::from_str(&queue_result(Kind::KafkaRead, vec![last], &args)?)?;
    assert!(v["nextOffset"].is_null());
    assert!(queue_result(Kind::KafkaRead, vec![record(7, b""), record(7, b"")], &args).is_err());
    Ok(())
}

#[test]
fn sample_size_only_hides_large_payloads_and_does_not_change_mutation_scopes() -> Check {
    let mut msg = Message {
        topic: "lab/topic".into(),
        body: vec![255; LIMIT + 1],
        ..Default::default()
    };
    msg.properties.push(("id".into(), "secret".into()));
    assert_eq!(sample(msg.clone(), &json!({})), Err(LARGE));
    let args = json!({"filter":"lab/+","metadataOnly":"true"});
    assert!(Kind::Subscribe.parse(&args.to_string()).is_some());
    let v: Value = serde_json::from_str(&sample(msg, &args)?)?;
    assert_eq!(v["payloadBytes"], LIMIT + 1);
    assert!(
        v.get("payload").is_none() && v.get("encoding").is_none() && v.get("properties").is_none()
    );
    assert!(
        Kind::Subscribe
            .parse(r#"{"filter":"x","metadataOnly":true}"#)
            .is_none()
    );
    assert!(
        Kind::Subscribe
            .parse(r#"{"filter":"x","metadataOnly":"yes"}"#)
            .is_none()
    );
    assert!(
        Kind::RabbitAck
            .parse(r#"{"target":"x","confirmTarget":"x","metadataOnly":"true"}"#)
            .is_none()
    );
    assert!(
        Kind::RabbitRequeue
            .parse(r#"{"target":"x","limit":"1","offset":"0"}"#)
            .is_none()
    );
    assert!(
        Kind::Publish
            .parse(r#"{"topic":"x","payload":"x","qos":"1","filterText":"x"}"#)
            .is_none()
    );
    Ok(())
}
