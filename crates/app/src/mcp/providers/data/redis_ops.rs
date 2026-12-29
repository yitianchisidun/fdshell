//! Stateless pages on the saved logical database. WATCH never enters the read cache.
use super::*;
use keys::{Expiry, console::Query, directory, hash, logical, members, wire::Link};

pub(super) const TYPES: &[&str] = &["string", "hash", "list", "set", "zset", "stream"];
const PAGE: usize = 24;
const BUDGET: usize = 4600;

fn number(s: &str) -> Option<u64> {
    s.bytes()
        .all(|b| b.is_ascii_digit())
        .then(|| s.parse().ok())?
}

// COUNT is only a hint. Resume inside the same RESP batch before moving on to
// its successor. A changed database may return duplicates, as with SCAN itself.
fn cursor(s: &str) -> Option<(u64, usize)> {
    let (raw, skip) = s.split_once(':').unwrap_or((s, "0"));
    Some((number(raw)?, number(skip).filter(|n| *n <= 2048)? as usize))
}

fn stream_id(s: &str) -> bool {
    s.split_once('-')
        .is_some_and(|(ms, seq)| number(ms).is_some() && number(seq).is_some())
}

fn expiry(s: &str) -> Option<Expiry> {
    match s {
        "persist" => Some(Expiry::Permanent),
        _ => Some(Expiry::Seconds(
            number(s).filter(|n| (1..=2147483647).contains(n))? as u32,
        )),
    }
}

pub(super) fn valid(kind: Kind, a: &Value) -> bool {
    let get = |k: &str| a[k].as_str().unwrap_or_default();
    let confirmed = get("confirmKey").is_empty() || get("confirmKey") == get("key");
    match kind {
        Kind::RedisConsole => Query::parse(get("line")).is_ok(),
        Kind::RedisScan => {
            cursor(get("cursor")).is_some()
                && (get("prefix").is_empty() || keys::valid_key(get("prefix")))
        }
        Kind::RedisRead => cursor(get("position")).is_some() || stream_id(get("position")),
        Kind::RedisHset => {
            confirmed
                && keys::valid_key(get("field"))
                && !get("field").trim().is_empty()
                && !get("expected").contains(['\r', '\n'])
                && !get("value").contains(['\r', '\n'])
                && get("expected") != get("value")
        }
        Kind::RedisExpire => {
            confirmed
                && TYPES.contains(&get("keyType"))
                && (get("deadlineMs") == "-1"
                    || matches!(number(get("deadlineMs")), Some(1..=9223372036854775807)))
                && expiry(get("seconds")).is_some()
        }
        _ => false,
    }
}

pub(super) async fn execute(
    p: &Profile,
    secret: &str,
    line: &str,
    kind: Kind,
) -> Result<String, &'static str> {
    let a = kind.parse(line).ok_or(INVALID)?;
    if !kind.tool().read_only {
        if p.mcp_protected() {
            return Err(INVALID);
        }
        let mut link = keys::wire::connect(p, secret).await.map_err(|_| FAILED)?;
        return change(&mut link, &a, kind).await;
    }
    let mut link = ReadLease::connect(p, secret).await.map_err(|_| FAILED)?;
    let result = match kind {
        Kind::RedisConsole => {
            let query = Query::parse(a["line"].as_str().ok_or(INVALID)?).map_err(|_| INVALID)?;
            query.run(&mut link).await.map_err(|_| {
                "READ_FAILED: check type, size, version and permissions. Use fdshell_redis_read for pages."
            })?
        }
        Kind::RedisScan => {
            let prefix = a["prefix"].as_str().ok_or(INVALID)?;
            let token = a["cursor"].as_str().ok_or(INVALID)?;
            let mut page = json!({"db": p.db_index()});
            scan(&mut link, "keys", prefix, token, &mut page).await?;
            page.to_string()
        }
        Kind::RedisRead => {
            let key = a["key"].as_str().ok_or(INVALID)?;
            let position = a["position"].as_str().ok_or(INVALID)?;
            read(&mut link, key, position).await?
        }
        _ => return Err(INVALID),
    };
    if result.len() >= 5800 {
        return Err("RESULT_TOO_LARGE: use a shorter prefix or the desktop.");
    }
    ReadLease::release(p, link);
    Ok(result)
}

