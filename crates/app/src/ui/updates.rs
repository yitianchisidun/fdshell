//! Public GitHub Releases only. No profile, shell, private repository or MCP credentials.
mod download;
mod install;

use download::Download;
use std::sync::Arc;

use super::{brand, localize as l, option, primary, secondary, theme::Caption as _};
use crate::egui::{self, Context, Ui, vec2};
use sha2::{Digest, Sha256};
use std::{
    fs::{File, OpenOptions},
    io::Read,
    path::PathBuf,
    time::{Duration, Instant},
};
use tokio::{runtime::Runtime, sync::oneshot};

const VERSION: &str = env!("CARGO_PKG_VERSION");
const PAGE: &str = "https://github.com/yitianchisidun/fdshell/releases";
const FAILED: &str = "无法连接 GitHub，请稍后再试";
const MISMATCH: &str = "安装包校验失败，请重新检查";
const RETRY: Duration = Duration::from_secs(2 * 60);
const INTERVAL: Duration = Duration::from_secs(15 * 60);
const RESUME: Duration = Duration::from_secs(3 * 60);

// Explorer controls the corner and may suppress overlays. Always keep
// the in-app badge, even when COM or large taskbar icons are unavailable.
#[cfg(all(windows, not(test)))]
fn taskbar_badge(visible: bool) -> Option<()> {
    use winsafe::{self as w, co, prelude::*};
    let _apartment = w::CoInitializeEx(co::COINIT::APARTMENTTHREADED).ok()?;
    let bar = w::CoCreateInstance::<w::ITaskbarList3>(
        &co::CLSID::TaskbarList,
        None::<&w::IUnknown>,
        co::CLSCTX::INPROC_SERVER,
    )
    .ok()?;
    bar.HrInit().ok()?;
    let icon = if visible {
        Some(
            w::HINSTANCE::GetModuleHandle(None)
                .ok()?
                .LoadIcon(w::IdIdiStr::Id(2))
                .ok()?,
        )
    } else {
        None
    };
    let _ = w::EnumWindows(|window| {
        if window.GetWindowThreadProcessId().1 == std::process::id()
            && window.IsWindowVisible()
            && window.GetWindowText().is_ok_and(|t| t == "fdshell")
        {
            let _ = bar.SetOverlayIcon(
                &window,
                icon.as_deref(),
                if visible { "fdshell update" } else { "" },
            );
            return false;
        }
        true
    });
    Some(())
}

struct Release {
    version: String,
    tag: String,
    digest: String,
    size: u64,
    installer: Option<(PathBuf, File)>,
}
type Answer = Result<Option<Release>, &'static str>;

fn numbers(s: &str) -> Option<[u32; 3]> {
    let mut parts = s.split('.');
    let mut out = [0; 3];
    for n in &mut out {
        let part = parts.next()?;
        *n = part.parse().ok()?;
        if part.len() > 5 || n.to_string() != part {
            return None;
        }
    }
    parts.next().is_none().then_some(out)
}
impl Release {
    fn parse(item: crate::queue::Item) -> Answer {
        let bad = "发布信息不完整";
        let v = numbers(&item.name).ok_or(bad)?;
        if item.info.strip_prefix('v').unwrap_or(&item.info) != item.name {
            return Err(bad);
        }
        if v <= numbers(VERSION).ok_or(bad)? {
            return Ok(None);
        }
        if !item.key.is_empty()
            && (item.key.len() != 64
                || !item.key.bytes().all(|c| c.is_ascii_hexdigit())
                || !(1..=512 << 20).contains(&item.offset))
        {
            return Err(bad);
        }
        Ok(Some(Self {
            version: item.name,
            tag: item.info,
            digest: item.key,
            size: item.offset.try_into().map_err(|_| bad)?,
            installer: None,
        }))
    }
    // Keep a read-only Windows handle across the review step to block replacement.
    fn verify(self, cached: bool) -> Answer {
        let path = PathBuf::from(std::env::var_os("LOCALAPPDATA").ok_or(MISMATCH)?)
            .join("fdshell")
            .join("updates")
            .join(format!("fdshell-{}-x64.msi", self.version));
        if cached {
            if self.digest.is_empty() || !path.is_file() {
                return Ok(Some(self));
            }
            // A stale cache must not hide a newer release or enable installation.
            let fresh = Self {
                version: self.version.clone(),
                tag: self.tag.clone(),
                digest: self.digest.clone(),
                size: self.size,
                installer: None,
            };
            return self.verify_file(path).or(Ok(Some(fresh)));
        }
        self.verify_file(path)
    }
    fn verify_file(mut self, path: PathBuf) -> Answer {
        let mut options = OpenOptions::new();
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            options.share_mode(1);
        }
        let mut f = options.read(true).open(&path).map_err(|_| MISMATCH)?;
        let mut h = Sha256::new();
        let mut buf = vec![0u8; 64 * 1024];
        let mut src = (&mut f).take(self.size + 1);
        let mut total = 0u64;
        loop {
            let n = src.read(&mut buf).map_err(|_| MISMATCH)?;
            if n == 0 {
                break;
            }
            h.update(&buf[..n]);
            total += n as u64;
        }
        use std::fmt::Write as _;
        let mut got = String::with_capacity(64);
        for b in h.finalize() {
            write!(got, "{b:02x}").map_err(|_| MISMATCH)?;
        }
        if total != self.size || got != self.digest {
            return Err(MISMATCH);
        }
        self.installer = Some((path, f));
        Ok(Some(self))
    }
}

