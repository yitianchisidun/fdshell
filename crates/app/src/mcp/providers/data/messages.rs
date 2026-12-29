//! Translate closed MCP commands to the same single-shot requests as the desktop.
//! Never forward user-supplied operation names, credentials or broker addresses.
use super::{FAILED, INVALID, Kind, Profile, UNKNOWN, Value, json};
use crate::{
    mqtt::{self, Action, Message},
    queue::{self, KafkaFields, KafkaHeader, Request},
};
use base64::{Engine as _, engine::general_purpose::STANDARD};

#[cfg(test)]
mod queue_lab;
#[cfg(test)]
mod tests;

// filtered() adds a truncation marker at 5800 bytes. Do not split structured
// data or positively acknowledge an AMQP delivery beyond this budget.
const LIMIT: usize = 5799;
const LARGE: &str = "RESULT_TOO_LARGE: reduce limit or inspect in desktop. Do not retry writes.";

pub(super) fn optional(kind: Kind) -> &'static [&'static str] {
    match kind {
        Kind::KafkaRead => &["timestamp", "includeHeaders"],
        Kind::RocketRead => &["timestamp", "messageKey"],
        Kind::KafkaPublish => &["encoding", "keyEncoding", "headers"],
        Kind::Subscribe | Kind::Shared => &["qos", "includeProperties", "encoding"],
        Kind::Publish | Kind::Retain => &[
            "encoding",
            "expiry",
            "contentType",
            "responseTopic",
            "correlationBase64",
            "properties",
        ],
        _ => &[],
    }
}

fn choices(kind: Kind, field: &str) -> &'static [&'static str] {
    match (kind, field) {
        (Kind::Subscribe | Kind::Shared, "includeProperties")
        | (Kind::KafkaRead, "includeHeaders") => &["false", "true"],
        (Kind::ClearRetained, "qos") => &["1", "2"],
        (Kind::Publish | Kind::Retain | Kind::Subscribe | Kind::Shared, "qos") => &["0", "1", "2"],
        (Kind::RabbitExchange, "exchangeType") => &["direct", "topic", "fanout", "headers"],
        (Kind::Publish | Kind::Retain, "encoding") => &["utf8", "base64", "hex"],
        (Kind::Subscribe | Kind::Shared, "encoding") => &["auto", "base64"],
        (Kind::KafkaPublish, "encoding" | "keyEncoding") => &["utf8", "base64"],
        _ => &[],
    }
}

pub(super) fn schema(kind: Kind, props: &mut Value) {
    for &field in kind.fields().iter().chain(optional(kind)) {
        let values = choices(kind, field);
        if !values.is_empty() {
            props[field] = json!({"type":"string","enum":values});
        } else if optional(kind).contains(&field) {
            props[field] = json!({"type":"string","maxLength":2048});
        }
    }
}

fn text<'a>(args: &'a Value, key: &str) -> &'a str {
    args[key].as_str().unwrap_or_default()
}

fn body(args: &Value) -> Option<Vec<u8>> {
    let payload = text(args, "payload");
    let bytes = match text(args, "encoding") {
        "base64" => STANDARD.decode(payload).ok()?,
        "hex" => mqtt::decode_hex(payload)?,
        _ => payload.as_bytes().to_vec(),
    };
    if bytes.is_empty() || std::str::from_utf8(&bytes).is_ok_and(|v| v.trim().is_empty()) {
        return None;
    }
    Some(bytes)
}

fn kafka_fields(args: &Value) -> Option<KafkaFields> {
    let raw = text(args, "messageKey");
    let key = if args["keyEncoding"] == "base64" {
        STANDARD.decode(raw).ok()?;
        Some(raw.to_owned())
    } else {
        (!raw.is_empty()).then(|| STANDARD.encode(raw))
    };
    let mut headers = Vec::new();
    if let Some(raw) = args.get("headers") {
        let pairs: Vec<(String, Option<String>)> = serde_json::from_str(raw.as_str()?).ok()?;
        if pairs.len() > 1024 {
            return None;
        }
        for (name, value) in pairs {
            if let Some(encoded) = &value {
                STANDARD.decode(encoded).ok()?;
            }
            headers.push(KafkaHeader {
                name: STANDARD.encode(name),
                value,
            });
        }
    }
    Some(KafkaFields { key, headers })
}

