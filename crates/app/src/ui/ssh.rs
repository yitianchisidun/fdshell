//! SSH workspace. Terminal input is scoped to the focused connection.
use super::{Desktop, Profile, glyph, localize as l, primary, secondary};
use super::{console, monitor::Tool, remote};
use crate::files::change::Kind;
use crate::hints::{self, Tone};
use crate::terminal::{Status, Terminal, viewport as tty};
use crate::ui::theme::Caption as _;
use eframe::egui::{self, Color32, Event, Key, Ui, vec2};

// Windows OLE can deliver DroppedFile without CursorMoved. A pre-drag hover
// position may still point at an unrelated folder. Only use a fresh point
// on that backend. egui has already converted coordinates to logical points.
fn drag_point(events: &[Event], last: Option<egui::Pos2>, windows: bool) -> Option<egui::Pos2> {
    if !windows {
        return last;
    }
    events
        .iter()
        .rev()
        .find_map(|event| match event {
            Event::PointerMoved(at) => Some(Some(*at)),
            Event::PointerGone => Some(None),
            _ => None,
        })
        .flatten()
}

fn pointer_for_drop(ui: &Ui) -> Option<egui::Pos2> {
    if !ui.input(|i| !i.raw.hovered_files.is_empty() || !i.raw.dropped_files.is_empty()) {
        return None;
    }
    // OLE may not send a pointer event while dragging. Sample once per frame,
    // so the file pane and terminal cannot both claim the same drop.
    let key = egui::Id::new(("sftp_drop", ui.ctx().cumulative_frame_nr() % 2));
    let frame = ui.ctx().cumulative_frame_nr();
    if let Some((stamp, point)) = ui.data(|d| d.get_temp::<(u64, Option<egui::Pos2>)>(key))
        && stamp == frame
    {
        return point;
    }
    let moved = ui.input(|i| drag_point(&i.raw.events, i.pointer.hover_pos(), cfg!(windows)));
    #[cfg(windows)]
    let moved = moved.or_else(|| {
        let pos = winsafe::GetCursorPos().ok()?;
        let origin = ui.input(|i| i.viewport().inner_rect)?.min;
        Some(
            egui::pos2(pos.x as f32, pos.y as f32) / ui.ctx().pixels_per_point() - origin.to_vec2(),
        )
    });
    ui.data_mut(|d| d.insert_temp(key, (frame, moved)));
    moved
}
fn shell_directory(t: &Terminal, user: &str) -> Option<String> {
    let parser = t.screen.try_lock().ok()?;
    t.follow.current_prompt(&parser, user, &t.browser.home)
}
// Keep the keyboard owner stable when a live pane becomes a scrollback pane.
fn terminal_id(session: u64) -> egui::Id {
    egui::Id::new(("ssh_terminal", session))
}

pub(super) fn retry_enter(ui: &Ui, session: u64) -> bool {
    let terminal = terminal_id(session);
    if ui.memory(|m| {
        m.top_modal_layer().is_some()
            || m.focused()
                .is_some_and(|id| id != terminal && id != terminal.with("notice"))
    }) {
        return false;
    }
    ui.input_mut(|input| {
        let plain_enter = |event: &Event| {
            matches!(
                event,
                Event::Key {
                    key: Key::Enter,
                    pressed: true,
                    repeat: false,
                    modifiers,
                    ..
                } if modifiers.is_none()
            )
        };
        input.focused
            && input.events.iter().any(plain_enter)
            && input.consume_key(egui::Modifiers::NONE, Key::Enter)
    })
}

fn host_prompt(ui: &mut Ui, key: &str, enabled: bool) -> Option<bool> {
    ui.label(l(
        "首次连接，请核对主机指纹。信任后将保存到系统 SSH 已知主机列表。",
    ));
    ui.add(
        egui::Label::new(egui::RichText::new(key).monospace())
            .wrap()
            .selectable(true),
    );
    let mut answer = None;
    ui.add_enabled_ui(enabled, |ui| {
        ui.horizontal_wrapped(|ui| {
            if secondary(ui, l("取消")) {
                answer = Some(false);
            }
            let hit = super::action(ui, l("信任并连接"), super::Role::Primary);
            if hit.clicked() && !hit.double_clicked() && !hit.triple_clicked() {
                answer = Some(true);
            }
        });
    });
    answer.filter(|_| enabled)
}

const SIDE_MIN: f32 = 600.;
fn file_width_limit(width: f32) -> f32 {
    (width - 310.).clamp(super::theme::FILES_MIN, 450.)
}

// egui 0.33 hit-tests the final pointer position of a frame. When Windows
// batches press and motion, keep a press on SidePanel's handle on that handle.
fn file_drag(ui: &Ui) -> Option<f32> {
    let ctx = ui.ctx();
    let id = egui::Id::new(super::layout::FILES);
    let resize = id.with("__resize");
    let (start, end) = ui.input(|i| {
        let mut start = None;
        let mut end = None;
        for event in &i.events {
            if let Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                ..
            } = event
            {
                if *pressed {
                    start = Some(*pos);
                    end = None;
                } else {
                    end = Some(*pos);
                }
            }
        }
        (start, end)
    });
    if let Some(start) = start {
        let handle = ctx.read_response(resize)?;
        if !handle.enabled()
            || !handle.interact_rect.contains(start)
            || ctx.layer_id_at(start) != Some(ui.layer_id())
        {
            return None;
        }
        if end.is_none() {
            ctx.set_dragged_id(resize);
        }
    } else if ctx.drag_stopped_id() != Some(resize) {
        return None;
    }
    // SidePanel only applies movement while down. Preserve the last move
    // even when it arrives together with the release.
    let end = end?;
    ctx.data_mut(|d| d.remove::<egui::containers::panel::PanelState>(id));
    Some(ui.available_rect_before_wrap().right() - end.x)
}
fn stacked_height(h: f32, status: bool) -> f32 {
    (h * if status { 0.61 } else { 0.48 })
        .max(174.)
        .min((h - 92.).max(32.))
}
fn fold_button(ui: &mut Ui, folded: bool) -> bool {
    use super::remote::Rail;
    if folded {
        Rail::Expand.button(ui, l("展开文件栏"))
    } else {
        Rail::Collapse.button(ui, l("收起文件栏"))
    }
    .clicked()
}

// TextEdit's desired width excludes both margins. Reserve the actual
// trailing controls, including the gap on each side of the optional upload.
fn path_layout(available: f32, gap: f32) -> (f32, bool) {
    let free = available - 2. * PATH_INSET as f32 - 3. * remote::TOOL_WIDTH - 3. * gap;
    let upload = remote::RAIL_SIZE + gap;
    if free >= upload + 58. {
        (free - upload, true)
    } else {
        (free.max(1.), false)
    }
}
const PATH_INSET: i8 = 8;
fn path_bar(
    ui: &mut Ui,
    files: &mut crate::files::Browser,
    owner: u64,
    hidden: bool,
    path_width: f32,
) -> Option<String> {
    let id = ui.make_persistent_id(("remote_path", owner));
    let focused = ui.memory(|m| m.has_focus(id));
    files.editing_path = focused && ui.is_enabled();
    let mut submit = None;
    if focused {
        let count = files.suggestions(hidden).len();
        if count > 0 {
            let arrow = ui.input_mut(|i| {
                if i.consume_key(egui::Modifiers::NONE, Key::ArrowDown) {
                    1
                } else if i.consume_key(egui::Modifiers::NONE, Key::ArrowUp) {
                    -1
                } else {
                    0
                }
            });
            if arrow != 0 {
                files.path_choice = Some(if arrow > 0 {
                    files.path_choice.map_or(0, |n| (n + 1) % count)
                } else {
                    (files.path_choice.unwrap_or(0) + count - 1) % count
                });
            }
        }
    }
    let input = ui
        .add(crate::ui::theme::entry(
            crate::ui::theme::line_edit(&mut files.path_input)
                .id(id)
                .desired_width(path_width)
                .margin(egui::Margin::symmetric(PATH_INSET, 5))
                .font(egui::TextStyle::Monospace)
                .frame(true)
                .char_limit(4096)
                .text_color(Tone::Path.ink(ui.visuals().dark_mode)),
        ))
        .on_hover_text(l("输入目录，按 Enter 跳转"));
    if input.has_focus() {
        ui.painter().rect_stroke(
            input.rect,
            6.,
            ui.visuals().selection.stroke,
            egui::StrokeKind::Inside,
        );
    }
    if input.changed() {
        files.history_only = false;
    }
    if input.changed() || input.gained_focus() {
        files.path_choice = None;
    }
    if input.has_focus() || input.lost_focus() {
        let options = files.suggestions(hidden);
        if input.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
            let value = files
                .path_choice
                .and_then(|i| options.get(i))
                .unwrap_or(&files.path_input);
            submit = crate::files::destination(&files.path, value);
            if submit.is_none() {
                files.error = Some("路径无效");
            }
        } else {
            if options.is_empty() || ui.input(|i| i.key_pressed(Key::Escape)) {
                if input.lost_focus() {
                    files.path_input.clone_from(&files.path);
                    files.path_choice = None;
                    files.history_only = false;
                }
                return None;
            }
            let width = (input.rect.width().max(154.) - 10.).max(80.);
            let top = input.rect.left_bottom() + vec2(0., 4.);
            let mut chosen = None;
            let popup = egui::Area::new(id.with("options"))
                .order(egui::Order::Foreground)
                .movable(false)
                .fade_in(ui.style().animation_time > 0.)
                .fixed_pos(top)
                .show(ui.ctx(), |ui| {
                    super::theme::popup(ui).show(ui, |ui| {
                        ui.set_width(width);
                        ui.spacing_mut().item_spacing.y = 2.;
                        for (n, name) in options.iter().enumerate() {
                            if super::styled_row(
                                ui,
                                "",
                                name,
                                files.path_choice == Some(n),
                                28.,
                                super::RowStyle::Completion,
                                "",
                            )
                            .clicked()
                            {
                                chosen = Some(name);
                            }
                        }
                    });
                });
            if let Some(name) = chosen {
                submit = crate::files::destination(&files.path, name);
                input.surrender_focus();
            } else if input.lost_focus()
                && ui.input(|i| {
                    i.pointer.primary_down()
                        && i.pointer
                            .interact_pos()
                            .is_some_and(|p| popup.response.rect.contains(p))
                })
            {
                input.request_focus();
                return None;
            }
        }
        if input.lost_focus() || submit.is_some() {
            files.path_choice = None;
            files.history_only = false;
            files.path_input.clone_from(&files.path);
        }
    }
    submit
}
impl Desktop {
    pub(crate) fn connect_terminal(&mut self, ctx: &egui::Context, p: Profile) {
        let Some(session) = self.selected else { return };
        if self.shell.tabs.owner(session) != p.id
            || self.draft.is_some()
            || p.driver != "ssh"
            || !self.book.profiles.contains(&p)
        {
            return;
        }
        if self
            .terminals
            .get(&session)
            .is_some_and(|t| matches!(t.status(), Status::Connecting | Status::Interactive))
        {
            return;
        }
        if self.busy_upload(session) {
            return;
        }
        self.terminals.remove(&session);
        let mut p = p;
        if self.shell.manual_login
            && let Err(e) = p.set_password("")
        {
            self.notice = e.into();
            return;
        }
        if self.terminal_limit() {
            self.notice = "最多同时打开 8 个内嵌终端。".into();
        } else {
            self.notice.clear();
            self.terminals.insert(
                session,
                Terminal::connect(
                    &self.runtime,
                    ctx.clone(),
                    p,
                    std::mem::take(&mut self.secret),
                ),
            );
        }
    }

