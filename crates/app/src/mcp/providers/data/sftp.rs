//! Verified SSH only. No PTY, local paths, shell arguments or desktop session reuse.
use super::{FAILED, INVALID, Kind, Profile, Value, json};
use crate::files::{self, Node, agent, change, processes};

const FILE_ERROR: &str = "SFTP_FAILED: check remote home, relative path, permissions and size. Hidden names and links are unavailable.";
const PROCESS_ERROR: &str =
    "PROCESS_UNAVAILABLE: check Linux /proc, Python 3 and process permissions.";
const SIGNAL_ERROR: &str = "SIGNAL_UNCONFIRMED: refresh the process list. The process may have changed or the signal may have been delivered. Do not replay.";
const STOP_DENIED: &str = "PROCESS_CHANGED_OR_DENIED: no signal sent. Refresh the sample and confirm the process identity and permissions.";
const LIMIT: usize = 5100;

pub(super) fn schema(kind: Kind, props: &mut Value) {
    match kind {
        Kind::SshStop => {
            let pid = json!({"type":"string","pattern":"^(?:[2-9]|[1-9][0-9]{1,6})$","description":"PID 2–4194304 from a live stoppable row."});
            props["pid"] = pid.clone();
            props["confirmPid"] = pid;
            props["process"] = json!({"type":"string","minLength":1,"maxLength":64});
            props["startTicks"] = json!({"type":"string","pattern":"^[1-9][0-9]{0,19}$","description":"Copy the exact startTicks from the same row."});
        }
        Kind::SftpList => {
            props["offset"] = json!({"type":"string","pattern":"^(?:0|[1-9][0-9]{0,2}|[1-3][0-9]{3}|40[0-8][0-9]|409[0-5])$"});
            props["limit"] = json!({"type":"string","pattern":"^(?:[1-9][0-9]?|100)$"});
        }
        Kind::SftpRead => {
            props["offset"] = json!({"type":"string","pattern":"^(?:0|[1-9][0-9]{0,4})$","description":"UTF-8 byte boundary, 0–65536. Use nextOffset."});
        }
        Kind::SftpWrite | Kind::SftpManage => {
            let key = if matches!(kind, Kind::SftpWrite) {
                "expectedSha256"
            } else {
                "version"
            };
            props[key] = json!({"type":"string","pattern":"^(?:[a-f0-9]{64})?$","description":"Empty only for creation. Otherwise copy the matching token from the last read or listing."});
            props["confirmPath"]["description"] =
                json!("Repeat the exact relative path after confirmation.");
        }
        _ => {}
    }
}

