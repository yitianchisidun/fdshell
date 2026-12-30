//! Compact session-local transfer feedback. Only a conflict interrupts the workflow.
use super::{Desktop, localize as l, secondary, ssh::file_size};
use crate::files::{
    receive::resume::Phase,
    send::{Batch, History, Queue, Transfer},
};
use crate::ui::theme::Caption as _;
use eframe::egui::{self, Ui};

fn fraction(bytes: u64, total: u64, done: usize, count: usize) -> f32 {
    if total > 0 {
        bytes as f32 / total as f32
    } else {
        done as f32 / count.max(1) as f32
    }
    .clamp(0., 1.)
}

#[cfg(test)]
fn progress(ui: &mut Ui, value: f32, color: egui::Color32, active: bool) {
    super::progress_track(ui, Some(value), color, active);
}
impl Desktop {
    pub(super) fn file_blocker(&self, id: u64) -> Option<&'static str> {
        let t = self.terminals.get(&id)?;
        if t.previews.iter().any(|v| v.edit || v.protected()) {
            Some("请先关闭对应的文件窗口。")
        } else if t.editor.busy() {
            Some("正在处理文件，请稍候。")
        } else if !t.transfer.available() {
            Some("正在传输，请先取消或等待完成。")
        } else {
            None
        }
    }
    pub(super) fn busy_upload(&mut self, id: u64) -> bool {
        let Some(reason) = self.file_blocker(id) else {
            return false;
        };
        if let Some(t) = self.terminals.get_mut(&id)
            && let Some(preview) = t.previews.iter_mut().find(|v| v.edit || v.protected())
        {
            preview.focus = true;
        }
        self.notice = reason.into();
        true
    }
}
fn panel_header(ui: &mut Ui, history: &mut History, state: &mut Transfer) {
    super::theme::control_row(ui, |ui| {
        ui.label(super::bold(l("文件传输"), 16.));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if super::close_button(ui).clicked() {
                ui.close();
            }
            if !history.rows.is_empty() && secondary(ui, l("清除已结束")) {
                history.rows.clear();
                history.filter = 0;
                if state.available() {
                    *state = Transfer::Idle;
                }
            }
        });
    });
}
fn path_line(ui: &mut Ui, path: &str) {
    ui.add(egui::Label::new(egui::RichText::new(path).monospace()).wrap());
}
pub(super) fn conflict(ctx: &egui::Context, p: &crate::Profile, state: &mut Transfer) {
    let Transfer::Sending { inbox, .. } = state else {
        return;
    };
    let Some(c) = inbox.pending.as_mut() else {
        return;
    };
    let mut choice = None;
    let result = super::modal(ctx, "upload_conflict").show(ctx, |ui| {
        ui.set_width(380_f32.min((ctx.content_rect().width() - 60.).max(200.)));
        ui.spacing_mut().item_spacing = egui::vec2(8., 10.);
        crate::ui::theme::dialog_label(ui, super::bold(l("文件已存在"), 17.));
        super::remote::target(ui, p, &c.path);
        if c.safe {
            crate::ui::theme::checkbox(ui, &mut c.apply, l("全部应用"));
        } else {
            ui.caption(l("目标类型或服务器不支持安全覆盖。"));
        }
        ui.separator();
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if c.safe && super::danger(ui, l("覆盖")) {
                choice = Some(true);
            }
            if secondary(ui, l("跳过")) {
                choice = Some(false);
            }
            if secondary(ui, l("取消")) {
                ui.close();
            }
        });
    });
    if let Some(value) = choice {
        if let Some(c) = inbox.pending.take() {
            let _ = c.answer.send((value, c.apply));
        }
    } else if crate::ui::theme::cancel_edit(&result) {
        state.cancel_transfer();
    }
}
struct Line<'a> {
    name: &'a str,
    directory: bool,
    path: &'a str,
    download: bool,
    label: &'a str,
    color: egui::Color32,
    detail: String,
}
#[derive(Default)]
struct Activity {
    fraction: Option<f32>,
    speed: Option<u64>,
    toggle: Option<(&'static str, &'static str)>,
    cancel: bool,
}
#[derive(Default)]
struct Actions {
    cancel: bool,
    toggle: bool,
}

