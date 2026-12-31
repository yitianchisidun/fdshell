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
mod read;
#[cfg(test)]
mod rpc_lab;
#[cfg(test)]
mod tests;

// filtered() adds a truncation marker at 5800 bytes. Do not split structured
// data or positively acknowledge an AMQP delivery beyond this budget.
const LIMIT: usize = 5799;
const LARGE: &str = "RESULT_TOO_LARGE: reduce limit or inspect in desktop. Do not retry writes.";

pub(super) fn directory(kind: Kind) -> bool {
    use Kind::*;
    matches!(
        kind,
        KafkaList
            | KafkaBrokers
            | KafkaPartitions
            | KafkaGroups
            | KafkaLag
            | RocketList
            | RocketRoute
            | RabbitList
            | RabbitExchanges
            | RabbitBindings
    )
}

pub(super) fn optional(kind: Kind) -> &'static [&'static str] {
    match kind {
        _ if directory(kind) => &["offset", "filterText"],
        Kind::KafkaRead => &[
            "timestamp",
            "includeHeaders",
            "messageKey",
            "keyEncoding",
            "headers",
            "filterText",
            "metadataOnly",
            "withProgress",
        ],
        Kind::RocketRead => &[
            "timestamp",
            "messageKey",
            "filterText",
            "metadataOnly",
            "withProgress",
        ],
        Kind::KafkaPublish => &["encoding", "keyEncoding", "headers"],
        Kind::Subscribe | Kind::Shared => &["qos", "includeProperties", "encoding", "metadataOnly"],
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
        (Kind::Subscribe | Kind::Shared, "includeProperties" | "metadataOnly")
        | (Kind::KafkaRead | Kind::RocketRead, "metadataOnly" | "withProgress")
        | (Kind::KafkaRead, "includeHeaders") => &["false", "true"],
        (Kind::ClearRetained, "qos") => &["1", "2"],
        (Kind::Publish | Kind::Retain | Kind::Subscribe | Kind::Shared, "qos") => &["0", "1", "2"],
        (Kind::RabbitExchange, "exchangeType") => &["direct", "topic", "fanout", "headers"],
        (Kind::Publish | Kind::Retain, "encoding") => &["utf8", "base64", "hex"],
        (Kind::Subscribe | Kind::Shared, "encoding") => &["auto", "base64"],
        (Kind::KafkaPublish, "encoding" | "keyEncoding") | (Kind::KafkaRead, "keyEncoding") => {
            &["utf8", "base64"]
        }
        _ => &[],
    }
}

