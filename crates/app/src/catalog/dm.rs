//! DM8 JDBC process scoped to one authenticated Link. No TCP listener.
mod runtime;
use super::{FAIL, FIELDS, Result, TableMeta, ident};
use crate::Profile;
use sha2::{Digest, Sha256};
use std::{env, path::PathBuf, process::Stdio};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt, BufReader, BufWriter},
    process::{Child, ChildStdin, ChildStdout},
};
const JDBC: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/dm.jar"));
const BRIDGE: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/dm-bridge.jar"));
// Includes local extraction and integrity checks. The actual database
// handshake retains its own independent twenty second deadline.
pub(crate) const SESSION_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(90);
const TLS_ERROR: &str = "达梦安全连接失败，请检查加密模式、证书、主机名和登录凭据。";
const DRIVER: &str = "无法释放内置达梦驱动，请检查本机目录权限和磁盘空间。";
const JVM: &str = "无法启动达梦组件，请修复安装。";
const IO: &str = "达梦连接中断，请刷新核实操作结果。";
const DENIED: &str = "达梦操作失败，请检查权限、约束和数据格式。";
const LARGE: &str = "结果过大，请缩小范围。";
pub(crate) type Values = Vec<Option<String>>;
pub(crate) struct Session {
    _child: Box<Child>,
    input: Box<BufWriter<ChildStdin>>,
    output: Box<BufReader<ChildStdout>>,
    pub schema: String,
}
fn digest(b: &[u8]) -> String {
    b.iter().map(|v| format!("{v:02x}")).collect()
}
/// Keep first-use provisioning outside a short SQL execution deadline. This
/// latch never authorizes a JVM. Session::open rechecks the image on each use.
pub(crate) async fn prepare_runtime() -> Result<()> {
    static READY: tokio::sync::OnceCell<()> = tokio::sync::OnceCell::const_new();
    READY
        .get_or_try_init(|| async { runtime::java().await.map(|_| ()) })
        .await
        .copied()
}

