//! One Linux sampler per visible status panel. Its disposable SSH
//! channel owns the remote pidfds and can accept at most one confirmed row.
use super::Result;
use crate::{Profile, adapter, egui};
use std::{collections::HashSet, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    runtime::Runtime,
    sync::{mpsc, oneshot},
    task::JoinHandle,
    time::timeout,
};

const READ_FAILED: &str = "无法读取进程。请检查 SSH 权限、Linux /proc 和 /usr/bin/python3。";
const EXPIRED: &str = "操作已过期，正在更新进程列表。";
pub(crate) const DENIED: &str = "进程已变化或权限不足。";
pub(crate) const UNCERTAIN: &str = "无法确认信号是否送达。";
const DEADLINE: Duration = Duration::from_secs(15);
pub(crate) const LIMIT: usize = 128;
const BYTES: u64 = 64 * 1024;

pub(crate) struct Row {
    pub pid: u32,
    pub start_ticks: u64,
    pub name: String,
    pub tenths: u32,
    pub rss: u64,
    pub allowed: bool,
    pub reason: Option<&'static str>,
}

fn decode(line: &[u8]) -> Result<Vec<Row>> {
    if line.len() > BYTES as usize || !line.ends_with(b"\n") {
        return Err(READ_FAILED);
    }
    checked_rows(serde_json::from_slice(line).map_err(|_| READ_FAILED)?)
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "lowercase")]
enum Blocked {
    Unsupported,
    Unverified,
    Protected,
    Denied,
}

#[derive(serde::Deserialize)]
#[serde(untagged)]
enum Access {
    Allowed(bool),
    Blocked(Blocked),
}

pub(crate) const UNSUPPORTED: &str = "主机无法使用 pidfd。仅可查看进程和复制名称或 PID。";
pub(crate) const UNVERIFIED: &str = "无法核验会话进程，已禁用停止操作。";
pub(crate) const PROTECTED: &str = "系统或会话进程受保护。";
pub(crate) const UNAVAILABLE: &str = "进程受保护、权限不足或主机不支持 pidfd。";

type Record = (u32, String, u32, u64, Access, u64);

fn checked_rows(data: Vec<Record>) -> Result<Vec<Row>> {
    if data.len() > LIMIT {
        return Err(READ_FAILED);
    }
    let mut seen = HashSet::new();
    data.into_iter()
        .map(|(pid, name, tenths, rss, access, start_ticks)| {
            let reason = match access {
                Access::Allowed(true) => None,
                Access::Allowed(false) => Some(UNAVAILABLE),
                Access::Blocked(Blocked::Unsupported) => Some(UNSUPPORTED),
                Access::Blocked(Blocked::Unverified) => Some(UNVERIFIED),
                Access::Blocked(Blocked::Protected) => Some(PROTECTED),
                Access::Blocked(Blocked::Denied) => Some(DENIED),
            };
            let allowed = reason.is_none();
            if !(1..=4_194_304).contains(&pid)
                || !seen.insert(pid)
                || (allowed && (pid == 1 || start_ticks == 0))
                || name.trim().is_empty()
                || !super::valid_path(&name)
                || name.chars().count() > 64
            {
                return Err(READ_FAILED);
            }
            Ok(Row {
                pid,
                start_ticks,
                name,
                tenths,
                rss,
                allowed,
                reason,
            })
        })
        .collect()
}

#[derive(Debug, PartialEq)]
enum Decision {
    Next,
    Stop(usize),
}
enum Event {
    Snapshot(Vec<Row>, oneshot::Sender<Decision>),
    Finished(Result<()>),
}

async fn read_rows(output: &mut BufReader<super::Stream>) -> Result<Vec<Row>> {
    let mut line = Vec::new();
    timeout(
        DEADLINE,
        (&mut *output).take(BYTES).read_until(b'\n', &mut line),
    )
    .await
    .map_err(|_| READ_FAILED)?
    .map_err(|_| READ_FAILED)?;
    if !output.buffer().is_empty() {
        return Err(READ_FAILED);
    }
    decode(&line)
}

fn stop_index(rows: &[Row], (pid, ticks, name): (u32, u64, &str)) -> Result<usize> {
    rows.iter()
        .position(|r| r.allowed && r.pid == pid && r.start_ticks == ticks && r.name == name)
        .ok_or(DENIED)
}

pub(crate) struct Sample {
    pub rows: Vec<Row>,
    pub eligible: usize,
    pub scan_capped: bool,
}