async fn request(download: Option<Arc<Download>>) -> Answer {
    let fetch = async {
        if let Some(job) = &download {
            return job.fetch().await;
        }
        let body = serde_json::json!({"Driver":"release","Op":"check","Target":VERSION});
        crate::queue::exchange(zeroize::Zeroizing::new(body.to_string().into_bytes())).await
    };
    let seconds = if download.is_some() { 320 } else { 18 };
    let reply = tokio::time::timeout(Duration::from_secs(seconds), fetch)
        .await
        .map_err(|_| FAILED)?
        .map_err(|_| FAILED)?;
    match reply.error.as_str() {
        "" => {}
        "unpublished" => return Err("仓库尚未公开或暂无正式版本"),
        "limited" => return Err("GitHub 暂时限制请求，请稍后再试"),
        "invalid" | "changed" => return Err("发布信息已变化，请重新检查"),
        "digest" => return Err(MISMATCH),
        "local" => return Err("下载未完成，请检查网络和磁盘空间"),
        _ => return Err(FAILED),
    }
    let item = reply
        .items
        .and_then(|mut items| items.pop())
        .ok_or(FAILED)?;
    let release = Release::parse(item)?;
    let Some(job) = download else {
        let Some(file) = release else { return Ok(None) };
        return tokio::task::spawn_blocking(move || file.verify(true))
            .await
            .map_err(|_| FAILED)?;
    };
    let file = release.filter(|f| job.matches(f)).ok_or(MISMATCH)?;
    tokio::task::spawn_blocking(move || file.verify(false))
        .await
        .map_err(|_| MISMATCH)?
}

// Change only the live window icon, never the shortcut or executable.
// At taskbar scale a small mark survives downsampling better than a numeral.
fn window_icon(badge: bool) -> egui::IconData {
    let mut icon = super::chrome::icon();
    if badge {
        let width = icon.width as usize;
        for (i, pixel) in icon.rgba.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let x = (i % width) as f32 + 0.5 - (width as f32 - 21.);
            let y = (i / width) as f32 + 0.5 - 21.;
            if x.abs() > 21. || y.abs() > 21. {
                continue;
            }
            let distance = x.hypot(y);
            let edge = (21. - distance).clamp(0., 1.);
            let red = (17. - distance).clamp(0., 1.);
            for (c, ink) in pixel
                .iter_mut()
                .zip(super::theme::palette(false).danger.to_array())
            {
                let target = 255. + red * (f32::from(ink) - 255.);
                *c = (f32::from(*c) * (1. - edge) + target * edge).round() as u8;
            }
        }
    }
    icon
}

#[derive(PartialEq, Eq)]
pub(super) enum Gate {
    Ready,
    Disconnect {
        clients: Vec<String>,
        workspace: bool,
    },
    Blocked(String),
}

#[derive(Default)]
pub(crate) struct Updates {
    confirmation: Option<Gate>,
    due: Option<Instant>,
    pending: Option<oneshot::Receiver<Answer>>,
    download: Option<Arc<Download>>,
    status: &'static str,
    available: Option<Release>,
    dismissed: String,
    install: install::Install,
    disabled: bool,
    focused: bool,
    last_request: Option<Instant>,
    checked: Option<String>,
    wake: Option<(Instant, tokio::task::AbortHandle)>,
    badged: bool,
}
impl Updates {
    pub(super) fn permits(&self, gate: &Gate) -> bool {
        match gate {
            Gate::Ready => true,
            Gate::Blocked(_) => false,
            Gate::Disconnect { .. } => {
                self.confirmation.as_ref() == Some(gate) && self.install.busy()
            }
        }
    }
    pub(super) fn reset_confirmation(&mut self) {
        if !self.install.busy() {
            self.confirmation = None;
        }
    }
    pub(super) fn ready(&self) -> bool {
        self.available
            .as_ref()
            .is_some_and(|r| r.installer.is_some())
    }

