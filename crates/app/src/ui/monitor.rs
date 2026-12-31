//! Host sidebar, drawn only for the active SSH workspace.
use crate::ui::theme::Caption as _;
mod processes;
use super::{Desktop, Profile, localize as l};
use crate::{files::metrics::WINDOW, hints::Tone};
use eframe::egui::{self, Color32, FontId, Sense, Stroke, Ui, vec2};
use std::time::{Duration, Instant};

pub(super) enum Tool {
    Status,
    Hidden,
    Follow,
}
pub(super) fn tool_clicked(ui: &mut Ui, active: bool, tool: Tool, width: f32) -> bool {
    let status = matches!(tool, Tool::Status);
    let text = l(match tool {
        Tool::Status => "状态",
        Tool::Hidden => "隐藏项",
        Tool::Follow => "跟随",
    });
    let compact = width < 245. || (text.chars().count() > 4 && width < 320.);
    let font = if active {
        FontId::new(13., egui::FontFamily::Name("display".into()))
    } else {
        FontId::proportional(13.)
    };
    let live = active && (status || matches!(tool, Tool::Follow));
    let color = if live {
        super::success(ui)
    } else if active {
        ui.visuals().text_color()
    } else {
        ui.visuals().weak_text_color()
    };
    let name = ui.painter().layout_no_wrap(text.into(), font, color);
    let (rect, r) = ui.allocate_exact_size(
        vec2(if compact { 30. } else { name.size().x + 37. }, 27.),
        Sense::click(),
    );
    if live {
        let hover = super::theme::feedback(ui, &r, r.hovered() || r.has_focus());
        ui.painter().rect_filled(
            rect,
            super::theme::RADIUS,
            color.gamma_multiply(0.12 + 0.05 * hover),
        );
        if r.has_focus() {
            super::theme::focus(ui, rect, super::theme::RADIUS);
        }
    } else {
        super::theme::surface(ui, rect, &r, None, active, super::theme::RADIUS);
    }
    let c = rect.left_center() + vec2(15., 0.);
    let name_id = match (&tool, active) {
        (Tool::Follow, true) => "follow",
        (Tool::Follow, false) => "pause-folder",
        (Tool::Status, _) => "pulse",
        (Tool::Hidden, true) => "view",
        (Tool::Hidden, false) => "view-off",
    };
    super::action_symbol(
        ui,
        name_id,
        egui::Rect::from_center_size(c, vec2(17., 17.)),
        color,
    );
    if !compact {
        ui.painter().galley(
            rect.left_center() + vec2(28., -name.size().y * 0.5),
            name,
            color,
        );
    }
    r.widget_info(|| {
        egui::WidgetInfo::selected(egui::WidgetType::Button, ui.is_enabled(), active, text)
    });
    let r = r.on_hover_cursor(egui::CursorIcon::PointingHand);
    let r = if matches!(tool, Tool::Follow) {
        r.on_hover_text(l(if active {
            "正在跟随终端目录，点击暂停"
        } else {
            "已暂停跟随，点击恢复"
        }))
    } else if compact {
        r.on_hover_text(text)
    } else {
        r
    };
    r.clicked()
}
fn pct(percent: Option<f32>) -> String {
    percent.map_or_else(|| "—".into(), |v| format!("{v:.0}%"))
}
fn quantity(n: f64) -> String {
    for (factor, suffix) in [
        (1099511627776., "TiB"),
        (1073741824., "GiB"),
        (1048576., "MiB"),
        (1024., "KiB"),
    ] {
        if n >= factor {
            return format!("{:.1} {suffix}", n / factor);
        }
    }
    format!("{n:.0} B")
}
fn ratio(pair: Option<(u64, u64)>) -> Option<f32> {
    pair.and_then(|(used, total)| (total > 0).then(|| used as f32 * 100. / total as f32))
}
fn meter(ui: &mut Ui, label: &str, ink: Color32, percent: Option<f32>, value: &str) {
    let font = FontId::proportional(12.);
    let fg = ui.visuals().text_color();
    let width = ui.available_width();
    let val = ui.painter().layout_no_wrap(value.into(), font.clone(), fg);
    let name = ui.painter().layout_no_wrap(label.into(), font, fg);
    let value_width = val.size().x;
    let label_width = name.size().x;
    let stack = label_width + value_width + 25. > width;
    let height = if stack {
        39.
    } else if label.starts_with('/') {
        24.
    } else {
        19.
    };
    let (rect, _) = ui.allocate_exact_size(vec2(width, height), Sense::hover());
    if !ui.is_rect_visible(rect) {
        return;
    }
    let duration = ui.style().animation_time;
    let percent = percent.map(|v| {
        if !super::theme::motion_enabled(ui) {
            v
        } else {
            ui.ctx()
                .animate_value_with_time(ui.id().with(("meter", label)), v, duration)
        }
    });
    let paint = ui.painter();
    let label_end = rect.left() + label_width;
    let center = if stack {
        rect.top() + 10.
    } else {
        rect.center().y
    };
    paint.galley(
        egui::pos2(rect.left(), center - name.size().y / 2.),
        name,
        fg,
    );
    let y = if stack {
        rect.bottom() - val.size().y
    } else {
        center - val.size().y / 2.
    };
    paint.galley(egui::pos2(rect.right() - value_width, y), val, fg);
    let end = if stack {
        rect.right()
    } else {
        rect.right() - value_width - 9.
    };
    let left = if label.starts_with('/') || stack {
        label_end + 10.
    } else {
        (rect.left() + if label.starts_with("CPU ") { 42. } else { 33. }).max(label_end + 6.)
    };
    let start = egui::pos2(left, center);
    if end > start.x {
        let width = end - start.x;
        paint.line_segment(
            [start, start + vec2(width, 0.)],
            Stroke::new(3.5_f32, ui.visuals().widgets.noninteractive.bg_stroke.color),
        );
        if let Some(v) = percent
            && v > 0.
        {
            paint.line_segment(
                [start, start + vec2(width * v / 100., 0.)],
                Stroke::new(3.5_f32, ink),
            );
        }
    }
}
fn title(ui: &mut Ui, name: &str, meta: &str) {
    ui.horizontal(|ui| {
        ui.label(super::bold(l(name), 14.));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.add(egui::Label::new(egui::RichText::new(meta).size(12.).weak()).truncate());
        });
    });
}
fn field(ui: &mut Ui, name: &str, value: &str) {
    ui.caption(l(name));
    ui.add(egui::Label::new(egui::RichText::new(value).size(13.)).truncate());
}
fn disk_size(n: u64) -> String {
    quantity(n as f64).replace(".0 ", " ")
}

