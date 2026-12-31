//! Embedded terminals. Only authenticated OpenSSH sessions receive an SFTP identity.
mod close;
mod container;
mod local;
pub(crate) use local::LocalShell;
pub(crate) mod location;
pub(crate) mod trust;
pub(crate) mod view;
pub(crate) mod viewport;
use crate::{Profile, adapter, egui};
use std::{
    process::Command,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio::{
    io::AsyncReadExt,
    sync::{mpsc, watch},
};
use zeroize::Zeroizing;

pub(crate) const UNTRUSTED: &str = "主机指纹未知或已变更。请独立核对后使用系统 SSH 手动登录。";
pub(crate) const DENIED: &str = "SSH 登录被拒绝，请检查账号、密码或密钥。";
const FAILURE: &str = "SSH 会话失败，请检查网络、主机指纹和登录方式。";
const INPUT_LIMIT: usize = 4096;
type Bytes = Zeroizing<Vec<u8>>;

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Status {
    Connecting,
    Interactive,
    Closed,
    Failed(&'static str),
}

#[derive(Default)]
struct Idle {
    minutes: u64,
    last: Option<std::time::Instant>,
    expired: bool,
}
impl Idle {
    fn remaining(
        &mut self,
        now: std::time::Instant,
        minutes: u64,
        active: bool,
    ) -> Option<Duration> {
        if self.minutes != minutes || active {
            self.minutes = minutes;
            self.last = Some(now);
        }
        if minutes == 0 {
            return None;
        }
        let elapsed = now.saturating_duration_since(*self.last.get_or_insert(now));
        Some(Duration::from_secs(minutes.saturating_mul(60)).saturating_sub(elapsed))
    }
}

struct Remote {
    profile: Profile,
    secret: Zeroizing<String>,
    container: Option<crate::docker::Command>,
    approved: Option<String>,
}

enum Launch {
    Remote(Box<Remote>),
    Local(LocalShell, String),
}

pub(crate) struct Terminal {
    pub(crate) local: bool,
    pub(crate) opening: Option<crate::task::Opening>,
    idle: Idle,
    visible: Arc<AtomicBool>,
    pub view: view::View,
    pub paste_target: String,
    // View is cleared on tab switches and when leaving a search snapshot.
    pub zoom: view::Zoom,
    pub screen: Arc<Mutex<vt100::Parser<location::Location>>>,
    pub follow: location::Follow,
    input: mpsc::Sender<Bytes>,
    resize: watch::Sender<(u16, u16)>,
    pub was_live: bool,
    state: watch::Receiver<Status>,
    container_session: bool,
    task: tokio::task::JoinHandle<()>,
    pub transfer: crate::files::send::Queue,
    pub previews: Vec<crate::files::preview::Preview>,
    pub editor: crate::files::change::Editor,
    pub browser: crate::files::Browser,
    pub metrics: crate::files::metrics::Monitor,
    pub password_attempted: bool,
    pub focus: bool,
    pub hints: crate::hints::Hints,
    // Only the terminal owns this transient, DPAPI-sealed SFTP identity.
    files: tokio::sync::oneshot::Receiver<Profile>,
    identity: Option<Profile>,
    trust: trust::Pending,
    pub reported: Option<Status>,
}
impl Drop for Terminal {
    fn drop(&mut self) {
        if self.container_session && self.status() == Status::Interactive {
            // Dropping the receiver signals a bounded TTY shutdown in container::run.
            return;
        }
        self.task.abort();
    }
}
impl Terminal {
    pub fn set_visible(&self, show: bool) -> bool {
        if self.visible.load(Ordering::Relaxed) == show {
            return false;
        }
        self.visible.store(show, Ordering::Relaxed);
        true
    }
    pub fn connect(
        runtime: &tokio::runtime::Runtime,
        ctx: egui::Context,
        p: Profile,
        secret: Zeroizing<String>,
    ) -> Self {
        Self::start(runtime, ctx, p, secret, None, None)
    }
    pub(crate) fn container(
        rt: &tokio::runtime::Runtime,
        ctx: egui::Context,
        p: Profile,
        cmd: crate::docker::Command,
    ) -> Self {
        Self::start(rt, ctx, p, Zeroizing::default(), Some(cmd), None)
    }
    fn start(
        runtime: &tokio::runtime::Runtime,
        ctx: egui::Context,
        p: Profile,
        secret: Zeroizing<String>,
        container: Option<crate::docker::Command>,
        approved: Option<String>,
    ) -> Self {
        Self::launch(
            runtime,
            ctx,
            Launch::Remote(Box::new(Remote {
                profile: p,
                secret,
                container,
                approved,
            })),
        )
    }
    pub(crate) fn local(
        runtime: &tokio::runtime::Runtime,
        ctx: egui::Context,
        shell: LocalShell,
        title: String,
    ) -> Self {
        Self::launch(runtime, ctx, Launch::Local(shell, title))
    }
    fn launch(runtime: &tokio::runtime::Runtime, ctx: egui::Context, launch: Launch) -> Self {
        let local = matches!(launch, Launch::Local(..));
        let (host, paste_target, password_attempted, container_session) = match &launch {
            Launch::Local(_, title) => ("", title.clone(), false, false),
            Launch::Remote(remote) => {
                let p = &remote.profile;
                let target = if let Some(cmd) = &remote.container {
                    format!("{} · {}", p.name, cmd.target)
                } else {
                    format!("{}@{}", p.user, p.target())
                };
                (
                    p.host.as_str(),
                    target,
                    p.has_password() || !remote.secret.is_empty(),
                    remote.container.is_some(),
                )
            }
        };
        let screen = Arc::new(Mutex::new(vt100::Parser::new_with_callbacks(
            vt100::Parser::DEFAULT_ROWS,
            vt100::Parser::DEFAULT_COLS,
            500,
            location::Location::new(host),
        )));
        let output = screen.clone();
        let visible = Arc::new(AtomicBool::new(true));
        let wake = visible.clone();
        let (tx, input) = mpsc::channel(64);
        let (resize, sizes) = watch::channel((24, 80));
        let (state, rx) = watch::channel(Status::Connecting);
        let (login, files) = tokio::sync::oneshot::channel();
        let (review, trust) = trust::Pending::new();
        let opening = (!local && !container_session).then(crate::task::Opening::start);
        let clock = opening.clone();
        let task = runtime.spawn(async move {
            let Remote {
                profile: p,
                secret,
                container,
                approved,
            } = match launch {
                Launch::Local(shell, _) => {
                    let result =
                        run(Pty::Local(shell), input, sizes, output, &state, &ctx, &wake).await;
                    state.send_replace(result.map_or_else(Status::Failed, |()| Status::Closed));
                    ctx.request_repaint();
                    return;
                }
                Launch::Remote(remote) => *remote,
            };
            if let Some(cmd) = container {
                let result =
                    container::run((p, cmd), input, sizes, output, &state, &ctx, &wake).await;
                state.send_replace(result.map_or_else(Status::Failed, |()| Status::Closed));
                ctx.request_repaint();
                return;
            }
            let prepared = async {
                let (profile, secret) = tokio::task::spawn_blocking(move || {
                    let mut profile = p;
                    let secret = if secret.is_empty() {
                        profile.password()?
                    } else {
                        profile.set_password(&secret)?;
                        secret
                    };
                    Ok::<_, &'static str>((profile, secret))
                })
                .await
                .map_err(|_| FAILURE)??;
                let result = if let Some(key) = approved.as_deref() {
                    adapter::trusted_terminal(&profile, &secret, key).await?
                } else {
                    adapter::interactive(&profile, &secret).await?
                };
                Ok((result, profile))
            }
            .await;
            let result = match prepared {
                Ok(((cmd, lease), profile)) => {
                    let _ = login.send(profile.clone());
                    let pty = Pty::Ssh(&cmd, clock.as_ref());
                    let result = run(pty, input, sizes, output, &state, &ctx, &wake).await;
                    drop(lease);
                    if result == Err(UNTRUSTED) && *state.borrow() == Status::Connecting {
                        trust::inspect(profile, review, approved.as_deref()).await
                    } else {
                        result
                    }
                }
                Err(reason) => Err(reason),
            };
            state.send_replace(result.map_or_else(Status::Failed, |()| Status::Closed));
            ctx.request_repaint();
        });
        Self {
            local,
            opening,
            view: Default::default(),
            paste_target,
            zoom: Default::default(),
            follow: Default::default(),
            screen,
            input: tx,
            idle: Idle::default(),
            visible,
            resize,
            was_live: false,
            state: rx,
            container_session,
            task,
            transfer: Default::default(),
            editor: Default::default(),
            previews: Vec::new(),
            browser: Default::default(),
            metrics: Default::default(),
            password_attempted,
            focus: true,
            hints: Default::default(),
            files,
            identity: None,
            trust,
            reported: None,
        }
    }
    pub fn file_identity(&mut self) -> Option<&Profile> {
        if self.local || self.status() != Status::Interactive {
            return None;
        }
        if self.identity.is_none() {
            self.identity = self.files.try_recv().ok();
        }
        self.identity.as_ref()
    }
    pub fn forget_identity(&mut self) {
        self.view = Default::default();
        self.transfer = Default::default();
        self.editor = Default::default();
        self.previews.retain(|v| v.protected());
        self.browser = Default::default();
        self.metrics = Default::default();
        self.identity = None;
        self.files.close();
        let _ = self.files.try_recv();
    }
    pub fn idle_closed(&self) -> bool {
        self.idle.expired
    }
    pub fn poll_idle(&mut self, ctx: &egui::Context, minutes: u64, user_input: bool) {
        if self.local || self.status() != Status::Interactive {
            return;
        }
        let protected = !self.transfer.available()
            || self.editor.busy()
            || self.editor.draft.is_some()
            || self.metrics.processes.stopping
            || self.metrics.processes.review.is_some()
            || self
                .previews
                .iter()
                .any(|v| v.protected() || v.result.is_none());
        if let Some(left) =
            self.idle
                .remaining(std::time::Instant::now(), minutes, user_input || protected)
        {
            if left.is_zero() {
                self.idle.expired = true;
                self.task.abort();
                ctx.request_repaint();
            } else {
                ctx.request_repaint_after(left);
            }
        }
    }
    pub fn status(&self) -> Status {
        if self.idle.expired {
            return Status::Closed;
        }
        let status = *self.state.borrow();
        if matches!(status, Status::Connecting | Status::Interactive) && self.task.is_finished() {
            return Status::Failed(if self.local { local::FAILURE } else { FAILURE });
        }
        status
    }
    pub fn fit(&self, rows: u16, cols: u16) {
        // A collapsing pane may briefly be narrower than a single tab stop.
        // Keep the last usable PTY size: resizing back cannot undo hard wraps.
        if rows < 2 || cols < 8 || !self.visible.load(Ordering::Relaxed) {
            return;
        }
        self.resize.send_if_modified(|current| {
            if *current == (rows, cols) {
                return false;
            }
            *current = (rows, cols);
            true
        });
    }
    pub(crate) fn send_paste(&self, bytes: Vec<u8>) -> bool {
        if bytes.len() <= INPUT_LIMIT {
            return self.send(bytes);
        }
        let bytes = Zeroizing::new(bytes);
        self.status() == Status::Interactive
            && bytes.len() <= 65536 + 12
            && bytes.starts_with(b"\x1b[200~")
            && bytes.ends_with(b"\x1b[201~")
            && self.input.try_send(bytes).is_ok()
    }
    pub fn send(&self, bytes: Vec<u8>) -> bool {
        let bytes = Zeroizing::new(bytes);
        self.status() == Status::Interactive
            && bytes.len() <= INPUT_LIMIT
            && self.input.try_send(bytes).is_ok()
    }
}

// ConPTY replays local ssh diagnostics on resize and on leaving an alternate
// screen. Suppress only the exact verified line at the top of a redraw. Keep
// row breaks and cursor addressing intact, even if a read splits the sequence.
struct Redraw {
    login: Zeroizing<String>,
    pending: Vec<u8>,
    at: usize,
    home: u8,
}
impl Redraw {
    fn new(login: String) -> Self {
        Self {
            login: Zeroizing::new(login),
            pending: Vec::new(),
            at: 0,
            home: 0,
        }
    }
    fn feed(&mut self, bytes: &[u8], dst: &mut Vec<u8>) {
        dst.clear();
        for &b in bytes {
            if self.home == 3 {
                let newline = matches!(b, b'\r' | b'\n');
                if self.pending.len() < 2048
                    && (newline || self.login.as_bytes().get(self.at) == Some(&b))
                {
                    self.pending.push(b);
                    if !newline {
                        self.at += 1;
                    }
                    if self.at == self.login.len() {
                        // ConPTY skips EL on full-width diagnostic rows. Dropping
                        // the text alone would leave the old first output line
                        // visible above its repainted copy. Blank only the rows
                        // occupied by this exact, already verified diagnostic.
                        let mut start = true;
                        for byte in self.pending.drain(..) {
                            if matches!(byte, b'\r' | b'\n') {
                                dst.push(byte);
                                start = true;
                            } else if start {
                                dst.extend_from_slice(b"\x1b[2K");
                                start = false;
                            }
                        }
                        self.at = 0;
                        self.home = 0;
                    }
                    continue;
                }
                dst.append(&mut self.pending);
                self.at = 0;
            }
            self.home = match (self.home, b) {
                (_, 27) => 1,
                (1, b'[') => 2,
                (2, b'H') => 3,
                _ => 0,
            };
            dst.push(b);
        }
    }
}

// This child always owns a real PTY. processkit can reap it while resizing,
// before wait_any wakes. Let the waiter collect its actual status and output.
fn resized(result: Result<(), processkit::Error>) -> Result<bool, &'static str> {
    match result {
        Ok(()) => Ok(true),
        Err(err) if matches!(err.reason(), processkit::ErrorReason::Unsupported { .. }) => {
            #[cfg(test)]
            eprintln!("PTY already exited during resize");
            Ok(false)
        }
        Err(_) => Err("无法调整终端大小。"),
    }
}

enum Pty<'a> {
    Ssh(&'a Command, Option<&'a crate::task::Opening>),
    Local(LocalShell),
}

