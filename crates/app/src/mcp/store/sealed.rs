//! The journal owns two independent random keys. Only opaque equality tags
//! are indexed. Neither raw client strings nor tool arguments enter this layer.
use super::{ACTIONS, CLIENTS, COMMANDS, Entry, SERVICES, client_parts, label, ordinal};
use crate::storage::Key;
use rusqlite::{Connection, Error, Result, Row, params, types::Value};
use std::cell::OnceCell;
use std::time::{Duration, UNIX_EPOCH};
use zeroize::Zeroizing;

const BODY: &[u8] = b"fdshell/audit/v3/body";
const INDEX: &[u8] = b"fdshell/audit/v3/index";
pub(super) const COLUMNS: [&str; 7] = [
    "client", "session", "target", "service", "action", "command", "ok",
];
pub(super) const TABLE: &str = "CREATE TABLE events (
    id INTEGER PRIMARY KEY AUTOINCREMENT CHECK(id>0),
    payload BLOB NOT NULL CHECK(length(payload)=92),
    client BLOB NOT NULL, session BLOB NOT NULL, target BLOB NOT NULL,
    service BLOB NOT NULL, action BLOB NOT NULL, command BLOB NOT NULL, ok BLOB NOT NULL
) STRICT";
pub(super) const KEYS: &str = "CREATE TABLE protection (
    id INTEGER PRIMARY KEY CHECK(id=1),
    body BLOB NOT NULL CHECK(length(body) BETWEEN 1 AND 4096),
    idx BLOB NOT NULL CHECK(length(idx) BETWEEN 1 AND 4096),
    proof BLOB NOT NULL CHECK(length(proof)=44)
) STRICT";
pub(super) const DETAILS: &str = "CREATE TABLE details (
    event INTEGER PRIMARY KEY REFERENCES events(id) ON DELETE CASCADE,
    body BLOB NOT NULL CHECK(length(body) BETWEEN 29 AND 8220)
) STRICT";
const BAD: Error = Error::InvalidQuery;
type Fields = [i64; 8];
type Tag = [u8; 16];

pub(super) struct Keys {
    body: Key,
    index: Key,
    tags: [Vec<OnceCell<Tag>>; COLUMNS.len()],
}
impl Keys {
    fn new(body: Key, index: Key) -> Self {
        // Only fixed dictionary ordinals may be cached, never session or
        // target identifiers. Each open journal owns its own index key.
        let sizes = [
            CLIENTS.len(),
            0,
            0,
            SERVICES.len(),
            ACTIONS.len(),
            COMMANDS.len(),
            2,
        ];
        Self {
            body,
            index,
            tags: sizes.map(|n| vec![OnceCell::new(); n]),
        }
    }

    fn index_tag(&self, column: usize, value: i64) -> Result<Tag> {
        let slot = usize::try_from(value)
            .ok()
            .and_then(|n| self.tags[column].get(n));
        if let Some(tag) = slot.and_then(OnceCell::get) {
            return Ok(*tag);
        }
        let tag = self
            .index
            .search_tag(column as u8, value)
            .map_err(|_| BAD)?;
        if let Some(slot) = slot {
            let _ = slot.set(tag);
        }
        Ok(tag)
    }