fn task_line(ui: &mut Ui, line: Line<'_>, active: Option<Activity>) -> Actions {
    let mut actions = Actions::default();
    let running = active.as_ref().is_some_and(|a| a.fraction.is_some());
    let height = if running { 80. } else { 62. };
    let (rect, _) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), height),
        egui::Sense::hover(),
    );
    if !ui.is_rect_visible(rect) {
        return actions;
    }
    let p = ui.painter_at(rect);
    p.hline(
        rect.x_range(),
        rect.bottom() - 0.5,
        ui.visuals().widgets.noninteractive.bg_stroke,
    );
    let mid = rect.top() + 31.;
    let left = rect.left() + 40.;
    // Leave room for the overlay thumb at its widest hover size.
    let edge = rect.right() - ui.spacing().scroll.bar_width.max(8.) - 4.;
    let mut right = edge;
    if let Some(a) = &active {
        if a.cancel {
            let count = if a.toggle.is_some() { 2. } else { 1. };
            let controls = egui::Rect::from_min_size(
                egui::pos2(edge - count * 30., mid - 14.),
                egui::vec2(count * 30., 28.),
            );
            right = controls.left() - 6.;
            let mut slot = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(controls)
                    .layout(egui::Layout::left_to_right(egui::Align::Center)),
            );
            slot.spacing_mut().item_spacing.x = 2.;
            let mut action = |icon: &str, hint: &str| {
                let center = egui::pos2(slot.cursor().left() + 14., mid);
                slot.painter().circle_filled(
                    center,
                    10.,
                    slot.visuals().text_color().gamma_multiply(0.08),
                );
                super::icon_button(&mut slot, icon, hint, egui::Vec2::splat(28.)).clicked()
            };
            if let Some((icon, label)) = a.toggle {
                actions.toggle = action(icon, l(label));
            }
            actions.cancel = action(
                "dismiss",
                l(if line.download {
                    "取消下载"
                } else {
                    "取消上传"
                }),
            );
        }
        if let Some(value) = a.fraction {
            let y = rect.bottom() - 14.;
            let mut end = edge;
            if let Some(speed) = a.speed.filter(|_| rect.width() > 250.) {
                end = p
                    .text(
                        egui::pos2(edge, y),
                        egui::Align2::RIGHT_CENTER,
                        format!("{}/s", file_size(speed)),
                        egui::FontId::proportional(12.),
                        ui.visuals().weak_text_color(),
                    )
                    .left()
                    - 12.;
            }
            let area = egui::Rect::from_min_max(
                egui::pos2(left, y - 2.),
                egui::pos2(end.max(left + 4.), y + 2.),
            );
            let mut track = ui.new_child(egui::UiBuilder::new().max_rect(area));
            super::progress_track(&mut track, Some(value), line.color, false);
        }
    }
    super::file_mark::paint(
        ui,
        line.name,
        line.directory,
        egui::Rect::from_center_size(egui::pos2(rect.left() + 16., mid), egui::Vec2::splat(25.)),
    );
    let side = p.text(
        egui::pos2(right, mid - 11.),
        egui::Align2::RIGHT_CENTER,
        line.label,
        egui::FontId::proportional(12.),
        line.color,
    );
    let muted = ui.visuals().weak_text_color();
    let stats = p.text(
        egui::pos2(right, mid + 11.),
        egui::Align2::RIGHT_CENTER,
        if right - left < 190. {
            line.detail.split(" / ").next().unwrap_or_default()
        } else {
            &line.detail
        },
        egui::FontId::proportional(12.),
        muted,
    );
    let name_rect = egui::Rect::from_min_max(
        egui::pos2(left, mid - 22.),
        egui::pos2((side.left() - 9.).max(left), mid),
    );
    let mut place = |area, label| {
        ui.new_child(
            egui::UiBuilder::new()
                .max_rect(area)
                .layout(egui::Layout::left_to_right(egui::Align::Center)),
        )
        .add(label);
    };
    place(
        name_rect,
        egui::Label::new(super::bold(line.name, 14.))
            .truncate()
            .selectable(false),
    );
    let target = if line.download {
        std::path::Path::new(line.path)
            .parent()
            .and_then(|p| p.to_str())
            .unwrap_or(line.path)
    } else {
        line.path
    };
    let direction = if line.download { "↓" } else { "↑" };
    let dest = egui::Rect::from_min_max(
        egui::pos2(left, mid),
        egui::pos2((stats.left() - 9.).max(left), mid + 22.),
    );
    place(
        dest,
        egui::Label::new(
            egui::RichText::new(format!("{direction}  {target}"))
                .size(12.)
                .color(muted),
        )
        .truncate()
        .selectable(false),
    );
    actions
}
// Keep the heading and category switch fixed. Tasks and history share a
// single scroll owner so a wheel gesture cannot get stuck in an inner list.
fn list_height(window: f32) -> f32 {
    (window - 202.).clamp(98., 448.)
}