const DISK_ROW_HEIGHT: f32 = 79.;

fn disk_row(ui: &mut Ui, d: &crate::files::metrics::Disk, blue: Color32, ready: bool) -> bool {
    let mut open = false;
    ui.set_min_height(DISK_ROW_HEIGHT);
    ui.spacing_mut().item_spacing = vec2(5., 1.);
    ui.horizontal(|ui| {
        let w = ui.available_width();
        let label = egui::RichText::new(&d.mount).size(13.).color(if ready {
            blue
        } else {
            ui.visuals().text_color()
        });
        let width = (w - 66.).max(1.);
        let hit = ui
            .allocate_ui_with_layout(
                vec2(width, 28.),
                egui::Layout::left_to_right(egui::Align::Center),
                |ui| {
                    ui.set_width(width);
                    ui.add(egui::Label::new(label).truncate().sense(if ready {
                        Sense::click()
                    } else {
                        Sense::hover()
                    }))
                },
            )
            .inner;
        if ready {
            open = hit.clicked();
            hit.on_hover_cursor(egui::CursorIcon::PointingHand)
                .on_hover_text(format!("{} · {}", l("打开目录"), d.mount));
        } else {
            hit.on_hover_text(&d.mount);
        }
        if ui
            .add_enabled_ui(ready, |ui| {
                super::icon_button(ui, "folder", l("打开目录"), vec2(28., 28.))
            })
            .inner
            .clicked()
        {
            open = true;
        }
        super::controls::copy_result(ui, l("复制路径"), || d.mount.clone());
    });
    let mut meta = d.device.clone();
    if d.device != d.fs {
        meta.push_str(" · ");
        meta.push_str(&d.fs);
    }
    if d.readonly {
        meta.push_str(" · ");
        meta.push_str(l("只读"));
    }
    let mut fraction = None;
    let space = if let Some(space) = &d.space {
        fraction = ratio(Some((space.used, space.total)));
        format!(
            "{} {} / {} {}    {} {}",
            l("已用"),
            disk_size(space.used),
            l("容量"),
            disk_size(space.total),
            l("可用"),
            disk_size(space.available)
        )
    } else {
        l("容量不可用").to_owned()
    };
    ui.add(egui::Label::new(egui::RichText::new(&meta).size(12.).weak()).truncate())
        .on_hover_text(meta);
    let (line, _) = ui.allocate_exact_size(vec2(ui.available_width(), 8.), Sense::hover());
    if let Some(percent) = fraction {
        let track = line.shrink2(vec2(0., 2.));
        ui.painter().rect_filled(
            track,
            2.,
            ui.visuals().widgets.noninteractive.bg_stroke.color,
        );
        let mut progress = track;
        progress.set_width(progress.width() * percent / 100.);
        ui.painter().rect_filled(progress, 2., blue);
    }
    ui.add(egui::Label::new(egui::RichText::new(&space).size(12.)).truncate())
        .on_hover_text(space);
    open
}