fn launch(java: PathBuf) -> Result<Child> {
    let dir = PathBuf::from(env::var_os("LOCALAPPDATA").ok_or(DRIVER)?).join("fdshell/drivers");
    let mut hash = Sha256::new();
    hash.update(Sha256::digest(JDBC));
    hash.update(BRIDGE);
    let classes = dir.join(format!("bridge-{}", digest(&hash.finalize())));
    std::fs::create_dir_all(&classes).map_err(|_| JVM)?;
    let jar = classes.join("dm.jar");
    runtime::install(&jar, JDBC)?;
    let bridge = classes.join("dm-bridge.jar");
    runtime::install(&bridge, BRIDGE)?;
    let mut cmd = runtime::command(&java);
    cmd.current_dir(&dir)
        .args([
            "-Xmx192m",
            "-XX:TieredStopAtLevel=1",
            "-XX:+UseSerialGC",
            "-Dfile.encoding=UTF-8",
            "-cp",
        ])
        .arg(env::join_paths([bridge, jar]).map_err(|_| JVM)?)
        .arg("DmBridge")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .map_err(|_| JVM)
}
impl Session {
    pub(crate) async fn open(p: &Profile, secret: &str) -> Result<Self> {
        let store_pass = if p.tls {
            let profile = p.clone();
            Some(
                tokio::task::spawn_blocking(move || {
                    profile.verify_dm_keystore()?;
                    profile.dm_store_pass()
                })
                .await
                .map_err(|_| TLS_ERROR)??,
            )
        } else {
            None
        };
        if p.host.is_empty()
            || !p
                .host
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b".-_:".contains(&b))
        {
            return Err(FAIL);
        }
        let java = runtime::java().await?;
        tokio::time::timeout(
            std::time::Duration::from_secs(20),
            Self::login(p, secret, java, store_pass),
        )
        .await
        .map_err(|_| IO)?
    }
    async fn login(
        p: &Profile,
        secret: &str,
        java: PathBuf,
        store_pass: Option<zeroize::Zeroizing<String>>,
    ) -> Result<Self> {
        let mut child = tokio::task::spawn_blocking(move || launch(java))
            .await
            .map_err(|_| JVM)??;
        let mut c = Self {
            input: Box::new(BufWriter::new(child.stdin.take().ok_or(JVM)?)),
            output: Box::new(BufReader::new(child.stdout.take().ok_or(JVM)?)),
            _child: Box::new(child),
            schema: p.database.clone(),
        };
        if c.int().await.map_err(|_| JVM)? != 18 {
            return Err(JVM);
        }
        let host = if p.host.contains(':') {
            format!("[{}]", p.host)
        } else {
            p.host.clone()
        };
        let url = format!("jdbc:dm://{host}:{}", p.port);
        for s in [&url, &p.user, secret] {
            c.write(Some(s)).await?;
        }
        if let Some(password) = store_pass {
            c.write(Some(&p.host)).await?;
            c.write(Some(&p.dm_keystore)).await?;
            c.write(Some(&password)).await?;
        } else {
            c.write(None).await?;
        }
        c.input.flush().await.map_err(|_| IO)?;
        if c.int().await.map_err(|_| {
            if p.tls {
                TLS_ERROR
            } else {
                "达梦登录失败，请检查地址、账号和密码。"
            }
        })? != 0
        {
            return Err(FAIL);
        }
        if !p.database.is_empty() {
            c.exec(&format!("SET SCHEMA {}", ident(&p.database, true)?), &[])
                .await?;
        }
        Ok(c)
    }
    async fn write(&mut self, s: Option<&str>) -> Result<()> {
        let n = match s {
            None => -1,
            Some(v) if v.len() <= 16 << 20 => v.len() as i32,
            _ => return Err(LARGE),
        };
        self.input.write_i32(n).await.map_err(|_| IO)?;
        self.input
            .write_all(s.unwrap_or_default().as_bytes())
            .await
            .map_err(|_| IO)
    }
    async fn int(&mut self) -> Result<i32> {
        self.output.read_i32().await.map_err(|_| IO)
    }
    async fn read(&mut self) -> Result<Option<String>> {
        let n = self.int().await?;
        if n == -1 {
            return Ok(None);
        }
        if !(0..=16 << 20).contains(&n) {
            return Err(LARGE);
        }
        let mut buf = vec![0; n as usize];
        self.output.read_exact(&mut buf).await.map_err(|_| IO)?;
        Ok(Some(String::from_utf8(buf).map_err(|_| IO)?))
    }
    async fn request(&mut self, op: u8, sql: &str, args: &[(Option<&str>, bool)]) -> Result<()> {
        self.input.write_u8(op).await.map_err(|_| IO)?;
        if op < 2 || op == 5 {
            self.write(Some(sql)).await?;
            self.input
                .write_i32(args.len() as i32)
                .await
                .map_err(|_| IO)?;
            for (v, hex) in args {
                self.input.write_u8(u8::from(*hex)).await.map_err(|_| IO)?;
                self.write(*v).await?;
            }
        }
        self.input.flush().await.map_err(|_| IO)?;
        let code = self.int().await?;
        if code != 0 {
            #[cfg(test)]
            eprintln!("DM error {code}");
            return Err(DENIED);
        }
        Ok(())
    }
    pub async fn transaction(&mut self, op: u8) -> Result<()> {
        self.request(op, "", &[]).await
    }
    pub async fn exec(&mut self, sql: &str, args: &[(Option<&str>, bool)]) -> Result<u64> {
        self.request(0, sql, args).await?;
        Ok(self.int().await? as u64)
    }
    pub async fn begin_rows(&mut self, sql: &str, args: &[&str]) -> Result<Vec<(String, String)>> {
        let args = args.iter().map(|v| (Some(*v), false)).collect::<Vec<_>>();
        self.request(1, sql, &args).await?;
        let n = self.int().await?;
        if !(1..=FIELDS as i32).contains(&n) {
            return Err(LARGE);
        }
        let mut cols = vec![];
        for _ in 0..n {
            cols.push((self.read().await?.ok_or(IO)?, self.read().await?.ok_or(IO)?));
        }
        Ok(cols)
    }
    pub async fn next(&mut self, n: usize) -> Result<Option<Values>> {
        if self.output.read_u8().await.map_err(|_| IO)? == 0 {
            return Ok(None);
        }
        let mut v = vec![];
        let mut size = 0;
        for _ in 0..n {
            let x = self.read().await?;
            size += x.as_ref().map_or(0, String::len);
            if size > 32 << 20 {
                return Err(LARGE);
            }
            v.push(x);
        }
        Ok(Some(v))
    }
    pub async fn rows(&mut self, sql: &str, args: &[&str]) -> Result<Vec<Values>> {
        let n = self.begin_rows(sql, args).await?.len();
        let mut rows = vec![];
        let mut size = 0;
        while let Some(row) = self.next(n).await? {
            size += row.iter().flatten().map(String::len).sum::<usize>();
            if size > 64 << 20 || rows.len() * n > 500000 {
                return Err(LARGE);
            }
            rows.push(row);
        }
        Ok(rows)
    }
    pub async fn ping(&mut self) -> Result<()> {
        self.rows("SELECT 1 FROM DUAL", &[]).await.map(|_| ())
    }
    /// Read this authenticated session's actual schema. A login can own
    /// multiple schemas and its default need not be named after the login.
    pub(crate) async fn current_schema(&mut self) -> Result<String> {
        let rows = self
            .rows("SELECT SF_GET_SCHEMA_NAME_BY_ID(CURRENT_SCHID())", &[])
            .await?;
        let [row] = &rows[..] else { return Err(FAIL) };
        let [Some(name)] = &row[..] else {
            return Err(FAIL);
        };
        ident(name, true)?;
        if name.trim() != name || name.len() > 128 {
            return Err(FAIL);
        }
        Ok(name.clone())
    }
    pub async fn schemas(
        &mut self,
        edge: Option<&str>,
        reverse: bool,
        term: &str,
    ) -> Result<Vec<String>> {
        self.schema_page(edge, reverse, term, 0).await
    }
    pub(super) async fn schema_page(
        &mut self,
        edge: Option<&str>,
        reverse: bool,
        term: &str,
        skip: usize,
    ) -> Result<Vec<String>> {
        let (cmp, dir) = if reverse { ("<", "DESC") } else { (">", "ASC") };
        let cond = if edge.is_some() {
            format!("AND OWNER {cmp} ?")
        } else {
            String::new()
        };
        let mut args = vec![];
        let filter = if term.is_empty() {
            ""
        } else {
            args.push(term);
            " AND INSTR(LOWER(OWNER),LOWER(?))>0"
        };
        args.extend(edge);
        let sql = format!(
            "SELECT OWNER FROM (SELECT OWNER FROM ALL_OBJECTS UNION SELECT USER FROM DUAL UNION SELECT OBJECT_NAME FROM ALL_OBJECTS WHERE OBJECT_TYPE='SCH' AND OWNER=USER) D WHERE 1=1 {filter} {cond} ORDER BY OWNER {dir} LIMIT 201 OFFSET {skip}"
        );
        Ok(self
            .rows(&sql, &args)
            .await?
            .into_iter()
            .filter_map(|r| r.into_iter().next().flatten())
            .collect())
    }
    pub async fn tables(
        &mut self,
        name: String,
        term: &str,
        reverse: bool,
        skip: i64,
    ) -> Result<Vec<TableMeta>> {
        let (cmp, dir) = if reverse { ("<", "DESC") } else { (">", "ASC") };
        let cond = if !name.is_empty() {
            format!("AND TABLE_NAME {cmp} ?")
        } else {
            String::new()
        };
        let schema = self.schema.clone();
        let mut args = vec![schema.as_str()];
        let filter = if term.is_empty() {
            ""
        } else {
            args.push(term);
            {
                args.push(term);
                " AND (INSTR(LOWER(TABLE_NAME),LOWER(?))>0 OR INSTR(LOWER(COMMENTS),LOWER(?))>0)"
            }
        };
        if !name.is_empty() {
            args.push(name.as_str());
        }
        let sql = format!(
            "SELECT TABLE_NAME,COMMENTS,TABLE_TYPE FROM ALL_TAB_COMMENTS WHERE OWNER=? {filter} {cond} ORDER BY TABLE_NAME {dir} LIMIT 101 OFFSET {skip}"
        );
        self.rows(&sql, &args)
            .await?
            .into_iter()
            .map(|r| {
                Ok((
                    schema.clone(),
                    r[0].clone().ok_or(FAIL)?,
                    r[1].clone().unwrap_or_default(),
                    if r[2].as_deref() == Some("TABLE") {
                        "BASE TABLE"
                    } else {
                        "VIEW"
                    }
                    .into(),
                    None,
                    None,
                    None,
                    None,
                ))
            })
            .collect()
    }
}