fn batch_header(ui: &mut Ui, count: usize) -> bool {
    let mut cancel = false;
    super::theme::control_row(ui, |ui| {
        ui.caption(format!("{} {}", count, l("项")));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            cancel = secondary(ui, l("取消本批上传"));
        });
    });
    cancel
}

fn task_rows(ui: &mut Ui, state: &mut Transfer, visible: &mut Vec<crate::files::send::Task>) {
    let download = state.downloading();
    match state {
        Transfer::Choosing(path, _) => {
            ui.caption(l("请在系统窗口中选择文件或文件夹。"));
            path_line(ui, path);
        }
        Transfer::Destination(..) | Transfer::Receive(_) => {
            ui.caption(l("选择下载目录"));
        }
        Transfer::Sending {
            path,
            tasks,
            control,
            ..
        } => {
            let phase = control.as_ref().map_or(Phase::Running, |c| c.state());
            let green = super::success(ui);
            let warn = super::theme::colors(ui).warn;
            // Rendering must not block SFTP progress. Keep the last row snapshot
            // for one frame if a worker is publishing its tick.
            match tasks.try_lock() {
                Ok(rows) => visible.clone_from(&rows),
                Err(std::sync::TryLockError::Poisoned(e)) => visible.clone_from(&e.into_inner()),
                Err(std::sync::TryLockError::WouldBlock) => ui.ctx().request_repaint(),
            }
            visible.retain(|t| !t.archived);
            let mut cancel = visible.len() > 1 && batch_header(ui, visible.len());
            for row in visible.iter() {
                let tick = row.tick;
                let (total, count) = tick.plan.unwrap_or((row.total, row.count));
                let started = tick.started;
                let active = phase == Phase::Running && started.is_some();
                let (label, color) = match phase {
                    Phase::Pausing => ("正在暂停", warn),
                    Phase::Paused => ("已暂停", warn),
                    Phase::Checking | Phase::Reading(_) => ("校验中", warn),
                    Phase::Running if !active => ("排队中", ui.visuals().weak_text_color()),
                    Phase::Running if download => ("下载中", green),
                    Phase::Running => ("上传中", green),
                };
                let value = fraction(tick.bytes, total, tick.done, count);
                let label = if active {
                    format!("{} · {:.0}%", l(label), (100. * value).floor().min(99.))
                } else {
                    l(label).to_owned()
                };
                let detail = if !active && started.is_none() {
                    file_size(total)
                } else if total == 0 {
                    format!("{} / {} {}", tick.done, count, l("项"))
                } else {
                    format!("{} / {}", file_size(tick.bytes), file_size(total))
                };
                let speed = started
                    .filter(|t| {
                        active && tick.bytes > tick.resumed_at && t.elapsed().as_secs_f64() >= 0.5
                    })
                    .map(|t| {
                        ((tick.bytes - tick.resumed_at) as f64 / t.elapsed().as_secs_f64()) as u64
                    });
                let toggle = match phase {
                    Phase::Paused => Some(("mqtt-play", "校验并继续")),
                    Phase::Reading(_) => Some(("mqtt-pause", "暂停下载")),
                    Phase::Running if control.is_some() && active => {
                        Some(("mqtt-pause", "暂停下载"))
                    }
                    _ => None,
                };
                let reply = task_line(
                    ui,
                    Line {
                        name: &row.name,
                        directory: row.directory,
                        path,
                        download,
                        label: &label,
                        color,
                        detail,
                    },
                    Some(Activity {
                        fraction: started.map(|_| value),
                        speed,
                        toggle,
                        cancel: visible.len() == 1,
                    }),
                );
                cancel |= reply.cancel;
                if reply.toggle
                    && let Some(c) = control
                {
                    if phase == Phase::Paused {
                        c.resume();
                    } else {
                        c.pause();
                    }
                }
                match phase {
                    Phase::Paused => {
                        ui.caption(l("下载暂停或连接中断，临时文件已保留。"));
                    }
                    Phase::Reading(verified) => {
                        ui.caption(l("服务器不支持摘要，正在回读并校验已下载部分。"));
                        ui.caption(format!(
                            "{} / {}",
                            file_size(verified),
                            file_size(tick.bytes)
                        ));
                    }
                    Phase::Checking => {
                        ui.caption(l("正在校验续传文件"));
                    }
                    _ => {}
                }
            }
            if cancel {
                state.cancel_transfer();
            }
        }
        _ => {}
    }
}
pub(super) fn notify(ctx: &egui::Context, state: &Transfer, session: u64) {
    use super::feedback::Tone;
    let Transfer::Finished {
        result,
        download,
        report,
        ..
    } = state
    else {
        return;
    };
    let (tone, label) = match result {
        Ok(()) if report.as_ref().is_some_and(|(_, tick)| tick.skipped > 0) => {
            (Tone::Warning, "有跳过项")
        }
        Ok(()) => (
            Tone::Success,
            if *download {
                "下载完成"
            } else {
                "上传完成"
            },
        ),
        Err("已取消") => (Tone::Warning, "已取消"),
        Err(_) => (
            Tone::Failure,
            if *download {
                "下载失败"
            } else {
                "上传失败"
            },
        ),
    };
    super::feedback::session(ctx, session, tone, label);
}

