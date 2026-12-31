//! Linux host counters over a single read-only SFTP channel. No shell commands.
pub(crate) use super::mounts::Disk;
#[cfg(test)]
pub(crate) use super::mounts::Space;
use super::{Channel, Frame, INVALID, Result};
use crate::{Profile, egui};
use std::{
    collections::VecDeque,
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::{runtime::Runtime, sync::watch, task::JoinHandle, time::timeout};

const ERROR: &str = "无法采样。请检查 Linux 主机、SFTP 权限和网络。";
const DEADLINE: Duration = Duration::from_secs(15);
pub(crate) const WINDOW: Duration = Duration::from_secs(60);
const DETAIL_PERIOD: Duration = Duration::from_secs(60);
const WARMUP: Duration = Duration::from_millis(250);
const PERIOD: Duration = Duration::from_secs(1);
const HISTORY_LIMIT: usize = 64;

fn counter_bytes(data: &[u8], limit: u32) -> Result<Option<&[u8]>> {
    if data.first() == Some(&101) {
        return Ok(None);
    }
    if data.first() != Some(&103) {
        return Err(INVALID);
    }
    let mut frame = Frame(data.get(5..).ok_or(INVALID)?);
    let bytes = frame.string()?;
    if bytes.len() > limit as usize || !frame.0.is_empty() {
        return Err(INVALID);
    }
    Ok(Some(bytes))
}

fn counter_text(data: &[u8], limit: u32) -> Result<Option<String>> {
    let Some(bytes) = counter_bytes(data, limit)? else {
        return Ok(None);
    };
    // Ignore incomplete trailing records, including a cut UTF-8 character.
    let end = bytes.iter().rposition(|&b| b == b'\n').map_or(0, |i| i + 1);
    Ok(std::str::from_utf8(&bytes[..end]).ok().map(str::to_owned))
}

// Ignore undecodable and partial rows without losing unrelated mounts.
fn mount_text(data: &[u8]) -> String {
    data.split_inclusive(|&b| b == b'\n')
        .filter(|line| line.ends_with(b"\n"))
        .filter_map(|line| std::str::from_utf8(line).ok())
        .collect()
}

impl Channel {
    pub(super) async fn monitor(&mut self) -> Result<(Sample, Sample)> {
        let baseline = self.sample("").await?;
        tokio::time::sleep(WARMUP).await;
        let mut next = self.sample(&baseline.system).await?;
        let mut details = Details::default();
        details.refresh(self).await?;
        details.attach(&mut next);
        Ok((baseline, next))
    }

    // procfs can return short chunks even before EOF. Bound both round
    // trips and bytes so a long mount table cannot starve other metrics.
    async fn mount_table(&mut self, handle: &[u8], first: &[u8]) -> Result<Option<String>> {
        let Some(first) = counter_bytes(first, 16384)? else {
            return Ok(None);
        };
        let mut table = first.to_vec();
        for _ in 1..16 {
            if table.is_empty() {
                break;
            }
            let mut tail = [0_u8; 12];
            tail[..8].copy_from_slice(&(table.len() as u64).to_be_bytes());
            tail[8..].copy_from_slice(&16384_u32.to_be_bytes());
            let data = self.packet(5, handle, &tail, 16384 + 9).await?;
            let Some(bytes) = counter_bytes(&data, 16384)? else {
                break;
            };
            if bytes.is_empty() {
                break;
            }
            table.extend_from_slice(bytes);
        }
        Ok(Some(mount_text(&table)))
    }

    // Batch all fixed paths. No outstanding read
    // remains when we close the handles. On error the channel is discarded.
    async fn counters<const N: usize>(
        &mut self,
        specs: [(&'static str, u32); N],
    ) -> Result<[Option<String>; N]> {
        if N > 6 || specs.iter().any(|&(_, limit)| limit > 16384) {
            return Err(INVALID);
        }
        let mut indices = Vec::with_capacity(N);
        for (i, (path, limit)) in specs.into_iter().enumerate() {
            if limit != 0 {
                self.send_request(3, path.as_bytes(), &[0, 0, 0, 1, 0, 0, 0, 0])
                    .await?;
                indices.push(i);
            }
        }
        let opens = self.read_batch(indices.len(), 4096).await?;
        let mut handles = Vec::with_capacity(N);
        for (i, open) in indices.into_iter().zip(&opens) {
            if open[0] == 101 {
                continue;
            }
            if open[0] != 102 {
                return Err(INVALID);
            }
            let mut frame = Frame(&open[5..]);
            let handle = frame.string()?;
            if handle.is_empty() || !frame.0.is_empty() {
                return Err(INVALID);
            }
            let mut tail = [0u8; 12];
            tail[8..].copy_from_slice(&specs[i].1.to_be_bytes());
            self.send_request(5, handle, &tail).await?;
            handles.push((i, handle));
        }
        let reads = self.read_batch(handles.len(), 16384 + 9).await?;
        let mut values = std::array::from_fn(|_| None);
        for (&(i, handle), data) in handles.iter().zip(reads) {
            values[i] = if !self.agent && specs[i].0 == "/proc/self/mountinfo" {
                self.mount_table(handle, &data).await?
            } else {
                counter_text(&data, specs[i].1)?
            };
        }
        for &(_, handle) in &handles {
            self.send_request(4, handle, &[]).await?;
        }
        for close in self.read_batch(handles.len(), 4096).await? {
            if super::send::status(&close)? != 0 {
                return Err(INVALID);
            }
        }
        Ok(values)
    }

    async fn sample(&mut self, system: &str) -> Result<Sample> {
        let values = self
            .counters([
                ("/proc/stat", 16384),
                ("/proc/meminfo", 8192),
                ("/proc/uptime", 256),
                ("/proc/loadavg", 256),
                ("/proc/net/dev", 8192),
                ("/etc/os-release", if system.is_empty() { 4096 } else { 0 }),
            ])
            .await?
            .map(Option::unwrap_or_default);
        Sample::from_counters(values, system)
    }
}

impl Sample {
    #[cfg(test)]
    pub(crate) fn fixture(at: Instant, n: u64) -> Result<Self> {
        let mut s = Self::from_counters(
            [
                format!("cpu {} 0 0 {} 0 0 0 0", n * n, 100 * n),
                format!("MemTotal: 1024 kB\nMemAvailable: {} kB", 100 + n),
                String::new(),
                String::new(),
                String::new(),
                String::new(),
            ],
            "Linux",
        )?;
        s.at = at;
        s.net = Some((n * n * 40, n * 3000));
        Ok(s)
    }
    fn from_counters(
        [cpu, mem, uptime, load, net, release]: [String; 6],
        system: &str,
    ) -> Result<Self> {
        let mut cpus = Vec::new();
        for line in cpu.lines().take(17) {
            let Some(row) = parse_cpu(line) else { break };
            if cpus.is_empty() != row.index.is_none() {
                break;
            }
            cpus.push(row);
        }
        let memory = memory_pair(&mem, "MemTotal:", "MemAvailable:");
        if cpus.is_empty() && memory.is_none() {
            return Err(ERROR);
        }
        let load = load
            .split_whitespace()
            .take(3)
            .map(decimal)
            .collect::<Option<Vec<_>>>()
            .filter(|v| v.len() == 3);
        let cards = interfaces(&net).unwrap_or_default();
        Ok(Sample {
            at: Instant::now(),
            disks: Default::default(),
            loading_details: system.is_empty(),
            cpus,
            memory,
            swap: memory_pair(&mem, "SwapTotal:", "SwapFree:"),
            uptime: uptime
                .split_whitespace()
                .next()
                .and_then(decimal)
                .map(|n| n as u64),
            load,
            addresses: Default::default(),
            net: network(&cards),
            cards,
            system: if system.is_empty() {
                os_name(&release)
            } else {
                system.to_owned()
            },
        })
    }
}

fn decimal(v: &str) -> Option<f64> {
    v.parse::<f64>()
        .ok()
        .filter(|n| n.is_finite() && (0.0..=1e12).contains(n))
}
fn os_name(text: &str) -> String {
    text.lines()
        .find_map(|l| l.strip_prefix("PRETTY_NAME="))
        .map(|s| s.trim_matches(['"', '\'']))
        .filter(|s| {
            !s.is_empty()
                && s.len() <= 96
                && !s.chars().any(|c| {
                    c.is_control() || matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}')
                })
        })
        .unwrap_or("Linux")
        .into()
}
fn memory_pair(text: &str, total: &str, free: &str) -> Option<(u64, u64)> {
    let value = |field: &str| -> Option<u64> {
        let mut it = text
            .lines()
            .find_map(|l| l.strip_prefix(field))?
            .split_whitespace();
        let n = it.next()?.parse::<u64>().ok()?;
        (it.next()? == "kB").then_some(n)
    };
    let total = value(total)?;
    Some((total.checked_sub(value(free)?)?, total))
}
#[derive(Clone, Copy)]
struct Cpu {
    index: Option<u32>,
    ticks: [u64; 8],
    total: u64,
}
fn parse_cpu(line: &str) -> Option<Cpu> {
    let mut it = line.split_whitespace();
    let name = it.next()?.strip_prefix("cpu")?;
    let index = if name.is_empty() {
        None
    } else {
        Some(name.parse().ok()?)
    };
    // Linux guest counters are already included in user and nice.
    let mut ticks = [0u64; 8];
    for t in &mut ticks {
        *t = it.next()?.parse().ok()?;
    }
    let total = ticks.iter().try_fold(0u64, |n, v| n.checked_add(*v))?;
    Some(Cpu {
        index,
        ticks,
        total,
    })
}
impl Cpu {
    fn delta(self, prev: Self) -> Option<[f32; 4]> {
        if self.index != prev.index {
            return None;
        }
        let total = self.total.checked_sub(prev.total)?;
        if total == 0 {
            return None;
        }
        // Check each counter before grouping. A rise in nice or softirq
        // must not hide a reset in user or system time.
        let mut ticks = self.ticks;
        for (tick, before) in ticks.iter_mut().zip(prev.ticks) {
            *tick = tick.checked_sub(before)?;
        }
        // parse_cpu checked the sum, so all groups fit in the total delta.
        let busy = total - ticks[3] - ticks[4];
        let values = [
            busy,
            ticks[0] + ticks[1],
            ticks[2] + ticks[5] + ticks[6],
            ticks[4],
        ];
        Some(values.map(|v| v as f32 * 100. / total as f32))
    }
}
type Addresses = std::collections::BTreeMap<String, String>;
fn addresses(text: &str) -> Addresses {
    let mut map = Addresses::new();
    for line in text.lines().take(128) {
        let mut fields = line.split_ascii_whitespace();
        let Some(ip) = fields
            .next()
            .filter(|s| s.len() == 32)
            .and_then(|s| u128::from_str_radix(s, 16).ok())
            .map(std::net::Ipv6Addr::from)
        else {
            continue;
        };
        let Some(name) = fields
            .nth(4)
            .filter(|s| s.len() <= 32 && s.bytes().all(|c| c.is_ascii_graphic()))
        else {
            continue;
        };
        if !ip.is_unicast_link_local() || !map.contains_key(name) {
            map.insert(name.into(), ip.to_string());
        }
    }
    map
}
type Counters = std::collections::BTreeMap<String, (u64, u64)>;
fn interfaces(text: &str) -> Option<Counters> {
    let mut counters = Counters::new();
    for line in text.lines() {
        let Some((name, fields)) = line.rsplit_once(':') else {
            continue;
        };
        let name = name.trim();
        if name.is_empty()
            || name.len() > 32
            || !name.bytes().all(|c| c.is_ascii_graphic())
            || counters.len() >= 64
        {
            return None;
        }
        let mut cols = fields.split_whitespace();
        let rx = cols.next()?.parse().ok()?;
        let tx = cols.nth(7)?.parse().ok()?;
        if counters.insert(name.to_string(), (rx, tx)).is_some() {
            return None;
        }
    }
    Some(counters)
}
fn network(counters: &Counters) -> Option<(u64, u64)> {
    let mut total = (0u64, 0u64);
    let mut found = false;
    for (name, &(rx, tx)) in counters {
        if name == "lo" {
            continue;
        }
        total.0 = total.0.checked_add(rx)?;
        total.1 = total.1.checked_add(tx)?;
        found = true;
    }
    found.then_some(total)
}

#[derive(Clone)]
pub(crate) struct Sample {
    pub loading_details: bool,
    pub disks: Arc<[Disk]>,
    pub at: Instant,
    cpus: Vec<Cpu>,
    pub memory: Option<(u64, u64)>,
    pub swap: Option<(u64, u64)>,
    pub load: Option<Vec<f64>>,
    pub uptime: Option<u64>,
    pub cards: Counters,
    pub addresses: Arc<Addresses>,
    pub net: Option<(u64, u64)>,
    pub system: String,
}
impl Sample {
    pub fn cores(&self) -> usize {
        self.cpus.len().saturating_sub(1)
    }
    pub fn core_id(&self, index: usize) -> Option<u32> {
        self.cpus.get(index)?.index
    }
    pub fn cpu(&self, prev: Option<&Sample>, index: usize) -> Option<[f32; 4]> {
        self.cpus.get(index)?.delta(*prev?.cpus.get(index)?)
    }
    pub fn rate(&self, prev: Option<&Sample>) -> Option<(f32, f32)> {
        let prev = prev?;
        // A reset on one NIC can be hidden by higher traffic on another.
        // Compare individual counters before taking the total delta.
        if self.cards.len() != prev.cards.len()
            || self.cards.iter().zip(&prev.cards).any(
                |((name, (rx, tx)), (old_name, (old_rx, old_tx)))| {
                    name != old_name || (name != "lo" && (rx < old_rx || tx < old_tx))
                },
            )
        {
            return None;
        }
        rates(self.at, prev.at, self.net?, prev.net?)
    }
    pub fn nic_rate(&self, prev: Option<&Sample>, key: &str) -> Option<(f32, f32)> {
        let prev = prev?;
        rates(
            self.at,
            prev.at,
            *self.cards.get(key)?,
            *prev.cards.get(key)?,
        )
    }
}
fn rates(
    now: Instant,
    before: Instant,
    (rx, tx): (u64, u64),
    (before_rx, before_tx): (u64, u64),
) -> Option<(f32, f32)> {
    let seconds = now.checked_duration_since(before)?.as_secs_f32();
    if seconds < 0.1 {
        return None;
    }
    Some((
        rx.checked_sub(before_rx)? as f32 / seconds,
        tx.checked_sub(before_tx)? as f32 / seconds,
    ))
}

#[derive(Default)]
struct Details {
    at: Option<Instant>,
    addresses: Arc<Addresses>,
    disks: Arc<[super::mounts::Disk]>,
}
impl Details {
    fn attach(&self, sample: &mut Sample) {
        sample.addresses = self.addresses.clone();
        sample.disks = self.disks.clone();
        sample.loading_details = self.at.is_none();
    }

    fn due(&self, now: Instant) -> bool {
        self.at
            .is_none_or(|at| now.saturating_duration_since(at) >= DETAIL_PERIOD)
    }

    async fn refresh(&mut self, c: &mut Channel) -> Result<()> {
        let began = Instant::now();
        let [ips, info] = c
            .counters([
                ("/proc/net/if_inet6", 8192),
                (
                    "/proc/self/mountinfo",
                    if c.statvfs || !c.agent { 16384 } else { 0 },
                ),
            ])
            .await?;
        // Leave at least five seconds for the entire statvfs batch.
        self.disks = match info {
            Some(info) if began.elapsed() < Duration::from_secs(10) => {
                super::mounts::read(c, &info).await?
            }
            _ => Arc::default(),
        };
        self.addresses = Arc::new(addresses(ips.as_deref().unwrap_or_default()));
        self.at = Some(Instant::now());
        Ok(())
    }
}

fn next_delay(first: bool, elapsed: Duration) -> Duration {
    if first {
        return WARMUP;
    }
    // Include I/O in the period. Slow channels never enqueue catch-up samples.
    PERIOD
        .saturating_sub(elapsed)
        .max(Duration::from_millis(100))
}

async fn stream(
    p: Profile,
    ctx: &egui::Context,
    tx: &watch::Sender<Option<Result<Arc<Sample>>>>,
) -> Result<()> {
    let mut channel = timeout(DEADLINE, async {
        let (command, _lease) = super::prepare(p, Default::default()).await?;
        Channel::connect(command).await
    })
    .await
    .map_err(|_| ERROR)??;
    let mut details = Details::default();
    let mut system = String::new();
    let publish = |sample| {
        tx.send(Some(Ok(Arc::new(sample)))).map_err(|_| ERROR)?;
        ctx.request_repaint();
        Ok::<_, &'static str>(())
    };
    loop {
        let began = Instant::now();
        let first = system.is_empty();
        let mut sample = timeout(DEADLINE, channel.sample(&system))
            .await
            .map_err(|_| ERROR)??;
        if first {
            system.clone_from(&sample.system);
        }
        details.attach(&mut sample);
        // Prioritize the baseline and the first measurable rates over optional data.
        if !first && details.due(sample.at) {
            publish(sample.clone())?;
            timeout(DEADLINE, details.refresh(&mut channel))
                .await
                .map_err(|_| ERROR)??;
            details.attach(&mut sample);
        }
        publish(sample)?;
        tokio::time::sleep(next_delay(first, began.elapsed())).await;
    }
}

struct Task {
    handle: JoinHandle<()>,
    rx: watch::Receiver<Option<Result<Arc<Sample>>>>,
}
impl Drop for Task {
    fn drop(&mut self) {
        self.handle.abort();
    }
}

#[derive(Default)]
pub(crate) struct Monitor {
    painted: bool,
    pub processes: super::processes::Processes,
    pub visible: Option<bool>,
    pub local_mounts: bool,
    pub history: VecDeque<Arc<Sample>>,
    task: Option<Task>,
    pub error: Option<&'static str>,
}
impl Monitor {
    pub fn finish_frame(&mut self) {
        if !std::mem::take(&mut self.painted) && (self.task.is_some() || self.error.is_some()) {
            self.stop();
        }
    }
    pub fn stop(&mut self) {
        self.processes = Default::default();
        self.task = None;
        self.history = VecDeque::new();
        self.error = None;
    }
    pub fn start(&mut self, rt: &Runtime, ctx: egui::Context, p: &Profile) {
        self.painted = true;
        if self.task.is_some() || self.error.is_some() {
            return;
        }
        self.processes.refresh(rt, ctx.clone(), p);
        let (tx, rx) = watch::channel(None);
        let p = p.clone();
        let handle = rt.spawn(async move {
            if stream(p, &ctx, &tx).await.is_err() {
                let _ = tx.send(Some(Err(ERROR)));
                ctx.request_repaint();
            }
        });
        self.task = Some(Task { handle, rx });
    }
    // Return only the start and failure transitions for audit.
    pub fn poll(&mut self) -> Option<bool> {
        let task = self.task.as_mut()?;
        match task.rx.has_changed() {
            Ok(false) => return None,
            Err(_) => {
                self.task = None;
                self.error = Some(ERROR);
                return Some(false);
            }
            Ok(true) => {}
        }
        let value = task.rx.borrow_and_update().clone();
        match value {
            Some(Ok(sample)) => {
                let first = self.history.is_empty();
                // Details complete the same point. Do not introduce a zero
                // duration interval or a second start transition.
                if self.history.back().is_some_and(|s| s.at == sample.at) {
                    self.history.pop_back();
                }
                // One point before the left edge, plus its rate baseline.
                while self.history.len() >= HISTORY_LIMIT
                    || self
                        .history
                        .get(2)
                        .is_some_and(|s| sample.at.saturating_duration_since(s.at) > WINDOW)
                {
                    self.history.pop_front();
                }
                self.history.push_back(sample);
                first.then_some(true)
            }
            _ => {
                self.task = None;
                self.error = Some(ERROR);
                Some(false)
            }
        }
    }
}

#[cfg(test)]
pub(crate) async fn loopback(cmd: std::process::Command) -> Result<()> {
    let mut c = Channel::connect(cmd).await?;
    let mut details = Details::default();
    let mut first = c.sample("").await?;
    assert!(first.loading_details && first.disks.is_empty());
    details.refresh(&mut c).await?;
    details.attach(&mut first);
    assert_eq!(
        first.addresses.get("eth0").map(String::as_str),
        Some("2001:db8::1")
    );
    assert_eq!(first.disks.len(), 3);
    assert!(first.disks[2].space.is_none());
    assert_eq!(
        first.disks[0].space.as_ref().ok_or(ERROR)?.available,
        58 << 30
    );
    assert_eq!(first.disks[1].space.as_ref().ok_or(ERROR)?.used, 9 << 30);
    assert_eq!(first.disks[1].mount, "/home");
    assert_eq!(first.cores(), 4);
    assert_eq!(first.system, "Ubuntu 22.04 LTS");
    assert_eq!(first.memory, Some((4718592, 8388608)));
    assert_eq!(first.uptime, Some(1059900));
    assert!(c.counters([("/denied", 256)]).await?[0].is_none());
    let mut second = c.sample(&first.system).await?;
    assert!(!details.due(second.at));
    details.attach(&mut second);
    assert!(Arc::ptr_eq(&first.disks, &second.disks));
    assert_eq!(second.cpu(Some(&first), 0), Some([18., 12., 5., 1.]));
    assert_eq!(second.net, Some((2040000, 1070000)));
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn mount_table_keeps_complete_utf8_paths_beyond_first_chunk() {
        let mut data = b"1 1 1:1 / /mnt/\xff rw - ext4 /dev/sda1 rw\n".to_vec();
        data.extend("12345678\n".repeat(2048).as_bytes());
        let row = "2 1 1:2 / /data/磁盘 rw - xfs /dev/user rw\n";
        data.extend(row.as_bytes());
        data.extend(b"3 1 1:3 / /other rw - xfs /dev/partial rw");
        let text = mount_text(&data);
        assert!(text.ends_with(row));
        assert!(!text.contains("/dev/sda1"));
    }

    #[test]
    fn warmup_precedes_details_and_slow_rounds_never_catch_up() {
        assert_eq!(next_delay(true, DEADLINE), Duration::from_millis(250));
        assert_eq!(
            next_delay(false, Duration::from_millis(200)),
            Duration::from_millis(800)
        );
        assert_eq!(next_delay(false, DEADLINE), Duration::from_millis(100));
        let now = Instant::now();
        let mut details = Details::default();
        assert!(details.due(now));
        details.at = Some(now);
        assert!(!details.due(now + Duration::from_secs(59)));
        assert!(details.due(now + Duration::from_secs(60)));
    }
    #[test]
    fn pipelined_replies_are_ordered_and_bounded() -> Result<()> {
        let mut packets = vec![Vec::new(); 3];
        for n in [7, 5, 6] {
            super::super::record(&mut packets, 7, n, vec![n as u8; 5])?;
        }
        assert_eq!(packets[0], vec![5; 5]);
        assert_eq!(packets[2], vec![7; 5]);
        for id in [0, 4, 6, 8, u32::MAX] {
            assert!(super::super::record(&mut packets, 7, id, vec![0; 5]).is_err());
        }
        let mut data = vec![103, 0, 0, 0, 1];
        data.extend(super::super::send::string(b"cpu\nab\xff"));
        assert_eq!(counter_text(&data, 7)?.as_deref(), Some("cpu\n"));
        assert!(counter_text(&data, 6).is_err());
        data.push(0);
        assert!(counter_text(&data, 8).is_err());
        Ok(())
    }
    #[tokio::test]
    async fn detail_updates_do_not_duplicate_samples_or_reset_rates() -> Result<()> {
        let mut sample = Sample::from_counters(
            [
                "cpu 1 0 1 10 2 0 0 0\n",
                "",
                "20.0 5.2",
                "1 2 3",
                "eth0: 10 0 0 0 0 0 0 0 8\n",
                "",
            ]
            .map(str::to_owned),
            "",
        )?;
        let (tx, rx) = watch::channel(None);
        let mut m = Monitor {
            task: Some(Task {
                handle: tokio::spawn(std::future::pending()),
                rx,
            }),
            ..Default::default()
        };
        let publish = |s: &Sample| tx.send(Some(Ok(Arc::new(s.clone())))).map_err(|_| ERROR);
        publish(&sample)?;
        assert_eq!(m.poll(), Some(true));
        assert!(m.history[0].loading_details);
        sample.loading_details = false;
        publish(&sample)?;
        assert_eq!(m.poll(), None);
        assert_eq!(m.history.len(), 1);
        assert!(!m.history[0].loading_details);
        sample.at += Duration::from_secs(2);
        sample.net = Some((20, 16));
        publish(&sample)?;
        assert_eq!(m.poll(), None);
        assert_eq!(m.history[1].rate(Some(&m.history[0])), Some((5., 4.)));
        for _ in 0..120 {
            sample.at += PERIOD;
            publish(&sample)?;
            assert_eq!(m.poll(), None);
        }
        assert_eq!(m.history.len(), 63);
        assert_eq!(sample.at.duration_since(m.history[2].at), WINDOW);
        assert!(m.history[1].rate(Some(&m.history[0])).is_some());
        for _ in 0..100 {
            sample.at += WARMUP;
            publish(&sample)?;
            assert_eq!(m.poll(), None);
        }
        assert_eq!(m.history.len(), HISTORY_LIMIT);
        m.processes.review = Some(1);
        m.painted = true;
        m.finish_frame();
        assert!(m.task.is_some());
        m.finish_frame();
        assert!(m.task.is_none() && m.history.is_empty());
        assert!(m.processes.review.is_none() && tx.is_closed());
        Ok(())
    }
    #[test]
    fn total_bandwidth_does_not_hide_one_interface_reset() -> Result<()> {
        let before = Sample::from_counters(
            [
                "cpu 1 0 1 10 2 0 0 0\n",
                "",
                "20.0 5.2",
                "1 2 3",
                "eth0: 100 0 0 0 0 0 0 0 80\neth1: 10 0 0 0 0 0 0 0 20\n",
                "",
            ]
            .map(str::to_owned),
            "",
        )?;
        let mut after = before.clone();
        after.at += PERIOD;
        after.cards.insert("eth1".into(), (200, 200));
        for pair in [(1, 80), (101, 1)] {
            after.cards.insert("eth0".into(), pair);
            after.net = network(&after.cards);
            assert_eq!(after.rate(Some(&before)), None);
            assert_eq!(after.nic_rate(Some(&before), "eth1"), Some((190., 180.)));
        }
        let mut next = after.clone();
        next.at += PERIOD;
        next.cards.insert("eth0".into(), (111, 11));
        next.net = network(&next.cards);
        assert_eq!(next.rate(Some(&after)), Some((10., 10.)));
        Ok(())
    }
    #[test]
    fn bandwidth_requires_monotonic_counters() {
        let a = Instant::now();
        let b = a + Duration::from_secs(2);
        assert_eq!(rates(b, a, (150, 300), (100, 100)), Some((25., 100.)));
        assert!(rates(b, a, (0, 400), (100, 100)).is_none());
        assert!(rates(a, a, (100, 400), (100, 100)).is_none());
        assert!(interfaces("eth0: 1 0 0 0 0 0 0 0 8\neth0: 2 0 0 0 0 0 0 0 4").is_none());
    }
    #[test]
    fn individual_cpu_counter_resets_leave_one_gap() -> Result<()> {
        let first = parse_cpu("cpu 10 10 10 10 10 10 10 10").ok_or(INVALID)?;
        for field in 0..8 {
            let mut ticks = [20_u64; 8];
            ticks[field] = 9;
            let reset = Cpu {
                index: None,
                ticks,
                total: ticks.iter().sum(),
            };
            assert!(reset.delta(first).is_none());
            let recovered = Cpu {
                index: None,
                ticks: ticks.map(|v| v + 1),
                total: reset.total + 8,
            };
            assert_eq!(recovered.delta(reset), Some([75., 25., 37.5, 12.5]));
        }
        Ok(())
    }
    #[test]
    fn deltas_ignore_guest_and_reject_resets() -> Result<()> {
        let a = parse_cpu("cpu0 1 0 1 10 2 0 0 0 1 0").ok_or(INVALID)?;
        let b = parse_cpu("cpu0 13 0 6 91 3 0 0 1 8 0").ok_or(INVALID)?;
        assert_eq!(b.delta(a), Some([18., 12., 5., 1.]));
        assert!(a.delta(b).is_none() && a.delta(a).is_none());
        assert!(parse_cpu("cpu0 18446744073709551615 1 1 1 0 0 0 0").is_none());
        assert!(parse_cpu("cpu 1 2").is_none());
        assert!(decimal("NaN").is_none() && decimal("-1").is_none());
        Ok(())
    }
    #[test]
    fn partial_files_and_invalid_units_are_not_zero_usage() {
        assert!(memory_pair("a: 1 kB\nb: 2 kB", "a:", "b:").is_none());
        assert!(memory_pair("a: 5 MB\nb: 2 kB", "a:", "b:").is_none());
        let network = |s: &str| interfaces(s).and_then(|c| super::network(&c));
        assert!(network("lo: 3 2 1").is_none());
        assert_eq!(
            network("lo: 3 2 1 0 0 0 0 0 6 0 0 0 0 0 0 0\neth0: 99 0 0 0 0 0 0 0 15 0 0 0 0 0 0 0"),
            Some((99, 15))
        );
        assert!(network("eth0: 9 0").is_none());
        assert_eq!(os_name("PRETTY_NAME=Bad\u{202e}"), "Linux");
    }
}