use super::{
    ColumnInfo, KeyKind, Preview, Select, Table, UNSUPPORTED, Window, cell, manage::Field,
};
pub(super) async fn columns(c: &mut Session, t: &Table) -> Result<Vec<Values>> {
    if t.schema != c.schema {
        return Err(FAIL);
    }
    let mut rows=c.rows("SELECT a.COLUMN_NAME,a.DATA_TYPE,COALESCE(a.DATA_PRECISION,NULLIF(a.CHAR_LENGTH,0),a.DATA_LENGTH),a.DATA_SCALE,a.NULLABLE,k.POSITION,a.DATA_DEFAULT,cc.COMMENTS,0,a.VIRTUAL_COLUMN,a.CHAR_LENGTH
 FROM ALL_TAB_COLS a
 LEFT JOIN (SELECT i.OWNER,i.TABLE_NAME,i.COLUMN_NAME,i.POSITION FROM ALL_CONSTRAINTS p JOIN ALL_CONS_COLUMNS i ON p.OWNER=i.OWNER AND p.CONSTRAINT_NAME=i.CONSTRAINT_NAME WHERE p.CONSTRAINT_TYPE='P') k ON k.OWNER=a.OWNER AND k.TABLE_NAME=a.TABLE_NAME AND k.COLUMN_NAME=a.COLUMN_NAME
 LEFT JOIN ALL_COL_COMMENTS cc ON cc.OWNER=a.OWNER AND cc.TABLE_NAME=a.TABLE_NAME AND cc.COLUMN_NAME=a.COLUMN_NAME
 WHERE a.OWNER=? AND a.TABLE_NAME=? AND a.HIDDEN_COLUMN='NO' ORDER BY a.COLUMN_ID",&[&t.schema,&t.name]).await?;
    if rows.is_empty() || rows.len() > FIELDS {
        return Err(UNSUPPORTED);
    }
    // Ordinary accounts cannot read SYS.SYSCOLUMNS. Ask the driver for
    // identity flags without retrieving any records. Fail closed on DDL drift.
    if t.base {
        let sql = format!(
            "SELECT * FROM {}.{} WHERE 1=0",
            ident(&t.schema, true)?,
            ident(&t.name, true)?
        );
        c.request(5, &sql, &[]).await?;
        let n = c.int().await?;
        if !(0..=FIELDS as i32).contains(&n) {
            return Err(LARGE);
        }
        let mut matches = n as usize == rows.len();
        for i in 0..n as usize {
            let name = c.read().await?;
            let auto = c.int().await?;
            if let Some(row) = rows.get_mut(i) {
                matches &= name.is_some() && name == row[0];
                row[8] = Some(auto.to_string());
            }
        }
        if !matches {
            return Err(UNSUPPORTED);
        }
    }
    // ALL_TAB_COLS on DM8 exposes JSON storage as a flagged BLOB. Normalize
    // before preview, edits, export and migration choose their wire format.
    for row in &mut rows {
        if at(row, 1).eq_ignore_ascii_case("blob") && at(row, 3) == "16384" {
            row[1] = Some("JSON".into());
        }
    }
    Ok(rows)
}
pub(super) fn at(r: &Values, i: usize) -> &str {
    r.get(i).and_then(Option::as_deref).unwrap_or_default()
}
pub(super) fn column_type(row: &Values) -> String {
    at(row, 1).trim().to_ascii_lowercase()
}
fn time_precision(ty: &str, scale: &str) -> Option<u8> {
    let max = match ty.split_ascii_whitespace().next()? {
        "time" => 6,
        "timestamp" | "datetime" => 9,
        _ => return None,
    };
    // DM packs the LOCAL flag into the high byte of the scale.
    let digits = scale.parse::<u16>().ok()?.to_le_bytes()[0];
    (digits <= max).then_some(digits)
}
fn declaration(row: &Values) -> String {
    let ty = at(row, 1).trim().to_ascii_uppercase();
    let (length, scale) = (at(row, 2), at(row, 3));
    if let Some(digits) = time_precision(&column_type(row), scale) {
        let base = ty.split_ascii_whitespace().next().unwrap_or_default();
        return format!("{base}({digits}){}", &ty[base.len()..]);
    }
    if length.is_empty() {
        return ty;
    }
    match ty.as_str() {
        "VARCHAR" | "CHAR" | "VARCHAR2" | "NVARCHAR" | "NCHAR" | "BINARY" | "VARBINARY" | "RAW" => {
            format!("{ty}({length})")
        }
        // On some DM8 versions NVARCHAR2 has CHAR_LENGTH=0 and only reports
        // the physical byte size. Never label that as a character count.
        "NVARCHAR2" if !matches!(at(row, 10), "" | "0") => format!("{ty}({length})"),
        "DECIMAL" | "DEC" | "NUMBER" | "NUMERIC" if !scale.is_empty() => {
            format!("{ty}({length},{scale})")
        }
        "INTERVAL SECOND" if !scale.is_empty() => format!("{ty}({length},{scale})"),
        _ if ty.starts_with("INTERVAL ") => {
            let (head, tail) = ty.split_once(" TO ").unwrap_or((&ty, ""));
            match tail {
                "" => format!("{head}({length})"),
                "SECOND" if !scale.is_empty() => format!("{head}({length}) TO SECOND({scale})"),
                _ => format!("{head}({length}) TO {tail}"),
            }
        }
        _ => ty,
    }
}
pub(super) fn binary(ty: &str) -> bool {
    matches!(
        ty,
        "raw" | "long raw" | "binary" | "varbinary" | "longvarbinary" | "blob" | "image"
    )
}

// All three readers must use the same conversion. In particular, never pass
// binary data through a text cast, or time values through a host time zone.
pub(super) fn projection(id: &str, ty: &str, limit: usize) -> String {
    if matches!(ty, "blob" | "image" | "longvarbinary" | "long raw") && limit <= 257 {
        // SUBSTR rejects binary LOBs. DBMS_LOB.SUBSTR returns VARBINARY.
        // Larger reads use the bridge's bounded binary stream instead.
        format!("DBMS_LOB.SUBSTR({id},{},1)", limit.div_ceil(2))
    } else if matches!(
        ty,
        "clob"
            | "text"
            | "long"
            | "longvarchar"
            | "varchar"
            | "varchar2"
            | "char"
            | "json"
            | "jsonb"
            | "character"
            | "nchar"
            | "nvarchar"
            | "nvarchar2"
    ) {
        format!("SUBSTR({id},1,{limit})")
    } else {
        id.to_owned()
    }
}
pub(super) fn transferable(ty: &str) -> bool {
    binary(ty)
        || ty.starts_with("interval ")
        || matches!(
            ty,
            "int"
                | "integer"
                | "smallint"
                | "tinyint"
                | "bigint"
                | "bit"
                | "boolean"
                | "bool"
                | "numeric"
                | "decimal"
                | "dec"
                | "number"
                | "real"
                | "float"
                | "double"
                | "double precision"
                | "varchar"
                | "varchar2"
                | "char"
                | "nchar"
                | "character"
                | "nvarchar"
                | "nvarchar2"
                | "text"
                | "long"
                | "longvarchar"
                | "clob"
                | "json"
                | "jsonb"
                | "rowid"
                | "date"
                | "datetime"
                | "timestamp"
                | "time"
                | "time with time zone"
                | "timestamp with time zone"
                | "datetime with time zone"
                | "timestamp with local time zone"
                | "datetime with local time zone"
        )
}
pub(super) async fn metadata(c: &mut Session, t: &Table) -> Result<Preview> {
    let rows = columns(c, t).await?;
    let cols = rows
        .iter()
        .map(|r| {
            (
                at(r, 0).to_owned(),
                column_type(r),
                String::new(),
                String::new(),
            )
        })
        .collect();
    let (_, mut v) = super::plan(t, cols, true)?;
    let mut keys = vec![];
    for (i, r) in rows.iter().enumerate() {
        let key = at(r, 5).parse::<usize>().ok();
        if let Some(n) = key {
            keys.push((n, i));
        }
        let auto = at(r, 8) == "1";
        v.info.push(Some(ColumnInfo {
            key: key.map(|_| KeyKind::Primary),
            declaration: declaration(r),
            time_precision: time_precision(&v.columns[i].1, at(r, 3)),
            utc: false,
            nullable: at(r, 4) == "Y",
            choices: vec![],
            default: r[6].clone(),
            automatic: auto,
            literal: false,
            comment: at(r, 7).to_string(),
        }));
        v.excluded[i] = at(r, 9) == "YES" || !transferable(&v.columns[i].1);
    }
    keys.sort_unstable();
    v.pk = keys.into_iter().map(|(_, i)| i).collect();
    Ok(v)
}
pub(super) async fn fields(c: &mut Session, t: &Table) -> Result<Vec<Field>> {
    Ok(columns(c, t)
        .await?
        .iter()
        .map(|r| Field {
            name: at(r, 0).to_owned(),
            ty: column_type(r),
            nullable: at(r, 4) == "Y",
            generated: at(r, 9) == "YES",
        })
        .collect())
}
pub(super) async fn structure(c: &mut Session, t: &Table) -> Result<Vec<(String, String, String)>> {
    let items = columns(c, t)
        .await?
        .iter()
        .map(|r| {
            let ty = declaration(r);
            // Grid bindings inspect the first attribute independently of comments and defaults.
            let mut flags = vec![ty];
            if !at(r, 5).is_empty() {
                flags.push("PK".into());
            }
            if at(r, 8) == "1" {
                flags.push("IDENTITY".into());
            }
            if let Some(value) = &r[6] {
                flags.push(format!("DEFAULT {value}"));
            }
            if !at(r, 7).is_empty() {
                flags.push(format!("COMMENT {}", at(r, 7)));
            }
            ("0".into(), at(r, 0).into(), flags.join("  ·  "))
        })
        .collect::<Vec<_>>();
    Ok(items)
}
pub(super) async fn fill(
    c: &mut Session,
    mut v: Preview,
    sql: &str,
    args: &[&str],
    explain: bool,
) -> Result<Preview> {
    let explain_sql;
    let sql = if explain {
        explain_sql = format!("EXPLAIN FOR {}", sql.strip_prefix("EXPLAIN ").ok_or(FAIL)?);
        explain_sql.as_str()
    } else {
        sql
    };
    let n = c.begin_rows(sql, args).await?.len();
    if explain {
        v.columns = vec![("EXPLAIN".into(), "plan".into())];
        v.excluded = vec![false];
        v.info.clear();
        v.insert_names.clear();
        v.pk.clear();
        v.size = 1000;
    }
    while let Some(row) = c.next(n).await? {
        if v.rows.len() >= v.size {
            v.more = true;
            continue;
        }
        if explain {
            if row.len() >= 12 {
                let value = |i| at(&row, i).trim().to_string();
                v.steps.push(super::explain::Step {
                    depth: value(3).parse().unwrap_or(0),
                    label: if value(5).is_empty() || value(5) == "NULL" {
                        value(4)
                    } else {
                        value(5)
                    },
                    access: value(4),
                    index: value(6),
                    rows: value(9),
                    cost: value(11),
                    detail: [
                        (7, "SCAN_TYPE"),
                        (8, "SCAN_RANGE"),
                        (10, "BYTES"),
                        (14, "FILTER"),
                        (15, "JOIN_COND"),
                        (16, "ADVICE_INFO"),
                    ]
                    .into_iter()
                    .map(|(i, k)| (k.to_string(), value(i)))
                    .filter(|(_, v)| !v.is_empty() && v != "NULL")
                    .collect(),
                });
            }
            v.rows.push(vec![
                row.into_iter().flatten().collect::<Vec<_>>().join(" "),
            ]);
            v.nulls.push(vec![false]);
            continue;
        }
        if row.len() != v.columns.len() {
            return Err(FAIL);
        }
        v.nulls.push(row.iter().map(Option::is_none).collect());
        v.rows.push(row.into_iter().map(cell).collect());
    }
    Ok(v)
}
pub(super) async fn page(
    c: &mut Session,
    t: &Table,
    w: &Window,
    sel: Option<&Select>,
) -> Result<Preview> {
    let mut v = metadata(c, t).await?;
    let names = |name: &str| {
        v.columns
            .iter()
            .position(|(n, _)| n == name)
            .ok_or(UNSUPPORTED)
    };
    let mut tail = String::new();
    let mut args = vec![];
    let mut explain = false;
    let mut count = false;
    if let Some(s) = sel {
        if t != &s.table || !(1..=1000).contains(&s.limit) {
            return Err(FAIL);
        }
        explain = s.explain;
        count = s.count;
        if let Some(f) = &s.filter {
            if v.excluded[names(&f.field)?] {
                return Err(UNSUPPORTED);
            }
            tail = format!(" WHERE {} {}", ident(&f.field, true)?, f.op);
            if let Some(val) = &f.value {
                tail.push_str(" ?");
                args.push(val.as_str());
            }
        }
        if let Some((field, desc)) = &s.order {
            if v.excluded[names(field)?] {
                return Err(UNSUPPORTED);
            }
            tail += &format!(
                " ORDER BY {} {}",
                ident(field, true)?,
                if *desc { "DESC" } else { "ASC" }
            );
        }
        v.pk.clear();
        v.size = s.limit;
        tail += &format!(" LIMIT {}", s.limit);
        if count {
            v.columns = vec![("COUNT(*)".into(), "bigint".into())];
            v.excluded = vec![false];
            v.info.clear();
            v.insert_names.clear();
        } else if !s.columns.is_empty() {
            let ids = s
                .columns
                .iter()
                .map(|n| names(n))
                .collect::<Result<Vec<_>>>()?;
            v.columns = ids.iter().map(|&i| v.columns[i].clone()).collect();
            v.info = ids.iter().map(|&i| v.info[i].clone()).collect();
            v.excluded = ids.iter().map(|&i| v.excluded[i]).collect();
            v.insert_names = s.columns.clone();
        }
        if v.size * v.columns.len() > super::CELL_BUDGET {
            return Err(LARGE);
        }
    } else {
        let keys =
            v.pk.iter()
                .map(|&i| v.columns[i].0.clone())
                .collect::<Vec<_>>();
        w.dialect_sql(&mut tail, &mut v, &keys, false, true)?;
        if let Some(e) = &w.edge {
            args.extend(e.params());
        }
    }
    let projection = if count {
        "COUNT(*)".into()
    } else {
        v.columns
            .iter()
            .zip(&v.excluded)
            .map(|((name, ty), skip)| {
                let id = ident(name, true)?;
                Ok(if *skip {
                    "'…'".into()
                } else {
                    projection(&id, ty, 257)
                })
            })
            .collect::<Result<Vec<_>>>()?
            .join(", ")
    };
    let sql = format!(
        "{}SELECT {projection} FROM {}.{}{tail}",
        if explain { "EXPLAIN " } else { "" },
        ident(&t.schema, true)?,
        ident(&t.name, true)?
    );
    let mut page = fill(c, v, &sql, &args, explain).await?;
    w.finish(&mut page)?;
    Ok(page)
}