fn digest(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

fn action(value: &str) -> Option<change::Kind> {
    Some(match value {
        "mkdir" => change::Kind::Folder,
        "rename" => change::Kind::Rename,
        "chmod" => change::Kind::Permissions,
        "remove" => change::Kind::Remove,
        _ => return None,
    })
}

pub(super) fn validate(kind: Kind, a: &Value) -> Option<()> {
    let path = a["path"].as_str().unwrap_or_default();
    let number = |key: &str| {
        let raw = a[key].as_str()?;
        let value = raw.parse::<usize>().ok()?;
        (raw == value.to_string()).then_some(value)
    };
    let confirmed = || agent::relative(path) && a["confirmPath"] == path;
    match kind {
        Kind::SshMonitor => Some(()),
        Kind::SshProcesses => {
            let start = number("offset")?;
            if start >= processes::LIMIT || !(1..=100).contains(&number("limit")?) {
                return None;
            }
            if let Some(pid) = a.get("pid") {
                let n = pid.as_str()?.parse::<u32>().ok()?;
                if start != 0 || !(2..=4_194_304).contains(&n) || pid.as_str()? != n.to_string() {
                    return None;
                }
            }
            Some(())
        }
        Kind::SshStop => {
            let pid = a["pid"].as_str()?.parse::<u32>().ok()?;
            let name = a["process"].as_str()?;
            let ticks = a["startTicks"].as_str()?.parse::<u64>().ok()?;
            ((2..=4_194_304).contains(&pid)
                && a["pid"]
                    .as_str()?
                    .starts_with(|c: char| c.is_ascii_digit() && c != '0')
                && a["confirmPid"] == a["pid"]
                && ticks > 0
                && a["startTicks"]
                    .as_str()?
                    .starts_with(|c: char| c.is_ascii_digit() && c != '0')
                && !name.trim().is_empty()
                && name.chars().count() <= 64
                && files::valid_path(name))
            .then_some(())
        }
        Kind::SftpList => ((path == "." || agent::relative(path))
            && number("offset")? < 4096
            && (1..=100).contains(&number("limit")?))
        .then_some(()),
        Kind::SftpRead => {
            (agent::relative(path) && number("offset")? <= agent::MAX_READ).then_some(())
        }
        Kind::SftpLog => {
            let s = a["offset"].as_str()?;
            let n = s.parse::<i64>().ok()?;
            if let Some(limit) = a.get("endBefore") {
                let raw = limit.as_str()?;
                let end = raw.parse::<i64>().ok()?;
                if n < 0 || end <= n || end - n > agent::MAX_TEXT as i64 || end.to_string() != raw {
                    return None;
                }
            }
            (agent::relative(path) && n >= -1 && s == n.to_string()).then_some(())
        }
        Kind::SftpWrite => {
            let expected = a["expectedSha256"].as_str()?;
            let payload = a["payload"].as_str()?;
            (confirmed()
                && (expected.is_empty() || digest(expected))
                && payload.len() <= agent::MAX_TEXT
                && files::text::Draft::normalize(payload).is_ok())
            .then_some(())
        }
        Kind::SftpManage => {
            let version = a["version"].as_str()?;
            let input = a["input"].as_str()?;
            (confirmed()
                && match action(a["action"].as_str()?)? {
                    change::Kind::Folder => version.is_empty() && input.is_empty(),
                    change::Kind::Rename => {
                        digest(version)
                            && agent::component(input)
                            && path.rsplit('/').next() != Some(input)
                    }
                    change::Kind::Permissions => {
                        digest(version) && change::parse_mode(input).is_ok()
                    }
                    change::Kind::Remove => digest(version) && input.is_empty(),
                    _ => false,
                })
            .then_some(())
        }
        _ => None,
    }
}

// Bound the serialized size, including escaped names. Never cut a JSON object.
fn page<T>(items: &[T], a: &Value, encode: impl Fn(&T) -> Value) -> Result<Value, &'static str> {
    let parse = |k: &str| {
        a[k].as_str()
            .and_then(|v| v.parse::<usize>().ok())
            .ok_or(INVALID)
    };
    let offset = parse("offset")?;
    let mut rows = Vec::new();
    let mut bytes = 0;
    for row in items.iter().skip(offset).take(parse("limit")?) {
        let value = encode(row);
        bytes += value.to_string().len() + 1;
        if bytes > LIMIT {
            break;
        }
        rows.push(value);
    }
    let end = offset + rows.len();
    Ok(json!({"rows":rows,"nextOffset":(end < items.len()).then(||end.to_string())}))
}

fn chunk(text: &str, offset: usize, user: &str, secret: &str) -> Result<Value, &'static str> {
    // Check before JSON escaping and paging, including secrets crossing a page boundary.
    if [user, secret]
        .into_iter()
        .any(|s| !s.is_empty() && text.contains(s))
        || text.contains([
            '\u{feff}', '\u{200b}', '\u{200c}', '\u{200d}', '\u{200e}', '\u{200f}',
        ])
    {
        return Err("CONTENT_WITHHELD: inspect this file directly in the desktop.");
    }
    let tail = text.get(offset..).ok_or(FILE_ERROR)?;
    let end = offset + tail.floor_char_boundary(agent::MAX_TEXT);
    Ok(
        json!({"text":&text[offset..end],"bytes":text.len(),"sha256":agent::sha256(text.as_bytes()),
        "nextOffset":(end < text.len()).then(||end.to_string())}),
    )
}

