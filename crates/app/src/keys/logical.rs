//! Discovery never walks keys. Denied admin commands leave the configured DB usable.
use super::Link;
use std::collections::BTreeMap;

#[derive(Default, Clone)]
pub(crate) struct Databases {
    pub counts: BTreeMap<u32, u64>,
    pub expires: BTreeMap<u32, u64>,
    pub mean_ms: BTreeMap<u32, u64>,
    pub total: u32,
    pub cluster: bool,
    pub known: bool,
}
impl Databases {
    fn from_info(config: Option<u32>, info: &str, cluster: bool, selected: u32) -> Self {
        let mut counts = BTreeMap::new();
        let mut expires = BTreeMap::new();
        let mut mean_ms = BTreeMap::new();
        for line in info.lines() {
            if let Some((db, tail)) = line.strip_prefix("db").and_then(|s| s.split_once(":keys="))
                && let Ok(db) = db.parse::<u32>()
                && let Some(n) = tail.split(',').next().and_then(|s| s.parse().ok())
            {
                counts.insert(db, n);
                for item in tail.split(',').skip(1) {
                    if let Some((key, value)) = item.split_once('=')
                        && let Ok(v) = value.parse::<u64>()
                    {
                        match key {
                            "expires" if v <= n => {
                                expires.insert(db, v);
                            }
                            "avg_ttl" if v > 0 => {
                                mean_ms.insert(db, v);
                            }
                            _ => (),
                        }
                    }
                }
            }
        }
        let highest = counts
            .keys()
            .next_back()
            .copied()
            .unwrap_or_default()
            .max(selected);
        let total = if cluster {
            1
        } else {
            config.unwrap_or_default().max(highest.saturating_add(1))
        };
        Self {
            counts,
            expires,
            mean_ms,
            total,
            cluster,
            known: info.contains("# Keyspace"),
        }
    }
    pub fn count(&self, db: u32) -> String {
        if self.known || self.counts.contains_key(&db) {
            self.counts
                .get(&db)
                .copied()
                .unwrap_or_default()
                .to_string()
        } else {
            String::new()
        }
    }
}
pub(super) async fn discover(link: &mut Link, db: u32) -> Result<Databases, &'static str> {
    let configured = redis::cmd("CONFIG")
        .arg("GET")
        .arg("databases")
        .query_async::<Vec<String>>(&mut link.inner)
        .await
        .ok()
        .and_then(|v| v.get(1)?.parse().ok());
    let info = redis::cmd("INFO")
        .arg("keyspace")
        .query_async::<String>(&mut link.inner)
        .await
        .unwrap_or_default();
    let cluster = redis::cmd("INFO")
        .arg("cluster")
        .query_async::<String>(&mut link.inner)
        .await
        .is_ok_and(|v| v.lines().any(|l| l == "cluster_enabled:1"));
    link.begin_batch();
    let mut dbs = Databases::from_info(configured, &info, cluster, db);
    if configured.is_none() && !cluster {
        discover_selectable(link, db, &mut dbs).await?;
    }
    Ok(dbs)
}

