//! Each read advances a bounded range or an opaque server cursor.
use super::{Link, READ, valid_text};
use std::{collections::HashSet, sync::Arc};

const PAGE: usize = 32;
#[derive(Default, Clone)]
pub(crate) struct Position {
    offset: usize,
    kind: &'static str,
    cursor: u64,
    batch: Arc<[Vec<u8>]>,
    index: usize,
    after: String,
}
pub(crate) struct Members {
    pub rows: Vec<(String, String)>,
    pub next: Option<Position>,
    pub offset: usize,
}
impl Position {
    pub(crate) fn range(offset: usize, after: String) -> Self {
        Self {
            offset,
            after,
            ..Self::default()
        }
    }
}
fn append_value(text: &mut String, bytes: &[u8]) {
    if let Ok(s) = std::str::from_utf8(bytes)
        && valid_text(s)
    {
        text.push_str(s);
        return;
    }
    text.push_str("0x");
    use std::fmt::Write as _;
    for b in bytes.iter().take(64) {
        let _ = write!(text, "{b:02x}");
    }
    if bytes.len() > 64 {
        text.push('…');
    }
}
pub(crate) fn display(bytes: &[u8]) -> String {
    let mut text = String::new();
    append_value(&mut text, bytes);
    text
}
fn stream_fields(values: &[Vec<u8>]) -> Result<String, &'static str> {
    let (pairs, extra) = values.as_chunks::<2>();
    if pairs.is_empty() || !extra.is_empty() {
        return Err(READ);
    }
    let mut text = String::new();
    for (index, [field, value]) in pairs.iter().enumerate() {
        if index > 0 {
            text.push_str("  ·  ");
        }
        append_value(&mut text, field);
        text.push_str(" = ");
        append_value(&mut text, value);
    }
    Ok(text)
}
pub(crate) async fn read(
    link: &mut Link,
    kind: &str,
    key: &str,
    mut pos: Position,
) -> Result<Option<Members>, &'static str> {
    // A key can be replaced between reads. A cursor belongs to one type only.
    if !pos.kind.is_empty() && pos.kind != kind {
        pos = Position::default();
    }
    pos.kind = match kind {
        "set" => "set",
        "stream" => "stream",
        "list" => "list",
        "zset" => "zset",
        _ => return Ok(None),
    };
    let offset = pos.offset;
    let end = offset.saturating_add(PAGE);
    let mut rows = vec![];
    link.begin_batch();
    let more = match kind {
        "set" => {
            // COUNT is a hint. Keep a single bounded RESP batch shared by
            // UI retries, keyed by the original bytes, never by the hex preview.
            for _ in 0..4 {
                if pos.index < pos.batch.len() {
                    break;
                }
                link.begin_batch();
                let (cursor, items): (u64, Vec<Vec<u8>>) = redis::cmd("SSCAN")
                    .arg(key)
                    .arg(pos.cursor)
                    .arg("COUNT")
                    .arg(PAGE)
                    .query_async(&mut link.inner)
                    .await
                    .map_err(|_| READ)?;
                if cursor != 0 && cursor == pos.cursor {
                    return Err(READ);
                }
                pos.cursor = cursor;
                let mut seen: HashSet<_> = pos.batch.iter().collect();
                let fresh = items
                    .iter()
                    .filter(|member| seen.insert(member))
                    .cloned()
                    .collect::<Vec<_>>();
                if !fresh.is_empty() {
                    pos.batch = fresh.into();
                    pos.index = 0;
                    break;
                }
                if cursor == 0 {
                    break;
                }
            }
            let stop = pos.batch.len().min(pos.index + PAGE);
            for (i, item) in pos.batch[pos.index..stop].iter().enumerate() {
                rows.push(((offset + i + 1).to_string(), display(item)));
            }
            pos.index = stop;
            pos.cursor != 0 || stop < pos.batch.len()
        }
        "list" => {
            let items: Vec<Vec<u8>> = redis::cmd("LRANGE")
                .arg(key)
                .arg(offset)
                .arg(end)
                .query_async(&mut link.inner)
                .await
                .map_err(|_| READ)?;
            let more = items.len() > PAGE;
            for (i, item) in items.into_iter().take(PAGE).enumerate() {
                rows.push(((offset + i).to_string(), display(&item)));
            }
            more
        }
        "zset" => {
            let items: Vec<(Vec<u8>, String)> = redis::cmd("ZRANGE")
                .arg(key)
                .arg(offset)
                .arg(end)
                .arg("WITHSCORES")
                .query_async(&mut link.inner)
                .await
                .map_err(|_| READ)?;
            let more = items.len() > PAGE;
            for (item, score) in items.into_iter().take(PAGE) {
                rows.push((score, display(&item)));
            }
            more
        }
        "stream" => {
            let start = if pos.after.is_empty() {
                "-".to_string()
            } else {
                format!("({}", pos.after)
            };
            let items: Vec<(String, Vec<Vec<u8>>)> = redis::cmd("XRANGE")
                .arg(key)
                .arg(start)
                .arg("+")
                .arg("COUNT")
                .arg(PAGE + 1)
                .query_async(&mut link.inner)
                .await
                .map_err(|_| READ)?;
            let more = items.len() > PAGE;
            for (id, values) in items.into_iter().take(PAGE) {
                pos.after.clone_from(&id);
                rows.push((id, stream_fields(&values)?));
            }
            more
        }
        _ => return Ok(None),
    };
    pos.offset = offset.saturating_add(rows.len());
    Ok(Some(Members {
        rows,
        next: more.then_some(pos),
        offset,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stream_fields_preserve_pairs_and_reject_incomplete_replies() {
        let mut values = vec![
            b"lab".to_vec(),
            "在线".as_bytes().to_vec(),
            b"lab".to_vec(),
            vec![0, 255],
            vec![],
            vec![],
        ];
        assert_eq!(
            stream_fields(&values).as_deref(),
            Ok("lab = 在线  ·  lab = 0x00ff  ·   = ")
        );
        values.pop();
        assert_eq!(stream_fields(&values), Err(READ));
        assert_eq!(stream_fields(&[]), Err(READ));
        assert_eq!(display(&[0; 65]), format!("0x{}…", "00".repeat(64)));
    }

    #[tokio::test]
    async fn set_scan_pages_compact_replies_and_rejects_stuck_cursor()
    -> Result<(), Box<dyn std::error::Error>> {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let mut p = crate::Profile::new("redis");
        p.host = "127.0.0.1".into();
        p.port = listener.local_addr()?.port();
        p.tls = false;
        let fixture = tokio::spawn(async move {
            use crate::keys::respond;
            let (mut socket, _) = listener.accept().await?;
            respond(&mut socket, "SSCAN k 0 COUNT 32", "*2\r\n$1\r\n7\r\n*0\r\n").await?;
            let mut data = String::from("*2\r\n$1\r\n8\r\n*36\r\n");
            for i in (0..35).chain([1]) {
                data.push_str(&format!("$2\r\n{i:02}\r\n"));
            }
            respond(&mut socket, "SSCAN k 7 COUNT 32", &data).await?;
            respond(
                &mut socket,
                "SSCAN k 8 COUNT 32",
                "*2\r\n$1\r\n9\r\n*2\r\n$2\r\n34\r\n$2\r\n35\r\n",
            )
            .await?;
            respond(&mut socket, "SSCAN k 9 COUNT 32", "*2\r\n$1\r\n9\r\n*0\r\n").await
        });
        let mut link = crate::keys::wire::connect(&p, "").await?;
        let mut pos = Position::default();
        for (offset, size, last) in [(0, 32, "31"), (32, 3, "34"), (35, 1, "35")] {
            let page = read(&mut link, "set", "k", pos)
                .await?
                .ok_or("missing page")?;
            assert_eq!((page.offset, page.rows.len()), (offset, size));
            assert_eq!(page.rows.last().map(|v| v.1.as_str()), Some(last));
            pos = page.next.ok_or("missing cursor")?;
        }
        assert!(read(&mut link, "set", "k", pos).await.is_err());
        fixture.await??;
        Ok(())
    }
}