fn marker(ui: &Ui, r: &egui::Response, color: egui::Color32, active: bool) {
    let c = r.rect.right_top() + egui::vec2(-4., 5.);
    ui.painter().circle_filled(c, 4., ui.visuals().panel_fill);
    if active && let Some(t) = super::theme::phase(ui, r.rect) {
        let k = (t * std::f32::consts::TAU).sin();
        ui.painter()
            .circle_filled(c, 4.5 + k, color.gamma_multiply(0.22));
    }
    ui.painter().circle_filled(c, 2.6, color);
}
fn pending(ui: &mut Ui, batch: &mut Batch) {
    let state = &batch.state;
    let (path, label) = match state {
        Transfer::Gathering { path, .. } | Transfer::Review(path, ..) => (path, "排队中"),
        Transfer::Scanning(path, ..) => (path, "上传预检"),
        _ => {
            task_rows(ui, &mut batch.state, &mut batch.visible);
            return;
        }
    };
    let label = l(label);
    let count = batch.names.len();
    let mut cancel = count > 1 && batch_header(ui, count);
    if count == 0 {
        super::theme::control_row(ui, |ui| {
            ui.caption(label);
            cancel = super::icon_button(ui, "dismiss", l("取消上传"), super::TOOL_BUTTON).clicked();
        });
        path_line(ui, path);
    } else {
        for name in &batch.names {
            cancel |= task_line(
                ui,
                Line {
                    name,
                    directory: false,
                    path,
                    download: false,
                    label,
                    color: ui.visuals().weak_text_color(),
                    detail: String::new(),
                },
                Some(Activity {
                    cancel: count == 1,
                    ..Default::default()
                }),
            )
            .cancel;
        }
    }
    if cancel {
        batch.cancel_preflight();
    }
}

fn active_batches(ui: &mut Ui, queue: &mut Queue) {
    for b in queue.live.iter_mut().rev() {
        ui.push_id(b.id, |ui| pending(ui, b));
    }
}

fn contents(ui: &mut Ui, queue: &mut Queue, width: f32) {
    panel_header(ui, &mut queue.history, &mut queue.last);
    super::theme::segments(
        ui,
        &mut queue.history.filter,
        &["全部", "已完成", "失败", "已取消"].map(l),
    );
    let filter = queue.history.filter;
    let active = filter == 0 && !queue.available();
    let rows = queue
        .history
        .rows
        .iter()
        .any(|r| filter == 0 || category(r) == filter);
    if !active && !rows {
        empty(ui, width);
        return;
    }
    let newest = queue.live.back().map(|b| b.id);
    let height = list_height(ui.ctx().content_rect().height());
    // Size only the list. Resizing the parent here would reset its cursor
    // and paint the first task on top of the header.
    ui.scope(|ui| {
        ui.set_max_height(height);
        egui::ScrollArea::vertical()
            .id_salt(("transfer-list", filter, newest))
            .min_scrolled_height(0.)
            .max_height(height)
            .auto_shrink([false, true])
            .show(ui, |ui| {
                if active {
                    active_batches(ui, queue);
                }
                if rows {
                    history_list(ui, &queue.history, width);
                }
            });
    });
}