// Keep each response valid JSON and never use a preview as a write precondition.
fn rows(page: &mut Value, entries: impl IntoIterator<Item = Value>) -> usize {
    let mut left = BUDGET;
    let mut out = Vec::new();
    for mut entry in entries {
        let mut len = entry.to_string().len() + 1;
        if len > BUDGET {
            entry["value"] = Value::Null;
            entry["omitted"] = json!(true);
            len = entry.to_string().len() + 1;
        }
        if len > left {
            break;
        }
        left -= len;
        out.push(entry);
    }
    let n = out.len();
    page["rows"] = Value::Array(out);
    n
}

async fn scan(
    link: &mut Link,
    kind: &str,
    target: &str,
    token: &str,
    page: &mut Value,
) -> Result<(), &'static str> {
    let (start, skip) = cursor(token).ok_or(INVALID)?;
    let mut cmd = match kind {
        "keys" => redis::cmd("SCAN"),
        "set" => redis::cmd("SSCAN"),
        "hash" => redis::cmd("HSCAN"),
        _ => return Err(INVALID),
    };
    if kind != "keys" {
        cmd.arg(target);
    }
    cmd.arg(start);
    if kind == "keys" && !target.is_empty() {
        cmd.arg("MATCH").arg(directory::prefix_glob(target));
    }
    cmd.arg("COUNT").arg(PAGE);
    if kind == "hash" {
        cmd.arg("NOVALUES");
    }
    link.begin_batch();
    let raw = cmd
        .query_async::<redis::Value>(&mut link.inner)
        .await
        .map_err(|_| FAILED)?;
    let (next, count, n) = if kind == "set" {
        let (next, items): (u64, Vec<Vec<u8>>) =
            redis::from_redis_value(raw).map_err(|_| FAILED)?;
        let n = rows(
            page,
            items
                .iter()
                .skip(skip)
                .take(PAGE)
                .map(|item| json!({"value":members::display(item)})),
        );
        (next, items.len(), n)
    } else {
        let (next, names, skipped) = directory::decode(start, raw).map_err(|_| FAILED)?;
        page["skipped"] = json!(skipped);
        let batch = names
            .iter()
            .skip(skip)
            .take(PAGE)
            .cloned()
            .collect::<Vec<_>>();
        let n = if kind == "keys" {
            let info = logical::metadata(link, &batch).await.map_err(|_| FAILED)?;
            rows(
                page,
                batch
                    .iter()
                    .zip(info)
                    .map(|(key, i)| json!({"key":key,"type":i.kind,"ttl":i.ttl,"length":i.length})),
            )
        } else {
            let fields = hash::read_fields(link, target, batch)
                .await
                .map_err(|_| FAILED)?;
            rows(
                page,
                fields
                    .into_iter()
                    .map(|f| json!({"field":f.name,"bytes":f.bytes,"value":f.text})),
            )
        };
        (next, names.len(), n)
    };
    if (next != 0 && next == start) || skip > count || (n == 0 && skip < count) {
        return Err(CONFLICT);
    }
    page["next"] = if skip + n < count {
        json!(format!("{start}:{}", skip + n))
    } else if next != 0 {
        json!(next.to_string())
    } else {
        Value::Null
    };
    Ok(())
}