    pub(super) fn poll_terminals(&mut self, ctx: &egui::Context) {
        if let Some(rx) = &mut self.external {
            match rx.try_recv() {
                Ok(result) => {
                    if let Err(e) = result {
                        self.notice = e.into();
                    }
                    self.external = None;
                }
                Err(tokio::sync::oneshot::error::TryRecvError::Closed) => {
                    self.external = None;
                    self.notice = "无法打开系统 OpenSSH，请检查 Windows 可选功能。".into();
                }
                _ => {}
            }
        }
        if self.notice == "仅在普通命令提示符下清屏。"
            && !self
                .selected
                .and_then(|id| self.terminals.get(&id))
                .is_some_and(|t| t.view.clear_blocked)
        {
            self.notice.clear();
        }
        let input = self.book.ssh_idle_minutes() != 0
            && !self.shell.audit
            && self.shell.settings.is_none()
            && self.draft.is_none()
            && ctx.input(|i| {
                i.focused
                    && i.events.iter().any(|event| {
                        matches!(
                            event,
                            Event::Text(_)
                                | Event::Paste(_)
                                | Event::Key { pressed: true, .. }
                                | Event::PointerButton { pressed: true, .. }
                                | Event::MouseWheel { .. }
                        )
                    })
            });
        let show_console = !self.shell.audit
            && self.active_console.is_none()
            && self.queries.active.is_none()
            && !ctx.input(|i| i.viewport().minimized == Some(true));
        let current = self.ssh_session();
        for (&id, t) in &mut self.terminals {
            if current != Some(id) {
                t.transfer.history.reveal_drop = false;
                if let Some(popup) = t.transfer.popup.take()
                    && egui::Popup::is_id_open(ctx, popup)
                {
                    egui::Popup::close_id(ctx, popup);
                }
            }
            t.poll_idle(
                ctx,
                self.book.ssh_idle_minutes(),
                input && show_console && self.selected == Some(id),
            );
            let selected = self.selected == Some(id) && !self.shell.audit;
            let changed = t.set_visible(selected && show_console);
            if !selected
                && (changed || t.view.focused || t.view.find.is_some() || t.view.frozen.is_some())
            {
                t.view = Default::default();
            }
            use crate::files::send::Transfer;
            // Bound filesystem scans as well as network workers. Pending
            // batches retain their own targets and are visible immediately.
            for i in 0..t.transfer.live.len().min(2) {
                let b = &mut t.transfer.live[i];
                if b.poll(&self.runtime, ctx) && current == Some(id) {
                    t.transfer.history.reveal_drop = true;
                    t.transfer.history.filter = 0;
                }
                b.check_editors(&t.previews);
                if matches!(b.state, Transfer::Review(..) | Transfer::Receive(_)) {
                    if t.transfer.live.iter().take(i).any(|prior| {
                        matches!(
                            prior.state,
                            Transfer::Scanning(..) | Transfer::Gathering { .. }
                        ) || t.transfer.live[i].overlaps(prior)
                    }) {
                        continue;
                    }
                    let Some(identity) = t.file_identity().cloned() else {
                        t.transfer.live[i].cancel_preflight();
                        continue;
                    };
                    let files = &t.browser;
                    let destination = match &t.transfer.live[i].state {
                        Transfer::Review(_, _, true) => {
                            shell_directory(t, &identity.user).unwrap_or_default()
                        }
                        _ if files.busy() && t.transfer.refreshing => continue,
                        _ if files.busy() || files.read_error.is_some() => String::new(),
                        Transfer::Review(target, _, false)
                            if files.entries.iter().any(|e| {
                                e.kind() == crate::files::Node::Directory
                                    && format!("{}/{}", files.path.trim_end_matches('/'), e.name)
                                        == *target
                            }) =>
                        {
                            target.clone()
                        }
                        _ => files.path.clone(),
                    };
                    t.transfer.live[i].state.confirm(
                        &self.runtime,
                        ctx.clone(),
                        identity,
                        if t.editor.busy() { "" } else { &destination },
                        self.upload_slots.clone(),
                    );
                }
            }
            for b in &t.transfer.live {
                if let Transfer::Finished {
                    path,
                    download,
                    attempted,
                    ..
                } = &b.state
                {
                    if current == Some(id) {
                        super::transfer::notify(ctx, &b.state, id);
                    }
                    if self.notice == "正在传输，请先取消或等待完成。" {
                        self.notice.clear();
                    }
                    // A partial failure can also have written earlier files.
                    if *attempted
                        && !download
                        && (t.browser.path == *path
                            || path.rsplit_once('/').is_some_and(|(parent, _)| {
                                parent == t.browser.path.trim_end_matches('/')
                            }))
                    {
                        t.transfer.refresh = Some(t.browser.path.clone());
                    }
                }
            }
            let before = t.transfer.live.len();
            let deferred = t.transfer.archive();
            if deferred || (before != t.transfer.live.len() && !t.transfer.available()) {
                ctx.request_repaint();
            }
            if t.transfer.available()
                && !t.browser.busy()
                && !ctx
                    .input(|i| !i.raw.dropped_files.is_empty() || !i.raw.hovered_files.is_empty())
                && let Some(path) = t.transfer.refresh.take()
                && path == t.browser.path
                && t.browser.path_input == path
                && let Some(profile) = t.file_identity().cloned()
            {
                t.browser.load(
                    &self.runtime,
                    ctx.clone(),
                    profile,
                    Default::default(),
                    path,
                );
                t.transfer.refreshing = t.browser.busy();
            }
            for preview in &mut t.previews {
                if let Some(d) = preview.draft.as_mut()
                    && d.poll(&mut preview.source, &mut preview.result, &mut preview.index)
                        == Some(true)
                {
                    t.browser
                        .apply_saved(&preview.source.parent, &preview.source.entry);
                }
                let _ = preview.poll();
            }
            if let Some((_, ok)) = t.editor.poll() {
                if ok {
                    t.editor.result = None;
                    super::feedback::success(ctx, "操作成功");
                } else {
                    super::feedback::post(ctx, super::feedback::Tone::Failure, "操作失败");
                }
                if self.notice == "正在处理文件，请稍候。" {
                    self.notice.clear();
                }
                if let Some(profile) = t.file_identity().cloned() {
                    t.browser.load(
                        &self.runtime,
                        ctx.clone(),
                        profile,
                        Default::default(),
                        t.browser.path.clone(),
                    );
                }
            }
            let _ = t.metrics.poll();
            if t.browser.poll().is_some() {
                t.transfer.refreshing = false;
                t.hints.reset();
            }
            let status = t.status();
            if t.reported == Some(status) || status == Status::Connecting {
                continue;
            }
            t.reported = Some(status);
            if let Some(clock) = t.opening.take() {
                let owner = self.shell.tabs.owner(id);
                self.shell.record_latency(owner, clock.ms());
            }
            if status == Status::Interactive {
                t.was_live = true;
            }
            if status != Status::Interactive {
                if current == Some(id) && !t.transfer.available() {
                    super::feedback::session(
                        ctx,
                        id,
                        super::feedback::Tone::Failure,
                        if t.transfer.front().downloading() {
                            "下载中断"
                        } else {
                            "上传中断，请核对远端文件和临时文件。"
                        },
                    );
                }
                if t.editor.busy() {
                    self.notice = "无法确认操作结果，请刷新目录核对。".into();
                }
                t.forget_identity();
            }
        }
    }
    fn verify_host(&mut self, ctx: &egui::Context, p: Profile) {
        let (tx, rx) = tokio::sync::oneshot::channel();
        self.external = Some(rx);
        let ctx = ctx.clone();
        self.runtime.spawn(async move {
            let result = crate::adapter::launch(&p, false, "").await;
            let _ = tx.send(result);
            ctx.request_repaint();
        });
    }
    fn file_browser(&mut self, ui: &mut Ui, p: &Profile, fold: Option<egui::Id>) {
        let Some(session) = self.selected else { return };
        let slots = self
            .terminals
            .values()
            .map(|t| t.previews.len())
            .sum::<usize>();
        let mut load = None;
        let hidden = ui.make_persistent_id(("hidden_files", session));
        let mut show_hidden = ui.data(|d| d.get_temp::<bool>(hidden).unwrap_or(true));
        let Some(t) = self.terminals.get_mut(&session) else {
            return;
        };
        let visible = t.metrics.visible.get_or_insert(false);
        let toolbar_width = ui.available_width() - if fold.is_some() { 32. } else { 0. };
        ui.horizontal(|ui| {
            if let Some(key) = fold
                && fold_button(ui, false)
            {
                ui.data_mut(|d| d.insert_temp(key, true));
                ui.ctx().request_repaint();
            }
            if super::monitor::tool_clicked(ui, *visible, Tool::Status, toolbar_width) {
                *visible = !*visible;
                ui.ctx().request_repaint();
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if super::monitor::tool_clicked(ui, !t.follow.paused, Tool::Follow, toolbar_width) {
                    t.follow.toggle();
                }
                if super::monitor::tool_clicked(ui, show_hidden, Tool::Hidden, toolbar_width) {
                    show_hidden = !show_hidden;
                    ui.data_mut(|d| d.insert_temp(hidden, show_hidden));
                }
            });
        });
        ui.separator();
        let files = &mut t.browser;
        let editor = &mut t.editor;
        let ready =
            files.read_error.is_none() && !files.busy() && !editor.busy() && editor.draft.is_none();
        let access = ready.then_some(&t.transfer);
        let writable = ready && t.transfer.available();
        let uploadable = ready && t.transfer.can_upload();
        let mut menu = remote::Choice::None;
        let mut target_parent = None;
        match files.resolved() {
            Some(crate::files::directory::Target::Directory(path)) => load = Some(path),
            Some(crate::files::directory::Target::File(source)) => {
                target_parent = Some(source.parent);
                menu = remote::Choice::View(source.entry, false);
            }
            None => {}
        }
        if let Some(Err(reason)) = editor.result.take() {
            super::feedback::post(ui.ctx(), super::feedback::Tone::Failure, reason);
        }