fn disks(
    ui: &mut Ui,
    s: &crate::files::metrics::Sample,
    blue: Color32,
    local_only: &mut bool,
    ready: bool,
) -> Option<String> {
    ui.add_space(4.);
    ui.separator();
    let local = s.disks.iter().take_while(|d| d.local).count();
    ui.horizontal_wrapped(|ui| {
        ui.label(super::bold(l("磁盘挂载"), 14.))
            .on_hover_text("SFTP · 60 s");
        if local > 0 && local < s.disks.len() {
            super::theme::choice(
                ui,
                local_only,
                false,
                format!("{} {}", l("全部"), s.disks.len()),
            );
            super::theme::choice(ui, local_only, true, format!("{} {}", l("磁盘"), local));
        }
    });
    if s.loading_details {
        super::inline_loading(ui);
        return None;
    }
    if s.disks.is_empty() {
        ui.caption(l("未获取磁盘容量。请检查挂载信息和 SFTP 扩展支持。"));
        return None;
    }
    let rows = if !*local_only || local == 0 {
        &s.disks[..]
    } else {
        &s.disks[..local]
    };
    // The status panel may already be full here. Size the list from its
    // viewport, reserving one row for the heading and panel padding.
    let gap = ui.spacing().item_spacing.y;
    let stride = DISK_ROW_HEIGHT + gap;
    let visible = ((ui.clip_rect().height() / stride).floor() - 1.).max(2.);
    let height = visible.min(rows.len() as f32) * stride - gap;
    let mut open = None;
    egui::ScrollArea::vertical()
        .id_salt(("mounts", *local_only))
        .min_scrolled_height(height)
        .max_height(height)
        .show_rows(ui, DISK_ROW_HEIGHT, rows.len(), |ui, visible| {
            ui.set_width((ui.available_width() - 8.).max(100.));
            for d in &rows[visible] {
                if ui
                    .push_id(&d.mount, |ui| disk_row(ui, d, blue, ready))
                    .inner
                {
                    open = Some(d.mount.clone());
                }
            }
        });
    open
}

#[derive(Clone, Copy)]
struct ChartTime {
    end: Instant,
    progress: f32,
}
impl ChartTime {
    fn new(now: Instant, latest: Instant, motion: bool) -> Self {
        if !motion {
            return Self {
                end: latest,
                progress: 1.,
            };
        }
        Self {
            end: now,
            progress: (now.saturating_duration_since(latest).as_secs_f32() / super::theme::TRACE)
                .min(1.),
        }
    }

    fn x(self, rect: egui::Rect, at: Instant) -> f32 {
        let age = self.end.saturating_duration_since(at).as_secs_f32();
        rect.right() - rect.width() * age / WINDOW.as_secs_f32()
    }

    // Progressively draw only the newest segment, leaving gaps in missing data.
    fn draw_tip(self, points: &mut [[Option<egui::Pos2>; 2]]) {
        if let [.., previous, latest] = points {
            for (a, b) in previous.iter().zip(latest) {
                if let (Some(a), Some(b)) = (a, b) {
                    *b = a.lerp(*b, self.progress);
                }
            }
        }
    }
}

// Redraw after about one physical pixel of travel. Use the true sample
// delta, not the partially interpolated tip, so timing stays consistent.
fn chart_interval(
    rect: egui::Rect,
    scale: f32,
    dpi: f32,
    tip: Option<&[[Option<egui::Pos2>; 2]]>,
) -> Duration {
    let mut speed = rect.width() / WINDOW.as_secs_f32();
    if let Some([.., previous, latest]) = tip {
        let mut distance = 0_f32;
        for (a, b) in previous.iter().zip(latest) {
            if let (Some(a), Some(b)) = (a, b) {
                let dx = (a.x - b.x).abs().min(rect.width());
                let dy = (a.y - b.y).abs() / scale * rect.height();
                distance = distance.max(dx.hypot(dy));
            }
        }
        speed += distance / super::theme::TRACE;
    }
    Duration::from_secs_f32((speed * dpi).recip().clamp(1. / 60., 0.25))
}

