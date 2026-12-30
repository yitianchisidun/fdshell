//! An explicitly requested sample. Never fetch a key's value or borrow the
//! directory's WATCH connection. Dropping the task stops the read pipeline.
use super::{
    Profile,
    directory::{decode, prefix_glob},
    wire,
};
use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant};

pub(crate) const FAILED: &str = "内存采样失败，请检查连接或命令权限。";
pub(crate) struct Entry {
    pub name: String,
    pub kind: String,
    pub ttl: i64,
    pub bytes: u64,
}
#[derive(Default)]
pub(crate) struct ResultSet {
    pub entries: Vec<Entry>,
    pub groups: Vec<(String, usize, u64)>,
    pub kinds: Vec<(String, usize, u64)>,
    pub visible: Vec<usize>,
    pub total: u64,
    pub skipped: usize,
    pub expired: usize,
    pub exhausted: bool,
}
impl ResultSet {
    fn rank(&mut self) {
        self.entries
            .sort_by(|a, b| b.bytes.cmp(&a.bytes).then_with(|| a.name.cmp(&b.name)));
        self.filter(false);
    }
    // Only rebuild summaries after a scan or a local filter change.
    pub fn filter(&mut self, permanent: bool) {
        let mut prefixes = BTreeMap::new();
        let mut kinds = BTreeMap::new();
        self.visible.clear();
        self.total = 0;
        for (i, e) in self.entries.iter().enumerate() {
            if permanent && e.ttl != -1 {
                continue;
            }
            self.visible.push(i);
            self.total = self.total.saturating_add(e.bytes);
            let prefix = e.name.split_once(':').map_or("", |(s, _)| s);
            for (map, key) in [(&mut prefixes, prefix), (&mut kinds, e.kind.as_str())] {
                let (count, bytes) = map.entry(key).or_insert((0usize, 0u64));
                *count += 1;
                *bytes = bytes.saturating_add(e.bytes);
            }
        }
        fn sorted(map: BTreeMap<&str, (usize, u64)>) -> Vec<(String, usize, u64)> {
            let mut rows: Vec<_> = map
                .into_iter()
                .map(|(key, (n, bytes))| (key.to_owned(), n, bytes))
                .collect();
            rows.sort_by_key(|row| std::cmp::Reverse(row.2));
            rows
        }
        self.groups = sorted(prefixes);
        self.kinds = sorted(kinds);
    }
}

fn error(e: redis::RedisError) -> &'static str {
    match e.code() {
        Some("NOPERM") => "缺少 SCAN、TYPE、PTTL 或 MEMORY USAGE 权限。",
        Some("ERR")
            if e.detail().is_some_and(|s| {
                s.contains("unknown command") || s.contains("unknown subcommand")
            }) =>
        {
            "此服务不支持内存采样。"
        }
        _ => wire::read_error(&e, FAILED),
    }
}

pub(crate) async fn sample(
    p: Profile,
    auth: Option<wire::Temporary>,
    prefix: String,
    limit: usize,
    secs: u64,
) -> Result<ResultSet, &'static str> {
    let mut result = ResultSet::default();
    let mut link = tokio::time::timeout(Duration::from_secs(6), wire::reopen(&p, auth))
        .await
        .map_err(|_| FAILED)??;
    let mut names = BTreeSet::new();
    let mut cursor = 0;
    let filter = prefix_glob(&prefix);
    let stop = Instant::now() + Duration::from_secs(secs.clamp(1, 15));
    let mut budget = limit.clamp(1, 2000);
    for _ in 0..128 {
        if Instant::now() >= stop {
            break;
        }
        link.begin_batch();
        let batch = redis::cmd("SCAN")
            .arg(cursor)
            .arg("MATCH")
            .arg(&filter)
            .arg("COUNT")
            .arg(64)
            .query_async::<redis::Value>(&mut link.inner)
            .await
            .map_err(error)?;
        let (next, keys, skipped) = decode(cursor, batch)?;
        result.skipped += skipped;
        cursor = next;
        let mut keys = keys
            .into_iter()
            .filter(|k| k.starts_with(&prefix) && names.insert(k.clone()))
            .peekable();
        while budget > 0 && keys.peek().is_some() && Instant::now() < stop {
            let group: Vec<_> = keys.by_ref().take(budget.min(24)).collect();
            let mut pipe = redis::pipe();
            for k in &group {
                pipe.cmd("TYPE")
                    .arg(k)
                    .cmd("PTTL")
                    .arg(k)
                    .cmd("MEMORY")
                    .arg("USAGE")
                    .arg(k)
                    .arg("SAMPLES")
                    .arg(5);
            }
            link.begin_batch();
            let values = pipe
                .query_async::<Vec<redis::Value>>(&mut link.inner)
                .await
                .map_err(error)?;
            if values.len() != group.len() * 3 {
                return Err(FAILED);
            }
            budget -= group.len();
            for (name, v) in group.into_iter().zip(values.as_chunks::<3>().0) {
                match v {
                    [
                        redis::Value::SimpleString(kind),
                        redis::Value::Int(ttl),
                        redis::Value::Int(n),
                    ] if kind != "none" && *ttl >= -1 && *n >= 0 => {
                        result.entries.push(Entry {
                            name,
                            kind: kind.clone(),
                            ttl: *ttl,
                            bytes: *n as u64,
                        });
                    }
                    [_, _, redis::Value::Nil] | [_, redis::Value::Int(-2), _] => {
                        result.expired += 1
                    }
                    _ => return Err(FAILED),
                }
            }
        }
        result.exhausted = cursor == 0 && keys.peek().is_none();
        if cursor == 0 || budget == 0 {
            break;
        }
    }
    result.rank();
    Ok(result)
}

#[test]
fn memory_rank_counts_bytes_and_groups_without_reading_value() {
    let mut set = ResultSet::default();
    for (name, bytes) in [("a:2", 20), ("b:1", 25), ("a:1", 10)] {
        set.entries.push(Entry {
            name: name.into(),
            kind: "hash".into(),
            ttl: -1,
            bytes,
        });
    }
    set.rank();
    assert_eq!(set.entries[0].name, "b:1");
    assert_eq!(set.groups[0], ("a".into(), 2, 30));
    assert_eq!(set.total, 55);
    assert_eq!(set.kinds, [("hash".to_owned(), 3, 55)]);
    set.entries[0].ttl = 0;
    set.entries[2].kind = "string".into();
    set.filter(true);
    assert_eq!(set.visible, [1, 2]);
    assert_eq!(set.total, 30);
    assert_eq!(
        set.kinds,
        [("hash".to_owned(), 1, 20), ("string".to_owned(), 1, 10)]
    );
    set.filter(false);
    assert_eq!(set.total, 55);
}

#[derive(Default)]
pub(crate) struct Analysis {
    pub open: bool,
    pub prefix: String,
    pub limit: usize,
    pub secs: u64,
    pub breakdown: usize,
    pub permanent: bool,
    pub job: Option<crate::task::Task<ResultSet>>,
    pub result: Option<ResultSet>,
    pub error: Option<&'static str>,
}