        let drop_bounds = ui.max_rect().intersect(ui.clip_rect());
        let drop_point = pointer_for_drop(ui);
        let mut drop_target = files.path.clone();
        let dragging =
            ui.input(|i| !i.raw.hovered_files.is_empty() || !i.raw.dropped_files.is_empty());
        let over_files = drop_point.is_some_and(|pt| drop_bounds.contains(pt));
        let can_drop = !editor.busy()
            && editor.draft.is_none()
            && ui.is_enabled()
            && self.draft.is_none()
            && !self.library.open
            && self.shell.settings.is_none()
            && self.shell.tabs.delete.is_none()
            && self.shell.tabs.pending.is_none()
            && !egui::Popup::is_any_open(ui.ctx())
            && (!files.busy() || t.transfer.refreshing)
            && !files.path.is_empty()
            && files.read_error.is_none();
        let mut busy = files.busy() || editor.busy();
        let filter_id = ui.make_persistent_id(("sftp-filter", session));
        let paged = files.index > 0 || files.more();
        if files.path.is_empty() {
            if !busy && (files.read_error.is_none() || remote::tool(ui, "reload", "刷新").clicked())
            {
                load = Some(String::new());
            }
        } else {
            ui.scope(|ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 4.;
                    if ui
                        .add_enabled_ui(!busy && files.path != "/", |ui| {
                            remote::tool(ui, "parent-dir", "上级目录")
                        })
                        .inner
                        .clicked()
                    {
                        load = crate::files::destination(&files.path, "..");
                    }
                    if files.busy() && !editor.busy() {
                        if remote::tool(ui, "dismiss", "取消").clicked() {
                            files.cancel();
                            files.error = Some("已取消");
                        }
                    } else if ui
                        .add_enabled_ui(!busy, |ui| remote::tool(ui, "reload", "刷新"))
                        .inner
                        .clicked()
                    {
                        load = Some(files.path.clone());
                    }
                    if busy {
                        super::hold_content(ui);
                    }
                    let (path_width, upload) =
                        path_layout(ui.available_width(), ui.spacing().item_spacing.x);
                    if let Some(path) = path_bar(ui, files, session, show_hidden, path_width) {
                        load = Some(path);
                    }
                    if upload
                        && let Some(kind) =
                            ui.add_enabled_ui(uploadable, remote::upload_button).inner
                    {
                        menu = remote::Choice::Upload(files.path.clone(), kind);
                    }
                    if ui
                        .add_enabled_ui(
                            !busy && files.read_error.is_none() && editor.draft.is_none(),
                            |ui| remote::tool(ui, "search", "筛选本页文件名"),
                        )
                        .inner
                        .clicked()
                    {
                        if paged || !files.show_filter {
                            // On paged directories the field is already visible.
                            // Focus it without losing the partially typed filter.
                            files.show_filter = !paged;
                            ui.memory_mut(|m| m.request_focus(filter_id));
                        } else {
                            close_filter(ui, files, filter_id);
                        }
                    }
                    if remote::tool(ui, "path-history", "最近目录").clicked() {
                        files.history_only = true;
                        files.path_choice = None;
                        let path_id = ui.make_persistent_id(("remote_path", session));
                        ui.memory_mut(|m| m.request_focus(path_id));
                    }
                    let more = remote::tool(ui, "directory-menu", "更多操作");
                    egui::Popup::menu(&more)
                        .show(|ui| remote::menu(ui, &files.path, None, access, &mut menu));
                })
            });
        }
        if over_files && can_drop && t.transfer.accepts_drop(&files.path, false) {
            ui.painter().rect_stroke(
                drop_bounds,
                4.,
                egui::Stroke::new(1.5_f32, Tone::Path.ink(ui.visuals().dark_mode)),
                egui::StrokeKind::Inside,
            );
            let anchor = drop_bounds.center_bottom() - vec2(0., 20.);
            ui.ctx()
                .layer_painter(egui::LayerId::new(
                    egui::Order::Tooltip,
                    hidden.with("drop"),
                ))
                .text(
                    anchor,
                    egui::Align2::CENTER_CENTER,
                    l("松开上传"),
                    egui::FontId::proportional(13.),
                    Tone::Path.ink(ui.visuals().dark_mode),
                );
        }

        if let Some(reason) = files.error.take() {
            let tone = if reason == "已取消" {
                super::feedback::Tone::Warning
            } else {
                super::feedback::Tone::Failure
            };
            super::feedback::post(ui.ctx(), tone, reason);
        }
        let mut list_area = ui.available_rect_before_wrap();
        if !files.path.is_empty() {
            let mut reset_scroll = std::mem::take(&mut files.reset_scroll);
            if ui.is_enabled()
                && !busy
                && editor.draft.is_none()
                && ui.memory(|m| m.had_focus_last_frame(filter_id))
                && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Escape))
            {
                close_filter(ui, files, filter_id);
                reset_scroll = true;
            }
            if files.read_error.is_none() && (paged || files.show_filter) {
                let mut turn = None;
                let first = files.index > 0 && files.first_cached();
                let expired = files.expired();
                ui.add_enabled_ui(!busy && load.is_none() && editor.draft.is_none(), |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 4.;
                        let width = (ui.available_width() - if paged { 148. } else { 0. }).max(60.);
                        ui.allocate_ui_with_layout(
                            vec2(width, 28.),
                            egui::Layout::top_down(egui::Align::Min),
                            |ui| {
                                ui.set_width(width);
                                if super::search_input(
                                    ui,
                                    filter_id,
                                    &mut files.filter,
                                    l("筛选本页文件名"),
                                    "",
                                    28.,
                                    128,
                                )
                                .changed()
                                {
                                    files.selected = None;
                                    reset_scroll = true;
                                }
                            },
                        );
                        if !paged {
                            return;
                        }
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if expired {
                                if super::icon_button(
                                    ui,
                                    "reload",
                                    l("重新读取首页"),
                                    crate::ui::TOOL_BUTTON,
                                )
                                .clicked()
                                {
                                    load = Some(files.path.clone());
                                }
                            } else if ui
                                .add_enabled_ui(files.more(), |ui| {
                                    super::page_arrow(ui, false, l("下一页"))
                                })
                                .inner
                            {
                                turn = Some(true);
                            }
                            let range = files.cached_pages();
                            if let Some(dest) = super::pager::cached(
                                ui,
                                files.index,
                                range,
                                files.has_unread_pages(),
                            ) {
                                files.seek_cached(dest);
                                t.hints.reset();
                                reset_scroll = true;
                            }
                            if first {
                                if super::icon_button(
                                    ui,
                                    "reload",
                                    l("重新读取首页"),
                                    crate::ui::TOOL_BUTTON,
                                )
                                .clicked()
                                {
                                    load = Some(files.path.clone());
                                }
                            } else if ui
                                .add_enabled_ui(files.index > 0, |ui| {
                                    super::page_arrow(ui, true, l("上一页"))
                                })
                                .inner
                            {
                                turn = Some(false);
                            }
                        });
                    });
                });
                if let Some(forward) = turn {
                    files.turn(forward);
                    t.hints.reset();
                    busy = true;
                    reset_scroll = true;
                    ui.ctx().request_repaint();
                }
                if expired && files.error.is_none() {
                    ui.caption(l(crate::files::directory::EXPIRED));
                }
            }
            files.filter_page(show_hidden);
            let entries = files.matches.indices();
            let (folders, total) = files.summary;
            let summary = format!(
                "{}{} {} · {} {} · {}",
                if paged {
                    format!("{} · ", l("本页"))
                } else {
                    String::new()
                },
                entries.len() - folders,
                l("个文件"),
                folders,
                l("个目录"),
                total.map_or_else(|| "—".into(), file_size)
            );
            let permissions = ui.available_width() - FILE_GUTTER >= 259.;
            ui.separator();
            let sort = file_header(ui, permissions, files.order);
            ui.separator();
            list_area = ui.available_rect_before_wrap();
            list_area.max.y = list_area.max.y.min(ui.clip_rect().max.y);
            let mut footer = list_area;
            footer.min.y = (footer.max.y - 30.).max(footer.min.y);
            list_area.max.y = footer.min.y;
            if entries.is_empty() && !busy && files.read_error.is_none() && load.is_none() {
                let mut empty = ui.new_child(egui::UiBuilder::new().max_rect(list_area));
                empty.shrink_clip_rect(list_area);
                super::empty_notice(
                    &empty,
                    l(if files.entries.is_empty() {
                        "空目录"
                    } else {
                        "本页无匹配项"
                    }),
                );
            }
            let scroll = egui::ScrollArea::vertical()
                .auto_shrink([false, true])
                .id_salt(("sftp", session));
            let scroll = if reset_scroll {
                scroll.vertical_scroll_offset(0.)
            } else {
                scroll
            };
            super::theme::edge_scroll(ui, 4., |ui, content_width| {
                scroll
                    .min_scrolled_height(8.)
                    .max_height((list_area.height() - 3.).max(8.))
                    .show_rows(ui, 28., entries.len(), |ui, range| {
                        ui.set_width(content_width);
                        for &idx in &entries[range] {
                            let e = &files.entries[idx];
                            let path =
                                || format!("{}/{}", files.path.trim_end_matches('/'), e.name);
                            let selected = files.selected.as_ref() == Some(&e.name);
                            let (r, more) = file_row(ui, e, permissions, selected);
                            if can_drop
                                && (!busy || t.transfer.refreshing)
                                && load.is_none()
                                && dragging
                                && e.directory
                                && (t.transfer.available()
                                    || t.transfer.accepts_drop(&path(), false))
                                && drop_point.is_some_and(|point| {
                                    ui.clip_rect().contains(point)
                                        && r.rect.union(more.rect).contains(point)
                                })
                            {
                                drop_target = path();
                                ui.painter().rect_stroke(
                                    r.rect,
                                    4.,
                                    egui::Stroke::new(
                                        1_f32,
                                        Tone::Path.ink(ui.visuals().dark_mode),
                                    ),
                                    egui::StrokeKind::Inside,
                                );
                            }
                            if !busy && load.is_none() {
                                if r.clicked() || r.secondary_clicked() || more.clicked() {
                                    files.selected = Some(e.name.clone());
                                    if r.clicked() {
                                        r.request_focus();
                                    }
                                }
                                if r.double_clicked()
                                    || (r.has_focus() && ui.input(|i| i.key_pressed(Key::Enter)))
                                {
                                    if e.directory {
                                        load = Some(path());
                                    } else if e.kind() == crate::files::Node::Link {
                                        menu = remote::Choice::Resolve((*e).clone());
                                    } else if e.kind() != crate::files::Node::Regular {
                                        files.error = Some(crate::files::preview::UNSUPPORTED);
                                    } else {
                                        menu = remote::Choice::View(
                                            (*e).clone(),
                                            crate::files::preview::log::default_edit(
                                                e,
                                                access.is_some_and(|q| q.can_edit(&path())),
                                            ),
                                        );
                                    }
                                }
                                egui::Popup::menu(&more).show(|ui| {
                                    remote::menu(ui, &files.path, Some(e), access, &mut menu);
                                });
                                r.context_menu(|ui| {
                                    remote::menu(ui, &files.path, Some(e), access, &mut menu);
                                });
                            }
                        }
                    })
            });
            if let Some(column) = sort {
                files.sort_by(column);
                ui.ctx().request_repaint();
            }
            if !busy && load.is_none() {
                let rect = ui.available_rect_before_wrap().intersect(list_area);
                if rect.height() > 1. {
                    let blank = ui.interact(
                        rect,
                        ui.id().with(("empty_sftp", session)),
                        egui::Sense::click(),
                    );
                    blank.context_menu(|ui| {
                        remote::menu(ui, &files.path, None, access, &mut menu);
                    });
                }
            }
            if footer.height() >= 24. {
                ui.painter().hline(
                    footer.x_range(),
                    footer.top(),
                    ui.visuals().widgets.noninteractive.bg_stroke,
                );
                let mut bar = ui.new_child(
                    egui::UiBuilder::new()
                        .id_salt(("file_footer", session))
                        .max_rect(footer)
                        .layout(egui::Layout::right_to_left(egui::Align::Center)),
                );
                bar.spacing_mut().interact_size.y = footer.height();
                bar.spacing_mut().item_spacing.x = 3.;
                super::transfer::status(&mut bar, &mut t.transfer, false);
                if files.read_error.is_none() {
                    bar.add_space(6.);
                    bar.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        ui.add(
                            egui::Label::new(egui::RichText::new(&summary).weak().size(12.))
                                .truncate(),
                        );
                    });
                }
            }
            match menu {
                remote::Choice::None => {}
                remote::Choice::Resolve(e) => {
                    editor.result = None;
                    files.resolve(&self.runtime, ui.ctx(), p, &e);
                    busy = files.busy();
                }
                remote::Choice::Load(path) => {
                    editor.result = None;
                    load = Some(path);
                }
                remote::Choice::Edit(draft) if writable => {
                    editor.result = None;
                    if matches!(draft.kind, Kind::Rename | Kind::Remove | Kind::Permissions)
                        && draft.path().is_ok_and(|path| {
                            t.previews
                                .iter()
                                .any(|v| crate::files::preview::in_use(&path, &v.source.path))
                        })
                    {
                        files.error = Some("请先关闭对应的文件窗口。");
                    } else {
                        editor.draft = Some(draft);
                    }
                }
                remote::Choice::Upload(path, kind) if uploadable && load.is_none() => {
                    editor.result = None;
                    files.error = t.transfer.choose(ui.ctx(), path, kind).err();
                }
                remote::Choice::Download(entry) if writable => {
                    editor.result = None;
                    files.error = crate::files::receive::Draft::from_entry(&files.path, &entry)
                        .and_then(|d| t.transfer.destination(ui.ctx(), d))
                        .err();
                }
                remote::Choice::Edit(_)
                | remote::Choice::Download(_)
                | remote::Choice::Upload(..) => {}
                remote::Choice::View(entry, edit) => {
                    use crate::files::preview::{Preview, Source};
                    editor.result = None;
                    match Source::for_view(target_parent.as_deref().unwrap_or(&files.path), &entry)
                    {
                        Err(reason) => files.error = Some(reason),
                        Ok(source) => {
                            files.error = None;
                            if let Some(old) =
                                t.previews.iter_mut().find(|v| v.source.path == source.path)
                            {
                                if !old.protected()
                                    && (old.source.entry != source.entry || old.edit != edit)
                                {
                                    *old = Preview::new(source, edit);
                                    old.open(&self.runtime, ui.ctx(), p, files);
                                }
                                old.focus = true;
                            } else if slots >= 6 {
                                files.error = Some("请先关闭不使用的文件窗口。");
                            } else {
                                let mut v = Preview::new(source, edit);
                                v.open(&self.runtime, ui.ctx(), p, files);
                                t.previews.push(v);
                            }
                        }
                    }
                }
            }
        }
        if can_drop && editor.draft.is_none() && load.is_none() && over_files {
            let paths = ui.input(|i| {
                let drops = &i.raw.dropped_files;
                if drops.is_empty() {
                    return None;
                }
                drops
                    .iter()
                    .take(crate::upload::MAX_ROOTS + 1)
                    .map(|d| d.path.clone())
                    .collect::<Option<Vec<_>>>()
            });
            if let Some(paths) = paths {
                match t.transfer.gather(ui.ctx(), drop_target, false, paths) {
                    Ok(()) => self.notice.clear(),
                    Err(e) => super::feedback::post(ui.ctx(), super::feedback::Tone::Warning, e),
                }
            } else if ui.input(|i| i.raw.dropped_files.iter().any(|d| d.path.is_none())) {
                files.error = Some("无法读取本地文件信息，请检查路径和访问权限。");
            }
        } else if over_files && ui.input(|i| !i.raw.dropped_files.is_empty()) {
            super::feedback::session(
                ui.ctx(),
                session,
                super::feedback::Tone::Warning,
                if files.busy() || editor.busy() {
                    "正在处理文件，请稍候。"
                } else {
                    "目标目录已变化，请刷新后重新拖入。"
                },
            );
        }
        if !busy
            && load.is_none()
            && let Some(reason) = files.read_error
        {
            let empty = ui.new_child(egui::UiBuilder::new().max_rect(list_area));
            super::failure_notice(&empty, l(reason));
        }
        if (files.busy() || editor.busy()) && list_area.height() > 30. {
            let rect = list_area.intersect(ui.clip_rect());
            if files.path.is_empty() {
                if super::loading_content(
                    &mut ui.new_child(egui::UiBuilder::new().max_rect(rect)),
                    !editor.busy(),
                ) {
                    files.cancel();
                    files.error = Some("已取消");
                }
            } else {
                super::progress_line(ui, rect);
            }
        }
        // A failed refresh prevents changes in that directory, but a new
        // terminal path can still recover via the read-only browser.
        if load.is_none()
            && t.transfer.available()
            && editor.draft.is_none()
            && !busy
            && !dragging
            && (!files.path.is_empty() || files.read_error.is_some())
            && files.path_input == files.path
            && !files.editing_path
            && ui.is_enabled()
            && !egui::Popup::is_any_open(ui.ctx())
            && ui.ctx().memory(|m| m.top_modal_layer().is_none())
            && !ui.input(|i| i.pointer.any_down())
            && let Ok(parser) = t.screen.try_lock()
        {
            if let Some(path) =
                t.follow
                    .target(ui.ctx(), &parser, &p.user, &files.home, &files.path)
            {
                files.follow_path(&self.runtime, ui.ctx().clone(), p.clone(), path);
            }
        } else if let Some(path) = load {
            files.load(
                &self.runtime,
                ui.ctx().clone(),
                p.clone(),
                Default::default(),
                path,
            );
        }
        if self.notice == "请先处理当前传输任务。" && t.transfer.available() {
            self.notice.clear();
        }
    }
    pub(super) fn ssh_workspace(&mut self, ui: &mut Ui, p: Profile) {
        let mut terminal_clip = ui.clip_rect();
        let Some(session) = self.selected else { return };
        let status = self.terminals.get(&session).map(Terminal::status);
        let live = matches!(status, Some(Status::Interactive));
        let available = !self.terminals.get(&session).is_some_and(|t| {
            t.editor.draft.is_some() || t.metrics.processes.review.is_some() || t.transfer.waiting()
        }) && ui.is_enabled()
            && self.draft.is_none()
            && !self.library.open
            && self.shell.settings.is_none()
            && self.shell.tabs.delete.is_none()
            && self.shell.tabs.pending.is_none();
        // Only hide this session's transfer popover during an external drag.
        // The user needs the actual directory rows visible for the next drop.
        if available
            && pointer_for_drop(ui).is_some()
            && let Some(popup) = self.terminals.get(&session).and_then(|t| t.transfer.popup)
            && egui::Popup::is_id_open(ui.ctx(), popup)
        {
            egui::Popup::close_id(ui.ctx(), popup);
        }
        let enabled = available && !egui::Popup::is_any_open(ui.ctx());
        if live
            && let Some(identity) = self
                .terminals
                .get_mut(&session)
                .and_then(Terminal::file_identity)
                .cloned()
        {
            let width = ui.available_width();
            let parallel = width >= 1080.;
            let Some(terminal) = self.terminals.get_mut(&session) else {
                return;
            };
            let fold = ui.make_persistent_id(("remote_fold", session));
            let stored_fold =
                width >= SIDE_MIN && ui.data(|d| d.get_temp::<bool>(fold).unwrap_or_default());
            let workspace = ui.available_rect_before_wrap().intersect(ui.clip_rect());
            let hover = enabled
                && !terminal.editor.busy()
                && terminal.transfer.can_upload()
                && pointer_for_drop(ui).is_some_and(|pos| workspace.contains(pos));
            // Spring-open the file pane without changing the saved layout
            // on cancellation. A successful drop keeps its progress visible.
            let accepted = terminal.transfer.history.reveal_drop;
            let reveal = hover || accepted;
            // A previously visible monitor also lives behind the folded rail.
            // Do not let it push the target out from under a multi-file drop.
            let spring = stored_fold && (hover || (accepted && terminal.transfer.gathering()));
            if stored_fold && accepted && !spring {
                ui.data_mut(|d| d.insert_temp(fold, false));
            }
            let folded = stored_fold && !reveal;
            let visible = terminal.metrics.visible.get_or_insert(false);
            if enabled && crate::ui::shortcuts::Action::Monitor.take(ui.ctx()) {
                *visible = !*visible;
            }
            let monitor = *visible && !folded && !spring;
            let stacked = !parallel && monitor;
            let open = super::motion(ui, ui.id().with(("host_panel", session)), monitor);
            let panel_fill = if super::theme::reading::workspace_paper(ui) {
                egui::Color32::TRANSPARENT
            } else {
                ui.visuals().panel_fill
            };
            let show_panel = |app: &mut Self, ui: &mut Ui| {
                ui.multiply_opacity(0.3 + 0.7 * open);
                app.host_monitor(ui, &identity, if parallel { 12 } else { 5 });
            };
            if parallel && monitor {
                egui::SidePanel::right("ssh_monitor")
                    .resizable(false)
                    .exact_width((width * 0.28).round().clamp(310., 405.))
                    .frame(egui::Frame::new().inner_margin(1).fill(panel_fill))
                    .show_inside(ui, |ui| show_panel(self, ui));
            }
            let preferred_width = self.layout.files;
            let mut tools = |ui: &mut Ui| {
                ui.set_min_width(ui.available_width());
                if stacked {
                    let h = ui.available_height();
                    let reserve = 174.;
                    let height = (h * 0.44).min(h - reserve).max(56.);
                    egui::TopBottomPanel::bottom(egui::Id::new(("stacked_status", session)))
                        .exact_height(height)
                        .frame(egui::Frame::new().inner_margin(1).fill(panel_fill))
                        .show_inside(ui, |ui| show_panel(self, ui));
                }
                self.file_browser(ui, &identity, (width >= SIDE_MIN).then_some(fold));
            };
            if folded {
                egui::SidePanel::right(egui::Id::new(("ssh_folded", session)))
                    .resizable(false)
                    .exact_width(36.)
                    .frame(
                        egui::Frame::new()
                            .inner_margin(3)
                            .fill(super::theme::reading::rail(
                                super::theme::colors(ui).side,
                                super::theme::reading::workspace_paper(ui),
                            )),
                    )
                    .show_inside(ui, |ui| {
                        ui.vertical_centered(|ui| {
                            ui.spacing_mut().item_spacing.y = 4.;
                            ui.add_space(3.);
                            if fold_button(ui, true) {
                                ui.data_mut(|d| d.insert_temp(fold, false));
                                ui.ctx().request_repaint();
                            }
                            if let Some(t) = self.terminals.get_mut(&session) {
                                let path = t.browser.path.clone();
                                let ready = t.browser.read_error.is_none()
                                    && !t.browser.busy()
                                    && !path.is_empty();
                                ui.separator();
                                ui.add_enabled_ui(
                                    ready && !t.editor.busy() && t.transfer.can_upload(),
                                    |ui| {
                                        if let Some(kind) = remote::upload_button(ui) {
                                            t.browser.error = t
                                                .transfer
                                                .choose(ui.ctx(), path.clone(), kind)
                                                .err();
                                        }
                                    },
                                );
                                ui.add_enabled_ui(ready, |ui| {
                                    if super::remote::Rail::Copy
                                        .button(ui, l("复制路径"))
                                        .clicked()
                                    {
                                        ui.ctx().copy_text(path);
                                    }
                                });
                                ui.with_layout(
                                    egui::Layout::bottom_up(egui::Align::Center),
                                    |ui| {
                                        ui.add_space(6.);
                                        super::transfer::status(ui, &mut t.transfer, true);
                                    },
                                );
                            }
                        });
                    });
            } else if width >= SIDE_MIN {
                let limit = file_width_limit(ui.available_width());
                let preferred_width = if enabled {
                    file_drag(ui).unwrap_or(preferred_width)
                } else {
                    preferred_width
                };
                let pane = egui::SidePanel::right(super::layout::FILES)
                    .resizable(true)
                    .default_width(preferred_width)
                    .width_range(super::theme::FILES_MIN..=limit)
                    .frame(
                        egui::Frame::new()
                            .inner_margin(egui::Margin {
                                right: 4,
                                bottom: 0,
                                ..egui::Margin::same(9)
                            })
                            .fill(panel_fill),
                    )
                    .show_inside(ui, |ui| super::theme::pane_body(ui, tools));
                let width = pane.response.rect.width();
                // The terminal and its scroll area register their drag regions after
                // the side panel. Keep the whole resize handle out of both regions.
                let edge =
                    pane.response.rect.left() - ui.style().interaction.resize_grab_radius_side;
                terminal_clip.max.x = terminal_clip.right().min(edge);
                super::layout::Layout::remember(
                    ui.ctx(),
                    super::layout::FILES,
                    &mut self.layout.files,
                    width,
                    limit,
                );
            } else {
                // Reserve the entire pane before painting children. A child footer painted
                // outside the scroll area does not advance egui's parent cursor.
                crate::ui::theme::disclosure(l("文件"))
                    .id_salt((
                        if hover && !accepted {
                            "stacked_files_hover"
                        } else {
                            "stacked_files"
                        },
                        session,
                    ))
                    .open(reveal.then_some(true))
                    .default_open(true)
                    .show(ui, |ui| {
                        let h = stacked_height(ui.available_height(), stacked);
                        let (rect, _) = ui.allocate_exact_size(
                            vec2(ui.available_width(), h),
                            egui::Sense::hover(),
                        );
                        let mut pane = ui.new_child(egui::UiBuilder::new().max_rect(rect));
                        pane.shrink_clip_rect(rect);
                        tools(&mut pane);
                    });
                ui.separator();
            }
            if let Some(t) = self.terminals.get_mut(&session)
                && let Some(b) = t.transfer.live.iter_mut().find(|b| b.state.waiting())
            {
                super::transfer::conflict(ui.ctx(), &identity, &mut b.state);
            }
        }
        if let Some(t) = self.terminals.get_mut(&session)
            && t.editor.draft.is_some()
            && let Some(identity) = t.file_identity().cloned()
        {
            remote::dialog(
                ui.ctx(),
                &identity,
                &mut t.editor,
                &t.browser,
                &self.runtime,
            );
        }
        if status == Some(Status::Connecting) {
            if let Some(t) = self.terminals.get(&session) {
                let (_, cell) = terminal_font(ui, t.zoom.size());
                // Match the post-login PTY grid so the server does not need to
                // redraw the login banner as soon as its side panel appears.
                let mut size = ui.available_size();
                let width = size.x;
                let fold = ui.make_persistent_id(("remote_fold", session));
                if width >= SIDE_MIN {
                    if ui.data(|d| d.get_temp::<bool>(fold).unwrap_or_default()) {
                        size.x -= 36.;
                    } else {
                        let pane = self.layout.files;
                        size.x -= pane.clamp(super::theme::FILES_MIN, file_width_limit(size.x));
                    }
                }
                fit_terminal(ui, t, size, cell);
            }
            super::loading_content(ui, false);
            return;
        }
        if !live && self.terminals.get(&session).is_some_and(|t| t.was_live) {
            let area = ui.available_rect_before_wrap();
            let menu = egui::Id::new(("reconnect", session));
            let can_retry = available && ui.memory(|m| m.top_modal_layer().is_none());
            let direct = can_retry && enabled;
            let mut retry = direct && retry_enter(ui, session);
            if let Some(t) = self.terminals.get_mut(&session) {
                let scroll = egui::ScrollArea::vertical()
                    .id_salt(("offline", session))
                    .stick_to_bottom(true)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = 0.;
                        let _ = paint(ui, t, session, false, area.size());
                        offline_notice(ui, session, t.idle_closed(), direct, t.zoom.size())
                    });
                super::chrome::protect_scroll(ui.ctx(), &scroll);
                retry |= scroll.inner;
            }
            // Opening a fixed popup must capture the pointer. While it is open
            // only its own menu item may reconnect, never the page underneath.
            if can_retry && (enabled || egui::Popup::is_id_open(ui.ctx(), menu)) {
                let open =
                    ui.rect_contains_pointer(area) && ui.input(|i| i.pointer.secondary_clicked());
                egui::Popup::new(
                    menu,
                    ui.ctx().clone(),
                    egui::PopupAnchor::PointerFixed,
                    ui.layer_id(),
                )
                .open_memory(open.then_some(true.into()))
                .show(|ui| {
                    if super::menu_item(ui, "reload", l("重新连接")).clicked() {
                        retry = true;
                        ui.close();
                    }
                });
            }
            if retry {
                self.connect_terminal(ui.ctx(), p);
            }
            return;
        }
        if !live {
            let needs_password =
                !p.ssh_key_only() && status == Some(Status::Failed(crate::terminal::DENIED));
            let fingerprint = self
                .terminals
                .get_mut(&session)
                .and_then(|t| t.fingerprint(&p))
                .map(str::to_owned);
            let changed = status == Some(Status::Failed(crate::adapter::HOST_CHANGED));
            if enabled && !needs_password && fingerprint.is_none() && retry_enter(ui, session) {
                self.connect_terminal(ui.ctx(), p);
                return;
            }
            let bounds = ui.available_rect_before_wrap().shrink(12.);
            let (width, height) = if fingerprint.is_some() {
                (460., 200.)
            } else {
                (376., 140.)
            };
            let width = bounds.width().clamp(40., width);
            let top = bounds.top() + ((bounds.height() - height) * 0.42).max(0.);
            let rect = egui::Rect::from_min_size(
                egui::pos2(bounds.center().x - width * 0.5, top),
                vec2(width, bounds.bottom() - top),
            );
            ui.scope_builder(egui::UiBuilder::new().max_rect(rect), |ui| {
                ui.spacing_mut().item_spacing.y = 10.;
                ui.horizontal_wrapped(|ui| {
                    glyph(ui, "ssh", 16.);
                    ui.colored_label(
                        Tone::Host.ink(ui.visuals().dark_mode),
                        egui::RichText::new(format!("{}@{}", p.user, p.target())).monospace(),
                    );
                });
                if let Some(key) = fingerprint {
                    let can_review = enabled
                        && ui.memory(|m| m.top_modal_layer().is_none())
                        && self.shell.tabs.owner(session) == p.id
                        && self.book.profiles.contains(&p);
                    let choice = ui
                        .push_id(("ssh-host", session, &key), |ui| {
                            host_prompt(ui, &key, can_review)
                        })
                        .inner;
                    match choice {
                        Some(true) => {
                            if let Some(t) = self.terminals.get_mut(&session) {
                                t.trust_and_connect(&self.runtime, ui.ctx(), &p, &key);
                            }
                        }
                        Some(false) => {
                            self.terminals.remove(&session);
                        }
                        None => {}
                    }
                    return;
                }
                if let Some(Status::Failed(reason)) = status
                    && (!needs_password
                        || self
                            .terminals
                            .get(&session)
                            .is_some_and(|t| t.password_attempted))
                {
                    ui.colored_label(ui.visuals().error_fg_color, l(reason));
                }
                if changed
                    && enabled
                    && (self
                        .terminals
                        .get_mut(&session)
                        .is_some_and(|t| std::mem::take(&mut t.focus))
                        || secondary(ui, l("核对主机指纹")))
                {
                    self.connection_action(ui.ctx(), p.id, super::tabs::Action::Edit);
                    if let Some(draft) = self
                        .draft
                        .as_ref()
                        .filter(|d| d.id == p.id && d.driver == "ssh")
                    {
                        self.check
                            .begin_identity(draft, &self.runtime, ui.ctx(), true);
                    }
                    return;
                }
                if status == Some(Status::Failed(crate::terminal::UNTRUSTED))
                    && self.external.is_none()
                    && secondary(ui, l("核对主机指纹（系统 SSH）"))
                {
                    self.verify_host(ui.ctx(), p.clone());
                }
                if needs_password {
                    let focus = enabled
                        && self
                            .terminals
                            .get_mut(&session)
                            .is_some_and(|t| std::mem::take(&mut t.focus));
                    ui.push_id(("ssh_login", session), |ui| {
                        ui.horizontal_wrapped(|ui| {
                            ui.label(l("密码认证"));
                            let submit = ui
                                .scope(|ui| {
                                    ui.set_width(242_f32.min(ui.available_width()));
                                    super::check::login(ui, &mut self.secret, focus)
                                })
                                .inner;
                            if (primary(ui, l("登录")) || submit)
                                && enabled
                                && !self.secret.is_empty()
                            {
                                self.connect_terminal(ui.ctx(), p.clone());
                            }
                        });
                    });
                }
                if !needs_password {
                    ui.caption(l("按 Enter 重连"));
                }
            });
            return;
        }
        if let Some(t) = self.terminals.get_mut(&session) {
            let outer_clip = ui.clip_rect();
            ui.shrink_clip_rect(terminal_clip);
            t.focus |= console::bar(ui, session, &mut t.view, enabled);
            let viewport = ui.available_size();
            let bounds = ui.available_rect_before_wrap().intersect(ui.clip_rect());
            if enabled && live && pointer_for_drop(ui).is_some_and(|pt| bounds.contains(pt)) {
                let target = shell_directory(t, &p.user);
                let error = if !t
                    .transfer
                    .accepts_drop(target.as_deref().unwrap_or_default(), true)
                    || t.editor.busy()
                {
                    Some("请先处理当前传输任务。")
                } else if target.is_none() {
                    Some("请回到命令提示符后再拖入。")
                } else {
                    None
                };
                let ink = if error.is_some() {
                    super::theme::colors(ui).warn
                } else {
                    super::success(ui)
                };
                let text = error.map(|msg| l(msg).to_string()).unwrap_or_else(|| {
                    format!("{}  {}", l("上传至"), target.as_deref().unwrap_or_default())
                });
                let painter = ui
                    .ctx()
                    .layer_painter(egui::LayerId::new(
                        egui::Order::Tooltip,
                        ui.id().with("shell_upload"),
                    ))
                    .with_clip_rect(bounds);
                painter.rect_stroke(
                    bounds,
                    4.,
                    egui::Stroke::new(1.5_f32, ink),
                    egui::StrokeKind::Inside,
                );
                let label = painter.layout(
                    text,
                    egui::FontId::proportional(14.),
                    ink,
                    (bounds.width() - 56.).max(30.),
                );
                let box_rect =
                    egui::Rect::from_center_size(bounds.center(), label.size() + vec2(32., 20.));
                painter.rect_filled(box_rect, 7., ui.visuals().panel_fill);
                painter.rect_stroke(
                    box_rect,
                    7.,
                    egui::Stroke::new(1_f32, ink),
                    egui::StrokeKind::Inside,
                );
                painter.galley(box_rect.min + vec2(16., 10.), label, ink);
                if ui.input(|i| !i.raw.dropped_files.is_empty()) {
                    let paths = ui.input(|i| {
                        i.raw
                            .dropped_files
                            .iter()
                            .take(crate::upload::MAX_ROOTS + 1)
                            .map(|d| d.path.clone())
                            .collect::<Option<Vec<_>>>()
                    });
                    if let (None, Some(target), Some(paths)) = (error, target, paths) {
                        if let Err(e) = t.transfer.gather(ui.ctx(), target, true, paths) {
                            super::feedback::post(ui.ctx(), super::feedback::Tone::Warning, e);
                        }
                    } else {
                        super::feedback::post(
                            ui.ctx(),
                            super::feedback::Tone::Warning,
                            error.unwrap_or(crate::files::picker::FAILED),
                        );
                    }
                }
            }
            let terminal_scroll = egui::ScrollArea::both()
                .id_salt(("terminal", session))
                .show(ui, |ui| {
                    let warning = "仅在普通命令提示符下清屏。";
                    if !paint(ui, t, session, enabled, viewport) {
                        self.notice = "终端忙或连接已断开，未发送。".into();
                    } else if t.view.clear_blocked {
                        self.notice = warning.into();
                    } else if self.notice == warning
                        || self.notice == "终端忙或连接已断开，未发送。"
                            && ui.input(|i| !i.events.is_empty())
                    {
                        self.notice.clear();
                    }
                });
            super::chrome::protect_scroll(ui.ctx(), &terminal_scroll);
            ui.set_clip_rect(outer_clip);
        }
    }
}