fn mqtt_action(kind: Kind, args: &Value) -> Option<Action> {
    let qos = text(args, "qos").parse().unwrap_or(0);
    let filter = text(args, "filter");
    if matches!(kind, Kind::Subscribe | Kind::Shared) {
        let name = if matches!(kind, Kind::Shared) {
            let group = text(args, "group");
            if group.contains(['/', '+', '#']) {
                return None;
            }
            format!("$share/{group}/{filter}")
        } else {
            filter.to_owned()
        };
        let action = Action::Subscribe(name, qos);
        return action.valid(false).then_some(action);
    }
    let properties: Vec<(String, String)> = match args.get("properties") {
        Some(v) => serde_json::from_str(v.as_str()?).ok()?,
        None => Vec::new(),
    };
    if properties.iter().any(|(k, _)| k.trim().is_empty()) {
        return None;
    }
    let message = Message {
        topic: text(args, "topic").to_owned(),
        body: if matches!(kind, Kind::ClearRetained) {
            Vec::new()
        } else {
            body(args)?
        },
        qos,
        retain: matches!(kind, Kind::Retain | Kind::ClearRetained),
        expiry: match args.get("expiry") {
            Some(v) => Some(v.as_str()?.parse::<std::num::NonZeroU32>().ok()?.get()),
            None => None,
        },
        response: text(args, "responseTopic").to_owned(),
        correlation: STANDARD.decode(text(args, "correlationBase64")).ok()?,
        content_type: text(args, "contentType").to_owned(),
        properties,
    };
    message.valid().then_some(Action::Publish(message))
}

pub(super) fn validate(kind: Kind, args: &Value) -> Option<()> {
    for &field in kind.fields().iter().chain(optional(kind)) {
        let allowed = choices(kind, field);
        if let Some(value) = args.get(field)
            && !allowed.is_empty()
            && !allowed.contains(&value.as_str()?)
        {
            return None;
        }
    }
    match kind {
        Kind::Subscribe | Kind::Shared | Kind::Publish | Kind::Retain | Kind::ClearRetained => {
            mqtt_action(kind, args)?;
            return Some(());
        }
        Kind::KafkaPublish => {
            body(args)?;
            kafka_fields(args)?;
        }
        Kind::RocketPublish if args["tags"] == "*" || text(args, "tags").contains("||") => {
            return None;
        }
        Kind::RabbitBind if text(args, "exchange").trim().is_empty() => return None,
        _ => (),
    }
    let max = match kind {
        Kind::RabbitAck
        | Kind::RabbitBind
        | Kind::RabbitDeclare
        | Kind::RabbitExchange
        | Kind::RabbitPublish
        | Kind::RabbitRequeue => 255,
        Kind::KafkaCreate
        | Kind::KafkaPartitions
        | Kind::KafkaLag
        | Kind::KafkaRead
        | Kind::KafkaPublish
        | Kind::RocketRoute
        | Kind::RocketRead
        | Kind::RocketPublish
        | Kind::RocketLag => 512,
        _ => return Some(()),
    };
    for field in [
        "target",
        "group",
        "broker",
        "tags",
        "exchange",
        "routingKey",
        "messageKey",
    ] {
        if field == "messageKey" && matches!(kind, Kind::KafkaPublish) {
            continue;
        }
        let s = text(args, field);
        if s.len() > max || s.contains(['\0', '\x01', '\x02', '\r', '\n']) {
            return None;
        }
    }
    Some(())
}

fn request(kind: Kind, op: &str, args: &Value) -> Option<Request> {
    let get = |key| text(args, key);
    let mut r = Request {
        op: op.into(),
        target: get("target").into(),
        broker: get("broker").into(),
        partition: get(if op == "create" {
            "partitions"
        } else {
            "partition"
        })
        .parse()
        .unwrap_or_default(),
        timestamp: get("timestamp").parse().unwrap_or_default(),
        offset: get("offset").parse().unwrap_or(-1),
        limit: get("limit").parse().unwrap_or(1),
        key: get(match op {
            "lag" => "group",
            "bind" => "routingKey",
            "exchange" => "exchangeType",
            _ => "messageKey",
        })
        .into(),
        tags: get("tags").into(),
        exchange: get("exchange").into(),
        payload: get("payload").into(),
        ack_limit: (op == "ack").then_some(LIMIT),
        ..Default::default()
    };
    if matches!(kind, Kind::KafkaPublish) {
        r.key.clear();
        r.kafka = Some(kafka_fields(args)?);
        r.binary = get("encoding") == "base64";
    }
    Some(r)
}

fn queue_result(items: &[queue::Item], headers: bool) -> Result<String, &'static str> {
    let mut out = String::from("[");
    for item in items {
        if out.len() != 1 {
            out.push(',');
        }
        let mut value = serde_json::to_value(item).map_err(|_| FAILED)?;
        if headers {
            value["Kafka"] =
                serde_json::to_value(item.kafka.as_ref().ok_or(FAILED)?).map_err(|_| FAILED)?;
        }
        out.push_str(&value.to_string());
        if out.len() >= LIMIT {
            return Err(LARGE);
        }
    }
    out.push(']');
    Ok(out)
}

