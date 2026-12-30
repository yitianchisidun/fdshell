use super::*;
use serde::de::{MapAccess, Visitor};
use serde_json::value::RawValue;
use std::fmt;

struct Members<'a>(Vec<(String, &'a RawValue)>);
struct Object;
impl<'a> Visitor<'a> for Object {
    type Value = Members<'a>;
    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("object")
    }
    fn visit_map<M: MapAccess<'a>>(self, mut m: M) -> Result<Self::Value, M::Error> {
        let mut items = vec![];
        while let Some(pair) = m.next_entry()? {
            items.push(pair);
        }
        Ok(Members(items))
    }
}
pub(super) type Fields = BTreeMap<String, String>;
fn flatten(
    raw: &RawValue,
    path: String,
    out: &mut Fields,
    depth: usize,
) -> Result<(), &'static str> {
    if depth > 24 || out.len() >= 4096 || path.len() > 512 {
        return Err("内容超过对比上限，显示原文。");
    }
    let s = raw.get();
    let kind = s.as_bytes().first();
    let token = match kind {
        Some(b'{') => "{}".into(),
        Some(b'[') => "[]".into(),
        Some(b'"') => serde_json::from_str::<String>(s)
            .ok()
            .and_then(|v| serde_json::to_string(&v).ok())
            .ok_or(BAD)?,
        _ => s.to_owned(),
    };
    if out.insert(path.clone(), token).is_some() {
        return Err("存在重复字段，显示原文。");
    }
    match kind {
        Some(b'{') => {
            let mut de = serde_json::Deserializer::from_str(s);
            for (name, v) in serde::Deserializer::deserialize_map(&mut de, Object)
                .map_err(|_| BAD)?
                .0
            {
                let name = name.replace('~', "~0").replace('/', "~1");
                flatten(v, format!("{path}/{name}"), out, depth + 1)?;
            }
        }
        Some(b'[') => {
            for (i, v) in serde_json::from_str::<Vec<&RawValue>>(s)
                .map_err(|_| BAD)?
                .into_iter()
                .enumerate()
            {
                flatten(v, format!("{path}/{i}"), out, depth + 1)?;
            }
        }
        _ => {}
    }
    Ok(())
}
const BAD: &str = "不是有效 JSON，显示原文。";
pub(super) fn parse(data: &[u8]) -> Result<Fields, &'static str> {
    if data.len() > 65536 {
        return Err("内容超过对比上限，显示原文。");
    }
    let mut out = Fields::new();
    flatten(
        serde_json::from_slice(data).map_err(|_| BAD)?,
        String::new(),
        &mut out,
        0,
    )?;
    Ok(out)
}
pub(super) fn scalar(v: &str) -> bool {
    !matches!(v, "null" | "[]" | "{}" | "\"\"")
}

pub(super) fn pointer(data: &[u8], key: &str) -> Result<Option<String>, &'static str> {
    Ok(parse(data)?.remove(key).filter(|v| scalar(v)))
}

#[cfg(test)]
fn diff(a: &[u8], b: &[u8], ignored: &str) -> Result<String, &'static str> {
    compare(a, b, ignored).map(|(s, _)| s)
}

pub(super) fn compare(
    a: &[u8],
    b: &[u8],
    ignored: &str,
) -> Result<(String, Box<comparison::Table>), &'static str> {
    let mut table = Box::<comparison::Table>::default();
    use std::fmt::Write;
    let a = parse(a)?;
    let b = parse(b)?;
    let ignore: Vec<_> = ignored
        .split(',')
        .map(str::trim)
        .filter(|k| k.starts_with('/'))
        .collect();
    let mut s = String::new();
    let mut skipped = 0;
    for k in a.keys().chain(b.keys()).collect::<BTreeSet<_>>() {
        let (old, new) = (a.get(k), b.get(k));
        if old == new {
            continue;
        }
        // An added/removed nonempty branch already has rows for its
        // children. Never render a second, misleading empty object for it.
        if (old.is_none() || new.is_none())
            && matches!(old.or(new).map(String::as_str), Some("{}" | "[]"))
        {
            let prefix = format!("{k}/");
            let map = if old.is_none() { &b } else { &a };
            if map
                .range(prefix.clone()..)
                .next()
                .is_some_and(|(path, _)| path.starts_with(&prefix))
            {
                continue;
            }
        }
        if ignore
            .iter()
            .any(|p| k == p || k.strip_prefix(*p).is_some_and(|s| s.starts_with('/')))
        {
            skipped += 1;
            continue;
        }
        table.add(k, old, new);
        let delta = old
            .zip(new)
            .and_then(|(x, y)| y.parse::<i128>().ok()?.checked_sub(x.parse::<i128>().ok()?))
            .map_or_else(String::new, |n| format!("  ({n:+})"));
        let _ = writeln!(
            s,
            "{}  {} → {}{delta}",
            if k.is_empty() {
                "$".to_owned()
            } else {
                k.escape_debug().to_string()
            },
            old.map_or("∅", String::as_str),
            new.map_or("∅", String::as_str)
        );
        if s.len() > 256 * 1024 {
            return Err("内容超过对比上限，显示原文。");
        }
    }
    if s.is_empty() {
        s.push_str(l("没有字段变化"));
        s.push('\n');
    }
    if !ignore.is_empty() {
        s.insert_str(0, &format!("{} {skipped}\n", l("已忽略")));
    }
    table.skipped = skipped;
    Ok((s, table))
}
pub(super) fn number(s: &str) -> Option<f64> {
    // Limit the chart to numbers whose integer part can be represented safely.
    s.parse::<f64>()
        .ok()
        .filter(|v| v.abs() < (1_u64 << 53) as f64)
}

#[test]
fn structural_paths_order_null_dupes_and_numbers() {
    let x = br#"{"id":12345678901234567890123456,"a/b":[null,1]}"#;
    let y = br#"{"a/b":[null,"1"],"id":12345678901234567890123457}"#;
    let r = diff(x, y, "").unwrap_or_default();
    assert!(r.contains("/a~1b/1") && r.contains("3457") && !r.contains("/a~1b/0"));
    assert!(!diff(x, y, "/a~1b").unwrap_or_default().contains("/a~1b/1"));
    assert!(parse(br#"{"a":2,"\u0061":3}"#).is_err());
    assert!(diff(br#"{"a":1,"b":2}"#, br#"{"b":2,"a":1}"#, "").is_ok_and(|s| !s.contains('→')));
    assert!(diff(b"[]", b"[null]", "").is_ok_and(|s| s.contains("∅")));
    assert!(diff(b"[71]", b"[64]", "").is_ok_and(|s| s.contains("(-7)")));
    assert!(number("12345678901234567890123456").is_none());
}