pub(super) fn mode_text(mode: u32) -> String {
    "rwxrwxrwx"
        .chars()
        .enumerate()
        .map(|(i, c)| {
            let set = mode & (256 >> i) != 0;
            if i % 3 == 2 && mode & (0o4000 >> (i / 3)) != 0 {
                match (i, set) {
                    (8, true) => 't',
                    (8, false) => 'T',
                    (_, true) => 's',
                    _ => 'S',
                }
            } else if set {
                c
            } else {
                '-'
            }
        })
        .collect()
}
pub(super) fn file_size(n: u64) -> String {
    if n < 1024 {
        return format!("{n} B");
    }
    let mut v = n as f64;
    for unit in ["KiB", "MiB", "GiB", "TiB", "PiB", "EiB"] {
        v /= 1024.;
        if v < 1024. {
            return format!("{v:.1} {unit}");
        }
    }
    String::from("—")
}
// Reserve a fixed strip outside both the header and the row menu. A floating
// scrollbar can expand here without moving columns or stealing menu presses.
const FILE_GUTTER: f32 = 5.;
fn file_header(
    ui: &mut Ui,
    permissions: bool,
    order: crate::files::directory::Order,
) -> Option<crate::files::directory::Column> {
    use crate::files::directory::Column;
    let (header, _) = ui.allocate_exact_size(
        vec2((ui.available_width() - FILE_GUTTER).max(1.), 26.),
        egui::Sense::hover(),
    );
    ui.painter()
        .rect_filled(header, 0., ui.visuals().faint_bg_color);
    let font = egui::FontId::proportional(13.);
    let ink = ui.visuals().text_color();
    if permissions {
        ui.painter().text(
            header.right_center() - vec2(104., 0.),
            egui::Align2::RIGHT_CENTER,
            l("权限"),
            font.clone(),
            ink,
        );
    }
    let mut action = None;
    let split = header.right() - 96.;
    let name_end = if permissions {
        header.right() - 196.
    } else {
        split
    };
    for (column, title, bounds) in [
        (Column::Name, l("名称"), header.with_max_x(name_end)),
        (Column::Size, l("大小"), header.with_min_x(split)),
    ] {
        let hit = ui
            .interact(
                bounds,
                ui.id().with(("file_sort", title)),
                egui::Sense::click(),
            )
            .on_hover_cursor(egui::CursorIcon::PointingHand);
        hit.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, title));
        if hit.clicked() {
            action = Some(column);
        }
        let paint = ui.painter_at(bounds);
        super::icon_background(ui, &hit, bounds);
        let left = column == Column::Name;
        let (pos, anchor) = if left {
            (
                bounds.left_center() + vec2(6., 0.),
                egui::Align2::LEFT_CENTER,
            )
        } else {
            (
                bounds.right_center() - vec2(32., 0.),
                egui::Align2::RIGHT_CENTER,
            )
        };
        let title_rect = paint.text(pos, anchor, title, font.clone(), ink);
        let c = title_rect.right_center() + vec2(11., 0.);
        for down in [false, true] {
            let active = column == order.column;
            if active && down != order.descending {
                continue;
            }
            let d = if down { 1. } else { -1. };
            let tip = c + vec2(0., if active { 1.5 * d } else { 4. * d });
            let color = if active {
                ink
            } else {
                ui.visuals().weak_text_color()
            };
            paint.add(egui::Shape::line(
                vec![tip - vec2(3., 3. * d), tip, tip + vec2(3., -3. * d)],
                egui::Stroke::new(1.2_f32, color),
            ));
        }
    }
    action
}
fn close_filter(ui: &Ui, files: &mut crate::files::Browser, id: egui::Id) {
    ui.memory_mut(|m| m.surrender_focus(id));
    files.show_filter = false;
    files.filter.clear();
    files.reset_scroll = true;
}