async fn read(link: &mut Link, key: &str, position: &str) -> Result<String, &'static str> {
    let (kind, ttl): (String, i64) = redis::pipe()
        .cmd("TYPE")
        .arg(key)
        .cmd("TTL")
        .arg(key)
        .query_async(&mut link.inner)
        .await
        .map_err(|_| FAILED)?;
    if kind == "none" || ttl == -2 {
        return Err("NOT_FOUND: key does not exist.");
    }
    let mut page = json!({"type":kind,"ttl":ttl,"next":null});
    match kind.as_str() {
        "hash" | "set" => scan(link, &kind, key, position, &mut page).await?,
        "string" => {
            const WINDOW: usize = 1400;
            let start = number(position)
                .filter(|n| *n <= u32::MAX as u64)
                .ok_or(INVALID)? as usize;
            let bytes = keys::string::fetch(link, key, start, WINDOW)
                .await
                .map_err(|_| FAILED)?;
            let part = keys::string::Part::window(start, &bytes, WINDOW);
            page["hex"] = json!(part.hex);
            page["value"] = json!(part.display);
            if part.more {
                page["next"] = json!(part.end.to_string());
            }
        }
        "list" | "zset" | "stream" => {
            let (offset, after) = if kind == "stream" {
                match position {
                    "0" => (0, String::new()),
                    id if stream_id(id) => (0, id.to_owned()),
                    _ => return Err(INVALID),
                }
            } else {
                (
                    number(position)
                        .filter(|n| *n <= u32::MAX as u64)
                        .ok_or(INVALID)? as usize,
                    String::new(),
                )
            };
            let batch = members::read(link, &kind, key, members::Position::range(offset, after))
                .await
                .map_err(|_| FAILED)?
                .ok_or(FAILED)?;
            let used = rows(
                &mut page,
                batch
                    .rows
                    .iter()
                    .map(|(label, text)| json!({"label":label,"value":text})),
            );
            if used < batch.rows.len() || batch.next.is_some() {
                if used == 0 {
                    return Err(FAILED);
                }
                page["next"] = if kind == "stream" {
                    json!(batch.rows[used - 1].0)
                } else {
                    json!((offset + used).to_string())
                };
            }
        }
        _ => return Err("UNSUPPORTED_TYPE: use the desktop to inspect this key."),
    }
    Ok(page.to_string())
}