pub(super) fn status(ui: &mut Ui, queue: &mut Queue, compact: bool) {
    let state = queue
        .live
        .iter()
        .find(|b| b.state.waiting())
        .map_or_else(|| queue.front(), |b| &b.state);
    let history = &queue.history;
    let muted = ui.visuals().weak_text_color();
    let green = super::success(ui);
    let error = ui.visuals().error_fg_color;
    use super::{remote::Rail, theme};
    let mut percent = None;
    let (caption, color, active) = match state {
        Transfer::Sending {
            total,
            count,
            progress,
            inbox,
            ..
        } => {
            let tick = *progress.borrow();
            let (total, count) = tick.plan.unwrap_or((*total, *count));
            let n = (100. * fraction(tick.bytes, total, tick.done, count))
                .floor()
                .min(99.);
            if inbox.pending.is_some() {
                (
                    l("文件已存在").to_owned(),
                    ui.visuals().warn_fg_color,
                    false,
                )
            } else if tick.started.is_none() {
                (l("排队中").into(), muted, false)
            } else {
                percent = Some(n);
                (
                    format!(
                        "{} {n:.0}%",
                        l(if state.downloading() {
                            "下载"
                        } else {
                            "上传"
                        })
                    ),
                    green,
                    true,
                )
            }
        }
        Transfer::Finished { result, .. } => match result {
            Ok(()) if history.rows.front().is_some_and(|r| r.tick.skipped > 0) => {
                (l("有跳过项").into(), theme::colors(ui).warn, false)
            }
            Ok(()) => (
                l(if state.downloading() {
                    "下载完成"
                } else {
                    "上传完成"
                })
                .into(),
                green,
                false,
            ),
            Err("已取消") => (l("已取消").into(), theme::colors(ui).warn, false),
            Err(_) => (l("失败").into(), error, false),
        },
        Transfer::Idle => (l("文件传输").into(), muted, false),
        _ => (l("准备中").into(), green, true),
    };
    let batches = queue.live.len();
    let caption = if batches > 1 && !queue.waiting() {
        format!("{} · {batches}", l("传输任务"))
    } else {
        caption
    };
    let r = Rail::Transfer.button(ui, &caption);
    if !compact && !queue.waiting() {
        let text = if batches > 1 {
            Some(format!("×{batches}"))
        } else {
            percent.map(|n| format!("{n:.0}%"))
        };
        if let Some(text) = text {
            ui.colored_label(color, egui::RichText::new(text).size(theme::CAPTION));
        }
    }
    if !matches!(state, Transfer::Idle) {
        marker(ui, &r, color, active);
    }
    let screen = ui.ctx().content_rect();
    let width = (screen.width() - 52.).clamp(186., 432.);
    let id = egui::Popup::default_response_id(&r);
    queue.popup = Some(id);
    if queue.history.reveal_drop
        && !queue.gathering()
        && !ui.input(|i| !i.raw.hovered_files.is_empty() || !i.raw.dropped_files.is_empty())
    {
        queue.history.reveal_drop = false;
        if ui.is_enabled()
            && !queue.waiting()
            && !matches!(queue.front(), Transfer::Idle)
            && !egui::Popup::is_any_open(ui.ctx())
            && ui.ctx().memory(|m| m.top_modal_layer().is_none())
        {
            queue.history.filter = 0;
            egui::Popup::open_id(ui.ctx(), id);
        }
    }
    theme::anchored_panel(ui, egui::Popup::menu(&r), r.rect, width).show(|ui| {
        theme::panel_body(ui, width);
        contents(ui, queue, width);
    });
}

fn empty(ui: &mut Ui, width: f32) {
    use super::{remote::Rail, theme};
    let muted = ui.visuals().weak_text_color();
    let (bounds, _) = ui.allocate_exact_size(egui::vec2(width, 96.), egui::Sense::hover());
    let center = bounds.center();
    Rail::Transfer.paint(ui, center - egui::vec2(0., 13.), muted);
    ui.painter().text(
        center + egui::vec2(0., 13.),
        egui::Align2::CENTER_CENTER,
        l("暂无记录"),
        egui::FontId::proportional(theme::CAPTION),
        muted,
    );
}

fn category(row: &crate::files::send::Record) -> usize {
    match row.result {
        Ok(()) => 1,
        Err("已取消") => 3,
        Err(_) => 2,
    }
}

