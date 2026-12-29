//! Binary COPY of the existing text projection. SQL and JSONL still use the
//! same encoders. No server file, program or user-provided query is accepted.
use super::{Encoder, FILE, FORMAT, Result, failure};
use futures_util::TryStreamExt;
use tokio::io::AsyncWriteExt;

const SIGNATURE: &[u8] = b"PGCOPY\n\xff\r\n\0";

// Only for native scripts that create their own tables. Never reset a
// destination sequence on a data-only append. Resolve by ownership on the
// destination, where a generated sequence name may differ from the source.
pub(super) async fn sequences(
    c: &mut sqlx::PgConnection,
    table: &super::Table,
    writer: &mut tokio::io::BufWriter<tokio::fs::File>,
) -> Result<()> {
    let target = super::source(table, true)?;
    let mut seen = std::collections::HashSet::new();
    for (column, schema, sequence, _) in super::owned_sequences(c, table).await? {
        let sql = format!(
            "SELECT last_value, is_called FROM {}.{}",
            super::ident(&schema, true)?,
            super::ident(&sequence, true)?
        );
        let (last, called): (i64, bool) = sqlx::query_as(sqlx::AssertSqlSafe(sql))
            .fetch_one(&mut *c)
            .await
            .map_err(failure)?;
        let mut line = "SELECT pg_catalog.setval(pg_catalog.pg_get_serial_sequence(".to_owned();
        crate::catalog::clipboard::literal(&mut line, &target, "postgres", "text")?;
        line.push_str(", ");
        crate::catalog::clipboard::literal(&mut line, &column, "postgres", "text")?;
        if !seen.insert(column) {
            return Err(FORMAT);
        }
        line.push_str(&format!(")::pg_catalog.regclass, {last}, {called});\n"));
        writer.write_all(line.as_bytes()).await.map_err(|_| FILE)?;
    }
    Ok(())
}

fn take<const N: usize>(data: &mut &[u8]) -> Result<[u8; N]> {
    let (word, rest) = data.split_first_chunk::<N>().ok_or(FORMAT)?;
    *data = rest;
    Ok(*word)
}

fn header(data: &mut &[u8]) -> Result<()> {
    *data = data.strip_prefix(SIGNATURE).ok_or(FORMAT)?;
    if u32::from_be_bytes(take(data)?) & 0xffff0000 != 0 {
        return Err(FORMAT);
    }
    let extra = u32::from_be_bytes(take(data)?) as usize;
    *data = data.get(extra..).ok_or(FORMAT)?;
    Ok(())
}

// One CopyData message per tuple. A header can precede the first tuple
// or the trailer of an empty relation. Offsets never outlive the message.
fn fields(data: &mut &[u8], slots: &mut [Option<std::ops::Range<usize>>]) -> Result<bool> {
    let count = i16::from_be_bytes(take(data)?);
    if count == -1 {
        return if data.is_empty() {
            Ok(false)
        } else {
            Err(FORMAT)
        };
    }
    if count as usize != slots.len() {
        return Err(FORMAT);
    }
    let mut rest = *data;
    for slot in slots {
        let length = i32::from_be_bytes(take(&mut rest)?);
        if length == -1 {
            *slot = None;
        } else {
            let start = data.len() - rest.len();
            rest = rest.get(length as usize..).ok_or(FORMAT)?;
            *slot = Some(start..data.len() - rest.len());
        }
    }
    if !rest.is_empty() {
        return Err(FORMAT);
    }
    Ok(true)
}

pub(super) async fn export(
    c: &mut sqlx::PgConnection,
    projection: &str,
    width: usize,
    encoder: &mut Encoder<'_>,
    writer: &mut tokio::io::BufWriter<tokio::fs::File>,
    meter: &super::meter::Meter,
) -> Result<u64> {
    let sql = format!("COPY ({projection}) TO STDOUT (FORMAT BINARY)");
    let mut stream = c.copy_out_raw(&sql).await.map_err(failure)?;
    let mut count = 0;
    let mut slots = vec![None; width];
    let mut first = true;
    let mut done = false;
    while let Some(frame) = stream.try_next().await.map_err(failure)? {
        if done {
            return Err(FORMAT);
        }
        let mut data = frame.as_ref();
        if first {
            header(&mut data)?;
            first = false;
            if data.is_empty() {
                continue;
            }
        }
        if !fields(&mut data, &mut slots)? {
            done = true;
            continue;
        }
        let line = encoder.row(|i| {
            slots[i]
                .clone()
                .map(|range| std::str::from_utf8(&data[range]).map_err(|_| FORMAT))
                .transpose()
        })?;
        writer.write_all(line).await.map_err(|_| FILE)?;
        count += 1;
        meter.streamed(count);
        if count % 512 == 0 {
            tokio::task::yield_now().await;
        }
    }
    done.then_some(count).ok_or(FORMAT)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn header_and_empty_table_require_the_real_trailer() -> Result<()> {
        let mut empty = &b"PGCOPY\n\xff\r\n\0\0\0\0\0\0\0\0\x01x\xff\xff"[..];
        header(&mut empty)?;
        assert!(!fields(&mut empty, &mut [None])?);
        assert!(header(&mut &b"bad"[..]).is_err());
        assert!(header(&mut &b"PGCOPY\n\xff\r\n\0\0\x01\0\0\0\0\0\0"[..]).is_err());
        Ok(())
    }

    #[test]
    fn null_empty_and_text_are_distinct_and_truncation_never_publishes() -> Result<()> {
        let row = &b"\0\x03\xff\xff\xff\xff\0\0\0\0\0\0\0\x02hi"[..];
        let mut slots = [None, None, None];
        for i in 0..row.len() {
            assert!(fields(&mut &row[..i], &mut slots).is_err());
        }
        let mut data = row;
        assert!(fields(&mut data, &mut slots)?);
        assert_eq!(slots, [None, Some(8..8), Some(12..14)]);
        assert!(fields(&mut &b"\xff\xffx"[..], &mut slots).is_err());
        assert!(fields(&mut &b"\0\x01\xff\xff\xff\xfe"[..], &mut [None]).is_err());
        Ok(())
    }
}