fn ssh_command(
    cmd: &Command,
) -> Result<(processkit::Command, &str, u16, &'static str), &'static str> {
    // ConPTY makes ssh.exe forward window changes without writing shell commands.
    // Preserve the strict OpenSSH arguments and one-use askpass environment.
    let args: Vec<_> = cmd.get_args().collect();
    let target = args
        .last()
        .and_then(|s| s.to_str())
        .and_then(|s| s.rsplit_once('@'))
        .ok_or(FAILURE)?
        .1;
    let port = args
        .iter()
        .rev()
        .nth(1)
        .and_then(|s| s.to_str())
        .and_then(|s| s.parse::<u16>().ok())
        .ok_or(FAILURE)?;
    let method = if cmd
        .get_args()
        .any(|a| a == "PreferredAuthentications=password")
    {
        "password"
    } else {
        "publickey"
    };
    let mut command = processkit::Command::new(cmd.get_program())
        .args([
            "-o",
            "LogVerbose=*:ssh_userauth2():*,*:chan_rcvd_oclose():*",
        ])
        .args(cmd.get_args());
    if let Some(dir) = cmd.get_current_dir() {
        command = command.current_dir(dir);
    }
    for (k, v) in cmd.get_envs() {
        command = if let Some(v) = v {
            command.env(k, v)
        } else {
            command.env_remove(k)
        };
    }
    Ok((command, target, port, method))
}

async fn run(
    pty: Pty<'_>,
    mut input: mpsc::Receiver<Bytes>,
    mut sizes: watch::Receiver<(u16, u16)>,
    out: Arc<Mutex<vt100::Parser<location::Location>>>,
    state: &watch::Sender<Status>,
    ctx: &egui::Context,
    visible: &AtomicBool,
) -> Result<(), &'static str> {
    let (command, login, failure) = match pty {
        Pty::Local(shell) => (shell.command()?, None, local::FAILURE),
        Pty::Ssh(cmd, clock) => {
            let (command, target, port, method) = ssh_command(cmd)?;
            (command, Some((target, port, method, clock)), FAILURE)
        }
    };
    let (raw, mut stream) = tokio::io::duplex(64 * 1024);
    let (rows, cols) = *sizes.borrow_and_update();
    let mut child = command
        .use_pty()
        .pty_size(cols, rows)
        .keep_stdin_open()
        .stdout_raw_tee(raw)
        .output_buffer(processkit::OutputBufferPolicy::bounded(2).with_max_bytes(64))
        .start()
        .await
        .map_err(|_| {
            if login.is_none() {
                local::START_FAILURE
            } else {
                "无法启动 Windows 伪终端，请检查 OpenSSH 和系统版本。"
            }
        })?;
    let _events = child.events().map_err(|_| failure)?;
    let mut stdin = child.take_stdin().ok_or(failure)?;
    let remote = login.is_some();
    let fit = |r: u16, c: u16| -> Result<Duration, &'static str> {
        let mut parser = out.lock().map_err(|_| failure)?;
        viewport::resize(
            &mut parser,
            r.try_into().map_err(|_| failure)?,
            c.try_into().map_err(|_| failure)?,
        );
        ctx.request_repaint();
        // Remote line editors repaint a wrapped prompt after every SIGWINCH.
        // Let one redraw finish during a drag. Full-screen apps and local
        // shells still track the next frame, and the final size is always sent.
        Ok(Duration::from_millis(
            if remote && !parser.screen().alternate_screen() {
                75
            } else {
                16
            },
        ))
    };
    fit(rows, cols)?;
    let closing = tokio::sync::Notify::new();
    let wake = async {
        closing.notified().await;
        tokio::time::sleep(Duration::from_millis(200)).await;
    };
    tokio::pin!(wake);
    let manage = async {
        let mut woke = false;
        let mut current = (rows, cols);
        let mut next_fit = tokio::time::Instant::now();
        loop {
            let mut running = [&mut child];
            tokio::select! {
                changed=async{
                    sizes.changed().await.map_err(|_|failure)?;
                    // Apply the first resize immediately, then coalesce only during a drag.
                    if tokio::time::Instant::now()<next_fit{tokio::time::sleep_until(next_fit).await;}
                    Ok::<_,&'static str>(())
                }=>{
                    changed?;
                    let (r,c)=*sizes.borrow_and_update();
                    if current!=(r,c)&&resized(child.resize_pty(c,r))? {
                        let interval = fit(r,c)?;
                        current=(r,c);
                        next_fit=tokio::time::Instant::now()+interval;
                    }
                }
                // Some Win32 OpenSSH builds can wait on console input after
                // receiving CHANNEL_CLOSE. A real console resize wakes that
                // wait. Never inject input, trust screen text as exit status,
                // or change the parser's geometry for this one-shot wake.
                () = &mut wake, if !woke => {
                    woke = true;
                    let (r,c) = current;
                    if resized(child.resize_pty(c.saturating_add(1), r))? {
                        resized(child.resize_pty(c,r))?;
                    }
                }
                exit=processkit::wait_any(&mut running)=>{
                    let (_,outcome)=exit.map_err(|_|failure)?;
                    #[cfg(test)]
                    eprintln!("PTY child exit observed");
                    let _=child.wait().await.map_err(|_|failure)?;
                    #[cfg(test)]
                    eprintln!("PTY child drained");
                    return Ok::<_,&'static str>(matches!(outcome,processkit::Outcome::Exited(0)));
                }
            }
        }
    };
    let write = async {
        while let Some(packet) = input.recv().await {
            stdin.write(&packet).await.map_err(|_| failure)?;
        }
        Ok(())
    };
    let read = async {
        let mut buf = Zeroizing::new([0u8; 8192]);
        let Some((target, port, method, clock)) = login else {
            state.send_replace(Status::Interactive);
            ctx.request_repaint();
            loop {
                let n = stream.read(&mut *buf).await.map_err(|_| failure)?;
                if n == 0 {
                    return Ok(());
                }
                viewport::feed(&mut *out.lock().map_err(|_| failure)?, &buf[..n]);
                if visible.load(Ordering::Relaxed) {
                    ctx.request_repaint_after(Duration::from_millis(16));
                }
            }
        };
        // ConPTY combines diagnostic and screen bytes. Do not expose either
        // stream or enable input based merely on a title, banner or login error.
        let mut prelude = vt100::Parser::default();
        let expiry = tokio::time::Instant::now() + Duration::from_secs(30);
        let mut count = 0usize;
        let (mut redraw, mut close, offset, n) = 'auth: loop {
            let n = tokio::time::timeout_at(expiry, stream.read(&mut *buf))
                .await
                .map_err(|_| failure)?
                .map_err(|_| failure)?;
            count += n;
            if n == 0 || count > 16384 {
                return Err(diagnosis(
                    &prelude.screen().contents().replace(['\r', '\n'], ""),
                ));
            }
            for i in 0..n {
                prelude.process(&buf[i..i + 1]);
                if buf[i] != b'\n' {
                    continue;
                }
                let line = prelude.screen().contents().replace(['\r', '\n'], "");
                if adapter::authenticated(&line, target, port, method) {
                    if let Some(clock) = clock {
                        clock.finish(true);
                    }
                    state.send_replace(Status::Interactive);
                    ctx.request_repaint();
                    let close = close::CloseLine::new(&line);
                    break 'auth (Redraw::new(line), close, i + 1, n);
                }
            }
        };
        let mut page = Zeroizing::new(Vec::with_capacity(buf.len()));
        let mut clean = Zeroizing::new(Vec::new());
        let mut first = Some(offset..n);
        loop {
            let range = if let Some(range) = first.take() {
                Some(range)
            } else {
                let next = stream.read(&mut *buf);
                let read = if close.pending() {
                    tokio::time::timeout(close.pending_wait(), next).await.ok()
                } else {
                    Some(next.await)
                };
                match read {
                    Some(Ok(0)) => {
                        clean.clear();
                        close.flush(&mut clean);
                        redraw.feed(&clean, &mut page);
                        viewport::feed(&mut *out.lock().map_err(|_| failure)?, &page);
                        break;
                    }
                    Some(Ok(n)) => Some(0..n),
                    Some(Err(_)) => return Err(failure),
                    None => None,
                }
            };
            let bytes = range.map(|range| &buf[range]);
            let data = close.filter(bytes, &mut clean, &closing);
            if data.is_empty() {
                continue;
            }
            redraw.feed(data, &mut page);
            viewport::feed(&mut *out.lock().map_err(|_| failure)?, &page);
            // Hidden tabs still drain and parse every byte. Only redraw the active viewport.
            if visible.load(Ordering::Relaxed) {
                ctx.request_repaint_after(Duration::from_millis(16));
            }
        }
        Ok::<_, &'static str>(())
    };
    tokio::select! {
        r=write=>r,
        result=async{tokio::try_join!(manage,read)}=>{
            let (ok,())=result?;
            if ok{Ok(())}else{Err(failure)}
        }
    }
}