// The SFTP read includes both margins. Check for secrets spanning either
// end before extracting UTF-8 or serializing, and never supply a write token.
fn log_chunk(
    (size, base, bytes): (u64, u64, Vec<u8>),
    offset: Option<u64>,
    before: Option<u64>,
    user: &str,
    secret: &str,
) -> Result<Value, &'static str> {
    let bytes = zeroize::Zeroizing::new(bytes);
    let start = offset.unwrap_or_else(|| size.saturating_sub(agent::MAX_TEXT as u64));
    let stop = before.unwrap_or(size);
    if start > stop || stop > size {
        return Err("LOG_TRUNCATED: file is smaller than the cursor. Read offset -1 again.");
    }
    let first = start.checked_sub(base).ok_or(FILE_ERROR)? as usize;
    let last = first + (stop - start).min(agent::MAX_TEXT as u64) as usize;
    let mut pos = first;
    let mut end = last;
    if offset.is_none() {
        while pos < last && bytes.get(pos).is_some_and(|b| (b & 0xc0) == 0x80) && pos - first < 3 {
            pos += 1;
        }
    }
    if stop - start > agent::MAX_TEXT as u64 {
        while end > pos && bytes.get(end).is_some_and(|b| (b & 0xc0) == 0x80) && last - end < 3 {
            end -= 1;
        }
    }
    let block = bytes.get(pos..end).ok_or(FILE_ERROR)?;
    let text = std::str::from_utf8(block)
        .map_err(|_| "LOG_ENCODING: expected UTF-8 at a valid byte boundary.")?;
    if (text.is_empty() && size>start) || [user,secret].into_iter().any(|s|{
        if s.is_empty() {return false}
        let left = pos.saturating_sub(s.len()-1);
        let right = (end+s.len()-1).min(bytes.len());
        bytes[left..right].windows(s.len()).any(|v|v==s.as_bytes())
    }) || text.chars().any(|c| (c.is_control() && !matches!(c,'\r'|'\n'|'\t')) ||
        matches!(c,'\u{feff}'|'\u{200b}'..='\u{200f}'|'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}')) {
        return Err("CONTENT_WITHHELD: inspect this log in the desktop.");
    }
    let begin = base + pos as u64;
    let mut prev = pos.saturating_sub(agent::MAX_TEXT);
    while prev < pos && (bytes[prev] & 0xc0) == 0x80 {
        prev += 1
    }
    let next = base + end as u64;
    Ok(
        json!({"text":text,"bytes":size,"start":begin.to_string(),"nextOffset":next.to_string(),
        "previousOffset":(prev<pos).then(||(base+prev as u64).to_string()),"atEnd":next==size}),
    )
}