pub(super) fn file_row(
    ui: &mut Ui,
    e: &crate::files::Entry,
    permissions: bool,
    selected: bool,
) -> (egui::Response, egui::Response) {
    let (rect, _) = ui.allocate_exact_size(
        vec2((ui.available_width() - FILE_GUTTER).max(1.), 28.),
        egui::Sense::hover(),
    );
    let id = ui.id().with(&e.name);
    let split = rect.right() - 28.;
    let r = ui.interact(rect.with_max_x(split), id, egui::Sense::click());
    let more = ui
        .interact(
            rect.with_min_x(split),
            id.with("more"),
            egui::Sense::click(),
        )
        .on_hover_text(l("操作"))
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    let paint = ui.painter_at(rect.expand2(vec2(0., 2.5)));
    super::theme::surface(
        ui,
        rect,
        &r,
        Some(&more),
        selected || r.context_menu_opened(),
        super::theme::RADIUS,
    );
    let start = rect.left_center() + vec2(6., 0.);
    remote::file_icon(
        ui,
        e,
        egui::Rect::from_center_size(start + vec2(8., 0.), vec2(16., 16.)),
    );
    let size = if e.kind() == crate::files::Node::Regular {
        e.size
    } else {
        None
    }
    .map_or_else(|| String::from("—"), file_size);
    let size_rect = paint.text(
        rect.right_center() - vec2(32., 0.),
        egui::Align2::RIGHT_CENTER,
        size,
        egui::FontId::proportional(12.),
        ui.visuals().text_color(),
    );
    // Give short size labels and missing permissions back to the filename.
    let mut name_end = size_rect.left();
    if permissions && let Some(mode) = e.mode {
        let mode_rect = paint.text(
            rect.right_center() - vec2(104., 0.),
            egui::Align2::RIGHT_CENTER,
            mode_text(mode),
            egui::FontId::monospace(12.),
            ui.visuals().weak_text_color(),
        );
        name_end = name_end.min(mode_rect.left());
    }
    let name_start = start.x + 24.;
    let name_width = (name_end - name_start - 8.).max(1.);
    let name = egui::WidgetText::from(egui::RichText::new(&e.name).size(13.)).into_galley(
        ui,
        Some(egui::TextWrapMode::Truncate),
        name_width,
        egui::TextStyle::Body,
    );
    r.widget_info(|| {
        egui::WidgetInfo::selected(
            egui::WidgetType::SelectableLabel,
            ui.is_enabled(),
            selected,
            &e.name,
        )
    });
    more.widget_info(|| {
        egui::WidgetInfo::labeled(
            egui::WidgetType::Button,
            ui.is_enabled(),
            format!("{} · {}", l("操作"), e.name),
        )
    });
    let r = if name.elided {
        r.on_hover_text(&e.name)
    } else {
        r
    };
    paint
        .with_clip_rect(
            rect.with_min_x(name_start)
                .with_max_x(name_start + name_width),
        )
        .galley(
            start + vec2(24., -name.size().y / 2.),
            name,
            ui.visuals().text_color(),
        );
    paint.hline(
        rect.x_range(),
        rect.bottom() + 2.,
        ui.visuals().widgets.noninteractive.bg_stroke,
    );
    super::icon_background(ui, &more, more.rect.shrink(2.));
    super::paint_glyph(
        ui,
        "more-actions",
        egui::Rect::from_center_size(more.rect.center(), vec2(18., 18.)),
    );
    (r.on_hover_cursor(egui::CursorIcon::PointingHand), more)
}
mod navigation;
mod paste;
mod position;

#[cfg(test)]
pub(super) fn input(event: &Event) -> Option<Vec<u8>> {
    terminal_input(event, false)
}
fn terminal_input(event: &Event, application: bool) -> Option<Vec<u8>> {
    if let Event::Key {
        key,
        pressed: true,
        modifiers,
        ..
    } = event
        && let Some(bytes) = navigation::key(*key, *modifiers, application)
    {
        return Some(bytes);
    }
    match event {
        Event::Text(s) if !s.chars().any(char::is_control) => Some(s.as_bytes().to_vec()),
        Event::Paste(s) if s.len() <= 4096 && !s.chars().any(char::is_control) => {
            Some(s.as_bytes().to_vec())
        }
        Event::Copy => Some(vec![3]),
        Event::Cut => Some(vec![24]),
        Event::Key {
            key,
            pressed: true,
            modifiers: m,
            ..
        } if !m.alt && !m.shift => {
            if m.ctrl {
                let ch = key.name().as_bytes().first().copied()?;
                return (key.name().len() == 1 && ch.is_ascii_alphabetic()).then(|| vec![ch & 31]);
            }
            Some(
                match key {
                    Key::Enter => "\r",
                    Key::Tab => "\t",
                    Key::Escape => "\x1b",
                    Key::Backspace => "\x7f",
                    // Both OpenSSH and Docker Exec advertise xterm-256color.
                    Key::F1 => "\x1bOP",
                    Key::F2 => "\x1bOQ",
                    Key::F3 => "\x1bOR",
                    Key::F4 => "\x1bOS",
                    Key::F5 => "\x1b[15~",
                    Key::F6 => "\x1b[17~",
                    Key::F7 => "\x1b[18~",
                    Key::F8 => "\x1b[19~",
                    Key::F9 => "\x1b[20~",
                    Key::F10 => "\x1b[21~",
                    Key::F11 => "\x1b[23~",
                    Key::F12 => "\x1b[24~",
                    _ => return None,
                }
                .as_bytes()
                .to_vec(),
            )
        }
        _ => None,
    }
}