pub(super) fn schema(kind: Kind, props: &mut Value) {
    use Kind::*;
    for &field in kind.fields().iter().chain(optional(kind)) {
        let values = choices(kind, field);
        if !values.is_empty() {
            props[field] = json!({"type":"string","enum":values});
        } else if optional(kind).contains(&field) {
            props[field] = json!({"type":"string","maxLength":2048});
        }
        let prop = &mut props[field];
        match (kind, field) {
            (_, "offset") if directory(kind) => {
                *prop = json!({"type":"string","pattern":"^(0|[1-9][0-9]{0,8})$","description":"Start at 0 for rows + nextOffset."});
            }
            (_, "filterText") if directory(kind) => {
                *prop = json!({"type":"string","minLength":1,"maxLength":256,"description":"Literal in Name, Key or Info. Paged."});
            }
            (KafkaRead | RocketRead, "filterText") => {
                *prop = json!({"type":"string","minLength":1,"maxLength":256,"description":"Case-sensitive substring in UTF-8 bodies of this batch only."});
            }
            (KafkaRead | RocketRead, "withProgress") => {
                prop["description"] = json!(
                    "Return rows, scanned and nextOffset even on a filtered miss. Omit timestamp on continuation."
                );
            }
            (KafkaRead | RocketRead | Subscribe | Shared, "metadataOnly") => {
                prop["description"] = json!("Return byte count instead of payload.");
            }
            (KafkaPartitions | KafkaLag | KafkaRead | KafkaPublish | KafkaCreate, "target")
            | (KafkaCreate, "confirmTarget") => {
                let mut excluded = vec![".", ".."];
                if matches!(kind, KafkaPublish | KafkaCreate) {
                    excluded.extend(queue::KAFKA_INTERNAL);
                }
                *prop = json!({"type":"string","maxLength":249,"pattern":"^[a-zA-Z0-9._-]+$","not":{"enum":excluded}});
            }
            (KafkaCreate, "partitions") => {
                prop["pattern"] = json!("^(?:[1-9][0-9]?|1[0-9]{2}|2[0-4][0-9]|25[0-6])$");
            }
            (KafkaRead | RocketRead | RabbitRequeue, "limit") => {
                prop["pattern"] = json!("^(?:[1-9][0-9]?|100)$");
            }
            (KafkaRead | RocketRead, "offset") => {
                prop["pattern"] = json!("^(?:-1|[0-9]{1,19})$");
                prop["description"] =
                    json!("Nonnegative int64 offset, or -1 for latest or timestamp lookup.");
            }
            (KafkaRead | RocketRead, "timestamp") => {
                prop["pattern"] = json!("^[1-9][0-9]{0,18}$");
                prop["description"] = json!("Positive int64 Unix milliseconds. Set offset to -1.");
            }
            (KafkaRead | KafkaPublish | RocketRead | RocketPublish | RocketLag, "partition") => {
                prop["pattern"] = json!("^[0-9]{1,10}$");
                prop["description"] = json!("Zero-based partition or queue ID, 0–2147483647.");
            }
            (KafkaPublish, "headers") => {
                prop["description"] = json!(
                    r#"Ordered JSON pairs, e.g. [["x",null],["x",""],["x","/w=="]]. Values are Base64 or null."#
                );
            }
            (KafkaRead, "messageKey") => {
                prop["description"] = json!(
                    "Exact match in this batch. Omit for any key. Empty utf8 matches null, empty base64 matches a zero-byte key."
                );
            }
            (KafkaRead, "keyEncoding") => {
                prop["description"] = json!("Requires messageKey. Defaults to utf8.");
            }
            (KafkaRead, "headers") => {
                prop["description"] = json!(
                    r#"Match a nonempty JSON list of [UTF-8 name, Base64 value or null] pairs in order, e.g. [["x",null],["x","/w=="]]. Other headers may intervene. Limit applies before filtering."#
                );
            }
            (
                RocketRoute | RocketRead | RocketPublish | RocketLag,
                "target" | "broker" | "group" | "tags" | "messageKey",
            )
            | (KafkaLag, "group") => prop["maxLength"] = json!(512),
            (
                RabbitDeclare | RabbitExchange | RabbitBind | RabbitAck | RabbitRequeue
                | RabbitPublish,
                "target" | "confirmTarget" | "exchange" | "routingKey",
            ) => {
                prop["maxLength"] = json!(255);
                prop["description"] = json!("At most 255 UTF-8 bytes.");
            }
            (Shared, "group") => prop["pattern"] = json!("^[^/+#]+$"),
            (Shared | Subscribe, "filter") => {
                prop["minLength"] = json!(1);
                prop["description"] = json!(
                    "Plain topic filter without $share/. Use + for a level or # as the final level."
                );
            }
            (Publish | Retain | ClearRetained, "topic" | "confirmTopic") => {
                prop["pattern"] = json!("^[^+#]+$");
            }
            (Publish | Retain, "expiry") => {
                prop["pattern"] = json!("^[1-9][0-9]{0,9}$");
                prop["description"] =
                    json!("MQTT 5. Message expiry interval in seconds, 1–4294967295.");
            }
            (Publish | Retain, "properties") => {
                prop["description"] = json!(
                    r#"MQTT 5. JSON string with up to 64 ordered pairs, e.g. [["k","1"],["k","2"]]."#
                );
            }
            (Publish | Retain, "correlationBase64") => prop["contentEncoding"] = json!("base64"),
            (Publish | Retain, "contentType") => prop["maxLength"] = json!(1023),
            (Publish | Retain, "responseTopic") => prop["pattern"] = json!("^[^+#]*$"),
            (Publish | Retain | KafkaPublish | RabbitPublish | RocketPublish, "payload") => {
                prop["minLength"] = json!(1)
            }
            _ => (),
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

// Compare lossless wire fields, never the abbreviated display key. Each
// required pair consumes a distinct header. Other headers may intervene.
fn filter_kafka(items: &mut Vec<queue::Item>, args: &Value) -> Result<(), &'static str> {
    let check_key = args.get("messageKey").is_some();
    if !check_key && args.get("headers").is_none() {
        return Ok(());
    }
    let wanted = kafka_fields(args).ok_or(INVALID)?;
    if items.iter().any(|row| row.kafka.is_none()) {
        return Err(FAILED);
    }
    items.retain(|row| {
        row.kafka.as_ref().is_some_and(|fields| {
            let mut available = fields.headers.iter();
            (!check_key || fields.key == wanted.key)
                && wanted
                    .headers
                    .iter()
                    .all(|pair| available.any(|h| h == pair))
        })
    });
    Ok(())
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
    if optional(kind).contains(&"filterText")
        && let Some(filter) = args.get("filterText")
    {
        let filter = filter.as_str()?;
        if filter.trim().is_empty() || filter.len() > 256 || filter.chars().any(char::is_control) {
            return None;
        }
    }
    if directory(kind)
        && let Some(offset) = args.get("offset")
    {
        let offset = offset.as_str()?;
        if offset.is_empty()
            || offset.len() > 9
            || (offset != "0" && offset.starts_with('0'))
            || !offset.bytes().all(|c| c.is_ascii_digit())
        {
            return None;
        }
    }
    let target = text(args, "target");
    if matches!(
        kind,
        Kind::KafkaPartitions
            | Kind::KafkaLag
            | Kind::KafkaRead
            | Kind::KafkaCreate
            | Kind::KafkaPublish
    ) && (!queue::kafka_topic(target)
        || (matches!(kind, Kind::KafkaCreate | Kind::KafkaPublish)
            && queue::KAFKA_INTERNAL.contains(&target)))
    {
        return None;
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
        Kind::KafkaRead
            if (args.get("keyEncoding").is_some() && args.get("messageKey").is_none())
                || (kafka_fields(args)?.headers.is_empty() && args.get("headers").is_some()) =>
        {
            return None;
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
        if field == "messageKey" && matches!(kind, Kind::KafkaPublish | Kind::KafkaRead) {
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
        // The directory cursor is local. Never reinterpret it as a message position.
        offset: if op == "read" {
            get("offset").parse().ok()?
        } else {
            -1
        },
        limit: get("limit").parse().unwrap_or(1),
        key: match op {
            "lag" => get("group"),
            "bind" => get("routingKey"),
            "exchange" => get("exchangeType"),
            _ if matches!(kind, Kind::RocketRead | Kind::RocketPublish) => get("messageKey"),
            _ => "",
        }
        .into(),
        tags: get("tags").into(),
        exchange: get("exchange").into(),
        payload: get("payload").into(),
        ack_limit: (op == "ack").then_some(LIMIT),
        ..Default::default()
    };
    if matches!(kind, Kind::KafkaPublish) {
        r.kafka = Some(kafka_fields(args)?);
        r.binary = get("encoding") == "base64";
    }
    Some(r)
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
        queue::NETWORK | crate::adapter::TLS_FAILED => mqtt_probe_error(error),
        queue::READ_TIMEOUT => "BROKER_TIMEOUT: timed out reading from the broker.",
        _ => FAILED,
    }
}

pub(in crate::mcp::providers) fn mqtt_probe_error(error: &'static str) -> &'static str {
    match error {
        mqtt::AUTH => "BROKER_AUTH_FAILED: check the configured credentials and client policy.",
        mqtt::TLS | crate::adapter::TLS_FAILED => {
            "BROKER_TLS_FAILED: check the server certificate, hostname, trust chain and TLS port."
        }
        queue::NETWORK => "BROKER_CONNECTION_FAILED: check the VPN, network and service port.",
        mqtt::CONNECT_TIMEOUT => "BROKER_TIMEOUT: timed out connecting to the broker.",
        mqtt::UNAVAILABLE => "BROKER_UNAVAILABLE: the MQTT service is unavailable or rate limited.",
        mqtt::VERSION => "MQTT_VERSION_UNSUPPORTED: check the MQTT protocol version.",
        mqtt::DENIED => "BROKER_DENIED",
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
    read::queue_result(kind, items, &args)
}

fn sample(m: Message, args: &Value) -> Result<String, &'static str> {
    let metadata = args["metadataOnly"] == "true";
    let omitted = if metadata { m.body.len() } else { 0 };
    if m.body.len() + m.topic.len() - omitted > LIMIT
        || (args["includeProperties"] == "true" && m.size() - omitted > LIMIT)
    {
        return Err(LARGE);
    }
    let mut result = json!({"topic":m.topic,"retained":m.retain,"qos":m.qos});
    if metadata {
        result["payloadBytes"] = json!(m.body.len());
    } else if args["encoding"] != "base64"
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
        Err(
            e @ (mqtt::AUTH
            | mqtt::TLS
            | crate::adapter::TLS_FAILED
            | queue::NETWORK
            | mqtt::CONNECT_TIMEOUT
            | mqtt::UNAVAILABLE
            | mqtt::VERSION),
        ) => Err(mqtt_probe_error(e)),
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