    pub(crate) fn enable(&mut self) {
        self.due = Some(Instant::now() + Duration::from_secs(3));
    }
    fn start(&mut self, rt: &Runtime, ctx: &Context, download: bool) {
        if self.pending.is_some() || self.install.busy() {
            return;
        }
        self.reset_confirmation();
        let expected = if download {
            let Some(r) = &self.available else { return };
            if r.digest.is_empty() || r.installer.is_some() {
                return;
            }
            Some(Arc::new(Download::new(r)))
        } else {
            None
        };
        let (tx, rx) = oneshot::channel();
        if download {
            self.dismissed.clear();
        }
        self.download = expected.clone();
        self.status = if download { "" } else { "正在检查…" };
        self.pending = Some(rx);
        self.due = Some(Instant::now() + INTERVAL);
        self.last_request = Some(Instant::now());
        self.stop_timer();
        let paint = ctx.clone();
        rt.spawn(async move {
            let _ = tx.send(request(expected).await);
            paint.request_repaint();
        });
    }
    pub(super) fn poll(&mut self, rt: &Runtime, ctx: &Context, disabled: bool) {
        let now = Instant::now();
        let focused = ctx.input(|i| i.focused);
        if disabled {
            self.stop_timer();
        } else if self.due.is_some()
            && (self.disabled
                || (focused
                    && !self.focused
                    && self
                        .last_request
                        .is_some_and(|last| now.duration_since(last) >= RESUME)))
        {
            self.due = Some(now);
        }
        self.disabled = disabled;
        self.focused = focused;
        if let Some(rx) = &mut self.pending {
            use oneshot::error::TryRecvError;
            let result = match rx.try_recv() {
                Err(TryRecvError::Empty) => return,
                Err(TryRecvError::Closed) => Err(FAILED),
                Ok(r) => r,
            };
            self.pending = None;
            let transferred = self.download.take().is_some();
            if result.is_ok() {
                self.checked = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .ok()
                    .map(|t| super::local_time::format(t.as_millis() as u64, false, false));
            }
            self.due = Some(now + INTERVAL);
            self.status = match result {
                Err(message) => {
                    // A network timeout is not evidence that an update vanished.
                    if matches!(message, FAILED | "下载未完成，请检查网络和磁盘空间")
                    {
                        self.due = Some(Instant::now() + RETRY);
                    } else if matches!(
                        message,
                        "仓库尚未公开或暂无正式版本"
                            | "发布信息已变化，请重新检查"
                            | "发布信息不完整"
                            | MISMATCH
                    ) {
                        self.available = None;
                    }
                    message
                }
                Ok(None) => {
                    self.available = None;
                    "已是最新正式版本"
                }
                Ok(Some(r)) => {
                    let status = if r.installer.is_some() {
                        "安装包已校验"
                    } else if r.digest.is_empty() {
                        // The tag and its public assets may become visible at different times.
                        self.due = Some(now + RETRY);
                        "暂无可校验的 Windows 安装包"
                    } else {
                        "发现新版本"
                    };
                    self.available = Some(r);
                    status
                }
            };
            if transferred {
                use super::feedback::{self, Tone};
                let tone = if self.ready() {
                    Tone::Success
                } else {
                    Tone::Failure
                };
                feedback::post(ctx, tone, self.status);
            }
        }
        let badge = self.announcement().is_some();
        if self.badged != badge {
            self.badged = badge;
            #[cfg(all(windows, not(test)))]
            let _ = taskbar_badge(badge);
            ctx.send_viewport_cmd(egui::ViewportCommand::Icon(Some(window_icon(badge).into())));
        }
        if !disabled
            && !self.install.busy()
            && let Some(due) = self.due
        {
            if due <= now {
                self.start(rt, ctx, false);
            } else if self.wake.as_ref().is_none_or(|(t, _)| *t != due) {
                // Wake even when the window has no animations, mouse or keyboard input.
                self.stop_timer();
                let paint = ctx.clone();
                let timer = rt.spawn(async move {
                    tokio::time::sleep_until(due.into()).await;
                    paint.request_repaint();
                });
                self.wake = Some((due, timer.abort_handle()));
            }
        }
    }
    fn stop_timer(&mut self) {
        if let Some((_, timer)) = self.wake.take() {
            timer.abort();
        }
    }
    pub(super) fn awaiting_close(&self) -> bool {
        self.install.armed()
    }
    pub(super) fn prepared(&mut self) -> bool {
        let waiting = self.install.busy();
        let ready = self.install.poll(&mut self.status);
        if waiting && !self.install.busy() {
            self.confirmation = None;
        }
        ready
    }
    pub(super) fn cancel_install(&mut self) {
        self.install.cancel(&mut self.status);
        self.confirmation = None;
    }
    pub(super) fn progress(&self) -> Option<u8> {
        self.download.as_deref().map(Download::percent)
    }
    pub(super) fn announcement(&self) -> Option<&str> {
        self.available
            .as_ref()
            .map(|r| r.version.as_str())
            .filter(|v| *v != self.dismissed)
    }
    pub(super) fn later(&mut self) {
        if let Some(r) = &self.available {
            self.dismissed.clone_from(&r.version);
        }
    }
    pub(super) fn show(&mut self, ui: &mut Ui, rt: &Runtime, auto: &mut bool, gate: Gate) {
        if self.panel(ui, rt, auto, gate)
            && let Some(r) = &self.available
        {
            self.status = "正在准备安装…";
            self.install.start(rt, ui.ctx(), r);
        }
    }
    fn panel(&mut self, ui: &mut Ui, rt: &Runtime, auto: &mut bool, gate: Gate) -> bool {
        let mut install = false;
        ui.heading(l("版本信息"));
        ui.add_space(10.);
        ui.horizontal(|ui| {
            let (area, _) = ui.allocate_exact_size(vec2(124., 34.), egui::Sense::hover());
            brand::identity(ui, area.left_center(), 32., true);
            ui.caption(format!("v{VERSION}  ·  Windows x64"));
        });
        ui.add_space(10.);
        ui.separator();
        option(ui, l("自动检查更新"), auto);
        ui.separator();
        ui.add_space(8.);
        let busy = self.pending.is_some() || self.install.busy();
        let ready = self.ready();
        ui.scope(|ui| {
            ui.spacing_mut().item_spacing = vec2(8., 6.);
            ui.spacing_mut().interact_size.y = 32.;
            if let Some(r) = &self.available {
                ui.horizontal_wrapped(|ui| {
                    ui.label(super::bold(
                        &format!("{}  v{}", l("可用更新"), r.version),
                        15.,
                    ));
                    if secondary(ui, l("查看发布说明")) {
                        ui.ctx()
                            .open_url(egui::OpenUrl::new_tab(format!("{PAGE}/tag/{}", r.tag)));
                    }
                    if r.size > 0 && self.download.is_none() {
                        ui.caption(format!("{:.1} MiB", r.size as f64 / 1048576.));
                    }
                });
            }
            if let Some(job) = &self.download {
                job.show(ui);
                ui.caption(l("关闭设置后会继续下载，可在侧栏查看进度。"));
                return;
            }
            if !self.status.is_empty() && self.status != "发现新版本" {
                let text = l(self.status);
                if matches!(self.status, "已是最新正式版本" | "安装包已校验") {
                    ui.label(text);
                } else if busy {
                    ui.caption(text);
                } else {
                    ui.colored_label(super::theme::colors(ui).failure, text);
                }
            }
            if busy {
                super::inline_loading(ui);
                return;
            }
            if self.confirmation.as_ref() != Some(&gate) {
                self.confirmation = None;
            }
            if ready && self.status != install::MANUAL {
                match &gate {
                    Gate::Blocked(reason) => {
                        ui.label(reason);
                    }
                    Gate::Ready => {
                        ui.caption(l("安装完成后将自动重新打开 fdshell"));
                    }
                    Gate::Disconnect { clients, workspace } => {
                        if !clients.is_empty() {
                            ui.caption(format!("MCP · {} {}", l("在线客户端"), clients.len()));
                        }
                        if *workspace {
                            ui.caption(l("工作区有活动会话。"));
                        }
                        if self.confirmation.is_some() {
                            ui.label(l("将断开活动会话并结束本次授权。安装完成后自动重开。"));
                            ui.horizontal_wrapped(|ui| {
                                if secondary(ui, l("取消")) {
                                    self.confirmation = None;
                                } else if primary(ui, l("确认断开并安装")) {
                                    install = true;
                                }
                            });
                            return;
                        }
                    }
                }
            }
            ui.horizontal_wrapped(|ui| {
                if let Some(r) = &self.available
                    && !r.digest.is_empty()
                {
                    if ready {
                        if self.status == install::MANUAL {
                            if primary(ui, l("打开安装包目录")) && !install::open_cache() {
                                self.status = "无法打开安装包目录";
                            }
                        } else if ui
                            .add_enabled_ui(!matches!(gate, Gate::Blocked(_)), |ui| {
                                primary(ui, l("退出并安装"))
                            })
                            .inner
                        {
                            if matches!(gate, Gate::Disconnect { .. }) {
                                self.confirmation = Some(gate);
                                ui.ctx().request_repaint();
                            } else {
                                install = true;
                            }
                            return;
                        }
                    } else if primary(ui, l("下载更新")) {
                        self.start(rt, ui.ctx(), true);
                    }
                }
                if self.announcement().is_some() && secondary(ui, l("稍后")) {
                    self.later();
                    ui.ctx().request_repaint();
                }
                if secondary(ui, l("检查更新")) {
                    self.start(rt, ui.ctx(), false);
                }
            });
            if let Some(at) = &self.checked {
                ui.caption(format!("{}  {at}", l("上次检查")));
            }
        });
        install
    }
    pub(super) fn finish(&mut self) {
        self.install.commit();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::{Desktop, test_frame::Capture, theme};
    use egui::{Event, PointerButton, Pos2, Rect, pos2};
    fn verified_update() -> std::io::Result<Updates> {
        let path = std::env::current_exe()?;
        Ok(Updates {
            status: "安装包已校验",
            available: Some(Release {
                version: "1.2.3".into(),
                tag: "v1.2.3".into(),
                digest: "a".repeat(64),
                size: 92400000,
                installer: Some((path.clone(), File::open(path)?)),
            }),
            ..Default::default()
        })
    }

    #[test]
    fn confirmed_install_survives_native_close_event() -> Result<(), Box<dyn std::error::Error>> {
        use std::process::{Command, Stdio};
        for changed in [false, true] {
            let ctx = egui::Context::default();
            let rt = tokio::runtime::Builder::new_current_thread().build()?;
            let mut app = Desktop::from_book(rt, &ctx, None, Default::default(), String::new());
            app.show_settings();
            app.mcp.slots[0].attach_fixture("Codex", 42);
            let mut child = Command::new(std::env::current_exe()?)
                .arg("--list")
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .spawn()?;
            let pipe = child.stdin.take().ok_or("pipe")?;
            child.wait()?;
            let mut updates = verified_update()?;
            updates.confirmation = Some(Gate::Disconnect {
                clients: vec!["Codex #42".into()],
                workspace: false,
            });
            updates.install = install::Install::ready_for_test(pipe);
            app.shell.updates = updates;
            let render = |app: &mut Desktop, input| {
                let output = ctx.run(input, |ctx| app.window_close(ctx));
                output.viewport_output[&egui::ViewportId::ROOT]
                    .commands
                    .clone()
            };
            assert!(render(&mut app, Default::default()).contains(&egui::ViewportCommand::Close));
            assert!(!render(&mut app, Default::default()).contains(&egui::ViewportCommand::Close));
            if changed {
                app.mcp.slots[1].attach_fixture("Codex", 43);
            }
            let mut event = egui::RawInput::default();
            event
                .viewports
                .entry(egui::ViewportId::ROOT)
                .or_default()
                .events
                .push(egui::ViewportEvent::Close);
            let reply = render(&mut app, event);
            assert_eq!(reply.contains(&egui::ViewportCommand::CancelClose), changed);
            assert!(app.shell.tabs.pending.is_none());
            assert_eq!(app.shell.updates.install.busy(), !changed);
        }
        Ok(())
    }

    #[test]
    fn install_requires_confirmation_only_for_current_clients()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::ui::ops_lab::{click, scene};
        let ctx = scene();
        let rt = tokio::runtime::Builder::new_current_thread().build()?;
        let mut update = verified_update()?;
        let mut auto = true;
        let press = |update: &mut Updates,
                     label: &str,
                     client: &str,
                     auto: &mut bool|
         -> Result<bool, Box<dyn std::error::Error>> {
            let mut install = false;
            click(&ctx, l(label), |ui| {
                let gate = match client {
                    "blocked" => Gate::Blocked("draft".to_string()),
                    "" => Gate::Ready,
                    id => Gate::Disconnect {
                        clients: vec![id.into()],
                        workspace: false,
                    },
                };
                install |= update.panel(ui, &rt, auto, gate);
            })?;
            Ok(install)
        };
        assert!(!press(&mut update, "退出并安装", "blocked", &mut auto)?);
        assert!(!press(&mut update, "退出并安装", "one", &mut auto)?);
        assert!(update.confirmation.is_some());
        assert!(!press(&mut update, "取消", "one", &mut auto)?);
        assert!(update.confirmation.is_none());
        assert!(!press(&mut update, "退出并安装", "one", &mut auto)?);
        assert!(!press(&mut update, "退出并安装", "two", &mut auto)?);
        assert!(press(&mut update, "确认断开并安装", "two", &mut auto)?);
        assert!(press(&mut update, "退出并安装", "", &mut auto)?);
        Ok(())
    }