    pub(super) fn create(db: &Connection) -> Result<Self> {
        let (body, wrapped) = Key::generate(BODY).map_err(|_| BAD)?;
        let (index, idx) = Key::generate(INDEX).map_err(|_| BAD)?;
        let proof = body
            .seal(&index.search_tag(255, 0).map_err(|_| BAD)?, BODY)
            .map_err(|_| BAD)?;
        db.execute(
            "INSERT INTO protection VALUES(1,?,?,?)",
            params![wrapped, idx, proof],
        )?;
        Ok(Self::new(body, index))
    }
    pub(super) fn load(db: &Connection) -> Result<Self> {
        db.query_row(
            "SELECT body,idx,proof FROM protection WHERE id=1",
            [],
            |r| {
                let body = Key::restore(r.get_ref(0)?.as_blob()?, BODY).map_err(|_| BAD)?;
                let index = Key::restore(r.get_ref(1)?.as_blob()?, INDEX).map_err(|_| BAD)?;
                let proof = body.open(r.get_ref(2)?.as_blob()?, BODY).map_err(|_| BAD)?;
                if proof.as_slice() != index.search_tag(255, 0).map_err(|_| BAD)? {
                    return Err(BAD);
                }
                Ok(Self::new(body, index))
            },
        )
    }
    pub(super) fn tag(&self, column: &str, value: i64) -> Result<Value> {
        let i = COLUMNS.iter().position(|&c| c == column).ok_or(BAD)?;
        Ok(Value::Blob(self.index_tag(i, value)?.to_vec()))
    }
    pub(super) fn insert(&self, db: &Connection, id: i64, event: &Entry) -> Result<()> {
        let (client, session) = client_parts(&event.client);
        let fields: Fields = [
            i64::try_from(
                event
                    .at
                    .duration_since(UNIX_EPOCH)
                    .map_err(|_| BAD)?
                    .as_millis(),
            )
            .map_err(|_| BAD)?,
            client as i64,
            session.unwrap_or(0),
            event
                .target
                .map(|v| i64::try_from(v).ok().filter(|v| *v > 0).ok_or(BAD))
                .transpose()?
                .unwrap_or(0),
            ordinal(SERVICES, event.service)? as i64,
            ordinal(ACTIONS, event.action)? as i64,
            event
                .command
                .map(|c| ordinal(COMMANDS, c).map(|v| v as i64))
                .transpose()?
                .unwrap_or(-1),
            i64::from(event.ok),
        ];
        let mut bytes = Zeroizing::new([0; 64]);
        for (out, n) in bytes.as_chunks_mut::<8>().0.iter_mut().zip(fields) {
            out.copy_from_slice(&n.to_le_bytes());
        }
        // Authenticate the presence bit separately from the searchable outcome.
        if event.detail.is_some() {
            bytes[56] |= 2;
        }
        let payload = self
            .body
            .seal(&*bytes, &id.to_le_bytes())
            .map_err(|_| BAD)?;
        let mut tags = [[0u8; 16]; COLUMNS.len()];
        for (i, tag) in tags.iter_mut().enumerate() {
            *tag = self.index_tag(i, fields[i + 1])?;
        }
        let [client, session, target, service, action, command, ok] = tags;
        db.prepare_cached("INSERT INTO events VALUES(?,?,?,?,?,?,?,?,?)")?
            .execute(params![
                id, payload, client, session, target, service, action, command, ok
            ])?;
        if let Some(detail) = &event.detail {
            if detail.is_empty() || detail.len() > super::super::detail::LIMIT {
                return Err(BAD);
            }
            let body = self
                .body
                .seal(detail.as_bytes(), &Self::binding(id as u64))
                .map_err(|_| BAD)?;
            db.prepare_cached("INSERT INTO details VALUES(?,?)")?
                .execute(params![id, body])?;
        }
        Ok(())
    }
    fn binding(id: u64) -> [u8; 9] {
        let mut aad = [1; 9];
        aad[1..].copy_from_slice(&id.to_le_bytes());
        aad
    }
    pub(super) fn detail(&self, r: &Row<'_>) -> Result<Option<String>> {
        let (id, event) = self.decode(r)?;
        let Some(_) = event.detail else {
            return Ok(None);
        };
        let blob = r.get_ref(9)?.as_blob()?;
        if blob.len() > super::super::detail::LIMIT + 28 {
            return Err(BAD);
        }
        let raw = self.body.open(blob, &Self::binding(id)).map_err(|_| BAD)?;
        Ok(Some(std::str::from_utf8(&raw).map_err(|_| BAD)?.to_owned()))
    }
    pub(super) fn decode(&self, r: &Row<'_>) -> Result<(u64, Entry)> {
        let id: u64 = r.get(0)?;
        let bytes = self
            .body
            .open(r.get_ref(1)?.as_blob()?, &id.to_le_bytes())
            .map_err(|_| BAD)?;
        if bytes.len() != 64 {
            return Err(BAD);
        }
        let mut fields: Fields = [0; 8];
        for (n, part) in fields.iter_mut().zip(bytes.as_chunks::<8>().0) {
            *n = i64::from_le_bytes(*part);
        }
        if !(0..=3).contains(&fields[7]) {
            return Err(BAD);
        }
        let detailed = fields[7] & 2 != 0;
        fields[7] &= 1;
        for (i, n) in fields[1..].iter().enumerate() {
            if r.get_ref(i + 2)?.as_blob()? != self.index_tag(i, *n)? {
                return Err(BAD);
            }
        }
        let [ms, client, session, target, service, action, command, ok] = fields;
        let name = if (super::TAG_BASE as i64..2 * super::TAG_BASE as i64).contains(&client) {
            format!("MCP-{:06X}", client - super::TAG_BASE as i64)
        } else {
            label(CLIENTS, client as usize)?.to_owned()
        };
        Ok((
            id,
            Entry {
                at: UNIX_EPOCH
                    .checked_add(Duration::from_millis(ms as u64))
                    .ok_or(BAD)?,
                client: if session > 0 {
                    format!("{name} #{session}")
                } else {
                    name
                },
                target: (target > 0).then_some(target as u64),
                service: label(SERVICES, service as usize)?,
                action: label(ACTIONS, action as usize)?,
                command: (command >= 0)
                    .then(|| label(COMMANDS, command as usize))
                    .transpose()?,
                detail: detailed.then(String::new),
                ok: ok == 1,
            },
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cached_tags_match_index_and_stay_local_to_the_journal() -> Result<()> {
        let new_keys = || -> Result<Keys> {
            Ok(Keys::new(
                Key::temporary().map_err(|_| BAD)?,
                Key::temporary().map_err(|_| BAD)?,
            ))
        };
        let keys = new_keys()?;
        let other = new_keys()?;
        assert!(keys.tags[1].is_empty() && keys.tags[2].is_empty());
        for (i, slots) in keys.tags.iter().enumerate() {
            for value in (-1..=slots.len() as i64).chain([i64::MAX]) {
                let raw = keys.index.search_tag(i as u8, value).map_err(|_| BAD)?;
                assert_eq!(keys.index_tag(i, value)?, raw);
                assert_eq!(keys.index_tag(i, value)?, raw);
                assert_ne!(other.index_tag(i, value)?, raw);
            }
            assert!(slots.iter().all(|slot| slot.get().is_some()));
        }
        Ok(())
    }
}
