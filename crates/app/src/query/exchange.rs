//! File operations stay local and are scoped to the originating editor.
use super::{Draft, Preview};
use crate::{
    egui,
    files::picker::{Pick, Selection},
    task::Task,
};
use std::{
    fs::File,
    io::{Read, Write},
    path::Path,
};
use tokio::{runtime::Runtime, sync::oneshot::error::TryRecvError};

type Result<T> = std::result::Result<T, &'static str>;
// Keep editable documents in the same budget as the remote editor.
// Bulk table imports use a separate streaming reader.
const EDIT_BYTES: usize = crate::files::preview::DOCUMENT_LIMIT;
const LARGE: &str = "SQL 文件超过 2 MiB。批量数据请使用表导入，其他脚本请分段打开。";
const INVALID: &str = "请选择非空的 UTF-8 SQL 文件。";
const FAILED: &str = "文件操作失败，请检查路径和权限。";
const SHORT: &str = "结果含截断或未读取的值，请缩小查询字段范围后导出。";

#[derive(Clone, Copy)]
pub(crate) enum Format {
    Open,
    Sql,
    Csv,
    Json,
}
pub(crate) enum Job {
    Choose(Selection, Format, String),
    Work(Task<Option<String>>),
}
impl Format {
    pub fn choose(self, d: &Draft, ctx: &egui::Context) -> Result<Job> {
        let picker = match self {
            Self::Open => Pick::Sql,
            Self::Sql => Pick::Export("sql"),
            Self::Csv => Pick::Export("csv"),
            Self::Json => Pick::Export("json"),
        };
        Ok(Job::Choose(
            picker.open(ctx.clone())?,
            self,
            d.doc.text.clone(),
        ))
    }
}
pub(crate) fn csv(value: &str, out: &mut String) {
    out.push('"');
    if value
        .trim_start()
        .starts_with(['=', '+', '-', '@', '＝', '＋', '－', '＠'])
        || value.starts_with(['\r', '\n', '\t'])
    {
        out.push('\'');
    }
    for c in value.chars() {
        if c == '"' {
            out.push('"')
        }
        out.push(c)
    }
    out.push('"');
}
type Values = Vec<Vec<Option<String>>>;
fn snapshot(d: &Draft) -> Result<(Vec<String>, Values)> {
    let v = d.result.as_ref().ok_or(FAILED)?;
    let rows = if let Some(view) = &d.view
        && view.rows.len() == v.rows.len()
    {
        view.rows
            .iter()
            .map(|&i| row(v, i))
            .collect::<Result<_>>()?
    } else {
        (0..v.rows.len())
            .map(|i| row(v, i))
            .collect::<Result<_>>()?
    };
    Ok((v.columns.iter().map(|c| c.0.clone()).collect(), rows))
}
fn row(v: &Preview, i: usize) -> Result<Vec<Option<String>>> {
    v.rows
        .get(i)
        .ok_or(FAILED)?
        .iter()
        .enumerate()
        .map(|(j, x)| {
            if v.excluded[j] || x.chars().count() > 256 && v.columns[j].1 != "plan" {
                return Err(SHORT);
            }
            Ok((!v.nulls[i][j]).then(|| x.clone()))
        })
        .collect()
}
fn encode(header: Vec<String>, rows: Values, json: bool) -> Result<String> {
    if json {
        #[derive(serde::Serialize)]
        struct Results {
            columns: Vec<String>,
            rows: Values,
        }
        return serde_json::to_string(&Results {
            columns: header,
            rows,
        })
        .map_err(|_| FAILED);
    }
    let mut out = String::from("\u{feff}");
    for line in std::iter::once(header.into_iter().map(Some).collect()).chain(rows) {
        for (j, v) in line.iter().enumerate() {
            if j > 0 {
                out.push(',')
            }
            if let Some(text) = v {
                csv(text, &mut out)
            }
        }
        out.push_str("\r\n");
    }
    Ok(out)
}
fn read(path: &Path) -> Result<String> {
    if !path.is_file()
        || !path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("sql"))
    {
        return Err(INVALID);
    }
    let mut body = String::new();
    let input = File::open(path).map_err(|_| FAILED)?;
    let bytes = usize::try_from(input.metadata().map_err(|_| FAILED)?.len()).map_err(|_| FAILED)?;
    if bytes > EDIT_BYTES {
        return Err(LARGE);
    }
    body.try_reserve_exact(bytes).map_err(|_| FAILED)?;
    input
        .take(EDIT_BYTES as u64 + 1)
        .read_to_string(&mut body)
        .map_err(|_| INVALID)?;
    if body.len() > EDIT_BYTES {
        return Err(LARGE);
    }
    if body.starts_with('\u{feff}') {
        body.drain(..3);
    }
    if body.trim().is_empty() || body.contains('\0') {
        return Err(INVALID);
    }
    Ok(body)
}
fn save(path: &Path, body: &str, ext: &str) -> Result<()> {
    if !path
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case(ext))
    {
        return Err("请保留所选格式的文件扩展名。");
    }
    let (out, mut file) = crate::output::Output::create(path).map_err(|e| {
        if e.kind() == std::io::ErrorKind::AlreadyExists {
            "文件已存在，请另选文件名。"
        } else {
            FAILED
        }
    })?;
    file.write_all(body.as_bytes())
        .and_then(|_| file.sync_all())
        .map_err(|_| "文件写入未完成，请检查磁盘空间。")?;
    drop(file);
    out.publish(path).map_err(|_| FAILED)
}
pub(crate) fn poll(
    d: &mut Draft,
    rt: &Runtime,
    ctx: &egui::Context,
) -> Result<Option<&'static str>> {
    let Some(job) = d.exchange.take() else {
        return Ok(None);
    };
    match job {
        Job::Choose(mut rx, format, before) => {
            let paths = match rx.try_recv() {
                Ok(Some(paths)) => paths,
                Ok(None) => return Ok(None),
                Err(TryRecvError::Empty) => {
                    d.exchange = Some(Job::Choose(rx, format, before));
                    return Ok(None);
                }
                Err(_) => return Err(FAILED),
            };
            if before != d.doc.text {
                return Err("查询已改变，请重新选择文件。");
            }
            let path = paths.into_iter().next().ok_or(FAILED)?;
            let data = if matches!(format, Format::Csv | Format::Json) {
                Some(snapshot(d)?)
            } else {
                None
            };
            d.exchange = Some(Job::Work(Task::start(rt, ctx, FAILED, async move {
                tokio::task::spawn_blocking(move || {
                    if matches!(format, Format::Open) {
                        return read(&path).map(Some);
                    }
                    if let Some((header, rows)) = data {
                        let json = matches!(format, Format::Json);
                        save(
                            &path,
                            &encode(header, rows, json)?,
                            if json { "json" } else { "csv" },
                        )?;
                    } else {
                        save(&path, &before, "sql")?
                    }
                    Ok(None)
                })
                .await
                .map_err(|_| FAILED)?
            })));
            ctx.request_repaint();
        }
        Job::Work(mut task) => match task.poll() {
            None => d.exchange = Some(Job::Work(task)),
            Some(Err(e)) => return Err(e),
            Some(Ok(None)) => return Ok(Some("已导出")),
            Some(Ok(Some(body))) => {
                if !d.doc.text.trim().is_empty() {
                    return Err("请在空白查询中打开 SQL 文件。");
                }
                d.doc.text = body;
                d.range = 0..0;
                d.focus = true;
                d.edited();
                return Ok(Some("已打开"));
            }
        },
    }
    Ok(None)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn large_file_never_allocates_from_disk_length() -> std::io::Result<()> {
        let path =
            std::env::temp_dir().join(format!("fdshell-test-{}-large.sql", std::process::id()));
        File::create_new(&path)?.set_len(128 * 1024 * 1024)?;
        let result = read(&path);
        std::fs::remove_file(path)?;
        assert_eq!(result, Err(LARGE));
        Ok(())
    }
    #[test]
    fn sql_files_roundtrip_without_overwriting() -> std::io::Result<()> {
        let path = std::env::temp_dir().join(format!(
            "fdshell-{}-{}.sql",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let long = "SELECT 1; -- 中文\n".repeat(4096);
        let sql = long.as_str();
        save(&path, &format!("\u{feff}{sql}"), "sql").map_err(std::io::Error::other)?;
        let duplicate = save(&path, "SELECT 2;", "sql");
        let loaded = read(&path);
        std::fs::remove_file(path)?;
        assert!(duplicate.is_err());
        assert_eq!(loaded.as_deref(), Ok(sql));
        Ok(())
    }
    #[test]
    fn exchange_preserves_nulls_quotes_and_guards_formulas() -> Result<()> {
        let h = vec!["name".into(), "memo".into()];
        let rows = vec![
            vec![Some("=1+1".into()), None],
            vec![Some("a,\"b".into()), Some("".into())],
        ];
        let text = encode(h.clone(), rows.clone(), false)?;
        assert!(text.contains("\"'=1+1\",\r\n\"a,\"\"b\",\"\"\r\n"));
        assert!(encode(h, rows, true)?.contains("[\"=1+1\",null]"));
        Ok(())
    }
}