pub(crate) async fn inspect(p: &Profile, password: &str, pid: Option<u32>) -> Result<Sample> {
    if !p.mcp_access || p.driver != "ssh" || pid.is_some_and(|n| !(2..=4_194_304).contains(&n)) {
        return Err(DENIED);
    }
    let (mut command, _lease) = adapter::process_channel(p, password).await?;
    // The remote argument is a fixed literal. PID goes through bounded stdin.
    command.arg("mcp");
    let super::Pipes {
        mut child,
        rx,
        mut tx,
    } = super::Pipes::spawn(command)
        .await
        .map_err(|_| READ_FAILED)?;
    timeout(DEADLINE, async {
        let line = pid.map_or_else(|| "SAMPLE\n".to_owned(), |id| format!("FIND {id}\n"));
        tx.write_all(line.as_bytes())
            .await
            .map_err(|_| READ_FAILED)?;
        drop(tx);
        let mut buf = Vec::new();
        rx.take(BYTES + 1)
            .read_to_end(&mut buf)
            .await
            .map_err(|_| READ_FAILED)?;
        if buf.len() > BYTES as usize || !child.wait().await.is_ok_and(|s| s.success()) {
            return Err(READ_FAILED);
        }
        let (data, scan_capped, eligible): (Vec<Record>, bool, usize) =
            serde_json::from_slice(&buf).map_err(|_| READ_FAILED)?;
        let rows = checked_rows(data)?;
        if eligible > 4096
            || rows.len() != eligible.min(LIMIT)
            || pid.is_some_and(|id| scan_capped || rows.iter().any(|r| r.pid != id || r.allowed))
        {
            return Err(READ_FAILED);
        }
        Ok(Sample {
            rows,
            eligible,
            scan_capped,
        })
    })
    .await
    .map_err(|_| READ_FAILED)?
}

// This channel never touches a desktop worker. Only the single-use row index
// from the new snapshot can reach the fixed helper, never a client-supplied PID.
pub(crate) async fn agent(
    p: &Profile,
    password: &str,
    stop: Option<(u32, u64, &str)>,
) -> Result<Vec<Row>> {
    if !p.mcp_access || p.driver != "ssh" || (stop.is_some() && p.mcp_protected()) {
        return Err(DENIED);
    }
    let (command, _lease) = adapter::process_channel(p, password).await?;
    let super::Pipes { child, rx, tx } = super::Pipes::spawn(command)
        .await
        .map_err(|_| READ_FAILED)?;
    let mut output = BufReader::new(rx);
    let rows = read_rows(&mut output).await?;
    if let Some(target) = stop {
        let index = stop_index(&rows, target)?;
        signal(child, tx, output, index).await?;
        return Ok(Vec::new());
    }
    Ok(rows)
}

async fn run(p: Profile, ctx: &egui::Context, events: &mpsc::Sender<Event>) -> Result<()> {
    let (mut child, mut input, mut output, _lease) = timeout(DEADLINE, async {
        let profile = p.clone();
        let password = tokio::task::spawn_blocking(move || profile.password())
            .await
            .map_err(|_| READ_FAILED)??;
        let (mut command, _lease) = adapter::process_channel(&p, &password).await?;
        command.arg("desktop");
        let super::Pipes { child, rx, tx } = super::Pipes::spawn(command)
            .await
            .map_err(|_| READ_FAILED)?;
        Ok::<_, &'static str>((child, tx, BufReader::new(rx), _lease))
    })
    .await
    .map_err(|_| READ_FAILED)??;
    let index = loop {
        let rows = read_rows(&mut output).await?;
        let permitted: Vec<_> = rows.iter().map(|r| r.allowed).collect();
        // A fresh single-use sender binds the displayed row order to this sample.
        let (submit, rx) = oneshot::channel();
        events
            .send(Event::Snapshot(rows, submit))
            .await
            .map_err(|_| READ_FAILED)?;
        ctx.request_repaint();
        let request = tokio::select! {
            _ = child.wait() => return Err(EXPIRED),
            _ = tokio::time::sleep(Duration::from_secs(60)) => return Err(EXPIRED),
            i = rx => i.map_err(|_| EXPIRED)?,
        };
        match request {
            Decision::Next => timeout(DEADLINE, input.write_all(b"NEXT\n"))
                .await
                .map_err(|_| READ_FAILED)?
                .map_err(|_| READ_FAILED)?,
            Decision::Stop(index) if permitted.get(index) == Some(&true) => break index,
            Decision::Stop(_) => return Err(DENIED),
        }
    };
    signal(child, input, output, index).await
}

async fn signal(
    mut child: tokio::process::Child,
    mut input: super::Stream,
    output: BufReader<super::Stream>,
    index: usize,
) -> Result<()> {
    timeout(DEADLINE, async {
        input
            .write_all(format!("TERM {index}\n").as_bytes())
            .await
            .map_err(|_| UNCERTAIN)?;
        // Keep the writer alive until the remote helper acknowledges the line.
        let mut reply = Vec::new();
        output
            .take(16)
            .read_to_end(&mut reply)
            .await
            .map_err(|_| UNCERTAIN)?;
        if !child.wait().await.is_ok_and(|s| s.success()) {
            return Err(UNCERTAIN);
        }
        match reply.as_slice() {
            b"sent\n" => Ok(()),
            b"denied\n" => Err(DENIED),
            _ => Err(UNCERTAIN),
        }
    })
    .await
    .map_err(|_| UNCERTAIN)?
}