fn history_list(ui: &mut Ui, history: &History, width: f32) {
    use super::theme;
    let green = super::success(ui);
    let error = ui.visuals().error_fg_color;
    let warn = theme::colors(ui).warn;
    for row in history
        .rows
        .iter()
        .filter(|r| history.filter == 0 || category(r) == history.filter)
    {
        let (color, label) = match row.result {
            Ok(()) if row.tick.skipped > 0 => (warn, "有跳过项"),
            Ok(()) => (green, "已完成"),
            Err("已取消") => (warn, "已取消"),
            Err(_) => (error, "失败"),
        };
        let message = row.result.err().filter(|e| *e != "已取消");
        if message.is_none()
            && !ui.is_rect_visible(egui::Rect::from_min_size(
                ui.cursor().min,
                egui::vec2(width, 62.),
            ))
        {
            ui.allocate_space(egui::vec2(width, 62.));
            continue;
        }
        let detail = if row.tick.skipped > 0 {
            format!(
                "{} {} · {}",
                l("跳过"),
                row.tick.skipped,
                file_size(row.tick.bytes)
            )
        } else if row.directory {
            format!(
                "{} {} · {}",
                row.tick.done,
                l("项"),
                file_size(row.tick.bytes)
            )
        } else {
            file_size(row.tick.bytes)
        };
        task_line(
            ui,
            Line {
                name: &row.name,
                directory: row.directory,
                path: &row.path,
                download: row.download,
                label: l(label),
                color,
                detail,
            },
            None,
        );
        if let Some(e) = message {
            ui.colored_label(error, l(e));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{History, Queue, Transfer, egui};
    use crate::ui::{ops_lab::scene, test_frame::Capture};
    #[test]
    fn cancel_hit_target_is_inside_the_active_row() -> crate::ui::ops_lab::TestResult {
        use crate::ui::ops_lab::frame;
        let rt = tokio::runtime::Runtime::new()?;
        for download in [false, true] {
            let ctx = scene();
            let mut q = Queue::example(&rt, download);
            let mut show = |ui: &mut egui::Ui| {
                ui.set_width(432.);
                super::contents(ui, &mut q, 432.);
            };
            frame(&ctx, vec![], &mut show);
            let out = frame(&ctx, vec![], &mut show);
            let name = out
                .shapes
                .iter()
                .find_map(|s| match &s.shape {
                    egui::Shape::Text(t) if t.galley.text() == "map-20261230.tif" => {
                        Some(t.pos + t.galley.size() * 0.5)
                    }
                    _ => None,
                })
                .ok_or("name")?;
            let center = |label: &str| {
                out.shapes
                    .iter()
                    .find_map(|s| match &s.shape {
                        egui::Shape::Text(t) if t.galley.text() == super::l(label) => {
                            Some(t.pos.y + t.galley.size().y * 0.5)
                        }
                        _ => None,
                    })
                    .ok_or("missing segmented control or title")
            };
            let tabs = center("全部")?;
            assert!(name.y > tabs + 22. && tabs > center("文件传输")? + 20.);
            let pos = out
                .shapes
                .iter()
                .filter_map(|s| match &s.shape {
                    egui::Shape::Circle(c)
                        if (c.radius - 10.).abs() < 0.1
                            && (c.center.y - name.y - 11.).abs() < 2. =>
                    {
                        Some(c.center)
                    }
                    _ => None,
                })
                .max_by(|a, b| a.x.total_cmp(&b.x))
                .ok_or("missing cancel target")?;
            frame(&ctx, vec![egui::Event::PointerMoved(pos)], &mut show);
            for pressed in [true, false] {
                frame(
                    &ctx,
                    vec![egui::Event::PointerButton {
                        pos,
                        pressed,
                        button: egui::PointerButton::Primary,
                        modifiers: Default::default(),
                    }],
                    &mut show,
                );
            }
            assert!(matches!(
                q.front(),
                Transfer::Finished {
                    result: Err("已取消"),
                    ..
                }
            ));
            q.archive();
            assert!(q.available() && q.history.rows.len() == 1);
        }
        Ok(())
    }

    #[test]
    fn transfer_action_frames() -> crate::ui::ops_lab::TestResult {
        use super::l;
        let root = std::env::var_os("FDSHELL_PICKER_PREVIEW").map(std::path::PathBuf::from);
        let rt = tokio::runtime::Runtime::new()?;
        for (mode, name, scale) in [
            (egui::Theme::Light, "light", 1.25),
            (egui::Theme::Dark, "dark", 1.5),
        ] {
            let ctx = scene();
            ctx.set_theme(mode);
            ctx.set_pixels_per_point(scale);
            let mut cap = root.as_ref().map(|_| Capture::new(&rt, &ctx)).transpose()?;
            for f in 0..15 {
                let download = (5..10).contains(&f);
                let mixed = f >= 10;
                let status = l(if download { "下载中" } else { "上传中" });
                let out = ctx.run(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(532., if mixed { 410. } else { 330. }),
                        )),
                        ..Default::default()
                    },
                    |ctx| {
                        egui::CentralPanel::default().show(ctx, |ui| {
                            crate::ui::theme::popup(ui).inner_margin(14).show(ui, |ui| {
                                crate::ui::theme::panel_body(ui, 432.);
                                let mut q = Queue::example(&rt, download);
                                if mixed {
                                    q.history = samples();
                                    q.history.rows.truncate(2);
                                    q.history.rows.pop_front();
                                }
                                super::contents(ui, &mut q, 432.);
                            });
                        });
                    },
                );
                if f % 5 == 4 {
                    let pos = |label: &str| {
                        out.shapes.iter().find_map(|s| match &s.shape {
                            egui::Shape::Text(t) if t.galley.text() == label => Some(t.pos),
                            _ => None,
                        })
                    };
                    for label in ["文件传输", "全部", "已完成", "失败", "已取消"] {
                        assert!(pos(l(label)).is_some(), "{label}");
                    }
                    let left = pos("map-20261230.tif").ok_or("filename")?;
                    if mixed {
                        assert!(pos(l("清除已结束")).is_some());
                        assert!(pos("log-1.txt").ok_or("history row")?.y > left.y + 72.);
                    }
                    let right = pos(&format!("{status} · 7%")).ok_or("status")?;
                    assert!((left.y - right.y).abs() <= 3.);
                    assert!(left.x + 130. < right.x);
                    assert_eq!(out.shapes.iter().filter(|s|matches!(&s.shape,egui::Shape::Text(t) if t.galley.text().contains("619.0 MiB"))).count(),1);
                }
                if let (Some(root), Some(cap)) = (&root, &mut cap) {
                    let path = root.join(format!("transfer-{name}-{f}.png"));
                    cap.push(&ctx, &out, (f % 5 == 4).then_some(path.as_path()))?;
                }
            }
        }
        Ok(())
    }

    fn samples() -> History {
        let rows = (0..128)
            .map(|i| crate::files::send::Record {
                name: format!("log-{i}.txt"),
                path: "/tmp".into(),
                directory: i % 5 == 0,
                download: i % 2 == 0,
                tick: crate::files::send::Tick {
                    bytes: 32000,
                    done: 1,
                    ..Default::default()
                },
                result: if i % 7 == 0 { Err("已取消") } else { Ok(()) },
            })
            .collect();
        History {
            rows,
            ..Default::default()
        }
    }
    #[test]
    fn frame_probe_transfers() {
        let history = samples();
        super::super::frame_tests::measure("transfer-128", |ui, i| {
            ui.set_width(392.);
            super::progress(ui, (i % 60) as f32 / 60., super::super::success(ui), true);
            super::history_list(ui, &history, 392.);
        });
    }

    fn completed() -> Transfer {
        Transfer::Finished {
            path: "/tmp".into(),
            result: Ok(()),
            attempted: true,
            report: None,
            download: false,
        }
    }

    #[test]
    fn transfer_drop_opens_once_after_gathering() {
        let ctx = scene();
        let mut q = Queue::default();
        assert!(
            q.gather(&ctx, "/tmp".into(), false, vec!["log.txt".into()])
                .is_ok()
        );
        let frame = |q: &mut Queue| {
            let _ = ctx.run(Default::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| super::status(ui, q, false));
            });
            egui::Popup::is_any_open(&ctx)
        };
        assert!(!frame(&mut q));
        assert!(q.history.reveal_drop);
        q.live.clear();
        q.last = completed();
        assert!(frame(&mut q));
        assert!(!q.history.reveal_drop);
        assert_eq!(q.history.filter, 0);
        egui::Popup::close_all(&ctx);
        assert!(!frame(&mut q));
    }

    #[test]
    #[ignore = "isolated GPU capture directory"]
    fn transfer_gallery() -> Result<(), Box<dyn std::error::Error>> {
        use egui::{Pos2, Rect, pos2, vec2};
        crate::locale::Language::Simplified.activate();
        let dir = std::path::PathBuf::from(
            std::env::var_os("FDSHELL_READING_SHOTS").ok_or("capture path")?,
        );
        let rt = tokio::runtime::Runtime::new()?;
        for (mode, scale, label) in [
            (egui::Theme::Light, 1.25, "light"),
            (egui::Theme::Dark, 1.5, "dark"),
        ] {
            let ctx = scene();
            ctx.set_theme(mode);
            let mut cap = Capture::new(&rt, &ctx)?;
            let mut q = Queue::default();
            q.last = completed();
            q.history = samples();
            q.history.reveal_drop = true;
            let mut empty_filter = None;
            for (i, (filter, case)) in [
                (0, "all"),
                (2, "failed"),
                (3, "cancelled"),
                (1, "one"),
                (0, "clear"),
            ]
            .into_iter()
            .enumerate()
            {
                q.history.filter = filter;
                if i == 3 {
                    q.history.rows.truncate(2);
                }
                if i == 4 {
                    q.history.rows.clear();
                    q.last = Transfer::Idle;
                }
                let path = dir.join(format!("transfer-{label}-{case}.png"));
                for f in 0..6 {
                    let mut input = egui::RawInput {
                        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(742., 480.))),
                        time: Some((i * 6 + f) as f64 / 10.),
                        ..Default::default()
                    };
                    input
                        .viewports
                        .entry(egui::ViewportId::ROOT)
                        .or_default()
                        .native_pixels_per_point = Some(scale);
                    let out = ctx.run(input, |ctx| {
                        egui::CentralPanel::default().show(ctx, |ui| {
                            for (n, name) in [
                                ".ssh",
                                ".bash_history",
                                ".editorconfig",
                                ".gitignore",
                                ".lesshst",
                                ".mysql_history",
                                ".viminfo",
                                "server.log.2026122900",
                                "server.log.1.gz",
                                "example-webserver",
                                "libssl.so.3",
                                "nginx.conf",
                                "authorized_keys",
                                "compose.yaml",
                                "app.sql",
                                "archive.tar.zst",
                                "deploy.sh",
                                "Cargo.toml",
                            ]
                            .iter()
                            .enumerate()
                            {
                                let pos = pos2(24., 18. + n as f32 * 26.);
                                crate::ui::file_mark::paint_entry(
                                    ui,
                                    name,
                                    n == 0,
                                    n == 9,
                                    Rect::from_center_size(pos, vec2(16., 16.)),
                                );
                                ui.painter().text(
                                    pos + vec2(18., 0.),
                                    egui::Align2::LEFT_CENTER,
                                    name,
                                    egui::FontId::proportional(14.),
                                    ui.visuals().text_color(),
                                );
                            }
                            ui.with_layout(egui::Layout::bottom_up(egui::Align::Max), |ui| {
                                super::status(ui, &mut q, false)
                            });
                        });
                    });
                    cap.push(&ctx, &out, (f == 5).then_some(path.as_path()))?;
                }
                assert!(egui::Popup::is_any_open(&ctx));
                if matches!(case, "failed" | "clear") {
                    // Switching from a full list must paint the same empty body
                    // as clearing history, with no remnants of the scrollbar.
                    let img = image::open(&path)?.to_rgb8();
                    let px = |n: f32| (n * scale).round() as u32;
                    let body =
                        image::imageops::crop_imm(&img, px(284.), px(323.), px(438.), px(100.))
                            .to_image();
                    if case == "failed" {
                        empty_filter = Some(body);
                    } else {
                        assert!(
                            empty_filter.as_ref() == Some(&body),
                            "empty body changed: {label}"
                        );
                    }
                }
            }
        }
        Ok(())
    }
    use super::fraction;
    #[test]
    fn lists_fit_short_workspaces() {
        for height in [480., 540., 720., 1080.] {
            let list = super::list_height(height);
            assert!(list >= 124. && list + 202. <= height);
        }
    }
    #[test]
    fn progress_is_bounded_even_for_empty_directories() {
        assert_eq!(fraction(0, 0, 0, 0), 0.);
        assert_eq!(fraction(0, 0, 1, 4), 0.25);
        assert_eq!(fraction(2048, 4096, 1, 5), 0.5);
        assert_eq!(fraction(12, 10, 1, 1), 1.);
    }
}