    #[test]
    #[ignore = "GPU capture of the session confirmation before handing off to the installer"]
    fn install_confirmation_capture() -> Result<(), Box<dyn std::error::Error>> {
        let root = std::path::PathBuf::from(std::env::var("FDSHELL_GLASS_PATH")?);
        let ctx = crate::ui::ops_lab::scene();
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let mut update = verified_update()?;
        let mut auto = true;
        let mut cap = Capture::new(&rt, &ctx)?;
        let gate = || Gate::Disconnect {
            clients: vec!["Codex #42".into()],
            workspace: false,
        };
        for i in 0..4 {
            if i == 2 {
                update.confirmation = Some(gate());
            }
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(565., 380.))),
                ..Default::default()
            };
            let out = ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    assert!(!update.panel(ui, &rt, &mut auto, gate()));
                });
            });
            let path = root.join(format!("install-{i}.png"));
            cap.push(&ctx, &out, (i % 2 == 1).then_some(path.as_path()))?;
        }
        Ok(())
    }

    #[test]
    fn releases_never_downgrade_or_switch_channels() -> Result<(), &'static str> {
        assert!(numbers("1.10.0") > numbers("1.9.16"));
        for invalid in [
            "1.0",
            "0.1.0003",
            "1.0.3.4",
            "v1.0.3",
            "1.0.3-rc.1",
            "1.2.3/../a",
            "1.2.+1",
        ] {
            assert_eq!(numbers(invalid), None);
        }
        let item = |s: &str| crate::queue::Item {
            name: s.into(),
            info: format!("v{s}"),
            ..Default::default()
        };
        assert!(Release::parse(item(VERSION))?.is_none());
        assert!(Release::parse(item("0.0.1"))?.is_none());
        let mut state = Updates {
            available: Release::parse(item("8.12.4"))?,
            ..Default::default()
        };
        assert_eq!(state.announcement(), Some("8.12.4"));
        state.later();
        assert_eq!(state.announcement(), None);
        state.available = Release::parse(item("8.12.5"))?;
        assert_eq!(state.announcement(), Some("8.12.5"));
        let mut bogus = item("9.0.0");
        bogus.info = "../".into();
        assert!(Release::parse(bogus).is_err());
        Ok(())
    }
    #[test]
    fn verified_installer_is_locked_and_modified_bytes_are_rejected()
    -> Result<(), Box<dyn std::error::Error>> {
        let file = std::env::temp_dir().join(format!(
            "fdshell-integrity-{}-{}.test",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)?
                .as_nanos()
        ));
        let data = b"local installer test";
        let make = || Release {
            version: "7.8.9".into(),
            tag: "v7.8.9".into(),
            size: data.len() as u64,
            digest: "0b709992e911b0f9033be329e86514043710e794f21d914261ecb5290d5695c0".into(),
            installer: None,
        };
        std::io::Write::write_all(&mut File::create_new(&file)?, data)?;
        let mut state = Updates {
            available: make().verify_file(file.clone())?,
            ..Default::default()
        };
        assert!(state.ready());
        #[cfg(windows)]
        assert!(OpenOptions::new().write(true).open(&file).is_err());
        state.available = None;
        assert!(!state.ready());
        std::fs::write(&file, b"Local installer test")?;
        assert!(matches!(make().verify_file(file.clone()), Err(MISMATCH)));
        std::fs::remove_file(file)?;
        Ok(())
    }
    #[test]
    fn disabled_scheduler_never_sends_a_request() -> std::io::Result<()> {
        let rt = tokio::runtime::Builder::new_current_thread().build()?;
        let mut state = Updates {
            due: Some(Instant::now()),
            ..Default::default()
        };
        state.poll(&rt, &Context::default(), true);
        assert!(state.pending.is_none());
        Ok(())
    }
    #[test]
    fn reenable_and_refocus_trigger_only_one_check() -> std::io::Result<()> {
        let rt = tokio::runtime::Builder::new_current_thread().build()?;
        let ctx = Context::default();
        let mut state = Updates::default();
        state.enable();
        state.poll(&rt, &ctx, true);
        assert!(state.wake.is_none());
        state.poll(&rt, &ctx, false);
        assert!(state.pending.is_some());
        let first = state.last_request;
        state.poll(&rt, &ctx, false);
        assert_eq!(state.last_request, first);
        let (tx, rx) = oneshot::channel();
        state.pending = Some(rx);
        assert!(tx.send(Ok(None)).is_ok());
        state.poll(&rt, &ctx, false);
        assert!(state.pending.is_none() && state.checked.is_some());
        assert!(state.wake.is_some());
        state.last_request = Instant::now().checked_sub(RESUME);
        state.focused = false;
        let _ = ctx.run(
            egui::RawInput {
                focused: true,
                ..Default::default()
            },
            |ctx| state.poll(&rt, ctx, false),
        );
        assert!(state.pending.is_some());
        Ok(())
    }

    #[test]
    fn scheduled_release_badge_tracks_real_results_and_recovers()
    -> Result<(), Box<dyn std::error::Error>> {
        let ctx = Context::default();
        let rt = tokio::runtime::Builder::new_current_thread().build()?;
        let mut updates = Updates::default();
        updates.enable();
        let first = updates
            .due
            .ok_or("timer")?
            .saturating_duration_since(Instant::now());
        assert!(first <= Duration::from_secs(10));
        updates.poll(&rt, &ctx, false);
        assert!(updates.pending.is_none());
        // A paused runtime lets the timer fire without making a network request.
        updates.due = Some(Instant::now());
        updates.poll(&rt, &ctx, false);
        assert!(updates.pending.is_some());
        assert!(
            updates
                .due
                .is_some_and(|t| t > Instant::now() + Duration::from_secs(14 * 60))
        );
        let release = |s: &str| {
            Release::parse(crate::queue::Item {
                name: s.into(),
                info: format!("v{s}"),
                ..Default::default()
            })
        };
        let receive = |state: &mut Updates, result: Answer| {
            let (tx, rx) = oneshot::channel();
            state.pending = Some(rx);
            assert!(tx.send(result).is_ok());
            let out = ctx.run(Default::default(), |ctx| state.poll(&rt, ctx, false));
            out.viewport_output[&egui::ViewportId::ROOT]
                .commands
                .iter()
                .filter(|cmd| matches!(cmd, egui::ViewportCommand::Icon(_)))
                .count()
        };
        assert_eq!(receive(&mut updates, release("9.1.0")), 1);
        assert_eq!(updates.announcement(), Some("9.1.0"));
        assert_eq!(receive(&mut updates, Err(FAILED)), 0);
        assert!(
            updates
                .due
                .is_some_and(|t| t.saturating_duration_since(Instant::now()) <= RETRY)
        );
        assert_eq!(updates.announcement(), Some("9.1.0"));
        updates.later();
        assert_eq!(receive(&mut updates, release("9.1.0")), 1);
        assert!(updates.announcement().is_none());
        assert_eq!(receive(&mut updates, release("9.2.0")), 1);
        assert_eq!(receive(&mut updates, Ok(None)), 1);
        assert!(updates.available.is_none());
        assert_eq!(window_icon(false).rgba, super::super::chrome::icon().rgba);
        assert_ne!(window_icon(true).rgba, window_icon(false).rgba);
        Ok(())
    }

    #[test]
    fn settings_icon_routes_to_release_without_moving_rows()
    -> Result<(), Box<dyn std::error::Error>> {
        let ctx = Context::default();
        theme::install(&ctx);
        theme::reduce_motion(&ctx, true);
        let mut app = Desktop::from_book(
            tokio::runtime::Builder::new_current_thread().build()?,
            &ctx,
            None,
            Default::default(),
            String::new(),
        );
        let run = |app: &mut Desktop, click: Option<Pos2>| {
            let events = click.map_or_else(Vec::new, |pos| {
                let mut events = vec![Event::PointerMoved(pos)];
                for pressed in [true, false] {
                    events.push(Event::PointerButton {
                        pos,
                        pressed,
                        button: PointerButton::Primary,
                        modifiers: Default::default(),
                    });
                }
                events
            });
            let mut height = 0.;
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(226., 240.))),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default()
                        .frame(egui::Frame::NONE)
                        .show(ctx, |ui| {
                            ui.set_width(226.);
                            let top = ui.cursor().min.y;
                            app.bottom_tools(ui);
                            height = ui.cursor().min.y - top;
                        });
                },
            );
            height
        };
        let before = run(&mut app, None);
        app.shell.updates.available = Release::parse(crate::queue::Item {
            name: "9.0.0".into(),
            info: "v9.0.0".into(),
            ..Default::default()
        })?;
        assert_eq!(before, run(&mut app, None));
        run(&mut app, Some(pos2(30., 79.)));
        assert_eq!(app.shell.settings.take().ok_or("icon")?.section, 3);
        run(&mut app, Some(pos2(208., 82.)));
        assert_eq!(app.shell.settings.take().ok_or("badge")?.section, 3);
        run(&mut app, Some(pos2(100., 82.)));
        assert_eq!(app.shell.settings.take().ok_or("label")?.section, 0);
        app.shell.updates.later();
        run(&mut app, Some(pos2(30., 79.)));
        assert_eq!(app.shell.settings.take().ok_or("dismiss")?.section, 0);
        Ok(())
    }

    #[test]
    #[ignore = "anonymous public GitHub request"]
    fn anonymous_release_check() -> Result<(), Box<dyn std::error::Error>> {
        let rt = Runtime::new()?;
        match rt.block_on(request(None)) {
            Err("仓库尚未公开或暂无正式版本") => println!("no public release yet"),
            Ok(_) => println!("public release checked"),
            Err(msg) => return Err(msg.into()),
        }
        Ok(())
    }
    #[test]
    #[ignore = "One long-lived window, GPU, panels and optional resource sampling"]
    fn resource_cycles() -> Result<(), Box<dyn std::error::Error>> {
        let rt = Runtime::new()?;
        let ctx = Context::default();
        let mut app = Desktop::from_book(
            tokio::runtime::Builder::new_current_thread().build()?,
            &ctx,
            None,
            Default::default(),
            String::new(),
        );
        let mut cap = Capture::new(&rt, &ctx)?;
        for cycle in 0..120 {
            let glass = cycle % 2 == 1;
            theme::glass::set_enabled(&ctx, glass);
            app.book.disable_glass = Some(!glass);
            app.show_settings();
            if let Some(settings) = &mut app.shell.settings {
                settings.section = (cycle / 2) % 4;
            }
            for frame in 0..20 {
                if frame == 16 {
                    app.shell.settings = None;
                }
                let out = ctx.run(
                    egui::RawInput {
                        time: Some((cycle * 20 + frame) as f64 / 60.),
                        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(880., 640.))),
                        events: vec![Event::PointerMoved(pos2(44. + frame as f32 * 7., 82.))],
                        ..Default::default()
                    },
                    |ctx| {
                        egui::CentralPanel::default().show(ctx, |ui| {
                            theme::segments(ui, &mut 0, &["全部连接", "数据库 · SQL", "消息队列"]);
                        });
                        app.preferences(ctx);
                    },
                );
                cap.present(&ctx, &out)?;
            }
            if cycle % 8 == 7 {
                println!("resource-cycle {}", cycle + 1);
                std::io::Write::flush(&mut std::io::stdout())?;
                std::thread::sleep(Duration::from_millis(100));
            }
        }
        Ok(())
    }

    #[test]
    #[ignore = "Search and release panel across themes and DPI"]
    fn search_capture() -> Result<(), Box<dyn std::error::Error>> {
        let root = PathBuf::from(std::env::var("FDSHELL_GLASS_PATH")?);
        let rt = Runtime::new()?;
        for (mode, scheme) in [("light", egui::Theme::Light), ("dark", egui::Theme::Dark)] {
            let ctx = Context::default();
            crate::apply_mono(&ctx, crate::desktop_fonts(), Default::default());
            theme::install(&ctx);
            theme::glass::set_enabled(&ctx, true);
            ctx.set_theme(scheme);
            let mut cap = Capture::new(&rt, &ctx)?;
            let mut app = Desktop::from_book(
                tokio::runtime::Builder::new_current_thread().build()?,
                &ctx,
                None,
                Default::default(),
                String::new(),
            );
            app.zh = true;
            app.shell.audit = true;
            for (index, driver) in ["ssh", "mysql", "redis", "mqtt", "kafka", "docker"]
                .iter()
                .enumerate()
            {
                let mut profile = crate::Profile::new(driver);
                profile.id = index as u64 + 1;
                profile.name = format!("Lab {driver}");
                app.book.profiles.push(profile);
            }
            let mut frame = 0;
            for pct in [100, 125, 150, 175, 200] {
                let scale = pct as f32 / 100.;
                for width in [186, 226, 310] {
                    app.filter.clear();
                    app.shell.updates = Updates::default();
                    ctx.memory_mut(|m| m.stop_text_input());
                    ctx.clear_animations();
                    for step in 0..=41 {
                        frame += 1;
                        let mut events = Vec::new();
                        let pos = if !(3..37).contains(&step) {
                            pos2(104., 104.)
                        } else if step < 23 {
                            pos2(35., 65.)
                        } else {
                            pos2(width as f32 - 27., 65.)
                        };
                        events.push(Event::PointerMoved(pos));
                        if matches!(step, 4 | 5 | 24 | 25) {
                            events.push(Event::PointerButton {
                                pos,
                                pressed: matches!(step, 4 | 24),
                                button: PointerButton::Primary,
                                modifiers: egui::Modifiers::NONE,
                            });
                        }
                        if step == 14 {
                            events.push(Event::Text("Lab".into()));
                        }
                        if step == 37 {
                            app.shell.updates.available = Some(Release {
                                version: "1.2.3".into(),
                                tag: "v1.2.3".into(),
                                digest: "a".repeat(64),
                                size: 104857600,
                                installer: None,
                            });
                        }
                        let mut raw = egui::RawInput {
                            time: Some(f64::from(frame) / 60.),
                            screen_rect: Some(Rect::from_min_size(
                                Pos2::ZERO,
                                vec2(width as f32, 625.),
                            )),
                            events,
                            ..Default::default()
                        };
                        raw.viewports
                            .entry(egui::ViewportId::ROOT)
                            .or_default()
                            .native_pixels_per_point = Some(scale);
                        let out = ctx.run(raw, |ctx| {
                            egui::CentralPanel::default()
                                .frame(
                                    egui::Frame::side_top_panel(&ctx.style())
                                        .inner_margin(egui::Margin {
                                            top: 4,
                                            ..egui::Margin::same(12)
                                        })
                                        .fill(theme::palette(mode == "dark").side),
                                )
                                .show(ctx, |ui| {
                                    theme::sidebar(ui);
                                    ui.spacing_mut().item_spacing = vec2(7., 4.);
                                    theme::pane_body(ui, |ui| app.sidebar(ui));
                                });
                        });
                        let file = root.join(format!("rail-{mode}-{pct}-{width}-{step:02}.png"));
                        cap.push(
                            &ctx,
                            &out,
                            (matches!(step, 2 | 12 | 22 | 35 | 41) || (pct == 125 && width == 226))
                                .then_some(file.as_path()),
                        )?;
                        if step == 22 {
                            assert_eq!(app.filter, "Lab", "{mode} {pct} {width}");
                        }
                        if step == 35 {
                            assert!(app.filter.is_empty(), "clear at {mode} {pct} {width}");
                        }
                    }
                }
            }
            app.shell.updates.status = "发现新版本";
            for (wide, w, h, section) in [
                ("small", 670., 480., 3),
                ("wide", 1024., 730., 3),
                ("keys", 840., 710., 1),
                ("keys-narrow", 670., 480., 1),
            ] {
                app.show_settings();
                if let Some(d) = &mut app.shell.settings {
                    d.section = section;
                }
                let mut key_pos = Pos2::ZERO;
                let narrow = wide == "keys-narrow";
                for i in 0..20 {
                    frame += 1;
                    let mut raw = egui::RawInput {
                        time: Some(f64::from(frame) / 60.),
                        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(w, h))),
                        ..Default::default()
                    };
                    raw.viewports
                        .entry(egui::ViewportId::ROOT)
                        .or_default()
                        .native_pixels_per_point = Some(1.25);
                    if section == 1 && i >= 11 {
                        assert_ne!(key_pos, Pos2::ZERO, "shortcut control not visible");
                        raw.events.push(Event::PointerMoved(key_pos));
                        if matches!(i, 11 | 12) {
                            raw.events.push(Event::PointerButton {
                                pos: key_pos,
                                pressed: i == 11,
                                button: PointerButton::Primary,
                                modifiers: egui::Modifiers::NONE,
                            });
                        }
                        if matches!(i, 14 | 15 | 17 | 18) {
                            let (key, modifiers) = if i <= 15 {
                                (egui::Key::F, egui::Modifiers::CTRL)
                            } else if narrow {
                                (egui::Key::P, egui::Modifiers::CTRL | egui::Modifiers::SHIFT)
                            } else {
                                (egui::Key::F8, egui::Modifiers::NONE)
                            };
                            raw.events.push(Event::Key {
                                key,
                                physical_key: Some(key),
                                pressed: matches!(i, 14 | 17),
                                repeat: false,
                                modifiers,
                            });
                        }
                    }
                    let out = ctx.run(raw, |ctx| {
                        if let Some(d) = &mut app.shell.settings {
                            d.keys.capture(ctx);
                        }
                        egui::CentralPanel::default().show(ctx, |_| {});
                        app.preferences(ctx);
                    });
                    let mut name = wide;
                    if section == 1 {
                        if i == 10 {
                            for shape in &out.shapes {
                                if let egui::Shape::Text(t) = &shape.shape
                                    && t.galley.text() == "Ctrl+K"
                                {
                                    key_pos = t.pos + t.galley.size() * 0.5;
                                    if narrow {
                                        // The gap between the label and the recorder is clickable.
                                        key_pos.x -= 120.;
                                    }
                                }
                            }
                        }
                        let keys = &app.shell.settings.as_ref().ok_or("preferences")?.keys;
                        match i {
                            13 | 15 => {
                                assert!(keys.recording() && keys.save().is_empty());
                                name = match (narrow, i) {
                                    (true, 13) => "recording-narrow",
                                    (true, _) => "conflict-narrow",
                                    (false, 13) => "recording",
                                    (false, _) => "conflict",
                                };
                            }
                            19 => assert_eq!(
                                keys.save().get("connections").map(String::as_str),
                                Some(if narrow { "Ctrl+Shift+P" } else { "F8" })
                            ),
                            _ => {}
                        }
                    }
                    let file = root.join(format!("release-{mode}-{name}.png"));
                    cap.push(
                        &ctx,
                        &out,
                        (i == 19 || name != wide).then_some(file.as_path()),
                    )?;
                }
            }
        }
        Ok(())
    }
}
