//! Local selection within a single bridge reply. Pagination never polls a broker
//! or consumes another delivery.
use super::*;
use queue::Item;

#[cfg(test)]
mod tests;

fn resources(mut items: Vec<Item>, args: &Value) -> Result<String, &'static str> {
    if let Some(filter) = args["filterText"].as_str() {
        items.retain(|v| {
            v.name.contains(filter) || v.key.contains(filter) || v.info.contains(filter)
        });
    }
    // Management APIs need not return rows in a repeatable order. Sort by
    // identity before slicing, independently of changing queue depths.
    items.sort_unstable_by(|a, b| {
        (&a.name, &a.key, a.partition, &a.info, &a.kind).cmp(&(
            &b.name,
            &b.key,
            b.partition,
            &b.info,
            &b.kind,
        ))
    });
    let start = args["offset"].as_str().unwrap_or("0");
    // Same bounded Item representation and continuation as the engine list.
    super::super::docker_ops::list(&items, Some(start))
}

fn row(mut item: Item, args: &Value) -> Result<Option<Value>, &'static str> {
    let metadata = args["metadataOnly"] == "true";
    let filter = args["filterText"].as_str();
    let mut length = None;
    if metadata || filter.is_some() {
        let body = item
            .body
            .as_ref()
            .map(|s| STANDARD.decode(s))
            .transpose()
            .map_err(|_| FAILED)?;
        if let Some(needle) = filter
            && !body
                .as_deref()
                .and_then(|b| std::str::from_utf8(b).ok())
                .is_some_and(|s| s.contains(needle))
        {
            return Ok(None);
        }
        if metadata {
            length = body.as_ref().map(Vec::len);
            item.body = None;
        }
    }
    let mut value = serde_json::to_value(&item).map_err(|_| FAILED)?;
    if metadata {
        value.as_object_mut().ok_or(FAILED)?.remove("Body");
        value["BodyBytes"] = json!(length);
    }
    if args["includeHeaders"] == "true" {
        value["Kafka"] = serde_json::to_value(item.kafka.ok_or(FAILED)?).map_err(|_| FAILED)?;
    }
    Ok(Some(value))
}

pub(super) fn queue_result(
    kind: Kind,
    mut items: Vec<Item>,
    args: &Value,
) -> Result<String, &'static str> {
    let listing = directory(kind);
    if listing && (args.get("offset").is_some() || args.get("filterText").is_some()) {
        return resources(items, args);
    }
    // Save positions before local filtering, including gaps on compacted topics.
    // RocketMQ may already have applied its tag and key filters in the bridge.
    let progress = args["withProgress"] == "true";
    let offsets: Vec<_> = if progress {
        if items.first().is_some_and(|v| v.offset < 0)
            || items
                .windows(2)
                .any(|pair| pair[0].offset >= pair[1].offset)
        {
            return Err(FAILED);
        }
        items.iter().map(|r| r.offset).collect()
    } else {
        Vec::new()
    };
    if matches!(kind, Kind::KafkaRead) {
        filter_kafka(&mut items, args)?;
    }
    let mut scanned = offsets.len();
    let mut next = offsets.last().and_then(|n| n.checked_add(1));
    let mut rows = Vec::new();
    // Reserve the enclosing object and 64-bit cursor only in progress mode.
    let mut bytes = if progress { 96 } else { 1 };
    for item in items {
        let offset = item.offset;
        let Some(value) = row(item, args)? else {
            continue;
        };
        bytes += value.to_string().len() + 1;
        if bytes > LIMIT {
            if listing {
                return Err("RESULT_TOO_LARGE: request the first page with offset '0'.");
            }
            if !progress || rows.is_empty() {
                return Err(LARGE);
            }
            // Resume at the first omitted match. Never advance past that row.
            scanned = offsets.partition_point(|&n| n < offset);
            next = Some(offset);
            break;
        }
        rows.push(value);
    }
    if progress {
        Ok(
            json!({"rows":rows,"scanned":scanned,"nextOffset":next.map(|n|n.to_string())})
                .to_string(),
        )
    } else {
        Ok(Value::Array(rows).to_string())
    }
}
