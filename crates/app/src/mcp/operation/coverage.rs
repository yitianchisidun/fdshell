//! Attach only provider-owned paging attributes. Never echo SQL, key names,
//! paths, filters or raw message fields into result metadata.
use super::*;
pub(super) fn add(envelope: &mut Value, req: &Request, result: Result<&str, &'static str>) {
    let Action::Run(tool, line) = &req.action else {
        return;
    };
    let Some(kind) = tool.name.strip_prefix("fdshell_") else {
        return;
    };
    if !matches!(
        kind,
        "sql_query"
            | "sql_catalog"
            | "redis_read"
            | "redis_scan"
            | "sftp_log"
            | "sftp_read"
            | "sftp_list"
            | "mqtt_subscribe"
            | "mqtt_shared"
            | "kafka_read"
            | "rocketmq_read"
            | "docker_list"
    ) {
        return;
    }
    let mut m = match result {
        Ok(text) => {
            let args = serde_json::from_str::<Value>(line).unwrap_or_default();
            let cached = &envelope["result"]["structuredContent"];
            let parsed;
            let data = if cached.is_object() {
                cached
            } else {
                parsed = if text.len() <= 6000 {
                    serde_json::from_str(text).unwrap_or_default()
                } else {
                    Value::Null
                };
                &parsed
            };
            let mut page = page(kind, data, &args);
            // A complete unpaged SELECT is returned as escaped TSV with a header.
            // Paged queries and queries with additional rows always use an object.
            if kind == "sql_query" && !data.is_object() && text.len() < 5800 {
                page["returned"] = json!(text.lines().count().saturating_sub(1));
                page["status"] = json!("end_of_range");
                page["truncated"] = json!(false);
            }
            page["responseBytes"] = json!(text.len());
            page
        }
        Err(e) => {
            let code = e
                .split([':', ' '])
                .next()
                .filter(|s| {
                    !s.is_empty()
                        && s.len() < 48
                        && s.bytes().all(|b| b.is_ascii_uppercase() || b == b'_')
                })
                .unwrap_or("READ_FAILED");
            json!({"status":"failed","code":code})
        }
    };
    m["tool"] = json!(tool.name);
    m["handle"] = json!(&req.handle);
    if result.is_ok()
        && let Some(db) = &req.database
    {
        m["database"] = json!(db);
    }
    envelope["result"]["_meta"]["fdshell/coverage"] = m;
}
fn page(kind: &str, v: &Value, args: &Value) -> Value {
    let mut m = json!({"status":"unknown","next":null,"truncated":null});
    let rows = v["rows"].as_array().or_else(|| v.as_array());
    if let Some(rows) = rows {
        m["returned"] = json!(rows.len());
    }
    for key in [
        "page",
        "pageSize",
        "cursor",
        "position",
        "offset",
        "limit",
        "partition",
    ] {
        if let Some(n) = args.get(key) {
            m[key] = n.clone();
        }
    }
    if let Some(s) = v.get("skipped") {
        m["skipped"] = s.clone();
    }
    if kind == "sql_query" {
        if let Some(tsv) = v.get("tsv").and_then(Value::as_str) {
            m["returned"] = json!(tsv.lines().count().saturating_sub(1));
        }
        for f in ["page", "pageSize"] {
            if let Some(n) = v.get(f).and_then(Value::as_u64) {
                m[f] = json!(n);
            }
        }
    }
    let next = match kind {
        "mqtt_subscribe" | "mqtt_shared" => {
            if v.get("payload").is_some() {
                m["status"] = json!("one_observation");
                m["returned"] = json!(1);
            }
            return m;
        }
        "kafka_read" | "rocketmq_read" => {
            m["status"] = json!("batch");
            if let Some(last) = rows.and_then(|r| r.last())
                && let Some(n) = last["Offset"]
                    .as_i64()
                    .filter(|v| *v >= 0)
                    .and_then(|n| n.checked_add(1))
            {
                m["next"] = json!({"offset":n.to_string()});
                if args.get("timestamp").is_some() {
                    m["omit"] = json!(["timestamp"]);
                }
            }
            return m;
        }
        "sftp_log" | "sftp_read" | "sftp_list" | "docker_list" => {
            if let Some(t) = v["text"].as_str() {
                m["returnedBytes"] = json!(t.len());
            }
            for k in ["start", "bytes", "previousOffset", "atEnd"] {
                if let Some(x) = v.get(k) {
                    m[k] = x.clone();
                }
            }
            if v["atEnd"] == true && v["nextOffset"].is_string() {
                m["poll"] = json!({"offset":v["nextOffset"]});
            }
            if v.get("nextOffset").is_none() {
                return m;
            }
            (v["atEnd"] != true && !v["nextOffset"].is_null())
                .then(|| json!({"offset":v["nextOffset"]}))
        }
        _ => {
            let Some(n) = v.get("next") else { return m };
            (!n.is_null()).then(|| match kind {
                "sql_query" => json!({"page":n}),
                "sql_catalog" if n.is_u64() => json!({"page":n.to_string()}),
                "redis_scan" => json!({"cursor":n}),
                "redis_read" => json!({"position":n}),
                _ => Value::Null,
            })
        }
    };
    let cut = rows.is_some_and(|rows| {
        rows.iter()
            .any(|r| r["truncated"] == true || r["truncated"].is_object() || r["capped"] == true)
    }) || v["truncated"] == true;
    m["truncated"] = json!(cut);
    m["status"] = json!(if next.is_some() {
        "more"
    } else if cut || v["skipped"].as_u64().unwrap_or_default() > 0 {
        "partial"
    } else {
        "end_of_range"
    });
    m["next"] = json!(next);
    m
}
#[test]
fn continuation_is_typed_and_empty_scan_may_have_more() {
    let a = json!({});
    let p = page("redis_scan", &json!({"rows":[],"next":"10:2"}), &a);
    assert_eq!(p["status"], "more");
    assert_eq!(p["next"]["cursor"], "10:2");
    assert_eq!(
        page("sql_catalog", &json!({"next":3}), &a)["next"]["page"],
        "3"
    );
    assert_eq!(page("sql_query", &json!({"next":3}), &a)["next"]["page"], 3);
    assert_eq!(
        page("sftp_log", &json!({"atEnd":true,"nextOffset":"100"}), &a)["status"],
        "end_of_range"
    );
    assert_eq!(page("kafka_read", &json!([]), &a)["status"], "batch");
    assert_eq!(
        page(
            "sql_catalog",
            &json!({"rows":[{"capped":true}],"next":null}),
            &a
        )["status"],
        "partial"
    );
}