fn chart(
    ui: &mut Ui,
    m: &crate::files::metrics::Monitor,
    time: ChartTime,
    blue: Color32,
    gold: Color32,
    network: bool,
) {
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), 62.), Sense::hover());
    if !ui.is_rect_visible(rect) {
        return;
    }
    for step in [0, 4] {
        let a = rect.left_bottom() - vec2(0., rect.height() * step as f32 / 4.);
        ui.painter().line_segment(
            [a, a + vec2(rect.width(), 0.)],
            ui.visuals().widgets.noninteractive.bg_stroke,
        );
    }
    let rect = rect.shrink2(vec2(2., 2.));
    let painter = ui.painter_at(rect.expand(2.));
    let mut points = Vec::with_capacity(m.history.len());
    for (i, point) in m.history.iter().enumerate() {
        let prev = i.checked_sub(1).map(|k| m.history[k].as_ref());
        let values = if network {
            let pair = point.rate(prev);
            [pair.map(|v| v.1), pair.map(|v| v.0)]
        } else {
            [point.cpu(prev, 0).map(|v| v[0]), ratio(point.memory)]
        };
        let x = time.x(rect, point.at);
        points.push(values.map(|v| v.map(|value| egui::pos2(x, value))));
    }
    let hover = response.hover_pos();
    let hovered = hover.and_then(|pos| {
        let distance = |at| (time.x(rect, at) - pos.x).abs();
        m.history
            .iter()
            .enumerate()
            .filter(|(_, p)| time.x(rect, p.at) >= rect.left() && distance(p.at) <= 12.)
            .min_by(|(_, a), (_, b)| distance(a.at).total_cmp(&distance(b.at)))
            .map(|(i, _)| i)
    });
    let scale = if network {
        points
            .iter()
            .flatten()
            .flatten()
            .fold(1_f32, |max, p| max.max(p.y))
            * 1.12
    } else {
        100.
    };
    let moving = time.progress < 1. && hovered != points.len().checked_sub(1);
    if super::theme::motion_enabled(ui)
        && points
            .iter()
            .flatten()
            .flatten()
            .any(|p| p.x >= rect.left())
    {
        ui.ctx().request_repaint_after(chart_interval(
            rect,
            scale,
            ui.ctx().pixels_per_point(),
            moving.then_some(points.as_slice()),
        ));
    }
    // Keep the highlighted dot and its numeric readout on the real sample.
    if moving {
        time.draw_tip(&mut points);
    }
    let mut last = [None, None];
    for (i, values) in points.into_iter().enumerate() {
        if hovered == Some(i)
            && let Some(pos) = hover
        {
            let point = &m.history[i];
            let prev = i.checked_sub(1).map(|k| m.history[k].as_ref());
            let x = time.x(rect, point.at);
            ui.painter().vline(
                x,
                rect.y_range(),
                Stroke::new(1_f32, ui.visuals().weak_text_color().gamma_multiply(0.6)),
            );
            let rates = point.rate(prev);
            let speed = |v: Option<f32>| {
                v.map_or_else(|| "—".into(), |v| format!("{}/s", quantity(v.into())))
            };
            let memory = point.memory.map_or_else(
                || "—".into(),
                |(used, _)| {
                    format!(
                        "{} · {}",
                        pct(ratio(point.memory)),
                        quantity(used as f64 * 1024.)
                    )
                },
            );
            let offset = time.end.saturating_duration_since(point.at).as_secs();
            let left = pos.x + 210. > rect.right() && pos.x > ui.ctx().content_rect().left() + 202.;
            egui::Area::new(response.id.with("chart-reading"))
                .order(egui::Order::Tooltip)
                .interactable(false)
                .movable(false)
                .pivot(if left {
                    egui::Align2::RIGHT_TOP
                } else {
                    egui::Align2::LEFT_TOP
                })
                .fixed_pos(pos + vec2(if left { -12. } else { 12. }, 10.))
                .fade_in(false)
                .show(ui.ctx(), |ui| {
                    super::theme::popup(ui).inner_margin(9).show(ui, |ui| {
                        ui.set_width(166.);
                        ui.spacing_mut().item_spacing.y = 3.;
                        ui.caption(format!("{}  −{offset} s", l("最近采样")));
                        for (label, value) in [
                            ("CPU", pct(point.cpu(prev, 0).map(|v| v[0]))),
                            (l("内存"), memory),
                            ("↑ TX", speed(rates.map(|v| v.1))),
                            ("↓ RX", speed(rates.map(|v| v.0))),
                        ] {
                            ui.horizontal(|ui| {
                                ui.label(label);
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        ui.label(super::bold(&value, 12.));
                                    },
                                );
                            });
                        }
                    });
                });
        }
        for (k, (v, color)) in values.into_iter().zip([blue, gold]).enumerate() {
            let pos = v.map(|p| egui::pos2(p.x, rect.bottom() - rect.height() * p.y / scale));
            if let (Some(a), Some(b)) = (last[k], pos) {
                painter.line_segment([a, b], Stroke::new(1.4_f32, color));
            }
            if let Some(p) = pos
                && i == hovered.unwrap_or(m.history.len() - 1)
            {
                painter.circle_filled(p, if hovered.is_some() { 3.5 } else { 2. }, color);
            }
            last[k] = pos;
        }
    }
}
fn host_fields(ui: &mut Ui, p: &Profile, uptime: &str, system: &str) {
    ui.columns(2, |col| {
        field(&mut col[0], "用户", &p.user);
        field(&mut col[1], "运行时间", uptime);
        col[0].add_space(5.);
        col[1].add_space(5.);
        field(&mut col[0], "Host", &p.target());
        field(&mut col[1], "系统", system);
    });
    ui.add_space(4.);
    ui.separator();
    ui.add_space(4.);
}