pub(super) async fn execute(
    p: &Profile,
    secret: &str,
    line: &str,
    kind: Kind,
) -> Result<String, &'static str> {
    let a = kind.parse(line).ok_or(INVALID)?;
    if !kind.tool().permitted(p, line) || !p.valid() {
        return Err(FAILED);
    }
    let get = |k: &str| a[k].as_str().ok_or(INVALID);
    match kind {
        Kind::SshProcesses => {
            let pid = a
                .get("pid")
                .and_then(Value::as_str)
                .map(str::parse::<u32>)
                .transpose()
                .map_err(|_| INVALID)?;
            let mut sample = processes::inspect(p, secret, pid)
                .await
                .map_err(|_| PROCESS_ERROR)?;
            let sampled = sample.rows.len();
            if let Some(q) = a["filterText"].as_str() {
                sample
                    .rows
                    .retain(|row| row.name.contains(q) || row.pid.to_string().contains(q));
            }
            let mut result = page(&sample.rows, &a, |r| {
                json!({"pid":r.pid.to_string(),"process":r.name,
                "startTicks":r.start_ticks.to_string(),"cpuPercent":r.tenths as f64 / 10.0,
                "rssBytes":r.rss,"stoppable":r.allowed && !p.mcp_protected()})
            })?;
            result["sample"] = json!({
                "mode":if pid.is_some() {"ownedPid"}else{"cpuRssLeaders"},
                "sampleLimit":if pid.is_some(){1}else{processes::LIMIT},
                "scanLimit":if pid.is_some(){1}else{4096},
                "scanTruncated":sample.scan_capped,
                "eligible":sample.eligible,
                "sampled":sampled,"matched":sample.rows.len(),
                "truncated":sample.scan_capped || sample.eligible>sampled,
                "freshPerRequest":true,
            });
            return Ok(result.to_string());
        }
        Kind::SshStop => {
            let target = (
                get("pid")?.parse().map_err(|_| INVALID)?,
                get("startTicks")?.parse().map_err(|_| INVALID)?,
                get("process")?,
            );
            processes::agent(p, secret, Some(target))
                .await
                .map_err(|e| match e {
                    processes::DENIED => STOP_DENIED,
                    processes::UNCERTAIN => SIGNAL_ERROR,
                    _ => PROCESS_ERROR,
                })?;
            return Ok("SIGTERM sent. Process exit has not been verified.".into());
        }
        _ => {}
    }
    let mut session = agent::Session::connect(p, secret)
        .await
        .map_err(|_| FAILED)?;
    let response = match kind {
        Kind::SshMonitor => {
            let (prev, sample) = session.monitor().await.map_err(|_| FAILED)?;
            let disks = sample
                .disks
                .iter()
                .filter_map(|d| {
                    let space = d.space.as_ref()?;
                    Some(json!({"mount":d.mount, "device":d.device,
                        "usedBytes":space.used, "totalBytes":space.total, "availableBytes":space.available}))
                })
                .collect::<Vec<_>>();
            let usage = |(used, total)| json!({"usedKiB":used,"totalKiB":total});
            json!({"system":sample.system,"uptimeSeconds":sample.uptime,"load":sample.load,
                "memory":sample.memory.map(usage),"swap":sample.swap.map(usage),
                "sampleMs":sample.at.duration_since(prev.at).as_millis(),
                "cpuPercent":sample.cpu(Some(&prev),0).map(|[busy,user,system,wait]|json!({"busy":busy,"user":user,"system":system,"ioWait":wait})),
                "networkBytesPerSecond":sample.rate(Some(&prev)).map(|(rx,tx)|json!({"rx":rx,"tx":tx})),
                "disks":disks})
        }
        Kind::SftpList => {
            let mut entries = session.list(get("path")?).await.map_err(|_| FILE_ERROR)?;
            if let Some(q) = a["filterText"].as_str() {
                entries.retain(|e| e.name.contains(q));
            }
            page(&entries, &a, |e| {
                let kind = match e.kind() {
                    Node::Regular => "file",
                    Node::Directory => "directory",
                    Node::Link => "link",
                    _ => "other",
                };
                json!({"name":e.name, "type":kind,"size":e.size,"mode":e.mode.map(|m|format!("{:03o}", m & 0o7777)), "version":agent::version(e)})
            })?
        }
        Kind::SftpLog => {
            let raw = get("offset")?;
            let offset = if raw == "-1" {
                None
            } else {
                Some(raw.parse().map_err(|_| INVALID)?)
            };
            let pad = p.user.len().max(secret.len()).max(agent::MAX_TEXT) + 4;
            let data = session.log(get("path")?,offset,pad as u64).await
                .map_err(|_| "LOG_UNAVAILABLE: check permissions, rotation, and the uncompressed log path under home. No links.")?;
            log_chunk(
                data,
                offset,
                a["endBefore"].as_str().and_then(|s| s.parse().ok()),
                &p.user,
                secret,
            )?
        }
        Kind::SftpRead => {
            let text =
                zeroize::Zeroizing::new(session.read(get("path")?).await.map_err(|_| FILE_ERROR)?);
            chunk(
                &text,
                get("offset")?.parse().map_err(|_| INVALID)?,
                &p.user,
                secret,
            )?
        }
        Kind::SftpWrite => {
            let payload = get("payload")?;
            session
                .write(get("path")?, get("expectedSha256")?, payload)
                .await
                .map_err(agent::write_error)?;
            json!({"saved":true,"bytes":payload.len(),"sha256":agent::sha256(payload.as_bytes())})
        }
        Kind::SftpManage => {
            let op = action(get("action")?).ok_or(INVALID)?;
            session
                .manage(get("path")?, op, get("input")?, get("version")?)
                .await
                .map_err(agent::write_error)?;
            json!({"completed":true,"action":get("action")?})
        }
        _ => return Err(INVALID),
    };
    Ok(response.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mcp::{
        consent::{self, Scope},
        detail,
    };

    #[test]
    fn discovery_and_validation_agree_on_process_and_file_arguments() {
        for (kind, field) in [
            (Kind::SshStop, "pid"),
            (Kind::SshStop, "startTicks"),
            (Kind::SshStop, "confirmPid"),
            (Kind::SftpList, "offset"),
            (Kind::SftpList, "limit"),
            (Kind::SftpRead, "offset"),
            (Kind::SftpWrite, "expectedSha256"),
            (Kind::SftpManage, "version"),
        ] {
            assert!(kind.schema()["properties"][field]["pattern"].is_string());
        }
        for offset in ["+1", "01", "-1", "4096"] {
            let command = json!({"path":".","offset":offset,"limit":"1"});
            assert!(Kind::SftpList.parse(&command.to_string()).is_none());
        }
        for limit in ["+1", "01", "0", "101"] {
            let command = json!({"path":".","offset":"0","limit":limit});
            assert!(Kind::SftpList.parse(&command.to_string()).is_none());
        }
        for offset in ["+1", "01", "-1", "65537"] {
            let command = json!({"path":"demo.txt","offset":offset});
            assert!(Kind::SftpRead.parse(&command.to_string()).is_none());
        }
    }

    #[test]
    fn log_windows_respect_unicode_cursors_and_do_not_expose_guard_bytes()
    -> Result<(), &'static str> {
        let name = "logs/app.log.20261228";
        for bad in ["-2", "-0", "00", "1e4", "+1", "9223372036854775808"] {
            assert!(
                Kind::SftpLog
                    .parse(&json!({"path":name,"offset":bad}).to_string())
                    .is_none()
            );
        }
        let data = format!("{}界世界", "x".repeat(2047));
        let read = |offset, secret| {
            log_chunk(
                (data.len() as u64, 0, data.clone().into_bytes()),
                offset,
                None,
                "",
                secret,
            )
        };
        let first = read(Some(0), "")?;
        assert_eq!(first["nextOffset"], "2047");
        assert_eq!(read(Some(2047), "")?["text"], "界世界");
        assert!(read(Some(2048), "").is_err());
        assert!(read(Some(2047), "x界").is_err());
        assert!(read(Some(0), "x界").is_err());
        assert!(read(Some(10_000), "").is_err());
        let tail = read(None, "")?;
        assert_eq!(tail["atEnd"], true);
        assert!(tail.get("sha256").is_none());
        assert_eq!(tail["previousOffset"], "0");
        let stop = tail["start"]
            .as_str()
            .ok_or("missing offset")?
            .parse()
            .map_err(|_| "offset")?;
        let first = log_chunk(
            (data.len() as u64, 0, data.clone().into_bytes()),
            Some(0),
            Some(stop),
            "",
            "",
        )?;
        assert_eq!(first["nextOffset"], tail["start"]);
        assert_eq!(
            format!(
                "{}{}",
                first["text"].as_str().ok_or("first")?,
                tail["text"].as_str().ok_or("last")?
            ),
            data
        );
        for (offset, end, valid) in [
            ("-1", "1", false),
            ("0", "0", false),
            ("0", "2049", false),
            ("1", "1", false),
            ("0", "6", true),
        ] {
            assert_eq!(
                Kind::SftpLog
                    .parse(&json!({"path":name,"offset":offset,"endBefore":end}).to_string())
                    .is_some(),
                valid
            );
        }
        assert_eq!(read(Some(data.len() as u64), "")?["text"], "");
        let size = 3_006_477_106;
        let tail = log_chunk((size, size - 4096, vec![b'a'; 4096]), None, None, "", "")?;
        assert_eq!(tail["nextOffset"], size.to_string());
        assert_eq!(tail["previousOffset"], (size - 4096).to_string());
        for data in ["\0", "\u{202e}", "\u{1b}", "abc\u{200d}"] {
            assert!(
                log_chunk(
                    (data.len() as u64, 0, data.as_bytes().to_vec()),
                    None,
                    None,
                    "",
                    ""
                )
                .is_err()
            );
        }
        Ok(())
    }

    #[test]
    fn relative_paths_reject_escapes_hidden_files_and_local_selections() {
        for path in [
            "",
            ".",
            "/etc/passwd",
            "..",
            "../a",
            "a//b",
            "a/b/",
            "a/../b",
            "./a",
            ".ssh/config",
            "a/.profile",
            "C:/tmp/test",
            r"\\share\file",
            r"a\b",
            "a\nb",
            "a\u{202e}b",
            "a\u{200b}b",
            "a.",
            "a:b",
            &"界".repeat(86),
            &"a/".repeat(33),
        ] {
            let args = json!({"path":path,"offset":"0"});
            assert!(Kind::SftpLog.parse(&args.to_string()).is_none());
            assert!(
                Kind::SftpRead.parse(&args.to_string()).is_none(),
                "{path:?}"
            );
        }
        for args in [
            json!({"path":"a","offset":"-1"}),
            json!({"path":"a","offset":"65537"}),
            json!({"path":"a","offset":"0","localPath":"test"}),
        ] {
            assert!(Kind::SftpRead.parse(&args.to_string()).is_none());
        }
        assert!(agent::relative("工作 1/file.txt"));
        assert!(
            Kind::SftpList
                .parse(r#"{"path":".","offset":"0","limit":"100"}"#)
                .is_some()
        );
    }

    #[test]
    fn mutations_require_the_named_target_and_valid_action_fields() {
        let v = "a".repeat(64);
        let mut write =
            json!({"path":"a","payload":"private-message","expectedSha256":"","confirmPath":"a"});
        let line = write.to_string();
        assert!(Kind::SftpWrite.parse(&line).is_some());
        assert!(!detail::describe("fdshell_sftp_write", &line).contains("private-message"));
        for (key, val) in [
            ("confirmPath", "b"),
            ("expectedSha256", "stale"),
            ("payload", "a\r\nb\n"),
            ("payload", "a\u{1b}b"),
            ("payload", &"x".repeat(2049)),
        ] {
            let mut bad = write.clone();
            bad[key] = json!(val);
            assert!(Kind::SftpWrite.parse(&bad.to_string()).is_none());
        }
        write["payload"] = json!("");
        write["expectedSha256"] = json!(v);
        assert!(Kind::SftpWrite.parse(&write.to_string()).is_some());
        for (op, input, valid) in [
            ("chmod", "600", true),
            ("chmod", "0777", false),
            ("rename", "二", true),
            ("rename", "../a", false),
            ("remove", "", true),
            ("remove", "recursive", false),
            ("mkdir", "", false),
        ] {
            let args =
                json!({"action":op, "path":"a", "confirmPath":"a", "input": input, "version":v});
            assert_eq!(Kind::SftpManage.parse(&args.to_string()).is_some(), valid);
        }
        for (pid, confirm, valid) in [("1", "1", false), ("9", "8", false), ("42", "42", true)] {
            let args = json!({"process":"worker","pid":pid,"confirmPid":confirm,"startTicks":"99"});
            assert_eq!(Kind::SshStop.parse(&args.to_string()).is_some(), valid);
        }
    }

    #[test]
    fn ssh_roles_follow_both_connection_ceilings() {
        let mut p = Profile::new("ssh");
        p.mcp_access = true;
        for (kind, scope, command) in [
            (Kind::SshMonitor, Scope::Monitor, json!({})),
            (
                Kind::SshProcesses,
                Scope::Processes,
                json!({"offset":"0","limit":"1"}),
            ),
            (
                Kind::SshStop,
                Scope::ProcessStop,
                json!({"process":"test","pid":"2","startTicks":"1","confirmPid":"2"}),
            ),
            (
                Kind::SftpList,
                Scope::FileList,
                json!({"path":".","offset":"0","limit":"1"}),
            ),
            (
                Kind::SftpLog,
                Scope::LogRead,
                json!({"path":"a.log","offset":"-1"}),
            ),
            (
                Kind::SftpRead,
                Scope::FileRead,
                json!({"path":"a","offset":"0"}),
            ),
            (
                Kind::SftpWrite,
                Scope::FileWrite,
                json!({"path":"a","payload":"","expectedSha256":"","confirmPath":"a"}),
            ),
            (
                Kind::SftpManage,
                Scope::FileManage,
                json!({"action":"mkdir","path":"a","confirmPath":"a","input":"","version":""}),
            ),
        ] {
            let line = command.to_string();
            let tool = kind.tool();
            assert_eq!(consent::scope(&tool, &line), Some(scope));
            assert_eq!(tool.schema()["annotations"]["readOnlyHint"], scope.read());
            for (protect, mcp) in [(true, false), (false, true), (false, false)] {
                p.protect = protect;
                p.mcp_read_only = mcp;
                let allowed = scope.read() || !(protect || mcp);
                assert_eq!(tool.permitted(&p, &line), allowed);
                assert_eq!(consent::options(&p).contains(&scope), allowed);
            }
        }
    }

    #[test]
    fn pagination_keeps_utf8_json_and_secret_boundaries_intact() -> Result<(), &'static str> {
        let body = format!("{}文档", "a".repeat(2047));
        let first = chunk(&body, 0, "", "")?;
        let second = chunk(&body, 2047, "", "")?;
        assert_eq!(first["nextOffset"], "2047");
        assert_eq!(first["sha256"], second["sha256"]);
        assert_eq!(second["text"], "文档");
        assert!(chunk(&body, 2048, "", "").is_err());
        assert!(chunk(&body, 0, "", "a文").is_err());
        let sample = vec!["\"".repeat(255); 100];
        let page = page(&sample, &json!({"offset":"0","limit":"100"}), |row| {
            json!(row)
        })?;
        assert!(page["nextOffset"].is_string() && page.to_string().len() < 5800);
        Ok(())
    }
}