fn color(value: vt100::Color, fallback: Color32, dark: bool) -> Color32 {
    match value {
        vt100::Color::Default => fallback,
        vt100::Color::Rgb(r, g, b) => Color32::from_rgb(r, g, b),
        vt100::Color::Idx(n) if n < 16 => {
            let rgb = if dark || n >= 8 {
                [
                    0x8c9198, 0xff7272, 0x70d195, 0xe9be73, 0x7eaaff, 0xc492df, 0x69caca, 0xeeeeee,
                ]
            } else {
                [
                    0x222222, 0xba332b, 0x15733c, 0x975d0c, 0x1b5eb4, 0x81429e, 0x057581, 0x808080,
                ]
            }[usize::from(n % 8)];
            Color32::from_rgb((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8)
        }
        vt100::Color::Idx(n) if n >= 232 => Color32::from_gray(8 + (n - 232) * 10),
        vt100::Color::Idx(n) => {
            let n = n - 16;
            let level = |v: u8| if v == 0 { 0 } else { 55 + 40 * v };
            Color32::from_rgb(level(n / 36), level(n / 6 % 6), level(n % 6))
        }
    }
}

fn luminance(c: Color32) -> f32 {
    static MAP: std::sync::LazyLock<[f32; 256]> = std::sync::LazyLock::new(|| {
        std::array::from_fn(|v| {
            let x = v as f32 / 255.;
            if x <= 0.04045 {
                x / 12.92
            } else {
                ((x + 0.055) / 1.055).powf(2.4)
            }
        })
    });
    0.2126 * MAP[c.r() as usize] + 0.7152 * MAP[c.g() as usize] + 0.0722 * MAP[c.b() as usize]
}
// Keep the ANSI hue when possible. Never rewrite terminal cells or copied bytes.
fn readable(fg: Color32, bg: Color32, dim: bool) -> Color32 {
    let b = luminance(bg) + 0.05;
    let adequate = |c| {
        let f = luminance(c) + 0.05;
        f.max(b) >= 4.5 * f.min(b)
    };
    let original = if dim { fg.lerp_to_gamma(bg, 0.22) } else { fg };
    if adequate(original) {
        return original;
    }
    let ink = if b > 0.229 {
        Color32::BLACK
    } else {
        Color32::WHITE
    };
    for amount in [0.2, 0.4, 0.55, 0.72, 0.9] {
        let candidate = original.lerp_to_gamma(ink, amount);
        if adequate(candidate) {
            return candidate;
        }
    }
    ink
}
type VisibleCells = Vec<(u16, u16, vt100::Cell)>;
type TtySnapshot = (
    VisibleCells,
    Option<(u16, u16)>,
    bool,
    (usize, usize),
    Vec<bool>,
);
fn terminal_font(ui: &Ui, size: f32) -> (egui::FontId, egui::Vec2) {
    let font = egui::FontId::monospace(size);
    let width = ui.fonts_mut(|f| f.glyph_width(&font, 'M')).max(1.);
    (font, vec2(width, (size * 20. / 14.).round()))
}

fn grid_size(size: egui::Vec2, cell: egui::Vec2) -> (u16, u16) {
    (
        ((size.y - 18.) / cell.y).floor().clamp(0., 180.) as u16,
        ((size.x - 24.) / cell.x).floor().clamp(0., 400.) as u16,
    )
}

pub(super) fn fit_pending(ui: &Ui, t: &Terminal, size: egui::Vec2) {
    let (_, cell) = terminal_font(ui, t.zoom.size());
    fit_terminal(ui, t, size, cell);
}

fn fit_terminal(ui: &Ui, t: &Terminal, size: egui::Vec2, cell: egui::Vec2) {
    // Layout probes and a minimized viewport are not remote resize events.
    if !size.is_finite()
        || !ui.is_visible()
        || ui.is_sizing_pass()
        || !ui.clip_rect().intersect(ui.max_rect()).is_positive()
        || ui.ctx().will_discard()
        || ui.input(|i| i.viewport().minimized == Some(true))
    {
        return;
    }
    let (rows, cols) = grid_size(size, cell);
    t.fit(rows, cols);
}

// Read the modifier attached to the wheel event, even if Ctrl was released in this frame.
// A zoom gesture must never reach scrollback, the input queue or a neighbouring tab.
fn wheel_zoom(zoom: &mut crate::terminal::view::Zoom, events: &[Event]) -> bool {
    let mut handled = false;
    for event in events {
        if let Event::MouseWheel {
            unit,
            delta,
            modifiers,
        } = event
            && modifiers.ctrl
            && delta.y != 0.
        {
            let steps = match unit {
                egui::MouseWheelUnit::Point => delta.y / 40.,
                egui::MouseWheelUnit::Line => delta.y,
                egui::MouseWheelUnit::Page => delta.y.signum(),
            };
            zoom.step(steps);
            handled = true;
        }
    }
    handled
}
fn snapshot(s: &vt100::Screen, focused: bool) -> TtySnapshot {
    let cursor = (!s.hide_cursor() && s.scrollback() == 0 && focused).then(|| s.cursor_position());
    let (rows, cols) = s.size();
    let plain = !s.alternate_screen();
    let mut cells = VisibleCells::new();
    // Scan from the right. EL can leave the active SGR background on
    // erased cells past the last name. Ignore that padding in shell output,
    // but keep explicit spaces, inner gaps, wide glyphs and full-screen fills.
    for row in (0..rows.get()).rev() {
        let mut trailing = plain;
        for col in (0..cols.get()).rev() {
            let Some(cell) = s.cell(row, col) else {
                continue;
            };
            if cell.has_contents() || cell.is_wide_continuation() || cell.inverse() {
                trailing = false;
            } else if trailing || cell.bgcolor() == vt100::Color::Default {
                continue;
            }
            cells.push((row, col, cell.clone()));
        }
    }
    cells.reverse();
    (
        cells,
        cursor,
        plain,
        crate::terminal::view::dimensions(s),
        (0..rows.get()).map(|row| s.row_wrapped(row)).collect(),
    )
}
// The second cell of a wide glyph carries no SGR attributes in vt100.
// Paint consecutive bands behind *all* glyphs so a neighbouring fill
// cannot erase an overhang or a fractional-pixel edge.
fn ansi_bands(cells: &VisibleCells, dark: bool, mut emit: impl FnMut(u16, u16, u16, Color32)) {
    let mut run = None;
    for &(row, col, ref c) in cells {
        if c.is_wide_continuation() {
            continue;
        }
        let bg = if c.inverse() {
            color(c.fgcolor(), Tone::Plain.shell(dark), dark)
        } else if c.bgcolor() != vt100::Color::Default {
            color(c.bgcolor(), Color32::TRANSPARENT, dark)
        } else {
            continue;
        };
        let end = col + 1 + u16::from(c.is_wide());
        if let Some((y, start, stop, ink)) = run {
            if y == row && stop == col && ink == bg {
                run = Some((y, start, end, ink));
                continue;
            }
            emit(y, start, stop, ink);
        }
        run = Some((row, col, end, bg));
    }
    if let Some((row, start, end, ink)) = run {
        emit(row, start, end, ink);
    }
}

// Keep the disconnect marker separate from server output, selection and search.
fn offline_notice(ui: &mut Ui, session: u64, idle: bool, enabled: bool, size: f32) -> bool {
    let (font, cell) = terminal_font(ui, size);
    let (_, rect) = ui.allocate_space(vec2(ui.available_width(), cell.y + 4.));
    let hit = ui.interact(
        rect,
        terminal_id(session).with("notice"),
        egui::Sense::click(),
    );
    let rect = rect.shrink2(vec2(12., 0.));
    let ink = ui.visuals().error_fg_color;
    let painter = ui.painter_at(rect);
    let label = if idle {
        "空闲已断开 · 按 Enter 或右键重连"
    } else {
        "连接已断开 · 按 Enter 或右键重连"
    };
    painter.text(
        rect.left_center(),
        egui::Align2::LEFT_CENTER,
        l(label),
        font,
        ink,
    );
    enabled
        && hit
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .clicked_by(egui::PointerButton::Primary)
}

fn editor_gutter(
    ui: &Ui,
    editor: Option<console::Editor>,
    view: &crate::terminal::view::View,
    width: f32,
) -> Option<super::viewer::ruling::Gutter> {
    if let Some(console::Editor::BusyBox { total, .. }) = editor
        && !view.hide_vi_numbers
    {
        return Some(super::viewer::ruling::Gutter::new(ui, total, false, width));
    }
    None
}

pub(super) fn paint(
    ui: &mut Ui,
    t: &mut Terminal,
    session: u64,
    enabled: bool,
    viewport: egui::Vec2,
) -> bool {
    let mut bounds = ui.available_size().floor();
    let live = t.status() == Status::Interactive;
    if t.was_live && !live {
        bounds.y = 0.;
    }
    let (_, r) = ui.allocate_space(bounds);
    let hit = if live {
        ui.interact(r, terminal_id(session), egui::Sense::click_and_drag())
            .on_hover_cursor(egui::CursorIcon::Text)
    } else {
        let hit = ui.interact(ui.clip_rect(), terminal_id(session), egui::Sense::click());
        if hit.clicked_by(egui::PointerButton::Primary) {
            hit.request_focus();
        }
        hit
    };
    let reviewing = t.view.paste.is_some();
    if reviewing {
        paste::show(ui, t, hit.id, live, enabled);
    }
    let active = !reviewing && enabled && live && !egui::Popup::is_any_open(ui.ctx());
    let zoomed = active && hit.hovered() && ui.input(|i| wheel_zoom(&mut t.zoom, &i.events));
    let (font, cell) = terminal_font(ui, t.zoom.size());
    let char_width = cell.x;
    let line_height = cell.y;
    if live {
        fit_terminal(ui, t, viewport, cell);
    }
    let commands = hit.id.with("commands");
    let choosing = active
        && !t.hints.items.is_empty()
        && super::controls::choosing_completion(ui, &hit, commands);
    if active && ((t.focus && !ui.ctx().wants_keyboard_input()) || hit.clicked() || choosing) {
        t.focus = false;
        hit.request_focus();
    }
    t.view.focused = hit.has_focus();
    let mut remote_wheel = std::collections::VecDeque::new();
    let mut move_cursor = None;
    if active || t.view.find.is_some() && ui.is_enabled() {
        if let Ok(mut parser) = t.screen.try_lock() {
            let screen = parser.screen();
            t.view.application_cursor = screen.application_cursor();
            t.view.alternate = screen.alternate_screen();
            let origin = r.min + vec2(t.view.text_inset + 12., 9.);
            if active
                && hit.has_focus()
                && hit.hovered()
                && !zoomed
                && !t.view.searching()
                && t.view.selection.is_none()
                && let Some(pos) = ui.input(|i| i.pointer.hover_pos())
            {
                remote_wheel = ui.input(|i| {
                    navigation::wheels(
                        screen,
                        !parser.callbacks().no_alt_scroll,
                        &i.events,
                        pos - origin,
                        cell,
                    )
                });
            }
            tty::display(&mut parser, |screen, pad| {
                // Resolve the click before pointer() dismisses a local selection.
                // Never interpret the end of a drag or a completion click as input.
                if active
                    && !t.local
                    && !choosing
                    && !zoomed
                    && hit.clicked_by(egui::PointerButton::Primary)
                    && !t.view.reading
                    && !t.view.searching()
                    && t.view.selection.is_none()
                    && t.view.frozen.is_none()
                    && let Some(pos) = hit.interact_pointer_pos()
                    && ui.input(|i| i.modifiers.is_none())
                    && position::distinct_click(&hit, pos, screen)
                {
                    move_cursor =
                        position::arrows(screen, pad, pos - origin, cell, t.view.input_origin);
                }
                console::pointer(ui, &hit, &mut t.view, origin, cell, screen)
            });
        }
        if hit.drag_started() && active {
            hit.request_focus();
        }
    }
    let mut copy_now = false;
    let mut ok = true;
    if !active || !hit.has_focus() || t.view.alternate {
        t.hints.reset();
    }
    let mut pending = Vec::new();
    let mut latest = move_cursor.is_some();
    if let Some(packet) = move_cursor {
        pending.push((None, packet));
    }
    let mut forwarded = false;
    if active && hit.has_focus() && !hit.gained_focus() {
        hit.ctx.memory_mut(|m| {
            m.set_focus_lock_filter(
                hit.id,
                egui::EventFilter {
                    tab: true,
                    horizontal_arrows: true,
                    vertical_arrows: true,
                    escape: true,
                },
            )
        });
        ui.input(|i| {
            for (index, event) in i.events.iter().enumerate() {
                if let Some((_, packet)) = remote_wheel.pop_front_if(|(at, _)| *at == index) {
                    pending.push((None, packet));
                    forwarded = true;
                    continue;
                }
                // Local shells implement their own Ctrl+L semantics.
                let shell_clear = t.local && matches!(event, Event::Key { key: Key::L, .. });
                if !shell_clear
                    && console::local_key(&mut t.view, event, i.modifiers, &mut copy_now)
                {
                    continue;
                }
                if let Some(packet) = terminal_input(event, t.view.application_cursor) {
                    latest = true;
                    let key = match event {
                        Event::Key { key, modifiers, .. } if modifiers.is_none() => Some(*key),
                        _ => None,
                    };
                    pending.push((key, packet));
                } else if let Event::Paste(text) = event {
                    paste::review(t, text);
                    break;
                }
            }
        });
    }
    if forwarded {
        // Consume only vertical scrolling, never a simultaneous horizontal gesture.
        ui.input_mut(|i| {
            i.raw_scroll_delta.y = 0.;
            i.smooth_scroll_delta.y = 0.;
        });
    }
    let delta = if !forwarded && hit.hovered() && !zoomed {
        ui.input(|i| {
            i.raw_scroll_delta.y.signum() * if i.raw_scroll_delta.y == 0. { 0. } else { 3. }
        })
    } else {
        0.
    };
    if active && delta != 0. && t.view.find.is_none() {
        hit.request_focus();
    }
    if copy_now {
        console::copy(&t.view, ui.ctx());
    }
    if latest || delta != 0. || hit.clicked() {
        t.view.clear_blocked = false;
    }
    if latest || hit.clicked() {
        t.view.resume();
    } else if delta != 0. {
        t.view.release();
    }
    // Route against the suggestions the user actually saw. Screen updates
    // and a temporarily locked parser must not intercept or drop history keys.
    for (key, packet) in pending {
        let bytes = t.hints.route(key, packet);
        if matches!(
            bytes.as_slice(),
            b"\r" | b"\n" | b"\x03" | b"\x04" | b"\x1a"
        ) || t.view.alternate
        {
            t.view.input_origin = None;
        } else if !t.local
            && t.view.input_origin.is_none()
            && bytes.first().is_some_and(|b| *b >= 32)
            && let Ok(parser) = t.screen.try_lock()
        {
            t.view.input_origin = position::input_origin(parser.screen());
        }
        if !bytes.is_empty() && !t.send(bytes) {
            ok = false;
            break;
        }
    }
    let Ok(mut parser) = t.screen.try_lock() else {
        ui.ctx().request_repaint();
        return ok;
    };
    let s = parser.screen_mut();
    if std::mem::take(&mut t.view.clear) {
        t.view.resume();
        t.hints.reset();
        t.view.input_origin = None;
        t.view.clear_blocked = !crate::terminal::view::clear(s);
    }
    if std::mem::take(&mut t.view.return_live) || latest {
        s.set_scrollback(0);
    } else if delta != 0. && !t.view.searching() {
        tty::scroll(&mut parser, delta as isize);
    }
    let s = parser.screen();
    t.view.reading = s.scrollback() > 0
        || t.view
            .frozen
            .as_ref()
            .is_some_and(|screen| screen.scrollback() > 0);
    let menu_open = hit.secondary_clicked() || hit.context_menu_opened();
    let editor = console::vi_screen(t.view.frozen.as_deref().unwrap_or(s));
    let can_clear =
        menu_open && !t.local && editor.is_none() && crate::terminal::view::can_clear(s);
    let numbers = editor_gutter(ui, editor, &t.view, viewport.x);
    let inset = numbers.map_or(0., |g| g.left - 12.);
    t.view.text_inset = inset;
    let frozen = t.view.searching() || t.view.selection.is_some();
    if frozen && t.view.frozen.is_none() {
        t.view.frozen = Some(tty::display(&mut parser, |s, _| Box::new(s.clone())));
    }
    let (cells, cursor, plain, (rows, cols), wrapped) = if frozen {
        drop(parser);
        t.view.update(delta as isize);
        let Some(screen) = t.view.frozen.as_deref() else {
            return ok;
        };
        snapshot(screen, false)
    } else {
        let result = tty::display(&mut parser, |s, pad| {
            let mut result = snapshot(s, active && hit.has_focus());
            if pad > 0 && active && hit.has_focus() && !s.hide_cursor() {
                let (r, c) = s.cursor_position();
                result.1 = Some((r + pad, c));
            }
            result
        });
        drop(parser);
        result
    };
    if live && (enabled || hit.context_menu_opened() || t.view.find.is_some()) {
        if let Some(cmd) = console::menu(
            &hit,
            &mut t.view,
            can_clear,
            editor,
            live && ui.is_enabled(),
        ) {
            t.hints.reset();
            ok &= t.send(cmd);
        }
        if active {
            console::tools(ui, &hit, &mut t.view, r.min + vec2(12. + inset, 9.), cell);
        }
    }
    let marks = t.view.marks();
    // Keep the temporary text and colours contiguous. Never cache terminal
    // output beyond the frame or apply shell heuristics to alternate screens.
    // ConPTY may flatten the alternate screen. A shell prompt shown inside
    // a file must never take over the editor's Tab, arrow keys or colours.
    let shell = plain && editor.is_none();
    let n = if shell { rows * cols } else { 0 };
    let mut lines = vec![b' '; n];
    let mut tones = vec![Tone::Plain; n];
    let mut prompts = Vec::with_capacity(if shell { rows } else { 0 });
    let mut last_col = 0;
    let mut last_row = 0;
    for &(row, col, ref cell) in &cells {
        last_col = last_col.max(col + if cell.is_wide() { 2 } else { 1 });
        last_row = last_row.max(row + 1);
        if shell && cell.has_contents() {
            let text = cell.contents();
            lines[row as usize * cols + col as usize] = if text.len() == 1 {
                text.as_bytes()[0]
            } else {
                0xff
            };
        }
    }
    for (line, colors) in lines.chunks_exact(cols).zip(tones.chunks_exact_mut(cols)) {
        prompts.push(!t.local && hints::color_line(line, colors));
    }
    if let Some((row, col)) =
        cursor.filter(|&(row, _)| !t.local && shell && usize::from(row) < rows)
    {
        let files = &t.browser;
        let start = usize::from(row) * cols;
        t.hints.complete(
            &lines[start..start + cols],
            col as usize,
            &files.path,
            files
                .entries
                .iter()
                .filter(|e| e.directory && !files.busy())
                .map(|e| e.name.as_str()),
        );
    } else {
        t.hints.reset();
    }
    let pos = |row: u16, col: u16| {
        r.min
            + vec2(
                12. + inset + f32::from(col) * char_width,
                9. + f32::from(row) * line_height,
            )
    };
    let (y, x) = cursor.unwrap_or_default();
    let extent = vec2(
        f32::from(last_col.max(x + 1)) * char_width + 24. + inset,
        f32::from(last_row.max(y + 1)) * line_height + 18.,
    );
    let r = egui::Rect::from_min_size(r.min, r.size().max(extent));
    if t.was_live && !live {
        ui.advance_cursor_after_rect(r);
    } else {
        ui.expand_to_include_rect(r);
    }
    let dark = ui.visuals().dark_mode;
    let painter = ui.painter_at(r);
    if let Some(f) = t.view.find.as_mut()
        && std::mem::take(&mut f.jump)
        && let Some(i) = marks.iter().position(|&m| m == 2)
    {
        ui.scroll_to_rect(
            egui::Rect::from_min_size(pos((i / cols) as u16, (i % cols) as u16), cell),
            None,
        );
    }
    let mut protected_bg = None;
    let paper = super::theme::reading::workspace_paper(ui);
    if paper && !plain {
        painter.rect_filled(painter.clip_rect(), 0., super::theme::colors(ui).bg);
    }
    if let (Some(gutter), Some(console::Editor::BusyBox { first, total })) = (numbers, editor) {
        let colors = super::theme::colors(ui);
        gutter.paint(&painter, r, colors.line);
        for row in 0..rows.saturating_sub(1).min(total - first + 1) {
            let line = egui::Rect::from_min_size(
                egui::pos2(r.left(), pos(row as u16, 0).y),
                vec2(gutter.left, cell.y),
            );
            gutter.label(&painter, line, (first + row).to_string(), colors.muted);
        }
    }
    if plain || editor.is_some() {
        // Stripe the viewport, not just the output. A clear screen keeps the
        // same rhythm. Wrapped rows share one band, prompts draw their own.
        // A wallpaper stays fixed to the viewport, behind all ANSI colors.
        let shades = super::theme::reading::stripes(ui, paper && plain);
        protected_bg = super::theme::reading::protected_background(ui, paper && plain, shades);
        let show_stripes = shades != [egui::Color32::TRANSPARENT; 2];
        let mut stripe = false;
        let clip = painter.clip_rect();
        for (row, &continues) in wrapped.iter().enumerate() {
            let prompt = prompts.get(row).copied().unwrap_or_default();
            let top = pos(row as u16, 0).y;
            if top >= clip.bottom() {
                break;
            }
            let shade = shades[usize::from(stripe)];
            if shade != egui::Color32::TRANSPARENT && !prompt && top + line_height > clip.top() {
                let band = egui::Rect::from_min_size(
                    egui::pos2(r.left() + 5. + inset, top),
                    vec2((r.width() - 7. - inset).max(1.), line_height),
                );
                painter.rect_filled(band, 0., shade);
            }
            if !continues {
                stripe = !stripe;
            }
        }
        for (row, &prompt) in prompts.iter().enumerate() {
            if prompt {
                let y = pos(row as u16, 0).y;
                super::theme::reading::prompt_band(
                    &painter,
                    r,
                    y,
                    line_height,
                    Tone::Host.ink(dark),
                    show_stripes,
                );
            }
        }
    }
    ansi_bands(&cells, dark, |row, start, end, ink| {
        let band = egui::Rect::from_min_max(pos(row, start), pos(row, end) + vec2(0., line_height));
        if painter.clip_rect().intersects(band) {
            painter.rect_filled(band, 0., ink);
        }
    });
    // Keep the current cell locatable even when the blinking caret is off
    // or the remote editor draws a reverse-video status line.
    if let Some((row, col)) = cursor {
        let span = 1 + u16::from(
            cells
                .binary_search_by_key(&(row, col), |(y, x, _)| (*y, *x))
                .is_ok_and(|i| cells[i].2.is_wide()),
        );
        let rect = egui::Rect::from_min_size(
            pos(row, col),
            vec2(char_width * f32::from(span), line_height),
        );
        let ink = super::theme::colors(ui).blue;
        painter.rect_filled(rect, 1., ink.gamma_multiply(0.16));
        painter.hline(
            rect.x_range(),
            rect.bottom() - 1.,
            egui::Stroke::new(1.5_f32, ink),
        );
    }
    for (row, mark_row) in marks.chunks_exact(cols).enumerate() {
        let mut col = 0;
        while col < cols {
            let mark = mark_row[col];
            let start = col;
            while col < cols && mark_row[col] == mark {
                col += 1;
            }
            if mark > 0 {
                painter.rect_filled(
                    egui::Rect::from_min_size(
                        pos(row as u16, start as u16),
                        vec2(char_width * (col - start) as f32, line_height),
                    ),
                    0.,
                    if mark == 3 && plain {
                        super::theme::text_selection(ui)
                    } else {
                        console::mark_colors(mark, dark).0
                    },
                );
            }
        }
    }
    // Keep only this frame's ASCII glyph layouts. Output colours and positions
    // still come from the individual VT cells, including full-screen editors.
    let mut underline = None;
    let pointer = hit
        .hover_pos()
        .map(|p| p - pos(0, 0))
        .filter(|p| p.x >= 0. && p.y >= 0.)
        .map(|p| ((p.y / line_height) as usize, (p.x / char_width) as usize))
        .filter(|&(y, x)| y < rows && x < cols)
        .map(|(y, x)| y * cols + x);
    for (range, url) in console::links(&lines, cols, &wrapped) {
        tones[range.clone()].fill(Tone::Path);
        if active && !hit.dragged() && pointer.is_some_and(|i| range.contains(&i)) {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            underline = Some(range);
            if hit.clicked_by(egui::PointerButton::Primary) {
                ui.ctx().open_url(egui::OpenUrl::new_tab(url.as_str()));
            }
        }
    }
    let mut glyphs: [Option<std::sync::Arc<egui::Galley>>; 128] = std::array::from_fn(|_| None);
    let clip = painter
        .clip_rect()
        .expand2(vec2(char_width * 2., line_height));
    let mut previous_ansi = None;
    for (row, col, c) in cells {
        let origin = pos(row, col);
        if c.is_wide_continuation() || !clip.contains(origin) {
            continue;
        }
        let fallback = if !shell || c.inverse() || c.bgcolor() != vt100::Color::Default {
            Tone::Plain
        } else {
            tones[row as usize * cols + col as usize]
        };
        let mut fg = color(c.fgcolor(), fallback.shell(dark), dark);
        let mut bg = color(c.bgcolor(), ui.visuals().panel_fill, dark);
        if c.inverse() {
            std::mem::swap(&mut fg, &mut bg);
        }
        let mark = marks
            .get(row as usize * cols + col as usize)
            .copied()
            .unwrap_or(0);
        if mark != 0 {
            fg = console::mark_colors(mark, dark).1;
        }
        let protected =
            protected_bg.is_some() && !c.inverse() && c.bgcolor() == vt100::Color::Default;
        if protected && let Some(guard) = protected_bg {
            bg = guard;
        }
        if mark == 0
            && (protected
                || c.fgcolor() != vt100::Color::Default
                || c.bgcolor() != vt100::Color::Default
                || c.inverse()
                || c.dim())
        {
            let key = (fg, bg, c.dim());
            fg = match previous_ansi {
                Some((prior, value)) if prior == key => value,
                _ => {
                    let value = readable(fg, bg, c.dim());
                    previous_ansi = Some((key, value));
                    value
                }
            };
        }
        if c.underline()
            || underline
                .as_ref()
                .is_some_and(|link| link.contains(&(row as usize * cols + col as usize)))
        {
            painter.hline(
                origin.x..=pos(row, col + 1 + u16::from(c.is_wide())).x,
                origin.y + line_height - 3.,
                egui::Stroke::new(1_f32, fg),
            );
        }
        if c.has_contents() && c.contents() != " " {
            let text = c.contents();
            let layout = || painter.layout_no_wrap(text.into(), font.clone(), Color32::PLACEHOLDER);
            let glyph = if text.len() == 1 {
                glyphs[text.as_bytes()[0] as usize]
                    .get_or_insert_with(layout)
                    .clone()
            } else {
                layout()
            };
            if c.bold() || (plain && matches!(fallback, Tone::Host) && prompts[row as usize]) {
                painter.galley(origin + vec2(0.6, 0.), glyph.clone(), fg);
            }
            painter.galley(origin, glyph, fg);
        }
    }
    if let Some((row, col)) = cursor {
        super::caret::paint(
            ui,
            hit.id,
            painter.clip_rect(),
            pos(row, col) + vec2(1., line_height * 0.5 - 1.),
            font.size + 1.,
            latest || hit.gained_focus(),
        );
    }
    if let Some((row, col)) = cursor
        && !t.hints.items.is_empty()
    {
        let anchor = pos(row, col);
        let bounds = ui.clip_rect().intersect(ui.ctx().content_rect());
        if bounds.contains(anchor) {
            let height = 8. + 30. * t.hints.items.len() as f32;
            let width = (bounds.width() - 12.).clamp(80., 360.);
            let left = anchor
                .x
                .min(bounds.right() - width - 10.)
                .max(bounds.left());
            let top = if anchor.y + line_height + 4. + height > bounds.bottom() {
                (anchor.y - height - 4.).max(bounds.top())
            } else {
                anchor.y + line_height + 2.
            };
            let mut picked = None;
            egui::Area::new(commands)
                .order(egui::Order::Foreground)
                .movable(false)
                .fixed_pos(egui::pos2(left, top))
                .show(ui.ctx(), |ui| {
                    super::theme::popup(ui).show(ui, |ui| {
                        ui.set_width(width);
                        ui.spacing_mut().item_spacing.y = 2.;
                        for (i, (name, description)) in t.hints.items.iter().enumerate() {
                            let dir = *description == "目录";
                            let detail = if dir {
                                l("目录")
                            } else if crate::locale::localize("密码") == "Password" {
                                "SSH"
                            } else {
                                description
                            };
                            // A delayed PTY echo can replace a candidate while
                            // the pointer is down. Never accept a different row.
                            let row = ui
                                .push_id((t.hints.prefix(), name), |ui| {
                                    super::styled_row(
                                        ui,
                                        if dir { "folder" } else { "ssh" },
                                        name,
                                        t.hints.selected == Some(i),
                                        28.,
                                        super::RowStyle::Completion,
                                        detail,
                                    )
                                })
                                .inner;
                            if row.clicked_by(egui::PointerButton::Primary) {
                                picked = Some(i);
                            }
                        }
                    });
                });
            if let Some(i) = picked
                && let Some(bytes) = t.hints.pick(i)
            {
                hit.request_focus();
                if !bytes.is_empty() {
                    ok &= t.send(bytes);
                }
            }
        }
    }
    ok
}

#[cfg(test)]
mod reconnect;

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn drop_does_not_reuse_old_pointer_or_rescale_logical_coordinates() {
        let stale = Some(egui::pos2(24., 35.));
        assert_eq!(drag_point(&[], stale, true), None);
        assert_eq!(drag_point(&[], stale, false), stale);
        for scale in [1., 1.25, 1.5, 2.] {
            let p = egui::pos2(975. / scale, 525. / scale);
            let moved = Event::PointerMoved(p);
            assert_eq!(
                drag_point(std::slice::from_ref(&moved), stale, true),
                Some(p)
            );
            assert_eq!(drag_point(&[moved, Event::PointerGone], stale, true), None);
        }
    }
    #[test]
    fn ctrl_wheel_only_scales_the_current_terminal() {
        let mut zoom = crate::terminal::view::Zoom::default();
        let other = crate::terminal::view::Zoom::default();
        let wheel = |y, ctrl, unit| Event::MouseWheel {
            unit,
            delta: vec2(0., y),
            modifiers: egui::Modifiers {
                ctrl,
                ..Default::default()
            },
        };
        use egui::MouseWheelUnit::{Line, Point};
        assert!(!wheel_zoom(&mut zoom, &[wheel(1., false, Line)]));
        assert_eq!(zoom.size(), 13.);
        assert!(wheel_zoom(&mut zoom, &[wheel(1., true, Line)]));
        assert_eq!(zoom.size(), 14.);
        assert_eq!(other.size(), 13.);
        assert!(wheel_zoom(
            &mut zoom,
            &[wheel(-20., true, Point), wheel(-20., true, Point)]
        ));
        assert_eq!(zoom.size(), 13.);
        assert!(input(&wheel(1., true, Line)).is_none());
        zoom.step(999.);
        assert_eq!(zoom.size(), 32.);
        zoom.step(-999.);
        assert_eq!(zoom.size(), 10.);
    }
    #[test]
    fn font_and_grid_scale_together() {
        let ctx = egui::Context::default();
        let _ = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let viewport = vec2(864., 818.);
                let mut previous = (181, 401);
                for size in [10., 13., 14., 20., 32.] {
                    let (font, cell) = terminal_font(ui, size);
                    let grid = grid_size(viewport, cell);
                    assert_eq!(font.size, size);
                    assert!(grid.0 < previous.0 && grid.1 < previous.1);
                    assert!(f32::from(grid.0) * cell.y <= viewport.y - 18.);
                    assert!(f32::from(grid.1) * cell.x <= viewport.x - 24.);
                    previous = grid;
                }
            });
        });
    }
    #[test]
    fn resizing_keeps_ansi_background_on_names_not_erased_padding() {
        let mut parser = vt100::Parser::default();
        parser.process(b"bin  \x1b[30;42m\x1b[Krocketmq-5.3.2\x1b[0m\r\n");
        parser.process("bin  \x1b[30;42m\x1b[K中文 \x1b[0m".as_bytes());
        assert!(
            parser
                .screen()
                .cell(0, 65)
                .is_some_and(|c| c.bgcolor() != vt100::Color::Default)
        );
        for width in [80u16, 136, 44, 92] {
            if let (Ok(h), Ok(w)) = (24u16.try_into(), width.try_into()) {
                parser.set_size(h, w);
            }
            let (cells, ..) = snapshot(parser.screen(), true);
            let last = |row| {
                cells
                    .iter()
                    .filter(|(y, _, _)| *y == row)
                    .map(|(_, x, _)| *x)
                    .max()
            };
            assert_eq!(last(0), Some(5 + "rocketmq-5.3.2".len() as u16 - 1));
            assert_eq!(last(1), Some(9));
        }
        parser.process(b"\x1b[?1049h\x1b[H\x1b[42m\x1b[K");
        let (cells, ..) = snapshot(parser.screen(), true);
        assert!(cells.iter().any(|(r, c, _)| *r == 0 && *c == 91));
    }
    #[test]
    fn ansi_wide_heading_covers_both_cells_and_stops_at_the_next_style() {
        let mut p = vt100::Parser::default();
        for screen in [b"\x1b[H".as_slice(), b"\x1b[?1049h\x1b[H"] {
            p.process(screen);
            for _ in 0..3 {
                p.process("\r\x1b[7m 进程号 USER\x1b[0m \x1b[44;4m中文\x1b[0m!".as_bytes());
                let (cells, ..) = snapshot(p.screen(), false);
                let mut bands = vec![];
                ansi_bands(&cells, false, |row, from, to, _| {
                    bands.push((row, from, to))
                });
                assert_eq!(bands, [(0, 0, 12), (0, 13, 17)]);
                assert_eq!(p.screen().cell(0, 17).map(vt100::Cell::contents), Some("!"));
            }
        }
    }
    #[test]
    fn full_screen_editor_uses_all_rows_and_columns() {
        assert_eq!(grid_size(vec2(864., 818.), vec2(8., 20.)), (40, 105));
        let mut p = vt100::Parser::default();
        if let (Ok(r), Ok(c)) = (40u16.try_into(), 105u16.try_into()) {
            p.set_size(r, c);
        }
        p.process(b"shell history\x1b[?1049h\x1b[40;103Hvim");
        let (cells, _, plain, dims, _) = snapshot(p.screen(), true);
        assert!(!plain);
        assert_eq!(dims, (40, 105));
        assert!(
            cells
                .iter()
                .any(|(row, col, c)| (*row, *col) == (39, 104) && c.contents() == "m")
        );
        assert!(!p.screen().contents().contains("history"));
        p.process(b"\x1b[?1049l");
        assert!(p.screen().contents().contains("shell history"));
    }
    #[test]
    fn terminal_contrast_includes_bright_white_truecolor_and_dim() {
        for bg in [
            Color32::WHITE,
            Color32::from_gray(30),
            Color32::from_rgb(78, 191, 187),
        ] {
            for fg in (0..=255)
                .map(|i| color(vt100::Color::Idx(i), bg, false))
                .chain([bg, Color32::from_rgb(240, 246, 250)])
            {
                for dim in [true, false] {
                    let f = luminance(readable(fg, bg, dim)) + 0.05;
                    let b = luminance(bg) + 0.05;
                    assert!(f.max(b) / f.min(b) >= 4.5);
                }
            }
        }
    }
    #[test]
    fn dismissing_file_filter_releases_focus_without_changing_directory() {
        let ctx = egui::Context::default();
        let mut files = crate::files::Browser::default();
        files.path = "/srv".into();
        files.show_filter = true;
        files.filter = "app".into();
        let _ = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let id = ui.make_persistent_id(("sftp-filter", 7_u64));
                ui.memory_mut(|m| m.request_focus(id));
                close_filter(ui, &mut files, id);
                assert!(!ui.memory(|m| m.has_focus(id)));
            });
        });
        assert!(!files.show_filter && files.filter.is_empty() && files.reset_scroll);
        assert_eq!(files.path, "/srv");
    }
    #[test]
    fn file_column_format() {
        assert_eq!(mode_text(0o100644), "rw-r--r--");
        assert_eq!(mode_text(0o41777), "rwxrwxrwt");
        assert_eq!(file_size(3072), "3.0 KiB");
        assert_eq!(file_size(1 << 40), "1.0 TiB");
    }
    #[test]
    fn paste_cannot_submit_or_inject_escapes() {
        for s in ["a\nb", "a\rb", "\x1b[2J", &"x".repeat(4097)] {
            assert!(input(&Event::Paste(s.into())).is_none());
        }
        assert_eq!(
            input(&Event::Paste("中文".into())),
            Some("中文".as_bytes().to_vec())
        );
    }
}