struct Worker {
    task: JoinHandle<()>,
    events: mpsc::Receiver<Event>,
    submit: Option<oneshot::Sender<Decision>>,
}
impl Drop for Worker {
    fn drop(&mut self) {
        self.task.abort();
    }
}

#[derive(Default)]
pub(crate) struct Processes {
    worker: Option<Worker>,
    next: Option<std::time::Instant>,
    pub stopping: bool,
    pub rows: Vec<Row>,
    pub by_memory: bool,
    pub filter: String,
    order: crate::search::Rows<(bool, usize)>,
    pub review: Option<usize>,
    pub notice: Option<&'static str>,
}

impl Processes {
    #[cfg(test)]
    pub(crate) fn attach_fixture(&mut self, rt: &Runtime) {
        let (tx, events) = mpsc::channel(1);
        let (submit, rx) = oneshot::channel();
        let task = rt.spawn(async move {
            let _ = rx.await;
            drop(tx);
        });
        self.worker = Some(Worker {
            task,
            events,
            submit: Some(submit),
        });
    }
    // Sort indices only. The worker expects the original snapshot index when confirming a PID.
    pub fn sorted_indices(&mut self) -> &[usize] {
        let term = self.filter.trim();
        self.order
            .update(term, (self.by_memory, self.rows.len()), |order| {
                let query = term.to_lowercase();
                let numeric = !query.is_empty() && query.bytes().all(|b| b.is_ascii_digit());
                order.extend(self.rows.iter().enumerate().filter_map(|(i, row)| {
                    (crate::search::contains(&row.name, &query)
                        || (numeric && row.pid.to_string().contains(&query)))
                    .then_some(i)
                }));
                order.sort_unstable_by_key(|&i| {
                    let row = &self.rows[i];
                    let score = if self.by_memory {
                        row.rss
                    } else {
                        u64::from(row.tenths)
                    };
                    (std::cmp::Reverse(score), row.pid)
                });
            });
        self.order.indices()
    }
    pub fn busy(&self) -> bool {
        self.worker
            .as_ref()
            .is_some_and(|w| self.rows.is_empty() || w.submit.is_none())
    }
    pub fn advance(&mut self, rt: &Runtime, ctx: &egui::Context, p: &Profile) {
        self.poll();
        if self.review.is_some() || self.busy() {
            return;
        }
        if let Some(next) = self.next {
            if let Some(wait) = next.checked_duration_since(std::time::Instant::now()) {
                ctx.request_repaint_after(wait);
                return;
            }
            self.next = None;
            if let Some(sender) = self.worker.as_mut().and_then(|w| w.submit.take()) {
                let _ = sender.send(Decision::Next);
            } else {
                self.refresh(rt, ctx.clone(), p);
            }
        }
    }
    pub fn refresh(&mut self, rt: &Runtime, ctx: egui::Context, p: &Profile) {
        if self.busy() || self.review.is_some() {
            return;
        }
        self.worker = None;
        self.next = None;
        self.stopping = false;
        let (tx, events) = mpsc::channel(2);
        let profile = p.clone();
        let task = rt.spawn(async move {
            let result = run(profile, &ctx, &tx).await;
            let _ = tx.send(Event::Finished(result)).await;
            ctx.request_repaint();
        });
        self.worker = Some(Worker {
            task,
            events,
            submit: None,
        });
    }
    pub fn poll(&mut self) {
        while let Some(w) = &mut self.worker {
            let result = match w.events.try_recv() {
                Ok(Event::Snapshot(rows, submit)) => {
                    w.submit = Some(submit);
                    self.next = Some(std::time::Instant::now() + Duration::from_secs(5));
                    self.notice = rows.is_empty().then_some("没有可读取的进程。");
                    self.order = Default::default();
                    self.rows = rows;
                    continue;
                }
                Ok(Event::Finished(result)) => result,
                Err(mpsc::error::TryRecvError::Empty) => return,
                Err(_) => Err(if self.stopping {
                    UNCERTAIN
                } else {
                    READ_FAILED
                }),
            };
            self.next = match result {
                Ok(()) => Some(std::time::Instant::now() + Duration::from_secs(1)),
                Err(EXPIRED | DENIED | UNCERTAIN) => {
                    Some(std::time::Instant::now() + Duration::from_secs(5))
                }
                _ => None,
            };
            self.notice = Some(match result {
                Err(reason) => reason,
                Ok(()) => "已发送 SIGTERM，正在更新进程列表。",
            });
            self.stopping = false;
            self.review = None;
            self.worker = None;
        }
    }
    pub fn can_stop(&self, index: usize) -> bool {
        self.rows.get(index).is_some_and(|r| r.allowed)
            && self
                .worker
                .as_ref()
                .and_then(|w| w.submit.as_ref())
                .is_some_and(|s| !s.is_closed())
    }
    pub fn confirm(&mut self) {
        if let Some(i) = self.review.take()
            && self.can_stop(i)
            && let Some(submit) = self.worker.as_mut().and_then(|w| w.submit.take())
        {
            self.stopping = submit.send(Decision::Stop(i)).is_ok();
            if !self.stopping {
                self.worker = None;
                self.notice = Some(EXPIRED);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reject_truncated_duplicate_and_invalid_rows() -> Result<()> {
        for line in [
            "[[9,\"a\",0,0,false,42]]",
            "[[9,\"a\",0,0,false,21],[9,\"b\",0,0,true,42]]\n",
            "[[1,\"init\",0,0,true,22]]\n",
            "[[9,\"a\\u202eb\",0,0,false,42]]\n",
            "[[9,\"a\",0,-1,true,42]]\n",
        ] {
            assert!(decode(line.as_bytes()).is_err());
        }
        let data: Vec<_> = (2..131).map(|i| (i, "a", 1, 10, true, 54)).collect();
        let line = serde_json::to_string(&data).map_err(|_| READ_FAILED)? + "\n";
        assert!(decode(line.as_bytes()).is_err());
        Ok(())
    }

    #[test]
    fn desktop_capability_reasons_never_grant_access() -> Result<()> {
        for (wire, reason) in [
            ("unsupported", UNSUPPORTED),
            ("unverified", UNVERIFIED),
            ("protected", PROTECTED),
            ("denied", DENIED),
        ] {
            let rows = decode(format!("[[88,\"app\",0,0,\"{wire}\",1]]\n").as_bytes())?;
            assert!(!rows[0].allowed);
            assert_eq!(rows[0].reason, Some(reason));
            assert!(stop_index(&rows, (88, 1, "app")).is_err());
        }
        assert!(decode(b"[[88,\"app\",0,0,\"true\",1]]\n").is_err());
        assert!(decode(b"[[88,\"app\",0,0,true,0]]\n").is_err());
        Ok(())
    }

    #[test]
    fn mcp_signal_requires_the_same_process_in_a_fresh_sample() -> Result<()> {
        let rows = decode(b"[[1,\"init\",4,3,false,1],[9,\"test\",13,76,true,332]]\n")?;
        assert_eq!(stop_index(&rows, (9, 332, "test"))?, 1);
        for stale in [(9, 333, "test"), (9, 332, "gone"), (1, 1, "init")] {
            assert!(stop_index(&rows, stale).is_err());
        }
        Ok(())
    }

    #[tokio::test]
    async fn only_one_confirmed_index_can_be_sent() -> Result<()> {
        let (_tx, events) = mpsc::channel(2);
        let (submit, mut rx) = oneshot::channel();
        let mut state = Processes {
            rows: decode(b"[[1,\"init\",4,3,false,1],[9,\"test\",13,76,true,332]]\n")?,
            worker: Some(Worker {
                task: tokio::spawn(std::future::pending()),
                submit: Some(submit),
                events,
            }),
            ..Default::default()
        };
        for review in [None, Some(0), Some(2)] {
            state.review = review;
            state.confirm();
            assert!(matches!(
                rx.try_recv(),
                Err(oneshot::error::TryRecvError::Empty)
            ));
        }
        state.by_memory = true;
        state.review = Some(1);
        state.confirm();
        assert_eq!(rx.try_recv(), Ok(Decision::Stop(1)));
        assert!(state.busy() && !state.can_stop(1));
        Ok(())
    }

    #[tokio::test]
    async fn ssh_uses_one_fixed_command_without_a_pty() -> Result<()> {
        let mut p = Profile::new("ssh");
        p.name = "fixture".into();
        p.host = "example.invalid".into();
        p.user = "fixture-user".into();
        let (cmd, _) = adapter::process_channel(&p, "").await?;
        let args: Vec<_> = cmd.get_args().filter_map(|arg| arg.to_str()).collect();
        for flag in [
            "StrictHostKeyChecking=yes",
            "-T",
            "BatchMode=yes",
            "PermitLocalCommand=no",
        ] {
            assert!(args.contains(&flag));
        }
        let script = args.last().ok_or(READ_FAILED)?;
        assert!(script.starts_with("/usr/bin/python3 -I -S -u -c '"));
        assert!(!script.contains(&p.user));
        assert_eq!(script.matches('\'').count(), 2);
        Ok(())
    }
}