// Keep explicit broker replies. A transport failure cannot tell us whether
// the broker applied a mutation, even when a timeout was reported.
fn queue_error(error: &'static str, write: bool) -> &'static str {
    match error {
        queue::TOO_LARGE => LARGE,
        queue::ROUTING => {
            "UNROUTABLE: RabbitMQ returned the message. Check exchange bindings and routing key before retrying."
        }
        queue::DENIED => "BROKER_DENIED: check credentials, namespace and resource permissions.",
        queue::UNSUPPORTED => "PROXY_UNSUPPORTED: this operation requires RocketMQ Remoting.",
        queue::MANAGEMENT => {
            "MANAGEMENT_UNAVAILABLE: check RabbitMQ management API and permissions, or specify a queue name directly."
        }
        _ if write => UNKNOWN,
        queue::READ_TIMEOUT => "BROKER_TIMEOUT: timed out reading from the broker.",
        _ => FAILED,
    }
}

pub(super) async fn queue_call(
    p: &Profile,
    secret: &str,
    line: &str,
    kind: Kind,
    op: &str,
) -> Result<String, &'static str> {
    let args = kind.parse(line).ok_or(INVALID)?;
    let r = request(kind, op, &args).ok_or(INVALID)?;
    if !p.mcp_endpoint()
        || !p.queue()
        || (r.write() && p.mcp_protected())
        || p.rocket_proxy && op == "publish" && (r.broker != "auto" || r.partition != 0)
    {
        return Err(INVALID);
    }
    let items = queue::run(p, secret, &r)
        .await
        .map_err(|error| queue_error(error, r.write()))?;
    if matches!(op, "probe" | "declare" | "exchange" | "bind" | "create") {
        return Ok(format!("OK {op}"));
    }
    queue_result(&items, args["includeHeaders"] == "true")
}

fn sample(m: Message, args: &Value) -> Result<String, &'static str> {
    if m.body.len() + m.topic.len() > LIMIT
        || (args["includeProperties"] == "true" && m.size() > LIMIT)
    {
        return Err(LARGE);
    }
    let mut result = json!({"topic":m.topic,"retained":m.retain,"qos":m.qos});
    if args["encoding"] != "base64"
        && let Ok(s) = std::str::from_utf8(&m.body)
    {
        result["payload"] = json!(s);
        result["encoding"] = json!("utf8");
    } else {
        result["payload"] = json!(STANDARD.encode(m.body));
        result["encoding"] = json!("base64");
    }
    if args["includeProperties"] == "true" {
        result["expiry"] = json!(m.expiry);
        result["contentType"] = json!(m.content_type);
        result["responseTopic"] = json!(m.response);
        result["correlationBase64"] = json!(STANDARD.encode(m.correlation));
        result["properties"] = json!(m.properties);
    }
    let result = result.to_string();
    if result.len() > LIMIT {
        Err(LARGE)
    } else {
        Ok(result)
    }
}

pub(super) async fn broker(
    p: &Profile,
    secret: &str,
    line: &str,
    kind: Kind,
) -> Result<String, &'static str> {
    let args = kind.parse(line).ok_or(INVALID)?;
    let action = mqtt_action(kind, &args).ok_or(INVALID)?;
    if !p.mqtt.as_ref().is_some_and(|s| s.v5)
        && (matches!(kind, Kind::Shared)
            || args["includeProperties"] == "true"
            || [
                "expiry",
                "contentType",
                "responseTopic",
                "correlationBase64",
                "properties",
            ]
            .iter()
            .any(|&field| args.get(field).is_some()))
    {
        return Err("MQTT_5_REQUIRED: use a saved MQTT 5 connection.");
    }
    match mqtt::once(p, secret, action, args["confirmTopic"].as_str()).await {
        Ok(Some(m)) => sample(m, &args),
        Ok(None) if matches!(kind, Kind::Subscribe | Kind::Shared) => {
            Err("NO_MESSAGE: subscription accepted, no message arrived within the sample window.")
        }
        Ok(None) if args["qos"] == "0" => Ok("SENT_NO_ACK".into()),
        Ok(None) => Ok("BROKER_ACK".into()),
        Err(mqtt::DENIED) => Err("BROKER_DENIED"),
        Err(mqtt::PENDING) if matches!(kind, Kind::Subscribe | Kind::Shared) => Err(
            "SUBSCRIBE_TIMEOUT: broker did not acknowledge the subscription. Check broker health and permissions.",
        ),
        Err(mqtt::AUTH) => {
            Err("BROKER_AUTH_FAILED: check the configured credentials and client policy.")
        }
        Err(mqtt::TLS) => Err("BROKER_TLS_FAILED: check the server certificate and TLS settings."),
        Err(mqtt::LOST) if matches!(kind, Kind::Subscribe | Kind::Shared) => {
            Err("BROKER_CONNECTION_LOST: the MQTT connection failed or closed during sampling.")
        }
        Err(mqtt::INVALID) => Err(INVALID),
        Err(_) if matches!(kind, Kind::Publish | Kind::Retain | Kind::ClearRetained) => {
            Err(UNKNOWN)
        }
        Err(_) => Err(FAILED),
    }
}