#[test]
fn stacked_file_pane_leaves_space_for_shell() {
    for h in [180., 320., 420., 600., 820.] {
        for status in [true, false] {
            assert!(stacked_height(h, status) + 92. <= h);
        }
    }
    for width in [600., 636., 739., 780., 900.] {
        assert!(file_width_limit(width) >= 270. && width - file_width_limit(width) >= 310.);
    }
}

#[test]
fn dragging_files_narrower_keeps_actual_toolbar_inside_panel() {
    for width in [
        super::theme::FILES_MIN,
        256.,
        super::theme::FILES_WIDTH,
        336.,
        450.,
    ] {
        let ctx = egui::Context::default();
        let mut files = crate::files::Browser::default();
        files.path_input = "/a/long/path/that/exceeds/the/visible/width".repeat(4);
        for frame in 0..6 {
            let _ = ctx.run(Default::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let pane = egui::SidePanel::right("test_files")
                        .default_width(width)
                        .width_range(super::theme::FILES_MIN..=450.)
                        .frame(egui::Frame::new().inner_margin(egui::Margin {
                            right: 4,
                            ..egui::Margin::same(9)
                        }))
                        .show_inside(ui, |ui| {
                            super::theme::pane_body(ui, |ui| {
                                let right = ui.max_rect().right();
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 4.;
                                    remote::tool(ui, "parent-dir", "上级目录");
                                    remote::tool(ui, "reload", "刷新");
                                    let (path_width, upload) =
                                        path_layout(ui.available_width(), 4.);
                                    path_bar(ui, &mut files, 11, true, path_width);
                                    if upload {
                                        remote::upload_button(ui);
                                    }
                                    remote::tool(ui, "search", "搜索");
                                    remote::tool(ui, "path-history", "最近目录");
                                    let last = remote::tool(ui, "directory-menu", "更多操作");
                                    assert!(
                                        (last.rect.right() - right).abs() < 0.1,
                                        "{width}: {:?} vs {right}",
                                        last.rect
                                    );
                                });
                                ui.set_min_width(520.);
                            })
                        });
                    assert!(
                        (pane.response.rect.width() - width).abs() < 0.1,
                        "frame {frame}: {width}"
                    );
                });
            });
        }
    }
}

