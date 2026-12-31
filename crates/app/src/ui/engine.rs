//! Resource browser shared by local and remote Docker endpoints.
use super::*;
mod console;
mod deploy;
mod details;
mod diagnostics;
mod files;
mod hub;
#[cfg(test)]
mod lab;
mod library;
mod metrics;
mod timeline;
use crate::{
    docker::{Command, decode, run},
    locale::localize as l,
    queue::Item,
    task::Task,
};
use egui::{Align, Frame, Layout, Margin, ScrollArea};
use tokio::runtime::Runtime;
const LIST: [&str; 5] = ["containers", "images", "networks", "volumes", "info"];
const NEW: [&str; 5] = ["run", "pull", "newnet", "newvol", ""];
const DETAILS: [&[&str]; 5] = [
    &["inspect", "logs", "stats", "top", "changes"],
    &["history"],
    &["network"],
    &["volume"],
    &["info", "disk", "events"],
];
fn label(op: &str) -> &'static str {
    l(match op {
        "composeCheck" => "检查配置",
        "composeUp" => "部署",
        "composeStart" => "启动",
        "composeStop" => "停止",
        "composeList" => "服务状态",
        "composeDown" => "移除项目",
        "composeLogs" => "日志",
        "saveimage" => "导出镜像",
        "loadimage" => "载入镜像",
        "exportfs" => "导出文件系统",
        "build" => "构建镜像",
        "push" => "推送镜像",
        "cpin" => "上传文件",
        "cpout" => "下载文件",
        "run" => "运行容器",
        "pull" => "拉取镜像",
        "newnet" => "新建网络",
        "newvol" => "新建卷",
        "inspect" | "volume" | "network" => "详情",
        "logs" => "日志",
        "stats" => "资源统计",
        "top" => "进程",
        "changes" => "文件变更",
        "history" => "镜像层",
        "info" => "概览",
        "disk" => "磁盘",
        "events" => "事件",
        "start" => "启动",
        "stop" => "停止",
        "pause" => "暂停",
        "unpause" => "恢复",
        "restart" => "重启",
        "shell" => "终端",
        "exec" => "单次命令",
        "rename" => "重命名",
        "connect" => "接入网络",
        "disconnect" => "断开网络",
        "tag" => "添加标签",
        "rm" | "rmnet" | "rmvol" | "rmi" => "删除",
        _ => "刷新",
    })
}
#[derive(Default)]
pub(crate) struct Workspace {
    tab: usize,
    pub(super) studio: Box<deploy::Studio>,
    rows: Vec<Item>,
    search: String,
    state_filter: usize,
    matches: crate::search::Rows<usize>,
    counts: Option<[usize; 5]>,
    metrics: metrics::Series,
    logs: diagnostics::Logs,
    timeline: Option<Box<timeline::View>>,
    command_output: bool,
    windows: Option<bool>,
    show_json: bool,
    console: Option<Box<console::Console>>,
    hub: Option<Box<hub::Hub>>,
    sel: String,
    mode: usize,
    content: String,
    initialized: bool,
    pub(crate) connection_time: Option<crate::task::Opening>,
    pending: Option<(Command, Task<Vec<Item>>)>,
    next: Option<Command>,
    draft: Option<Command>,
    error: &'static str,
    feedback: &'static str,
    follow: bool,
    picker: Option<crate::files::picker::Selection>,
    output: String,
    compose_file: String,
    due: Option<std::time::Instant>,
}
impl Workspace {
    pub(crate) fn live(&self) -> bool {
        self.studio.live()
            || self.console.is_some()
            || self.hub.is_some()
            || self.draft.is_some()
            || self.pending.as_ref().is_some_and(|(r, _)| r.write())
            || self.next.as_ref().is_some_and(Command::write)
    }
    fn detail(&self) -> Command {
        Command::new(DETAILS[self.tab][self.mode], &self.sel)
    }
    fn refresh(&mut self) {
        self.next = Some(if self.tab == 4 {
            self.detail()
        } else {
            Command::new(LIST[self.tab], "")
        });
    }
    fn request(&mut self, ui: &Ui, p: &Profile, rt: &Runtime) {
        if let Some(reply) = self.pending.as_mut().and_then(|(_, t)| t.poll())
            && let Some((cmd, _)) = self.pending.take()
        {
            self.due = Some(std::time::Instant::now() + std::time::Duration::from_secs(3));
            match reply {
                Err(e) => {
                    self.error = e;
                    self.follow = false;
                    self.feedback = "";
                }
                Ok(items) => {
                    self.error = "";
                    if cmd.op.starts_with("compose") {
                        self.output = items.first().map(decode).unwrap_or_default();
                        self.feedback = "操作完成";
                        self.refresh();
                    } else if cmd.write() {
                        if cmd.op == "pull" {
                            self.hub = None;
                        }
                        self.draft = None;
                        self.feedback = "操作完成";
                        if cmd.op == "exec" {
                            self.follow = false;
                            self.mode = 1;
                            self.content = items.first().map(decode).unwrap_or_default();
                            self.command_output = true;
                            self.feedback = "";
                        } else {
                            self.refresh();
                        }
                    } else if matches!(
                        cmd.op.as_str(),
                        "containers" | "images" | "networks" | "volumes"
                    ) {
                        self.replace_rows(items);
                        if !self.rows.iter().any(|row| row.key == self.sel) {
                            self.follow = false;
                            self.windows = None;
                            self.show_json = false;
                            self.sel.clear();
                            self.content.clear();
                            self.mode = 0;
                        }
                        if !self.sel.is_empty() && self.draft.is_none() {
                            self.next = Some(self.detail());
                        }
                    } else {
                        self.record_detail(&cmd.op, items.first().map(decode).unwrap_or_default());
                    }
                }
            }
        }
        if !self.initialized {
            self.initialized = true;
            self.refresh();
        }
        if self.follow
            && !self.logs.held
            && self.pending.is_none()
            && self.next.is_none()
            && self.draft.is_none()
        {
            if let Some(due) = self.due
                && due > std::time::Instant::now()
            {
                ui.ctx().request_repaint_after(
                    due.saturating_duration_since(std::time::Instant::now()),
                );
            } else {
                self.next = Some(self.detail());
            }
        }
        if let Some(cmd) = self.next.take() {
            self.error = "";
            let req = cmd.clone();
            let profile = p.clone();
            let timing = matches!(
                req.op.as_str(),
                "containers" | "images" | "networks" | "volumes"
            )
            .then(crate::task::Opening::start);
            if timing.is_some() {
                self.connection_time = timing.clone();
            }
            self.pending = Some((
                cmd,
                Task::start(rt, ui.ctx(), "请求超时", async move {
                    let result = match profile.password() {
                        Ok(secret) => run(&profile, &secret, &req).await,
                        Err(e) => Err(e),
                    };
                    if let Some(clock) = timing {
                        clock.finish(result.is_ok());
                    }
                    result
                }),
            ));
        }
    }
    fn record_detail(&mut self, op: &str, content: String) {
        if op == "logs" && self.logs.held {
            return;
        }
        // A new response can change every line while keeping the same length.
        self.logs.invalidate();
        if op == "inspect" {
            // Logs and process data must never decide which shell to launch.
            #[derive(serde::Deserialize)]
            struct Platform<'a> {
                #[serde(rename = "Platform")]
                os: &'a str,
            }
            self.windows = serde_json::from_str::<Platform>(&content)
                .ok()
                .and_then(|v| match v.os {
                    "windows" => Some(true),
                    "linux" => Some(false),
                    _ => None,
                });
        }
        if op == "stats" {
            self.metrics.record(&content, metrics::now());
        }
        self.content = content;
        self.command_output = false;
    }
    fn select(&mut self, id: String) {
        self.pending = None;
        self.windows = None;
        self.show_json = false;
        self.sel = id;
        self.logs = Default::default();
        self.metrics = Default::default();
        self.command_output = false;
        self.mode = 0;
        self.content.clear();
        self.feedback = "";
        self.error = "";
        self.follow = false;
        self.next = if self.sel.is_empty() {
            None
        } else {
            Some(self.detail())
        };
    }
    pub(crate) fn show(&mut self, ui: &mut Ui, p: &Profile, rt: &Runtime) {
        if self.studio.active {
            self.studio.show(ui, p, rt);
            if !self.studio.active {
                if let Some(id) = self.studio.inspect.take() {
                    self.tab = 0;
                    self.hub = None;
                    self.select(id);
                }
                self.refresh();
            }
            return;
        }
        if let Some(tty) = &mut self.console {
            if !tty.show(ui, p, rt) {
                self.console = None;
                self.refresh();
                ui.ctx().request_repaint();
            }
            return;
        }
        self.poll_file();
        let rect = ui.available_rect_before_wrap();
        let width = ui.available_width();
        self.request(ui, p, rt);
        if let Some(hub) = &mut self.hub {
            let busy = self.pending.is_some() || self.next.is_some();
            match hub.show(ui, rt, p.protect, busy, self.error) {
                hub::Action::Stay => return,
                hub::Action::Back => {
                    self.hub = None;
                    self.refresh();
                }
                hub::Action::Deploy(target) => {
                    self.studio.create(&target);
                }
                hub::Action::Pull(cmd) => {
                    self.next = Some(*cmd);
                }
            }
            self.error = "";
            ui.ctx().request_repaint();
            return;
        }
        let pending = self.pending.is_some();
        let locked = self.live();
        let before = self.tab;
        self.timeline(ui, p, rt);
        ui.spacing_mut().item_spacing = vec2(6., 4.);
        Frame::NONE
            .inner_margin(Margin::symmetric(10, 6))
            .show(ui, |ui| {
                ui.add_enabled_ui(!locked, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.allocate_ui(
                            vec2(
                                (width - 152.).clamp(395., 506.).min(ui.available_width()),
                                32.,
                            ),
                            |ui| {
                                theme::segments(
                                    ui,
                                    &mut self.tab,
                                    &[l("容器"), l("镜像"), l("网络"), l("卷"), l("引擎")],
                                )
                            },
                        );
                        if before == self.tab {
                            if icon_button(ui, "reload", l("刷新"), vec2(28., 28.)).clicked() {
                                self.refresh();
                                self.feedback = "";
                            }
                            if self.tab == 1
                                && action(
                                    ui,
                                    if p.protect {
                                        "Docker Hub"
                                    } else {
                                        l("拉取镜像")
                                    },
                                    Role::SubtleIcon("download"),
                                )
                                .clicked()
                            {
                                self.hub = Some(Box::default());
                                self.error = "";
                                self.feedback = "";
                                self.follow = false;
                                self.pending = None;
                                self.next = None;
                                ui.ctx().request_repaint();
                            }
                            if self.tab == 0 && secondary(ui, l("日志时间线")) {
                                self.timeline = Some(Box::default());
                                self.follow = false;
                            }
                            if self.tab == 0
                                && action(ui, l("应用"), Role::SubtleIcon("workspace")).clicked()
                            {
                                self.follow = false;
                                self.pending = None;
                                self.next = None;
                                self.studio.open_apps(ui, p, rt);
                            }
                            if p.protect {
                                readonly_mark(ui);
                            } else if !matches!(self.tab, 1 | 4)
                                && action(ui, label(NEW[self.tab]), Role::SubtleIcon("add"))
                                    .clicked()
                            {
                                self.draft = Some(Command::new(NEW[self.tab], ""));
                                self.follow = false;
                                self.error = "";
                                self.feedback = "";
                            }
                            if !p.protect
                                && self.tab == 0
                                && action(ui, "Compose", Role::SubtleIcon("workspace")).clicked()
                            {
                                let mut cmd = Command::new("composeCheck", "");
                                cmd.local = self.compose_file.clone();
                                self.open_form(cmd);
                            }
                            if !p.protect && self.tab == 1 {
                                for (op, icon) in [("build", "settings"), ("loadimage", "upload")] {
                                    if action(ui, label(op), Role::SubtleIcon(icon)).clicked() {
                                        self.open_form(Command::new(op, ""));
                                    }
                                }
                            }
                        }
                    });
                });
            });
        ui.separator();
        if before != self.tab {
            *self = Self {
                tab: self.tab,
                compose_file: std::mem::take(&mut self.compose_file),
                studio: std::mem::take(&mut self.studio),
                ..Default::default()
            };
            ui.ctx().request_repaint();
            return;
        }
        if !self.error.is_empty() {
            ui.colored_label(theme::colors(ui).failure, l(self.error));
        } else if !self.feedback.is_empty() {
            ui.horizontal(|ui| {
                ui.colored_label(theme::colors(ui).success, l(self.feedback));
                if close_button(ui).clicked() {
                    self.feedback = "";
                }
            });
        }
        let open = !self.sel.is_empty() || self.draft.is_some();
        let split = width >= 780. && self.tab != 4;
        if self.tab == 4 || (open && !split) {
            self.panel(ui, p);
        } else {
            if open {
                egui::SidePanel::right(ui.id().with("engine-detail"))
                    .default_width(width * 0.49)
                    .width_range(396. ..=width - 310.)
                    .frame(Frame::NONE)
                    .show_inside(ui, |ui| theme::pane_body(ui, |ui| self.panel(ui, p)));
            }
            ui.add_enabled_ui(!self.live(), |ui| self.list(ui, pending));
        }
        if pending {
            progress_line(ui, rect);
        }
        if self.next.is_some() {
            ui.ctx().request_repaint();
        }
    }
    fn replace_rows(&mut self, rows: Vec<Item>) {
        self.rows = rows;
        self.matches = Default::default();
        self.counts = None;
    }
    fn filter_rows(&mut self) -> bool {
        let rows = &self.rows;
        let state = self.state_filter;
        self.matches.update(&self.search, state, |hits| {
            let needle = self.search.to_lowercase();
            for (i, row) in rows.iter().enumerate() {
                if (state == 0 || diagnostics::bucket(&row.kind) == state)
                    && (needle.is_empty()
                        || [&row.name, &row.kind, &row.info, &row.key]
                            .iter()
                            .any(|s| crate::search::contains(s, &needle)))
                {
                    hits.push(i);
                }
            }
        })
    }
    fn list(&mut self, ui: &mut Ui, pending: bool) {
        if self.tab == 0 {
            let counts = self
                .counts
                .get_or_insert_with(|| diagnostics::counts(&self.rows));
            diagnostics::overview(ui, counts, &mut self.state_filter);
        }
        let pal = theme::colors(ui);
        Frame::NONE
            .inner_margin(Margin::symmetric(12, 2))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.allocate_ui(
                        vec2((ui.available_width() - 60.).clamp(120., 330.), 30.),
                        |ui| search_box(ui, &mut self.search, l("搜索资源"), "", 28.),
                    );
                    if self.tab != 0 {
                        ui.caption(self.rows.len().to_string());
                    }
                });
            });
        ui.separator();
        if pending && self.rows.is_empty() {
            loading_panel(ui, ui.available_rect_before_wrap(), false);
            return;
        }
        self.filter_rows();
        let rows = self.matches.indices();
        if rows.is_empty() {
            ui.vertical_centered(|ui| {
                ui.add_space(28.);
                ui.caption(l("暂无数据"));
            });
            return;
        }
        let mut pick = None;
        let wide = ui.available_width() >= 650.;
        let height = if wide { 42. } else { 58. };
        ui.spacing_mut().item_spacing.y = 0.;
        let output = ScrollArea::vertical()
            .id_salt(("engine-list", self.tab))
            .auto_shrink([false, false])
            .show_rows(ui, height, rows.len(), |ui, range| {
                for i in range {
                    let row = &self.rows[rows[i]];
                    let (rect, hit) = ui.allocate_exact_size(
                        vec2(ui.available_width(), height),
                        egui::Sense::click(),
                    );
                    theme::band(ui, rect, i);
                    theme::table_row(ui, rect, &hit, self.sel == row.key);
                    let mid = rect.center().y;
                    let status = match row.kind.as_str() {
                        "running" => pal.success,
                        "paused" | "restarting" => pal.warn,
                        "dead" => pal.failure,
                        _ => pal.muted,
                    };
                    let painter = ui.painter();
                    let x = rect.left() + 15.;
                    painter.circle_filled(
                        egui::pos2(x, mid),
                        3.5,
                        if self.tab == 0 { status } else { pal.blue },
                    );
                    let right = rect.right() - 14.;
                    let text = |value: &str,
                                left: f32,
                                y: f32,
                                limit: f32,
                                color: Color32,
                                size: f32| {
                        let font = egui::FontId::proportional(size);
                        let job =
                            egui::text::LayoutJob::simple_singleline(value.into(), font, color);
                        let galley = painter.layout_job(egui::text::LayoutJob {
                            wrap: egui::text::TextWrapping {
                                max_width: (limit - left).max(20.),
                                max_rows: 1,
                                break_anywhere: true,
                                ..Default::default()
                            },
                            ..job
                        });
                        painter.galley(egui::pos2(left, y - galley.size().y / 2.), galley, color);
                    };
                    let info_x = if wide {
                        x + rect.width() * 0.36
                    } else {
                        x + 13.
                    };
                    text(
                        &row.name,
                        x + 13.,
                        if wide { mid } else { mid - 10. },
                        if wide { info_x - 12. } else { right - 95. },
                        pal.heading,
                        14.,
                    );
                    let info = if self.tab == 1 {
                        format!(
                            "{}   ·   {}",
                            row.info.chars().take(19).collect::<String>(),
                            local_time::format(row.time.max(0) as u64, true, false)
                        )
                    } else {
                        row.info.clone()
                    };
                    text(
                        &info,
                        info_x,
                        if wide { mid } else { mid + 10. },
                        if wide { right - 100. } else { right },
                        pal.muted,
                        12.,
                    );
                    painter.text(
                        egui::pos2(right, mid),
                        egui::Align2::RIGHT_CENTER,
                        diagnostics::status(&row.kind),
                        egui::FontId::proportional(12.),
                        status,
                    );
                    if hit.clicked() {
                        pick = Some(row.key.clone());
                    }
                    hit.on_hover_cursor(egui::CursorIcon::PointingHand);
                }
            });
        chrome::protect_scroll(ui.ctx(), &output);
        if let Some(id) = pick {
            self.select(id);
        }
    }

    fn panel(&mut self, ui: &mut Ui, p: &Profile) {
        let row = self.rows.iter().find(|r| r.key == self.sel);
        let (name, state) = row
            .map(|r| (r.name.clone(), r.kind.clone()))
            .unwrap_or_default();
        let system = self.tab == 4;
        let creating = self.draft.as_ref().is_some_and(|r| {
            NEW.contains(&r.op.as_str())
                || r.op.starts_with("compose")
                || matches!(r.op.as_str(), "build" | "loadimage")
        });
        let writable = !p.protect && !self.live();
        let wide = ui.available_width() > 580.;
        let form_pending = self.pending.as_ref().is_some_and(|(r, _)| r.write());
        let salt = (self.tab, self.mode, self.sel.clone(), self.draft.is_some());
        theme::panel_scroll(ui, salt, 14, |ui| {
            ui.spacing_mut().item_spacing = vec2(7., 7.);
            ui.horizontal(|ui| {
                glyph(ui, "docker", 19.);
                if !system
                    && self.draft.is_none()
                    && ui
                        .add(
                            egui::Label::new(RichText::new(&name).strong())
                                .truncate()
                                .sense(egui::Sense::click()),
                        )
                        .on_hover_text(l("复制"))
                        .on_hover_cursor(egui::CursorIcon::PointingHand)
                        .clicked()
                {
                    ui.ctx().copy_text(name.clone());
                }
                if system {
                    let endpoint = p.docker_endpoint();
                    ui.add(egui::Label::new(RichText::new(&endpoint).strong()).truncate())
                        .on_hover_text(endpoint);
                }
                if creating && let Some(r) = &self.draft {
                    ui.strong(if r.op.starts_with("compose") {
                        "Compose"
                    } else {
                        label(&r.op)
                    });
                }
                if self.draft.is_some() && !creating {
                    ui.strong(label(
                        &self
                            .draft
                            .as_ref()
                            .map(|r| r.op.clone())
                            .unwrap_or_default(),
                    ));
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if !system && !form_pending && close_button(ui).clicked() {
                        self.picker = None;
                        self.output.clear();
                        if self.draft.is_some() {
                            self.draft = None;
                            self.error = "";
                        } else {
                            self.select(String::new());
                        }
                    }
                });
            });
            if !creating && !system {
                ui.horizontal(|ui| {
                    if icon_button(ui, "copy", l("复制"), vec2(24., 24.)).clicked() {
                        ui.ctx().copy_text(self.sel.clone());
                    }
                    ui.add(
                        egui::Label::new(
                            RichText::new(
                                self.sel
                                    .get(..12)
                                    .filter(|_| {
                                        self.sel.len() == 64
                                            && self.sel.bytes().all(|b| b.is_ascii_hexdigit())
                                    })
                                    .unwrap_or(&self.sel),
                            )
                            .monospace()
                            .small()
                            .weak(),
                        )
                        .truncate(),
                    )
                    .on_hover_text(&self.sel);
                });
            }
            if self.draft.is_some() {
                ui.separator();
                ui.add_enabled_ui(!form_pending, |ui| self.form(ui, &name, p));
                return;
            }
            if writable && !system {
                ui.horizontal_wrapped(|ui| {
                    let mut ops = match self.tab {
                        0 => match state.as_str() {
                            "running" => {
                                vec!["shell", "exec", "restart", "pause", "rename", "stop"]
                            }
                            "paused" => vec!["unpause", "rename"],
                            _ => vec!["start", "rename", "rm"],
                        },
                        1 => vec!["run", "tag", "rmi"],
                        2 if !matches!(name.as_str(), "bridge" | "host" | "none") => {
                            vec!["connect", "disconnect", "rmnet"]
                        }
                        3 => vec!["rmvol"],
                        _ => vec![],
                    };
                    if self.tab == 1 && primary(ui, l("配置部署")) {
                        self.studio.create(name.split(", ").next().unwrap_or(&name));
                        self.follow = false;
                        self.pending = None;
                        self.next = None;
                    }
                    let mut selected = None;
                    for op in ops.drain(..) {
                        let icon = match op {
                            "cpin" | "push" => "upload",
                            "cpout" | "exportfs" | "saveimage" => "download",
                            "shell" => "command",
                            "rename" => "rename",
                            "pause" => "mqtt-pause",
                            "restart" => "reload",
                            "tag" => "add",
                            "run" | "start" | "unpause" => "mqtt-play",
                            s if s.starts_with("rm") => "trash",
                            _ => "",
                        };
                        let clicked = if op == "stop" {
                            danger(ui, label(op))
                        } else if icon.is_empty() {
                            secondary(ui, label(op))
                        } else {
                            action(ui, label(op), Role::SubtleIcon(icon)).clicked()
                        };
                        if clicked {
                            selected = Some(op);
                        }
                    }
                    let more: &[&str] = match self.tab {
                        0 => &["cpin", "cpout", "exportfs"],
                        1 => &["saveimage", "push"],
                        _ => &[],
                    };
                    if !more.is_empty() {
                        let anchor = action(
                            ui,
                            if self.tab == 0 {
                                l("文件")
                            } else {
                                l("更多操作")
                            },
                            Role::SubtleIcon(if self.tab == 0 {
                                "folder"
                            } else {
                                "more-actions"
                            }),
                        );
                        egui::Popup::menu(&anchor)
                            .frame(theme::popup(ui))
                            .show(|ui| {
                                ui.set_width(MENU_WIDTH);
                                for &op in more {
                                    if matches!(op, "push" | "exportfs") {
                                        ui.separator();
                                    }
                                    let icon = if matches!(op, "cpin" | "push") {
                                        "upload"
                                    } else {
                                        "download"
                                    };
                                    if menu_item(ui, icon, label(op)).clicked() {
                                        selected = Some(op);
                                        ui.close();
                                    }
                                }
                            });
                    }
                    if let Some(op) = selected {
                        if op == "shell" {
                            self.console = Some(Box::new(console::Console::new(
                                name.clone(),
                                &self.sel,
                                self.windows,
                            )));
                            self.follow = false;
                            self.pending = None;
                            self.next = None;
                            self.feedback = "";
                            self.error = "";
                            ui.ctx().request_repaint();
                            return;
                        }
                        let mut cmd = Command::new(op, &self.sel);
                        if op == "run" {
                            cmd.key = std::mem::take(&mut cmd.target);
                        }
                        if op == "tag" {
                            cmd.tags = "latest".into();
                        }
                        if matches!(op, "saveimage" | "push") {
                            cmd.key = name
                                .split(", ")
                                .next()
                                .filter(|s| !s.starts_with("sha256:"))
                                .unwrap_or_default()
                                .into();
                        }
                        self.open_form(cmd);
                        self.follow = false;
                        self.error = "";
                        self.feedback = "";
                    }
                });
            }
            ui.separator();
            let labels = DETAILS[self.tab]
                .iter()
                .map(|op| label(op))
                .collect::<Vec<_>>();
            if labels.len() > 1 {
                let old = self.mode;
                theme::segments(ui, &mut self.mode, &labels);
                if self.mode != old {
                    self.show_json = false;
                    self.pending = None;
                    self.next = Some(self.detail());
                    self.content.clear();
                    self.command_output = false;
                    self.logs.resume();
                    self.follow = DETAILS[self.tab][self.mode] == "stats" && state == "running";
                    self.feedback = "";
                }
            }
            let op = DETAILS[self.tab][self.mode];
            ui.horizontal(|ui| {
                if !matches!(op, "logs" | "stats") {
                    theme::checkbox(ui, &mut self.show_json, "JSON");
                }
                if matches!(op, "logs" | "stats" | "events") && !self.command_output {
                    if op == "logs" && self.logs.held {
                        if secondary(ui, l("回到最新")) {
                            self.logs.resume();
                            self.next = Some(self.detail());
                        }
                        ui.caption(l("已暂停"));
                    } else if theme::checkbox(ui, &mut self.follow, l("自动刷新"))
                        .on_hover_text("3 s")
                        .changed()
                        && op == "logs"
                        && self.follow
                    {
                        self.logs.resume();
                        self.next = Some(self.detail());
                    }
                }
                if op == "events" {
                    ui.caption("1 h");
                }
                if op == "logs" && self.command_output {
                    ui.strong(l("命令输出"));
                    if secondary(ui, l("返回日志")) {
                        self.next = Some(self.detail());
                        self.feedback = "";
                    }
                } else if op == "logs" && !self.logs.held {
                    ui.caption("tail 200");
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if icon_button(ui, "copy", l("复制"), vec2(26., 26.)).clicked() {
                        ui.ctx().copy_text(self.content.clone());
                    }
                    if icon_button(ui, "reload", l("刷新"), vec2(26., 26.)).clicked() {
                        if op == "logs" {
                            self.logs.resume();
                        }
                        self.next = Some(self.detail());
                        self.feedback = "";
                    }
                });
            });
            if self.content.is_empty() {
                if self.pending.is_some() || self.next.is_some() {
                    loading_panel(ui, ui.available_rect_before_wrap(), false);
                } else {
                    ui.caption(l("暂无数据"));
                }
            } else if self.show_json && !matches!(op, "logs" | "stats") {
                // Use only the filtered response already shown and copied by this panel.
                code(ui, &self.content);
            } else if op == "stats" {
                self.metrics.show(ui);
                crate::ui::theme::disclosure(l("原始指标"))
                    .show(ui, |ui| details::render(ui, op, &self.content, wide));
            } else if op == "logs" && !self.command_output {
                let held = self.logs.held;
                self.logs.show(ui, &self.content, self.follow);
                if !held && self.logs.held {
                    if self
                        .pending
                        .as_ref()
                        .is_some_and(|(cmd, _)| cmd.op == "logs")
                    {
                        self.pending = None;
                    }
                    ui.ctx().request_repaint();
                }
            } else {
                details::render(ui, op, &self.content, wide);
            }
        });
    }
    fn form(&mut self, ui: &mut Ui, name: &str, p: &Profile) {
        if self.draft.as_ref().is_some_and(Command::cli) {
            self.file_form(ui, name, p);
            return;
        }
        let Some(r) = &mut self.draft else {
            return;
        };
        let op = r.op.as_str();
        let remove = op.starts_with("rm");
        if NEW.contains(&op) {
            field(
                ui,
                if op == "pull" {
                    l("镜像")
                } else {
                    l("名称")
                },
                &mut r.target,
                if op == "pull" { "nginx:alpine" } else { "demo" },
            );
        } else {
            ui.label(RichText::new(name).monospace().strong());
        }
        match op {
            "run" => {
                field(ui, l("镜像"), &mut r.key, "nginx:alpine");
                field(ui, l("本机端口 → 容器端口"), &mut r.tags, "8080:80");
                field(ui, l("网络"), &mut r.network, "bridge");
                ui.columns(2, |cols| {
                    field(&mut cols[0], l("已有卷"), &mut r.volume, l("可选"));
                    field(&mut cols[1], l("挂载路径"), &mut r.mount, "/data");
                });
                ui.label(l("重启策略"));
                let values = ["", "unless-stopped", "on-failure", "always"];
                let mut selected = values
                    .iter()
                    .position(|s| *s == r.restart)
                    .unwrap_or_default();
                theme::segments(
                    ui,
                    &mut selected,
                    &[l("关闭"), l("手动停止除外"), l("失败时"), l("始终")],
                );
                r.restart = values[selected].into();
            }
            "tag" => {
                field(ui, l("镜像仓库"), &mut r.key, "lab/demo");
                field(ui, l("标签"), &mut r.tags, "latest");
            }
            "rename" => field(ui, l("新名称"), &mut r.key, "demo"),
            "connect" | "disconnect" => field(ui, l("容器名称"), &mut r.key, "demo"),
            _ => {}
        }
        let mut valid = r.volume.is_empty() == r.mount.is_empty()
            && !r.target.is_empty()
            && (!matches!(op, "run" | "tag" | "rename" | "connect" | "disconnect")
                || !r.key.is_empty())
            && (op != "tag" || !r.tags.is_empty());
        if matches!(op, "exec" | "run") {
            if op == "exec" {
                ui.horizontal_wrapped(|ui| {
                    for (caption, args) in [
                        ("系统信息", "uname -a"),
                        ("根目录", "ls -la /"),
                        ("当前用户", "id"),
                        ("进程", "ps"),
                    ] {
                        if secondary(ui, l(caption)) {
                            r.payload = args.into();
                        }
                    }
                });
            }
            ui.label(if op == "exec" {
                l("命令参数")
            } else {
                l("覆盖启动命令（可选）")
            });
            ui.add(crate::ui::theme::entry(
                TextEdit::multiline(&mut r.payload)
                    .font(egui::TextStyle::Monospace)
                    .desired_rows(3)
                    .desired_width(f32::INFINITY)
                    .char_limit(8192)
                    .hint_text(if op == "exec" {
                        "uname -a"
                    } else {
                        r#"["/bin/echo", "hello"]"#
                    }),
            ));
            if op == "exec" {
                valid &= diagnostics::argv(&r.payload).is_some();
                ui.caption(l("直接输入命令或 JSON 参数数组，不自动调用 Shell。"));
            } else if !r.payload.is_empty()
                && !serde_json::from_str::<Vec<String>>(&r.payload)
                    .is_ok_and(|v| v.first().is_some_and(|s| !s.is_empty()))
            {
                valid = false;
                ui.caption(l("使用 JSON 字符串数组，每项一个参数。"));
            }
        }
        if remove {
            ui.colored_label(theme::colors(ui).failure, l("删除后无法恢复，请确认目标。"));
        }
        ui.add_space(6.);
        let mut cancel = false;
        ui.allocate_ui_with_layout(
            vec2(ui.available_width(), theme::CONTROL),
            Layout::right_to_left(Align::Center),
            |ui| {
                if ui
                    .add_enabled_ui(valid, |ui| {
                        if remove || op == "stop" {
                            danger(ui, label(op))
                        } else {
                            primary(ui, label(op))
                        }
                    })
                    .inner
                {
                    let mut cmd = r.clone();
                    if op == "exec" {
                        let Some(payload) = diagnostics::argv(&r.payload) else {
                            return;
                        };
                        cmd.payload = payload;
                    }
                    self.next = Some(cmd);
                }
                cancel = secondary(ui, l("取消"));
            },
        );
        if cancel {
            self.draft = None;
            self.error = "";
        }
    }
}
fn code(ui: &mut Ui, text: &str) {
    Frame::NONE
        .fill(crate::ui::rail_color(ui))
        .inner_margin(10)
        .corner_radius(6.)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.add(
                egui::Label::new(RichText::new(text).monospace())
                    .wrap()
                    .selectable(true),
            );
        });
}
#[cfg(test)]
pub(crate) fn preview(ui: &mut Ui, rt: &Runtime) {
    let mut p = Profile::new("docker");
    p.host = "127.0.0.1".into();
    p.port = 22376;
    p.tls = true;
    p.protect = false;
    let mut w=Workspace{initialized:true,rows:["lab-hello","api-gateway","worker","web"].iter().enumerate().map(|(n,name)|Item{name:name.to_string(),key:format!("{n:064}"),info:["fdshell  /  lab/busybox:latest","nginx:alpine  ·  8080 → 80/tcp","worker:1.0","web:dev"][n].into(),kind:["running","running","paused","exited"][n].into(),..Default::default()}).collect(),sel:"0".repeat(64),content:r#"{"Config":{"Image":"lab/busybox:latest"},"Name":"/lab-hello","Platform":"linux","RestartCount":0,"State":{"Status":"running","Pid":633}}"#.into(),..Default::default()};
    if ui.available_width() < 760. {
        w.draft = Some(Command::new("run", ""));
    }
    if ui.visuals().dark_mode && ui.available_width() > 760. {
        w.draft = Some(Command::new("composeCheck", ""));
    }
    if ui.available_width() > 1160. {
        w.draft = None;
        if ui.visuals().dark_mode {
            w.mode = 1;
            w.content="INFO  listening on port 8080\nGET /status   200   2 ms\nWARN  retrying request\nGET /events   200   3 ms".into();
        } else {
            w.mode = 2;
            for i in 0..36 {
                let n = (i as f64 / 4.).sin();
                w.content=serde_json::json!({"CPU":format!("{:.2} %",22.+n*14.+(i%4)as f64*4.),"memory_stats":{"usage":160000000+i*2000000,"limit":536870912},"networks":{"eth0":{"rx_bytes":i*16384+(i%3)*2048,"tx_bytes":i*8192+(i%4)*1024}},"pids_stats":{"current":9}}).to_string();
                w.metrics
                    .record(&w.content, 1_790_000_000_000 + i as u64 * 3000);
            }
        }
    }
    if matches!(ui.available_width() as i32, 1118 | 598 | 1134 | 614) {
        w.studio.create("mysql:8.4");
        w.draft = None;
    }
    if matches!(ui.available_width() as i32, 1117 | 597 | 1133 | 613) {
        w.hub = Some(Box::new(hub::preview()));
        w.tab = 1;
        w.draft = None;
    }
    w.show(ui, &p, rt);
}