impl Desktop {
    pub(super) fn host_monitor(&mut self, ui: &mut Ui, p: &Profile, pad: i8) {
        if ui.input(|i| i.viewport().minimized == Some(true)) {
            return;
        }
        let Some(session) = self.selected else { return };
        let Some(t) = self.terminals.get_mut(&session) else {
            return;
        };
        let ready = t.transfer.available()
            && !t.browser.busy()
            && !t.editor.busy()
            && t.editor.draft.is_none()
            && !t.browser.editing_path;
        let mut mount = None;
        let m = &mut t.metrics;
        m.start(&self.runtime, ui.ctx().clone(), p);
        let blue = Tone::Host.ink(ui.visuals().dark_mode);
        let gold = Tone::Command.ink(ui.visuals().dark_mode);
        super::theme::panel_scroll(ui, ("metrics", session), pad, |ui| {
            ui.spacing_mut().item_spacing.y = 5.;
            ui.style_mut().override_font_id = Some(FontId::proportional(12.));
            let reveal = super::motion(ui, ui.id().with(("ready", session)), !m.history.is_empty());
            title(
                ui,
                "主机",
                if m.history.is_empty() {
                    ""
                } else {
                    "SFTP · 1 s"
                },
            );
            if let Some(error) = m.error {
                ui.colored_label(ui.visuals().error_fg_color, l(error));
                if let Some(last) = m.history.back() {
                    ui.caption(format!(
                        "{} · −{} s",
                        l("最近采样"),
                        last.at.elapsed().as_secs()
                    ));
                    ui.ctx()
                        .request_repaint_after(std::time::Duration::from_secs(1));
                }
                if super::secondary(ui, l("重试")) {
                    m.stop();
                    ui.ctx().request_repaint();
                } else {
                    processes::show(ui, &mut m.processes, &self.runtime, p);
                }
                return;
            }
            let Some(s) = m.history.back() else {
                // Keep the same field grid while waiting. Do not mount the process
                // controls here only to move them under the charts on the next frame.
                host_fields(ui, p, "—", "—");
                title(ui, "资源用量", "");
                let area = ui.available_rect_before_wrap().intersect(ui.clip_rect());
                if area.height() >= 48. {
                    super::loading_panel(ui, area, false);
                }
                return;
            };
            let prev = m.history.iter().rev().nth(1).map(|x| x.as_ref());
            let uptime = s.uptime.map_or_else(
                || "—".into(),
                |n| format!("{}d {}h {}m", n / 86400, n / 3600 % 24, n / 60 % 60),
            );
            host_fields(ui, p, &uptime, &s.system);
            ui.multiply_opacity(0.35 + 0.65 * reveal);
            let load = s.load.as_ref().map_or_else(
                || "—".into(),
                |v| format!("{:.2} / {:.2} / {:.2}", v[0], v[1], v[2]),
            );
            let cores = match s.cores() {
                16 => "16+".into(),
                0 => "—".into(),
                v => v.to_string(),
            };
            title(ui, "资源用量", &format!("{cores} vCPU · {load}"));
            let cpu = s.cpu(prev, 0);
            let busy = cpu.map(|v| v[0]);
            meter(ui, "CPU", blue, busy, &pct(busy));
            for (name, pair) in [(l("内存"), s.memory), ("Swap", s.swap)] {
                let value = pair.map_or_else(
                    || "—".into(),
                    |(u, t)| {
                        format!(
                            "{} / {}",
                            quantity(u as f64 * 1024.),
                            quantity(t as f64 * 1024.)
                        )
                    },
                );
                meter(ui, name, gold, ratio(pair), &value);
            }
            ui.columns(3, |cols| {
                for (i, label, align) in [
                    (1, l("用户态"), egui::Align::Min),
                    (2, l("内核态"), egui::Align::Center),
                    (3, "I/O", egui::Align::Max),
                ] {
                    cols[i - 1].with_layout(egui::Layout::top_down(align), |ui| {
                        ui.caption(format!("{} {}", label, pct(cpu.map(|v| v[i]))));
                    });
                }
            });
            for row in (1..=s.cores()).step_by(2) {
                ui.columns(2, |cols| {
                    for (j, col) in cols.iter_mut().enumerate() {
                        let index = row + j;
                        if let Some(id) = s.core_id(index) {
                            let val = s.cpu(prev, index).map(|v| v[0]);
                            meter(col, &format!("CPU {id}"), blue, val, &pct(val));
                        }
                    }
                });
            }
            let span = WINDOW.as_secs();
            let time = ChartTime::new(Instant::now(), s.at, super::theme::motion_enabled(ui));
            ui.horizontal(|ui| {
                ui.colored_label(blue, format!("CPU · {span} s"));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.colored_label(gold, format!("{} (%)", l("内存")));
                });
            });
            chart(ui, m, time, blue, gold, false);
            ui.add_space(4.);
            ui.separator();
            ui.add_space(4.);
            title(ui, "网络", &format!("↑ TX / ↓ RX · {span} s"));
            let rates = s.rate(prev);
            ui.columns(2, |col| {
                for (i, arrow, color, rate, total) in [
                    (0, "↑", blue, rates.map(|v| v.1), s.net.map(|v| v.1)),
                    (1, "↓", gold, rates.map(|v| v.0), s.net.map(|v| v.0)),
                ] {
                    let speed =
                        rate.map_or_else(|| "—".into(), |v| format!("{}/s", quantity(v.into())));
                    let total = total.map_or_else(|| "—".into(), |v| quantity(v as f64));
                    col[i].with_layout(
                        egui::Layout::top_down(if i == 0 {
                            egui::Align::Min
                        } else {
                            egui::Align::Max
                        }),
                        |ui| {
                            ui.colored_label(color, format!("{arrow} {speed} · {total}"));
                        },
                    );
                }
            });
            chart(ui, m, time, blue, gold, true);
            if !s.cards.is_empty() {
                ui.add_space(4.);
                ui.separator();
                ui.scope(|ui| {
                    ui.spacing_mut().item_spacing.y = 0.;
                    ui.strong(l("网卡"));
                    for (name, &(rx, tx)) in &s.cards {
                        let height = if ui.available_width() >= 268. {
                            48.
                        } else {
                            69.
                        };
                        let bounds = egui::Rect::from_min_size(
                            ui.cursor().min,
                            vec2(ui.available_width(), height),
                        );
                        if !ui.is_rect_visible(bounds) {
                            ui.allocate_space(bounds.size());
                            ui.separator();
                            continue;
                        }
                        let ip = s.addresses.get(name).map_or("—", String::as_str);
                        let rate = s.nic_rate(prev, name);
                        let item =
                            |ui: &mut Ui, text: &str, ink: Color32, copy: bool, align: bool| {
                                let w = ui.available_width();
                                let (r, res) = ui.allocate_exact_size(
                                    vec2(w, 21.),
                                    if copy { Sense::click() } else { Sense::hover() },
                                );
                                if !ui.is_rect_visible(r) {
                                    return;
                                }
                                if copy && (res.hovered() || res.has_focus()) {
                                    ui.painter().rect_filled(
                                        r,
                                        4.,
                                        ui.visuals().widgets.hovered.weak_bg_fill,
                                    );
                                }
                                if copy {
                                    res.widget_info(|| {
                                        egui::WidgetInfo::labeled(
                                            egui::WidgetType::Button,
                                            ui.is_enabled(),
                                            format!("{} · {text}", l("复制")),
                                        )
                                    });
                                }
                                if copy && res.clicked() {
                                    ui.ctx().copy_text(text.into());
                                }
                                let mut job = egui::text::LayoutJob::simple_singleline(
                                    text.into(),
                                    FontId::proportional(12.),
                                    ink,
                                );
                                job.wrap.max_width = (w - 6.).max(1.);
                                job.wrap.max_rows = 1;
                                job.wrap.break_anywhere = true;
                                let g = ui.painter().layout_job(job);
                                if copy {
                                    let res = res.on_hover_cursor(egui::CursorIcon::PointingHand);
                                    if g.elided {
                                        res.on_hover_text(format!("{} · {text}", l("复制")));
                                    } else {
                                        res.on_hover_text(l("复制"));
                                    }
                                } else if g.elided {
                                    res.on_hover_text(text);
                                }
                                let x = if align {
                                    r.right() - g.size().x - 3.
                                } else {
                                    r.left() + 3.
                                };
                                ui.painter_at(r).galley(
                                    egui::pos2(x, r.center().y - g.size().y * 0.5),
                                    g,
                                    ink,
                                );
                            };
                        ui.add_space(3.);
                        let muted = ui.visuals().weak_text_color();
                        let fg = ui.visuals().text_color();
                        ui.columns(2, |cols| {
                            item(&mut cols[0], name, fg, true, false);
                            item(&mut cols[1], ip, muted, ip != "—", true);
                        });
                        let traffic = |arrow: &str, r: Option<f32>, total: u64| {
                            let speed = r.map_or_else(
                                || "—".to_owned(),
                                |v| format!("{}/s", quantity(v.into())),
                            );
                            format!("{arrow} {speed}  ·  {}", disk_size(total))
                        };
                        let up = traffic("↑", rate.map(|x| x.1), tx);
                        let down = traffic("↓", rate.map(|x| x.0), rx);
                        if ui.available_width() >= 268. {
                            ui.columns(2, |cols| {
                                item(&mut cols[0], &up, gold, false, false);
                                item(&mut cols[1], &down, blue, false, true);
                            });
                        } else {
                            item(ui, &up, gold, false, false);
                            item(ui, &down, blue, false, false);
                        }
                        ui.add_space(3.);
                        ui.separator();
                    }
                });
            }
            processes::show(ui, &mut m.processes, &self.runtime, p);
            mount = disks(ui, s, blue, &mut m.local_mounts, ready);
        });
        if let Some(path) = mount {
            t.browser.load(
                &self.runtime,
                ui.ctx().clone(),
                p.clone(),
                Default::default(),
                path,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_probe_charts() -> Result<(), &'static str> {
        use crate::files::metrics::{Monitor, Sample};
        let mut m = Monitor::default();
        let start = Instant::now();
        for n in 0..=60 {
            m.history
                .push_back(Sample::fixture(start + Duration::from_secs(n), n)?.into());
        }
        let latest = start + Duration::from_secs(60);
        super::super::frame_tests::measure("two-charts-60s", |ui, i| {
            ui.set_width(350.);
            let time = ChartTime::new(
                latest + Duration::from_millis((i % 60) as u64 * 16),
                latest,
                true,
            );
            for network in [false, true] {
                chart(ui, &m, time, Color32::BLUE, Color32::GOLD, network);
            }
        });
        Ok(())
    }

    #[test]
    fn trace_scheduling_tracks_motion_without_running_at_full_speed_when_flat() {
        let r = egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(360., 60.));
        let segment = |v| {
            [
                [Some(egui::pos2(354., 0.)), None],
                [Some(egui::pos2(360., v)), None],
            ]
        };
        let slow = chart_interval(r, 100., 1., Some(&segment(0.)));
        let spike = chart_interval(r, 100., 1., Some(&segment(100.)));
        assert!(spike >= Duration::from_millis(16) && spike < Duration::from_millis(18));
        assert!(slow > Duration::from_millis(60));
        assert!(chart_interval(r, 100., 1., None) > slow);
        assert!(chart_interval(r, 100., 2., Some(&segment(0.))) < slow);
        assert_eq!(
            chart_interval(r, 100., 1., Some(&[])),
            chart_interval(r, 100., 1., None)
        );
    }

    #[test]
    fn chart_moves_between_samples_without_rescaling_history() {
        let first = Instant::now();
        let latest = first + Duration::from_secs(10);
        let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(240., 62.));
        let now = latest + Duration::from_millis(500);
        let moving = ChartTime::new(now, latest, true);
        assert_eq!(moving.x(rect, first), 198.);
        assert_eq!(moving.x(rect, latest), 238.);
        let next = ChartTime::new(latest + Duration::from_secs(1), latest, true);
        assert_eq!(next.x(rect, first), 196.);
        let still = ChartTime::new(now, latest, false);
        assert_eq!(still.x(rect, first), 200.);
        assert_eq!(still.x(rect, latest), rect.right());
        assert_eq!(still.progress, 1.);
    }

    #[test]
    fn chart_tip_draws_only_between_existing_samples() {
        let latest = Instant::now();
        let time = ChartTime::new(latest + Duration::from_millis(425), latest, true);
        let a = Some(egui::pos2(14., 10.));
        let b = Some(egui::pos2(18., 90.));
        let mut points = [[a, None], [b, a]];
        time.draw_tip(&mut points[..1]);
        assert_eq!(points[0], [a, None]);
        time.draw_tip(&mut points);
        assert_eq!(points[1], [Some(egui::pos2(16., 50.)), a]);
        let mut gap = [[a, a], [None, None]];
        time.draw_tip(&mut gap);
        assert_eq!(gap[1], [None, None]);
    }

    #[test]
    #[ignore = "GPU host monitor gallery, FDSHELL_GLASS_PATH"]
    fn mount_monitor_capture() -> Result<(), Box<dyn std::error::Error>> {
        use crate::files::{
            metrics::{Disk, Sample, Space},
            processes::{Processes, Row, UNSUPPORTED},
        };
        let folder = std::path::PathBuf::from(std::env::var("FDSHELL_GLASS_PATH")?);
        std::fs::create_dir_all(&folder)?;
        let rt = tokio::runtime::Builder::new_current_thread().build()?;
        let ctx = egui::Context::default();
        crate::apply_mono(&ctx, crate::desktop_fonts(), Default::default());
        crate::ui::theme::install(&ctx);
        let mut capture = crate::ui::test_frame::Capture::new(&rt, &ctx)?;
        let mut state = Processes::default();
        state.rows.extend(
            [
                "polkitd",
                "dbus-daemon",
                "NetworkManager",
                "java",
                "milvus",
                "systemd",
                "sshd",
            ]
            .into_iter()
            .enumerate()
            .map(|(i, name)| Row {
                pid: 14000 + i as u32,
                start_ticks: 100,
                name: name.to_owned(),
                allowed: false,
                reason: Some(UNSUPPORTED),
                tenths: 275 / (i as u32 + 1),
                rss: 512000,
            }),
        );
        let mut sample = Sample::fixture(Instant::now(), 1)?;
        sample.loading_details = false;
        sample.disks = [
            ("/", "ext4", "/dev/sdb2", true, Some((438, 344, 72))),
            (
                "/mnt/backups/shared/projects",
                "xfs",
                "/dev/mapper/test-group-v1",
                true,
                Some((512, 245, 267)),
            ),
            ("/run", "tmpfs", "tmpfs", false, Some((16, 1, 15))),
            ("/snap/runner/12", "squashfs", "/dev/loop12", false, None),
        ]
        .into_iter()
        .map(|(mount, fs, device, local, values)| Disk {
            device: device.into(),
            mount: mount.into(),
            fs: fs.into(),
            local,
            readonly: fs == "squashfs",
            space: values.map(|(total, used, available)| Space {
                total: total << 30,
                used: used << 30,
                available: available << 30,
            }),
        })
        .collect();
        for (width, theme) in [(310, egui::Theme::Light), (385, egui::Theme::Dark)] {
            ctx.set_theme(theme);
            if width == 385 {
                state.attach_fixture(&rt);
                for row in state.rows.iter_mut().take(5) {
                    row.allowed = true;
                    row.reason = None;
                }
                for row in state.rows.iter_mut().skip(5) {
                    row.reason = Some(crate::files::processes::PROTECTED);
                }
            }
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    vec2(width as f32, 675.),
                )),
                ..Default::default()
            };
            let mut local_only = width == 385;
            let out = ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    crate::ui::theme::panel_scroll(ui, "metrics", 5, |ui| {
                        ui.spacing_mut().item_spacing.y = 5.;
                        ui.style_mut().override_font_id = Some(FontId::proportional(12.));
                        processes::show(ui, &mut state, &rt, &Profile::new("ssh"));
                        disks(
                            ui,
                            &sample,
                            Tone::Host.ink(ui.visuals().dark_mode),
                            &mut local_only,
                            true,
                        );
                    });
                });
            });
            let file = folder.join(format!("monitor-{width}.png"));
            capture.push(&ctx, &out, Some(&file))?;
        }
        Ok(())
    }

    #[test]
    fn mount_list_keeps_whole_rows_below_a_full_status_panel() -> Result<(), &'static str> {
        use crate::files::metrics::{Disk, Sample};
        let ctx = egui::Context::default();
        crate::apply_mono(&ctx, crate::desktop_fonts(), Default::default());
        crate::ui::theme::install(&ctx);
        let mut sample = Sample::fixture(Instant::now(), 1)?;
        sample.loading_details = false;
        sample.disks = (0..33)
            .map(|i| Disk {
                mount: format!("/mnt/{i}"),
                device: "/dev/vda".into(),
                fs: "ext4".into(),
                local: i < 2,
                readonly: false,
                space: None,
            })
            .collect();
        let measure = |height, pad, mut local_only, before| {
            let mut input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    vec2(350., height),
                )),
                ..Default::default()
            };
            input
                .viewports
                .entry(egui::ViewportId::ROOT)
                .or_default()
                .native_pixels_per_point = Some(1.5);
            let mut used = 0.;
            let _ = ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    crate::ui::theme::panel_scroll(ui, "metrics", pad, |ui| {
                        ui.spacing_mut().item_spacing.y = 5.;
                        ui.add_space(before);
                        let start = ui.cursor().top();
                        disks(ui, &sample, Color32::BLUE, &mut local_only, true);
                        used = ui.cursor().top() - start;
                    });
                });
            });
            used
        };
        for (height, pad) in [(310., 5), (880., 12)] {
            let short = measure(height, pad, true, 1200.);
            assert!(short >= 2. * DISK_ROW_HEIGHT + 5., "{short}");
            assert!((short - measure(height, pad, true, 0.)).abs() <= 1.);
            let all = measure(height, pad, false, 1200.);
            assert!(all >= short && all <= height, "{all}");
            if height > 600. {
                assert!(all > height * 0.7, "{all}");
            }
        }
        Ok(())
    }

    #[test]
    fn mount_controls_open_only_the_requested_path_and_copy_without_navigation() {
        let ctx = egui::Context::default();
        crate::ui::theme::install(&ctx);
        let disk = crate::files::metrics::Disk {
            mount: "/mnt/long mount".into(),
            device: "/dev/sdb".into(),
            fs: "ext4".into(),
            local: true,
            readonly: true,
            space: None,
        };
        let frame = |events, ready| {
            let mut open = false;
            let mut origin = egui::Pos2::ZERO;
            let out = ctx.run(
                egui::RawInput {
                    events,
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        vec2(330., 150.),
                    )),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        ui.allocate_ui(vec2(300., DISK_ROW_HEIGHT), |ui| {
                            origin = ui.available_rect_before_wrap().min;
                            open |= disk_row(ui, &disk, Color32::BLUE, ready);
                        });
                    });
                },
            );
            let copy =
                out.platform_output.commands.iter().any(
                    |c| matches!(c, egui::OutputCommand::CopyText(text) if text == &disk.mount),
                );
            (open, copy, origin)
        };
        for (x, ready, opened, copied) in [
            (253., true, true, false),
            (253., false, false, false),
            (286., true, false, true),
            (180., true, false, false),
        ] {
            let (_, _, origin) = frame(vec![], ready);
            let pos = origin + vec2(x, 14.);
            let button = |pressed| egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            };
            frame(vec![egui::Event::PointerMoved(pos)], ready);
            frame(vec![button(true)], ready);
            let (open, copy, _) = frame(vec![button(false)], ready);
            assert_eq!((open, copy), (opened, copied), "{x} {ready}");
        }
    }

    #[test]
    fn disk_cells_and_long_values_stay_within_panel() {
        for theme in [egui::Theme::Light, egui::Theme::Dark] {
            let ctx = egui::Context::default();
            ctx.set_theme(theme);
            let _ = ctx.run(Default::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    for width in [150., 185., 245., 330.] {
                        ui.allocate_ui(vec2(width, 130.), |ui| {
                            let top = ui.cursor().top();
                            meter(
                                ui,
                                "/home",
                                Color32::GRAY,
                                Some(100.),
                                "999.9 GiB / 1023.9 TiB",
                            );
                            if width == 150. {
                                assert!(ui.cursor().top() - top >= 39.);
                            }
                            let d = crate::files::metrics::Disk {
                                mount: format!("/home/{}", "abc".repeat(100)),
                                device: "/dev/mapper/long-volume-label".into(),
                                fs: "ext4".into(),
                                local: true,
                                readonly: true,
                                space: None,
                            };
                            assert!(!disk_row(ui, &d, Color32::BLUE, true));
                            assert!(ui.min_rect().width() <= width + 1.);
                        });
                    }
                });
            });
        }
        assert_eq!(disk_size(42 << 30), "42 GiB");
        assert_eq!(disk_size(1536), "1.5 KiB");
    }
}