#[cfg(test)]
#[test]
fn frame_probe_shell_and_files() -> Result<(), Box<dyn std::error::Error>> {
    // A current-thread runtime never polls the connection task here. The
    // parser receives only synthetic bytes, and the task is aborted on drop.
    let rt = tokio::runtime::Builder::new_current_thread().build()?;
    let mut t = Terminal::connect(
        &rt,
        egui::Context::default(),
        Profile::new("ssh"),
        Default::default(),
    );
    {
        let mut parser = t.screen.lock().map_err(|_| "parser")?;
        parser.set_size(36u16.try_into()?, 132u16.try_into()?);
        for i in 0..36 {
            parser.process(
                format!(
                    "\x1b[34m{i:03}\x1b[0m /var/log/demo.txt 中文混排 {} 23% 21ms\r\n",
                    "abcdefgh ".repeat(9)
                )
                .as_bytes(),
            );
        }
    }
    super::frame_tests::measure("terminal-132x36", |ui, _| {
        let available = ui.available_size();
        assert!(paint(ui, &mut t, 11, false, available));
    });
    {
        let mut parser = t.screen.lock().map_err(|_| "parser")?;
        parser.process(b"\x1b[2J\x1b[Huser@demo:~$ ");
    }
    super::frame_tests::measure("terminal-clear", |ui, _| {
        let available = ui.available_size();
        assert!(paint(ui, &mut t, 11, false, available));
    });
    let files: Vec<_> = (0..10_000).map(crate::files::Entry::fixture).collect();
    super::frame_tests::measure("sftp-scroll-10000", |ui, i| {
        ui.set_width(400.);
        ui.spacing_mut().item_spacing.y = 2.;
        egui::ScrollArea::vertical()
            .vertical_scroll_offset((i * 137 * 30) as f32)
            .show_rows(ui, 28., files.len(), |ui, range| {
                assert!(range.len() <= 26);
                for idx in range {
                    let _ = file_row(ui, &files[idx], true, idx == i * 137);
                }
            });
    });
    Ok(())
}

#[cfg(test)]
#[test]
#[ignore = "GPU row contrast gallery, FDSHELL_GLASS_PATH"]
fn terminal_clear_capture() -> Result<(), Box<dyn std::error::Error>> {
    let root = std::path::PathBuf::from(std::env::var("FDSHELL_GLASS_PATH")?);
    std::fs::create_dir_all(&root)?;
    let rt = tokio::runtime::Builder::new_current_thread().build()?;
    let mut t = Terminal::connect(
        &rt,
        egui::Context::default(),
        Profile::new("ssh"),
        Default::default(),
    );
    {
        let mut parser = t.screen.lock().map_err(|_| "parser")?;
        parser.set_size(24u16.try_into()?, 80u16.try_into()?);
    }
    for (mode, dark) in [("light", false), ("dark", true)] {
        let ctx = egui::Context::default();
        crate::apply_mono(&ctx, crate::desktop_fonts(), Default::default());
        super::theme::install(&ctx);
        ctx.set_theme(if dark {
            egui::Theme::Dark
        } else {
            egui::Theme::Light
        });
        let mut cap = super::test_frame::Capture::new(&rt, &ctx)?;
        {
            let mut parser = t.screen.lock().map_err(|_| "parser")?;
            parser.process(b"\x1b[2J\x1b[Huser@demo:~$ ");
        }
        for scale in [100, 125, 150, 175, 200] {
            let mut raw = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    vec2(560., 260.),
                )),
                ..Default::default()
            };
            raw.viewports
                .entry(egui::ViewportId::ROOT)
                .or_default()
                .native_pixels_per_point = Some(scale as f32 / 100.);
            let out = ctx.run(raw, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let size = ui.available_size();
                    paint(ui, &mut t, 101, false, size);
                });
            });
            let path = root.join(format!("terminal-clear-{mode}-{scale}.png"));
            cap.push(&ctx, &out, Some(&path))?;
            let pixels = image::open(path)?.into_rgb8();
            let mut rows = Vec::<u8>::new();
            for y in pixels.height() / 4..pixels.height() - pixels.height() / 10 {
                let red = pixels.get_pixel(pixels.width() / 2, y)[0];
                if rows.last().is_none_or(|prev| red.abs_diff(*prev) >= 10) {
                    rows.push(red);
                }
            }
            assert!(rows.len() >= 6, "{mode} {scale} {rows:?}");
        }
        for scale in [100, 125, 150, 175, 200] {
            let mut parser = t.screen.lock().map_err(|_| "parser")?;
            parser.process(b"\x1b[2J\x1b[H");
            parser.process("MiB Swap: 2048.0 total, 0.0 free\r\n\x1b[7m 进程号 USER    PR  NI   VIRT    RES   %CPU  %MEM COMMAND  \x1b[0m\r\n 2526295 demo    20   0  17.4g   2.4g    8.9   3.9 java\r\n\x1b[44;4m中文\x1b[0m 正常  \x1b[7m状态 运行中\x1b[0m".as_bytes());
            drop(parser);
            let mut raw = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    vec2(560., 120.),
                )),
                ..Default::default()
            };
            raw.viewports
                .entry(egui::ViewportId::ROOT)
                .or_default()
                .native_pixels_per_point = Some(scale as f32 / 100.);
            let out = ctx.run(raw, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    paint(ui, &mut t, 101, false, ui.available_size());
                });
            });
            let path = root.join(format!("terminal-wide-{mode}-{scale}.png"));
            cap.push(&ctx, &out, Some(&path))?;
            // A vertical gap through the header prevents a single unbroken
            // run across all three ideographs, even when the text is legible.
            let img = image::open(path)?.into_rgb8();
            let px = |n: u32| n * scale / 100;
            assert!(
                (px(34)..px(57)).any(|y| (px(25)..px(140)).all(|x| {
                    let r = img.get_pixel(x, y)[0];
                    if dark { r > 140 } else { r < 95 }
                })),
                "{mode} {scale}"
            );
        }
    }
    Ok(())
}
