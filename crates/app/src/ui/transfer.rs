//! Compact session-local transfer feedback. Only a conflict interrupts the workflow.
use super::{Desktop, localize as l, secondary, ssh::file_size};
use crate::files::send::{History, Transfer};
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

fn progress(ui: &mut Ui, value: f32, color: egui::Color32, active: bool) {
    let width = ui.available_width();
    let (track, _) = ui.allocate_exact_size(egui::vec2(width, 4.), egui::Sense::hover());
    ui.painter().rect_filled(
        track,
        2.,
        ui.visuals().widgets.noninteractive.bg_stroke.color,
    );
    let fill = egui::Rect::from_min_size(track.min, egui::vec2((width * value).max(3.), 4.));
    ui.painter().rect_filled(fill, 2., color);
    if active && let Some(t) = super::theme::phase(ui, track) {
        let w = (fill.width() * 0.28).min(40.);
        let pulse = egui::Rect::from_min_size(
            fill.min + egui::vec2((fill.width() + w) * t - w, 0.),
            egui::vec2(w, 4.),
        );
        ui.painter().rect_filled(
            pulse.intersect(fill),
            2.,
            egui::Color32::from_white_alpha(120),
        );
    }
}
impl Desktop {
    pub(super) fn upload_menu(&mut self, ui: &mut Ui) {
        let mut active = 0usize;
        let mut sum = 0.;
        let mut failed = false;
        let mut canceled = false;
        let mut ids = Vec::new();
        for (&id, t) in &self.terminals {
            match &t.transfer {
                Transfer::Sending {
                    total,
                    count,
                    progress,
                    ..
                } => {
                    let tick = *progress.borrow();
                    let (total, count) = tick.plan.unwrap_or((*total, *count));
                    sum += fraction(tick.bytes, total, tick.done, count);
                    active += 1;
                }
                Transfer::Finished { result, .. } => {
                    if let Err(reason) = result {
                        if *reason == "已取消" {
                            canceled = true;
                        } else {
                            failed = true;
                        }
                    }
                }
                _ => continue,
            }
            ids.push(id);
        }
        ids.sort_unstable();
        let state = if failed {
            ui.visuals().error_fg_color
        } else if canceled {
            super::theme::colors(ui).caution
        } else {
            super::success(ui)
        };
        let (color, value, caption) = if active > 0 {
            let value = sum / active as f32;
            (
                super::success(ui),
                value,
                format!("{}  {:.0}%", l("传输任务"), (value * 100.).floor()),
            )
        } else {
            (state, 1., format!("{}  {}", l("传输任务"), ids.len()))
        };
        let button = super::remote::Rail::Transfer.button(ui, &caption);
        marker(ui, &button, color, active > 0);
        if active > 0 {
            ui.colored_label(
                color,
                egui::RichText::new(format!("{:.0}%", (value * 100.).floor().min(99.)))
                    .size(super::theme::CAPTION),
            );
        }
        egui::Popup::menu(&button)
            .align(egui::RectAlign::TOP_START)
            .frame(super::theme::popup(ui).inner_margin(14))
            .gap(super::theme::GUTTER)
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
            .show(|ui| {
                ui.set_width(400_f32.min((ui.ctx().content_rect().width() - 52.).max(186.)));
                panel_header(ui, None);
                ui.add_space(6.);
                egui::ScrollArea::vertical()
                    .max_height(310.)
                    .show(ui, |ui| {
                        for id in ids {
                            let Some(t) = self.terminals.get_mut(&id) else {
                                continue;
                            };
                            let Some(p) = self
                                .book
                                .profiles
                                .iter()
                                .find(|p| p.id == self.shell.tabs.owner(id))
                            else {
                                continue;
                            };
                            ui.push_id(id, |ui| {
                                ui.add(
                                    egui::Label::new(egui::RichText::new(&p.name).strong())
                                        .truncate(),
                                );
                                if panel(ui, &mut t.transfer) {
                                    self.notice.clear();
                                }
                                ui.separator();
                            });
                        }
                    });
            });
    }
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
fn panel_header(ui: &mut Ui, history: Option<(&mut History, &mut Transfer)>) {
    ui.horizontal(|ui| {
        ui.label(super::bold(l("文件传输"), 16.));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if super::close_button(ui).clicked() {
                ui.close();
            }
            if let Some((history, state)) = history
                && !history.rows.is_empty()
                && secondary(ui, l("清除已结束"))
            {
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
        ui.label(super::bold(l("文件已存在"), 17.));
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
fn task_line(ui: &mut Ui, line: Line<'_>) {
    let (rect, _) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), 62.), egui::Sense::hover());
    if !ui.is_rect_visible(rect) {
        return;
    }
    let p = ui.painter_at(rect);
    p.hline(
        rect.x_range(),
        rect.bottom() - 0.5,
        ui.visuals().widgets.noninteractive.bg_stroke,
    );
    let mid = rect.center().y;
    let left = rect.left() + 40.;
    let right = rect.right() - 5.;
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
        &line.detail,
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
}
// Budget for both lists, the caption, filter and cancel action in the
// smallest workspace, including the tab strip and bottom tool rail.
fn list_heights(window: f32, active: bool) -> (f32, f32) {
    if !active {
        return (0., (window * 0.43).clamp(64., 320.));
    }
    let budget = (window - 302.).clamp(126., 514.);
    let queue = (budget * 0.52).min(194.);
    (queue, budget - queue)
}
fn panel(ui: &mut Ui, state: &mut Transfer) -> bool {
    let download = state.downloading();
    match state {
        Transfer::Idle => {}
        Transfer::Choosing(path, _) => {
            ui.caption(l("请在系统窗口中选择文件或文件夹。"));
            path_line(ui, path);
        }
        Transfer::Gathering { path, .. } | Transfer::Scanning(path, _, _) => {
            ui.horizontal(|ui| {
                super::inline_loading(ui);
                ui.caption(l("上传预检"));
            });
            path_line(ui, path);
            if secondary(ui, l("取消")) {
                *state = Transfer::Idle;
            }
        }
        Transfer::Destination(..) | Transfer::Receive(_) | Transfer::Review(..) => {
            ui.caption(l("选择下载目录"));
        }
        Transfer::Sending {
            path,
            total,
            count,
            tasks,
            progress: ticks,
            ..
        } => {
            let tick = *ticks.borrow();
            let (total, count) = tick.plan.unwrap_or((*total, *count));
            let green = super::success(ui);
            let value = fraction(tick.bytes, total, tick.done, count);
            ui.colored_label(
                green,
                format!(
                    "{} · {:.0}%",
                    l(if tick.started.is_some() && download {
                        "下载中"
                    } else if tick.started.is_some() {
                        "上传中"
                    } else {
                        "排队中"
                    }),
                    (value * 100.).floor()
                ),
            );
            let count = tasks.try_lock().map_or(0, |rows| rows.len());
            egui::ScrollArea::vertical()
                .id_salt("active_files")
                .max_height(list_heights(ui.ctx().content_rect().height(), true).0)
                .show_rows(ui, 62., count, |ui, range| {
                    // Never hold the worker lock while laying out or painting rows.
                    let visible = tasks
                        .try_lock()
                        .ok()
                        .and_then(|rows| rows.get(range).map(<[_]>::to_vec))
                        .unwrap_or_default();
                    for row in &visible {
                        let (label, color) = match row.result {
                            Some(Ok(())) if row.tick.skipped > 0 => {
                                ("有跳过项", super::theme::colors(ui).warn)
                            }
                            Some(Ok(())) => ("已完成", green),
                            Some(Err(_)) => ("失败", ui.visuals().error_fg_color),
                            None if row.tick.started.is_none() => {
                                ("排队中", ui.visuals().weak_text_color())
                            }
                            None if download => ("下载中", green),
                            None => ("上传中", green),
                        };
                        let size = row.tick.plan.map_or(row.total, |plan| plan.0);
                        let detail = if row.tick.started.is_some() && row.result.is_none() {
                            format!("{} / {}", file_size(row.tick.bytes), file_size(size))
                        } else {
                            file_size(size)
                        };
                        task_line(
                            ui,
                            Line {
                                name: &row.name,
                                directory: row.directory,
                                path,
                                download,
                                label: l(label),
                                color,
                                detail,
                            },
                        );
                    }
                });
            progress(ui, value, green, tick.started.is_some());
            let speed = tick.started.map_or(0, |v| {
                (tick.bytes as f64 / v.elapsed().as_secs_f64().max(0.01)) as u64
            });
            ui.small(format!(
                "{}/{} · {} / {} · {}/s",
                tick.done,
                count,
                file_size(tick.bytes),
                file_size(total),
                file_size(speed)
            ));
            if secondary(
                ui,
                l(if download {
                    "取消下载"
                } else {
                    "取消上传"
                }),
            ) {
                return state.cancel_transfer();
            }
        }
        Transfer::Finished {
            path,
            result,
            attempted,
            ..
        } => {
            if let Err(message) = result {
                ui.colored_label(
                    if *message == "已取消" {
                        ui.visuals().weak_text_color()
                    } else {
                        ui.visuals().error_fg_color
                    },
                    l(message),
                );
                if *attempted && !download {
                    ui.caption(l("请检查已传文件和 .part 临时文件。"));
                }
            } else {
                ui.colored_label(
                    super::success(ui),
                    l(if download {
                        "下载完成"
                    } else {
                        "上传完成"
                    }),
                );
            }
            path_line(ui, path);
            let color = match result {
                Ok(_) => super::success(ui),
                Err(reason) if *reason == "已取消" => ui.visuals().weak_text_color(),
                Err(_) => ui.visuals().error_fg_color,
            };
            progress(ui, 1., color, false);
            if secondary(ui, l("关闭")) {
                *state = Transfer::Idle;
            }
        }
    }
    false
}

pub(super) fn notify(ctx: &egui::Context, state: &Transfer, was_active: bool) {
    use super::feedback::{Tone, post};
    let Transfer::Finished {
        result,
        download,
        report,
        ..
    } = state
    else {
        return;
    };
    // A report is taken by History::collect once, including manual cancellation.
    if !was_active && report.is_none() {
        return;
    }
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
    post(ctx, tone, label);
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
pub(super) fn status(ui: &mut Ui, state: &mut Transfer, history: &mut History, compact: bool) {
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
                (l("有跳过项").into(), theme::colors(ui).caution, false)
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
            Err("已取消") => (l("已取消").into(), theme::colors(ui).caution, false),
            Err(_) => (l("失败").into(), error, false),
        },
        Transfer::Idle => (l("文件传输").into(), muted, false),
        _ => (l("准备中").into(), green, true),
    };
    let r = Rail::Transfer.button(ui, &caption);
    if !compact && let Some(n) = percent {
        ui.colored_label(
            color,
            egui::RichText::new(format!("{n:.0}%")).size(theme::CAPTION),
        );
    }
    if !matches!(state, Transfer::Idle) {
        marker(ui, &r, color, active);
    }
    let screen = ui.ctx().content_rect();
    let width = (screen.width() - 52.).clamp(186., 432.);
    egui::Popup::menu(&r)
        .align(egui::RectAlign::TOP_END)
        .gap(theme::GUTTER)
        .frame(theme::popup(ui).inner_margin(14))
        .width(width)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .show(|ui| {
            ui.set_width(width);
            ui.spacing_mut().item_spacing = egui::vec2(6., 6.);
            panel_header(ui, Some((history, state)));
            if !state.available()
                || matches!(
                    state,
                    Transfer::Finished {
                        attempted: false,
                        ..
                    }
                )
            {
                ui.separator();
                panel(ui, state);
            }
            if history.rows.is_empty() && !state.available() {
                return;
            }
            history_list(ui, history, state.available(), width);
        });
}

fn history_list(ui: &mut Ui, history: &mut History, available: bool, width: f32) {
    use super::{remote::Rail, theme};
    let muted = ui.visuals().weak_text_color();
    let green = super::success(ui);
    let error = ui.visuals().error_fg_color;
    theme::segments(
        ui,
        &mut history.filter,
        &["全部", "已完成", "失败", "已取消"].map(l),
    );
    egui::ScrollArea::vertical()
        .id_salt(("history", history.filter))
        .max_height(list_heights(ui.ctx().content_rect().height(), !available).1)
        .show(ui, |ui| {
            ui.set_min_width(width);
            let mut empty = true;
            for row in &history.rows {
                let (filter, color, label) = match row.result {
                    Ok(()) if row.tick.skipped > 0 => (1, theme::colors(ui).warn, "有跳过项"),
                    Ok(()) => (1, green, "已完成"),
                    Err("已取消") => (3, theme::colors(ui).warn, "已取消"),
                    Err(_) => (2, error, "失败"),
                };
                if history.filter != 0 && filter != history.filter {
                    continue;
                }
                empty = false;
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
                );
                if let Some(e) = message {
                    ui.colored_label(error, l(e));
                }
            }
            if empty && available {
                ui.vertical_centered(|ui| {
                    ui.add_space(24.);
                    let (rect, _) =
                        ui.allocate_exact_size(egui::Vec2::splat(24.), egui::Sense::hover());
                    Rail::Transfer.paint(ui, rect.center(), muted);
                    ui.caption(l("暂无记录"));
                    ui.add_space(24.);
                });
            }
        });
}

#[cfg(test)]
mod tests {
    #[test]
    fn frame_probe_transfers() {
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
        let mut history = super::History { rows, filter: 0 };
        super::super::frame_tests::measure("transfer-128", |ui, i| {
            ui.set_width(392.);
            super::progress(ui, (i % 60) as f32 / 60., super::super::success(ui), true);
            super::history_list(ui, &mut history, false, 392.);
        });
    }

    use super::fraction;
    #[test]
    fn lists_fit_short_workspaces() {
        for height in [480., 540., 720., 1080.] {
            let (current, history) = super::list_heights(height, true);
            assert!(current >= 62. && history >= 62. && current + history + 302. <= height);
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
