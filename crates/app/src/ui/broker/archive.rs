//! Offline history exchange. Imported records are never sent or subscribed.
use super::*;
use crate::{files::picker::Pick, task::Task};
use serde::{Deserialize, Serialize};
use std::{
    fs::File,
    io::{BufRead, BufReader, Read, Write},
    path::Path,
};
const INVALID: &str = "消息文件无效";
const LIMIT: u64 = 64 * 1024 * 1024;
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Line {
    at_ms: u64,
    topic: String,
    out: bool,
    qos: u8,
    retain: bool,
    base64: String,
    expiry: Option<u32>,
    #[serde(default)]
    response: String,
    #[serde(default)]
    correlation: String,
    content_type: String,
    properties: Vec<(String, String)>,
}
type Rows = Vec<(u64, bool, Message)>;
pub(super) enum Batch {
    Read(Rows),
    Written,
    Cancel,
}
fn save(path: &Path, data: Rows) -> mqtt::Result<Batch> {
    let mut file = File::create_new(path).map_err(|_| "请选择新文件。")?;
    for (at_ms, out, m) in data {
        let row = Line {
            at_ms,
            topic: m.topic,
            out,
            qos: m.qos,
            retain: m.retain,
            base64: STANDARD.encode(m.body),
            expiry: m.expiry,
            response: m.response,
            correlation: STANDARD.encode(m.correlation),
            content_type: m.content_type,
            properties: m.properties,
        };
        let mut bytes = serde_json::to_vec(&row).map_err(|_| INVALID)?;
        bytes.push(b'\n');
        file.write_all(&bytes).map_err(|_| INVALID)?;
    }
    file.sync_all().map_err(|_| INVALID)?;
    Ok(Batch::Written)
}
fn read(path: &Path) -> mqtt::Result<Batch> {
    let f = File::open(path).map_err(|_| INVALID)?;
    let meta = f.metadata().map_err(|_| INVALID)?;
    if !meta.is_file() || meta.len() > LIMIT {
        return Err(INVALID);
    }
    let mut rows = Vec::new();
    let mut size = 0;
    for line in BufReader::new(f.take(LIMIT + 1)).lines() {
        let line = line.map_err(|_| INVALID)?;
        if rows.len() >= 5000 || line.len() > 2 * mqtt::MAX {
            return Err(INVALID);
        }
        let row: Line = serde_json::from_str(&line).map_err(|_| INVALID)?;
        let m = Message {
            topic: row.topic,
            body: STANDARD.decode(row.base64).map_err(|_| INVALID)?,
            qos: row.qos,
            retain: row.retain,
            expiry: row.expiry,
            response: row.response,
            correlation: STANDARD.decode(row.correlation).map_err(|_| INVALID)?,
            content_type: row.content_type,
            properties: row.properties,
        };
        size += m.size();
        if !m.valid() || size > 16 * 1024 * 1024 {
            return Err(INVALID);
        }
        rows.push((row.at_ms, row.out, m));
    }
    if rows.is_empty() {
        return Err(INVALID);
    }
    Ok(Batch::Read(rows))
}
impl Workspace {
    pub(super) fn pick(&mut self, ctx: &egui::Context, rt: &Runtime, export: bool) {
        let picker = if export {
            Pick::Export("jsonl")
        } else {
            Pick::Messages
        };
        let selection = match picker.open(ctx.clone()) {
            Ok(s) => s,
            Err(e) => {
                self.error = e;
                return;
            }
        };
        let data = export.then(|| {
            self.history
                .rows
                .iter()
                .filter(|r| self.history.visible(r))
                .map(|r| (r.time, r.out, r.msg.clone()))
                .collect()
        });
        self.file = Some(Task::start(rt, ctx, INVALID, async move {
            let Some(path) = selection
                .await
                .map_err(|_| INVALID)?
                .and_then(|mut paths| paths.pop())
            else {
                return Ok(Batch::Cancel);
            };
            tokio::task::spawn_blocking(move || match data {
                Some(rows) => save(&path, rows),
                None => read(&path),
            })
            .await
            .map_err(|_| INVALID)?
        }));
    }
    pub(super) fn poll_file(&mut self, ctx: &egui::Context) {
        let Some(result) = self.file.as_mut().and_then(Task::poll) else {
            return;
        };
        self.file = None;
        match result {
            Ok(Batch::Read(rows)) => {
                for (at, out, m) in rows {
                    self.history.push(m, out);
                    if let Some(r) = self.history.rows.back_mut() {
                        r.time = at;
                        r.observed = None;
                    }
                }
                feedback::success(ctx, "已导入")
            }
            Ok(Batch::Written) => feedback::success(ctx, "已导出"),
            Ok(Batch::Cancel) => (),
            Err(e) => self.error = e,
        }
    }
}
#[test]
fn records_round_trip_without_overwriting() -> std::result::Result<(), Box<dyn std::error::Error>> {
    let path = std::env::temp_dir().join(format!("fd-mqtt-{}.jsonl", getrandom::u64()?));
    let msg = Message {
        topic: "line/二".into(),
        body: vec![255, 0, 10],
        ..Default::default()
    };
    save(&path, vec![(1, true, msg.clone())])?;
    assert!(save(&path, vec![]).is_err());
    let result = read(&path);
    std::fs::remove_file(path)?;
    assert!(matches!(result?,Batch::Read(rows) if rows==[(1,true,msg)]));
    Ok(())
}

pub(in crate::ui) fn pick_identity(
    ctx: &egui::Context,
    rt: &Runtime,
) -> mqtt::Result<Task<Option<Zeroizing<String>>>> {
    const BAD: &str = "客户端证书与私钥不匹配或格式无效。";
    let selection = Pick::ClientPem.open(ctx.clone())?;
    Ok(Task::start(rt, ctx, BAD, async move {
        let Some(paths) = selection.await.map_err(|_| BAD)? else {
            return Ok(None);
        };
        tokio::task::spawn_blocking(move || {
            if !(1..=2).contains(&paths.len()) {
                return Err(BAD);
            }
            let mut pem = Zeroizing::new(String::with_capacity(16386));
            for path in paths {
                let f = File::open(path).map_err(|_| BAD)?;
                if !f.metadata().map_err(|_| BAD)?.is_file() {
                    return Err(BAD);
                }
                f.take(16385 - pem.len() as u64)
                    .read_to_string(&mut pem)
                    .map_err(|_| BAD)?;
                if !pem.ends_with('\n') {
                    pem.push('\n');
                }
                if pem.len() > 16384 {
                    return Err(BAD);
                }
            }
            mqtt::check_identity(&pem).map_err(|_| BAD)?;
            Ok(Some(pem))
        })
        .await
        .map_err(|_| BAD)?
    }))
}