async fn change(link: &mut Link, a: &Value, kind: Kind) -> Result<String, &'static str> {
    let key = a["key"].as_str().ok_or(INVALID)?;
    let (ack, actual): (String, String) = redis::pipe()
        .cmd("WATCH")
        .arg(key)
        .cmd("TYPE")
        .arg(key)
        .query_async(&mut link.inner)
        .await
        .map_err(|_| FAILED)?;
    if ack != "OK" {
        return Err(FAILED);
    }
    let (command, preview) = match kind {
        Kind::RedisHset if actual == "hash" => {
            let field = a["field"].as_str().ok_or(INVALID)?;
            let row = hash::read_fields(link, key, vec![field.to_owned()])
                .await
                .map_err(|_| CONFLICT)?
                .pop()
                .ok_or(CONFLICT)?;
            if row.text.as_deref() != a["expected"].as_str() {
                return Err(CONFLICT);
            }
            let edit = keys::Edit {
                text: zeroize::Zeroizing::new(a["value"].as_str().ok_or(INVALID)?.to_owned()),
                ttl: None,
                review: true,
            };
            let cmd = row.change(key, &edit).map_err(|_| INVALID)?;
            (
                cmd,
                json!({"key":key,"field":field,"keepTtl":true,"newBytes":edit.text.len()}),
            )
        }
        Kind::RedisExpire if a["keyType"] == actual => {
            let deadline = redis::cmd("PEXPIRETIME")
                .arg(key)
                .query_async::<i64>(&mut link.inner)
                .await
                .map_err(|_| FAILED)?;
            let expected = a["deadlineMs"].as_str().and_then(|s| s.parse::<i64>().ok());
            if deadline < -1 || expected != Some(deadline) {
                return Err(CONFLICT);
            }
            let ttl = expiry(a["seconds"].as_str().ok_or(INVALID)?).ok_or(INVALID)?;
            let cmd = ttl.command(key).map_err(|_| INVALID)?;
            (
                cmd,
                json!({"key":key,"type":actual,"deadlineMs":a["deadlineMs"],"seconds":a["seconds"]}),
            )
        }
        _ => return Err(CONFLICT),
    };
    if a["confirmKey"] == "" {
        return Ok(json!({"preview":preview,"applied":false}).to_string());
    }
    let result = redis::pipe()
        .atomic()
        .add_command(command)
        .query_async::<Option<(i64,)>>(&mut link.inner)
        .await
        .map_err(|_| UNKNOWN)?;
    match result {
        Some((1,)) => Ok("UPDATED 1".into()),
        None | Some((0,)) => Err(CONFLICT),
        _ => Err(UNKNOWN),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    type Test = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn redis_tools_cannot_change_databases_or_bypass_protection() {
        let mut p = Profile::new("redis");
        p.mcp_access = true;
        p.database = "4".into();
        for (kind, args) in [
            (Kind::RedisConsole, json!({"line":"GETRANGE k 0 4095"})),
            (Kind::RedisScan, json!({"prefix":"a[*]","cursor":"5:2"})),
            (Kind::RedisRead, json!({"key":"k","position":"0"})),
            (
                Kind::RedisHset,
                json!({"key":"k","field":"f","expected":"old","value":"new","confirmKey":"k"}),
            ),
            (
                Kind::RedisExpire,
                json!({"key":"k","keyType":"hash","deadlineMs":"-1","seconds":"60","confirmKey":"k"}),
            ),
        ] {
            let tool = kind.tool();
            let line = args.to_string();
            assert_eq!(tool.permitted(&p, &line), tool.read_only);
            p.protect = false;
            p.mcp_read_only = true;
            assert_eq!(tool.permitted(&p, &line), tool.read_only);
            p.mcp_read_only = false;
            assert!(tool.permitted(&p, &line));
            p.tls = false;
            assert!(tool.permitted(&p, &line));
            p.mcp_read_only = true;
            assert_eq!(tool.permitted(&p, &line), tool.read_only);
            p.mcp_read_only = false;
            p.tls = true;
            p.protect = true;
            let mut extra = args;
            extra["database"] = json!("5");
            assert!(kind.parse(&extra.to_string()).is_none());
        }
        for line in [
            "KEYS *",
            "FLUSHALL",
            "SELECT 3",
            "GETRANGE k 0 4096",
            "SET k v",
            "GET k\nDEL k",
        ] {
            assert!(
                Kind::RedisConsole
                    .parse(&json!({"line":line}).to_string())
                    .is_none()
            );
        }
        for seconds in ["-1", "0", "2147483648", ""] {
            let args = json!({"key":"k","keyType":"list","deadlineMs":"-1","seconds":seconds,"confirmKey":"k"});
            assert!(Kind::RedisExpire.parse(&args.to_string()).is_none());
        }
        let hset = json!({"key":"k","field":"f","expected":"a","value":"b","confirmKey":"other"});
        assert!(Kind::RedisHset.parse(&hset.to_string()).is_none());
    }

    #[tokio::test]
    async fn watched_field_preserves_expiry_and_stops_on_a_conflict() -> Test {
        use keys::respond;
        for (ack, response, expected) in [
            ("+OK", "*1\r\n:1\r\n", Ok("UPDATED 1".into())),
            ("+OK", "*-1\r\n", Err(CONFLICT)),
            ("+OK", "*1\r\n:0\r\n", Err(CONFLICT)),
            ("+QUEUED", "", Err(FAILED)),
        ] {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
            let mut p = Profile::new("redis");
            p.host = "127.0.0.1".into();
            p.port = listener.local_addr()?.port();
            p.tls = false;
            let server = tokio::spawn(async move {
                let (mut socket, _) = listener.accept().await?;
                respond(
                    &mut socket,
                    "WATCH k;TYPE k",
                    &format!("{ack}\r\n+hash\r\n"),
                )
                .await?;
                if ack == "+OK" {
                    respond(&mut socket, "HSTRLEN k f", ":3\r\n").await?;
                    respond(&mut socket, "HMGET k f", "*1\r\n$3\r\nold\r\n").await?;
                    respond(
                        &mut socket,
                        "MULTI;HSETEX k FXX KEEPTTL FIELDS 1 f new;EXEC",
                        &format!("+OK\r\n+QUEUED\r\n{response}"),
                    )
                    .await?;
                }
                Ok::<_, std::io::Error>(())
            });
            let mut link = keys::wire::connect(&p, "").await?;
            let args =
                json!({"key":"k","field":"f","expected":"old","value":"new","confirmKey":"k"});
            let result = tokio::time::timeout(
                std::time::Duration::from_secs(3),
                change(&mut link, &args, Kind::RedisHset),
            )
            .await?;
            drop(link);
            server.await??;
            assert_eq!(result, expected);
        }
        Ok(())
    }
}