// Managed accounts may allow SELECT but deny CONFIG and INFO. Use the dedicated
// browsing connection only. Never hand it back if we cannot verify its DB.
pub(super) async fn discover_selectable(
    link: &mut Link,
    original: u32,
    dbs: &mut Databases,
) -> Result<(), &'static str> {
    use redis::Value;
    const FAILED: &str = "无法确认 Redis 当前库，请重新连接。";
    let mut pipe = redis::pipe();
    // One round trip for the usual 16 databases, including the first out-of-range
    // index. A failed SELECT leaves the previous DB active: discard its DBSIZE.
    const BOUNDARY: usize = 16;
    for db in 0..=BOUNDARY {
        pipe.cmd("SELECT").arg(db).cmd("DBSIZE");
    }
    pipe.cmd("SELECT").arg(original);
    let Value::Array(replies) = pipe
        .ignore_errors()
        .query_async::<Value>(&mut link.inner)
        .await
        .map_err(|_| FAILED)?
    else {
        return Err(FAILED);
    };
    if replies.len() != (BOUNDARY + 1) * 2 + 1 {
        return Err(FAILED);
    }
    let mut selected = false;
    for (i, pair) in replies.as_chunks::<2>().0.iter().enumerate() {
        if pair[0] != Value::Okay {
            continue;
        }
        selected = true;
        let db = i as u32;
        dbs.total = dbs.total.max(db + 1);
        if let Value::Int(n) = pair[1]
            && n >= 0
        {
            dbs.counts.insert(db, n as u64);
        }
    }
    if !selected {
        return Ok(());
    }
    if replies.last() != Some(&Value::Okay) {
        return Err(FAILED);
    }
    if replies[BOUNDARY * 2] == Value::Okay {
        // Redis database numbers are contiguous. Bound discovery work even for
        // servers configured with many empty DBs, without visiting their keys.
        let mut lo = (dbs.total - 1).min(i32::MAX as u32 - 1);
        let mut hi = i32::MAX as u32;
        while lo + 1 < hi {
            let mid = (lo + (hi - lo) / 2).min(lo.saturating_mul(2));
            match redis::cmd("SELECT")
                .arg(mid)
                .query_async::<()>(&mut link.inner)
                .await
            {
                Ok(()) => lo = mid,
                Err(err)
                    if err.kind()
                        == redis::ErrorKind::Server(redis::ServerErrorKind::ResponseError) =>
                {
                    hi = mid
                }
                Err(_) => return Err(FAILED),
            }
        }
        redis::cmd("SELECT")
            .arg(original)
            .query_async::<()>(&mut link.inner)
            .await
            .map_err(|_| FAILED)?;
        dbs.total = lo + 1;
    }
    link.begin_batch();
    Ok(())
}
#[derive(Default)]
pub(crate) struct Info {
    pub kind: String,
    pub ttl: Option<i64>,
    pub length: Option<i64>,
}
pub(super) async fn metadata(link: &mut Link, names: &[String]) -> Vec<Info> {
    if names.is_empty() {
        return vec![];
    }
    link.begin_batch();
    let mut types = redis::pipe();
    let mut lifetimes = redis::pipe();
    for name in names {
        types.cmd("TYPE").arg(name);
        lifetimes.cmd("TTL").arg(name);
    }
    let mut a = link.inner.clone();
    let mut b = link.inner.clone();
    let (kinds, ttl) = tokio::join!(
        types.query_async::<Vec<String>>(&mut a),
        lifetimes.query_async::<Vec<i64>>(&mut b)
    );
    let kinds = kinds.unwrap_or_default();
    let ttl = ttl.unwrap_or_default();
    let mut info = Vec::with_capacity(names.len());
    let mut sizes = redis::pipe();
    let mut indices = vec![];
    for (i, name) in names.iter().enumerate() {
        let kind = kinds.get(i).cloned().unwrap_or_default();
        let cmd = match kind.as_str() {
            "string" => "STRLEN",
            "hash" => "HLEN",
            "set" => "SCARD",
            "zset" => "ZCARD",
            "list" => "LLEN",
            "stream" => "XLEN",
            _ => "",
        };
        if !cmd.is_empty() {
            indices.push(i);
            sizes.cmd(cmd).arg(name);
        }
        info.push(Info {
            kind,
            ttl: ttl.get(i).copied(),
            length: None,
        });
    }
    if !indices.is_empty()
        && let Ok(values) = sizes.query_async::<Vec<i64>>(&mut link.inner).await
    {
        for (i, n) in indices.into_iter().zip(values) {
            info[i].length = Some(n);
        }
    }
    info
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sparse_keyspaces_and_cluster() {
        let v = Databases::from_info(
            Some(16),
            "# Keyspace\r\ndb7:keys=90000000,expires=4,avg_ttl=92000\r\n",
            false,
            0,
        );
        assert_eq!(v.total, 16);
        assert_eq!(v.count(7), "90000000");
        assert_eq!(v.count(2), "0");
        assert_eq!(v.expires.get(&7), Some(&4));
        assert_eq!(v.mean_ms.get(&7), Some(&92000));
        let restricted = Databases::from_info(Some(16), "", false, 0);
        assert_eq!(restricted.count(2), "");
        assert!(restricted.expires.is_empty() && restricted.mean_ms.is_empty());
        assert_eq!(Databases::from_info(None, "", false, 4).total, 5);
        assert_eq!(Databases::from_info(Some(16), "", true, 0).total, 1);
    }
}