fn diagnosis(msg: &str) -> &'static str {
    if msg.contains("REMOTE HOST IDENTIFICATION HAS CHANGED") {
        adapter::HOST_CHANGED
    } else if msg.contains("Host key verification failed") {
        UNTRUSTED
    } else if msg.contains("Permission denied") {
        DENIED
    } else if msg.contains("Connection refused") {
        "连接被拒绝，请检查端口和 SSH 服务。"
    } else if msg.contains("Could not resolve hostname") {
        "无法解析主机名，请检查地址或 DNS。"
    } else if msg.contains("timed out") {
        "连接超时，请检查网络与防火墙。"
    } else {
        FAILURE
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    impl Terminal {
        pub(crate) fn simulate_live(&mut self) {
            self.task.abort();
            self.state = watch::channel(Status::Interactive).1;
        }
        pub(crate) fn simulate_interactive(&mut self, p: Profile) {
            self.simulate_live();
            self.identity = Some(p);
        }
        pub(crate) fn capture_input(&mut self) -> mpsc::Receiver<Bytes> {
            let (tx, rx) = mpsc::channel(8);
            self.input = tx;
            rx
        }
        pub(crate) fn watch_grid(&self) -> watch::Receiver<(u16, u16)> {
            self.resize.subscribe()
        }
        pub(crate) fn simulate_disconnect(&mut self, idle: bool) {
            self.was_live = true;
            self.idle.expired = idle;
            self.state = watch::channel(Status::Closed).1;
            self.task.abort();
        }
    }
    #[tokio::test]
    async fn terminal_is_strict_and_disables_local_escape_commands() -> Result<(), &'static str> {
        let mut p = Profile::new("ssh");
        p.name = "test".into();
        p.user = "demo".into();
        p.host = "localhost".into();
        let (cmd, _) = adapter::interactive(&p, "").await?;
        let args: Vec<_> = cmd.get_args().filter_map(|v| v.to_str()).collect();
        for arg in [
            "-tt",
            "StrictHostKeyChecking=yes",
            "BatchMode=yes",
            "ClearAllForwardings=yes",
            "ForwardAgent=no",
            "PermitLocalCommand=no",
            "ServerAliveInterval=15",
            "ServerAliveCountMax=6",
            "TCPKeepAlive=yes",
        ] {
            assert!(args.contains(&arg));
        }
        assert!(args.windows(2).any(|a| a == ["-e", "none"]));
        Ok(())
    }
    #[test]
    fn closing_pty_is_distinct_from_resize_failure() {
        use processkit::ErrorReason;
        assert_eq!(resized(Ok(())), Ok(true));
        let closed = ErrorReason::Unsupported {
            operation: "resize_pty".into(),
        };
        assert_eq!(resized(Err(closed.into())), Ok(false));
        let bad = ErrorReason::Io(std::io::Error::from(std::io::ErrorKind::InvalidInput));
        assert!(resized(Err(bad.into())).is_err());
    }

    #[test]
    fn idle_timeout_tracks_each_session_and_resets_on_activity() {
        let mut a = Idle::default();
        let mut b = Idle::default();
        let start = std::time::Instant::now();
        let limit = Duration::from_secs(900);
        assert_eq!(a.remaining(start, 0, false), None);
        assert_eq!(a.remaining(start, 15, false), Some(limit));
        assert_eq!(b.remaining(start, 15, false), Some(limit));
        assert_eq!(a.remaining(start + limit, 15, true), Some(limit));
        assert_eq!(b.remaining(start + limit, 15, false), Some(Duration::ZERO));
        assert_eq!(
            a.remaining(start + limit + limit, 30, false),
            Some(limit + limit)
        );
        assert_eq!(a.remaining(start + limit + limit, 0, false), None);
    }
    #[test]
    fn only_exact_replayed_diagnostics_are_hidden() {
        let mut filter = Redraw::new("private diagnostic".into());
        let mut out = Vec::new();
        filter.feed(b"\x1b[Hpri", &mut out);
        assert_eq!(out, b"\x1b[H");
        filter.feed(b"vate diag\r\nnostic\r\nvisible", &mut out);
        assert_eq!(out, b"\x1b[2K\r\n\x1b[2K\r\nvisible");
        filter.feed(b"\x1b[Hprivate draft", &mut out);
        assert_eq!(out, b"\x1b[Hprivate draft");
    }
    #[test]
    fn redraw_removes_stale_rows_but_keeps_repeated_server_output() {
        let mut filter = Redraw::new("private diagnostic".into());
        let mut out = Vec::new();
        let mut parser = vt100::Parser::default();
        parser.process(b"Welcome\r\nWelcome");
        for replay in [
            b"\x1b[Hprivate diag\r\nnostic\x1b[K\r\nWelcome\x1b[K\r\nWelcome\x1b[K".as_slice(),
            b"\x1b[Hprivat\r\ne diag\r\nnostic\x1b[K\r\nWelcome\x1b[K\r\nWelcome\x1b[K",
        ] {
            for chunk in replay.chunks(3) {
                filter.feed(chunk, &mut out);
                parser.process(&out);
            }
            let page = parser.screen();
            assert_eq!(page.contents().trim(), "Welcome\nWelcome");
            assert_eq!(page.scrollback_len(), 0);
        }
    }
    #[test]
    fn output_handles_split_utf8_color_and_cursor_control() {
        let mut p = vt100::Parser::default();
        for byte in "\x1b[32m你好\x1b[0m\r\nbad\rOK\x1b[K".as_bytes() {
            p.process(&[*byte]);
        }
        assert_eq!(p.screen().contents(), "你好\nOK");
        assert_eq!(
            p.screen().cell(0, 0).map(vt100::Cell::fgcolor),
            Some(vt100::Color::Idx(2))
        );
    }

    fn isolated(original: &Command, known: &str) -> Result<Command, &'static str> {
        let mut cmd = Command::new(original.get_program());
        cmd.current_dir(std::env::var_os("FDSHELL_LOOP_DIR").ok_or("fixture directory")?)
            .args([
                "-o",
                "IdentitiesOnly=yes",
                "-o",
                "IdentityAgent=none",
                "-o",
                "GlobalKnownHostsFile=NUL",
                "-i",
                "identity",
                "-o",
                &format!("UserKnownHostsFile={known}"),
            ])
            .args(original.get_args())
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        Ok(cmd)
    }
    /// The companion fixture creates a one-use identity and a pinned localhost key.
    #[tokio::test]
    #[ignore = "requires scripts/test_ssh_loopback.py"]
    async fn local_session() -> Result<(), Box<dyn std::error::Error>> {
        let port = std::env::var("FDSHELL_LOOP_PORT")?.parse()?;
        let p = tokio::task::spawn_blocking(move || crate::Desktop::ssh_loopback_profile(port))
            .await??;
        adapter::loopback_probe(&p, |cmd| isolated(cmd, "known_hosts")).await?;
        let (original, _) = adapter::interactive(&p, "").await?;
        let cycles =
            std::env::var("FDSHELL_TEST_PTY_CYCLES").map_or(Ok(1), |n| n.parse::<usize>())?;
        assert!((1..=64).contains(&cycles));
        for (known, disconnect) in std::iter::once(("NUL", false))
            .chain(std::iter::repeat_n(("known_hosts", false), cycles))
            .chain(std::iter::once(("known_hosts", true)))
        {
            eprintln!("PTY test pinned={} disconnect={disconnect}", known != "NUL");
            let cmd = isolated(&original, known)?;
            let (tx, rx) = mpsc::channel(4);
            let screen = Arc::new(Mutex::new(vt100::Parser::new_with_callbacks(
                vt100::Parser::DEFAULT_ROWS,
                vt100::Parser::DEFAULT_COLS,
                500,
                location::Location::new(&p.host),
            )));
            let (state, mut status) = watch::channel(Status::Connecting);
            let (resize, sizes) = watch::channel((24, 80));
            let ctx = egui::Context::default();
            // Exercise parsing and full-screen resize while the tab is hidden.
            let visible = std::sync::atomic::AtomicBool::new(false);
            let prompt = async {
                let mut follow = location::Follow::default();
                while !screen.lock().is_ok_and(|s| {
                    if disconnect {
                        follow
                            .target(&ctx, &s, &p.user, "/home/fixture", "/")
                            .as_deref()
                            == Some("/srv/测试 目录")
                    } else {
                        s.screen().contents().contains("fixture$")
                    }
                }) {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            };
            if disconnect {
                // Dropping the running future mirrors Terminal::drop aborting its task.
                // The fixture must observe EOF without an injected shell command.
                tokio::select! {
                    result = run(Pty::Ssh(&cmd, None), rx, sizes, screen.clone(), &state, &ctx, &visible) => {
                        return Err(result.err().unwrap_or(FAILURE).into());
                    }
                    ready = tokio::time::timeout(Duration::from_secs(8), prompt) => {
                        ready?;
                        assert!(*status.borrow() == Status::Interactive);
                    }
                }
                continue;
            }
            let drive = async {
                if known != "NUL"
                    && tokio::time::timeout(Duration::from_secs(5), status.changed())
                        .await
                        .is_ok()
                {
                    assert!(*status.borrow() == Status::Interactive);
                    // Interactive signals a running client. The first remote
                    // screen can still be in flight when compilation is busy.
                    resize.send_replace((40, 105));
                    assert!(
                        tokio::time::timeout(Duration::from_secs(3), prompt)
                            .await
                            .is_ok(),
                        "missing initial terminal output"
                    );
                    for size in [(40, 105), (15, 66), (40, 105)] {
                        resize.send_replace(size);
                        tokio::time::sleep(Duration::from_millis(300)).await;
                        let Ok(mut parser) = screen.lock() else {
                            return;
                        };
                        viewport::display(&mut parser, |page, pad| {
                            let rows = page.contents();
                            let lines = rows.lines().collect::<Vec<_>>();
                            assert_eq!(lines.len(), usize::from(size.0));
                            // The fixture sends one trailing space. A ConPTY redraw
                            // may omit this last default-background cell.
                            assert!(matches!(
                                lines.last().copied(),
                                Some("fixture$" | "fixture$ ")
                            ));
                            assert_eq!(lines[0], format!("line-{:02}", 47 - size.0));
                            assert_eq!(page.cursor_position().0 + pad, size.0 - 1);
                        });
                    }
                    assert!(
                        tx.send(Zeroizing::new(crate::ui::ops_lab::terminal_keys()))
                            .await
                            .is_ok()
                    );
                    assert!(tx.send(Zeroizing::new(b"pwd\r".to_vec())).await.is_ok());
                    let capture = async {
                        loop {
                            if screen.lock().is_ok_and(|s| {
                                s.screen().cell(39, 3).is_some_and(|c| c.contents() == "I")
                            }) {
                                break;
                            }
                            tokio::time::sleep(Duration::from_millis(25)).await;
                        }
                    };
                    assert!(
                        tokio::time::timeout(Duration::from_secs(3), capture)
                            .await
                            .is_ok(),
                        "last row of editor not visible"
                    );
                    assert!(tx.send(Zeroizing::new(vec![27])).await.is_ok());
                }
            };
            let (r, ()) = tokio::time::timeout(Duration::from_secs(10), async {
                tokio::join!(
                    run(
                        Pty::Ssh(&cmd, None),
                        rx,
                        sizes,
                        screen.clone(),
                        &state,
                        &ctx,
                        &visible
                    ),
                    drive
                )
            })
            .await?;
            let contents = screen.lock().map_err(|_| FAILURE)?.screen().contents();
            if known == "NUL" {
                assert!(
                    r.is_err() && contents.is_empty() && *state.borrow() == Status::Connecting,
                    "result {r:?}, visible {}, connecting {}",
                    contents.len(),
                    *state.borrow() == Status::Connecting
                );
            } else {
                r?;
                assert!(contents.contains("/srv/fixture"));
                assert!(
                    !contents.contains("ssh_userauth2")
                        && !contents.contains("Authenticated to")
                        && !contents.contains("chan_rcvd_oclose")
                );
            }
        }
        let (original, _) = adapter::file_channel(&p, "").await?;
        for path in [".", "/denied", "/many"] {
            let cmd = isolated(&original, "known_hosts")?;
            tokio::time::timeout(
                Duration::from_secs(15),
                crate::files::directory::loopback(cmd, path),
            )
            .await
            .map_err(|_| "fixture timeout: directory")??;
        }
        tokio::time::timeout(
            Duration::from_secs(10),
            crate::files::metrics::loopback(isolated(&original, "known_hosts")?),
        )
        .await
        .map_err(|_| "fixture timeout: metrics")??;
        tokio::time::timeout(
            Duration::from_secs(15),
            crate::files::send::loopback(isolated(&original, "known_hosts")?),
        )
        .await
        .map_err(|_| "fixture timeout: send")??;
        tokio::time::timeout(
            Duration::from_secs(15),
            crate::files::preview::loopback(isolated(&original, "known_hosts")?),
        )
        .await
        .map_err(|_| "fixture timeout: preview")??;
        tokio::time::timeout(
            Duration::from_secs(15),
            crate::files::text::loopback(isolated(&original, "known_hosts")?),
        )
        .await
        .map_err(|_| "fixture timeout: text")??;
        if std::env::var("FDSHELL_TEST_DOCUMENT").as_deref() == Ok("1") {
            tokio::time::timeout(
                Duration::from_secs(15),
                crate::files::text::archive_loopback(isolated(&original, "known_hosts")?),
            )
            .await
            .map_err(|_| "fixture timeout: archive")??;
        }
        tokio::time::timeout(
            Duration::from_secs(15),
            crate::files::change::loopback(isolated(&original, "known_hosts")?),
        )
        .await
        .map_err(|_| "fixture timeout: change")??;
        tokio::time::timeout(
            Duration::from_secs(20),
            crate::files::send::parallel_loopback(
                isolated(&original, "known_hosts")?,
                isolated(&original, "known_hosts")?,
            ),
        )
        .await
        .map_err(|_| "fixture timeout: parallel upload")??;
        let (remote, _) = adapter::approved_ssh(&p, "").await?;
        let cmd = isolated(&remote, "known_hosts")?;
        assert_eq!(
            tokio::time::timeout(
                Duration::from_secs(8),
                crate::mcp::providers::run_command(cmd, "pwd")
            )
            .await??
            .trim(),
            "/fixture"
        );
        Ok(())
    }
}
