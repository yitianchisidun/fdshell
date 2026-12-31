//! File log navigation shares the read-only viewer, find bar and row virtualisation.
use super::{Preview, Profile, Runtime, Ui, bar, egui, l};
use crate::{
    files::{Browser, preview::log::Seek},
    ui::{self, theme::Caption as _},
};

fn tool_width(ui: &Ui, label: &str) -> f32 {
    ui::controls::action_width(ui, label, ui::Role::Secondary) - 2. * ui::theme::FIND_GAP
}

fn tool(ui: &mut Ui, selected: bool, label: &str) -> egui::Response {
    ui::theme::compact_option(
        ui,
        selected,
        label,
        Some([tool_width(ui, label), 28.]),
        false,
    )
}

pub(super) fn navigation(
    ui: &mut Ui,
    v: &mut Preview,
    live: bool,
    rt: &Runtime,
    p: &Profile,
    browser: &Browser,
) {
    if v.log.is_some() {
        let _ = v.poll();
    }
    let id = super::id_for_search(ui, p, v).with("whole-log");
    let Some(state) = v.log.as_mut() else {
        return;
    };
    let mut seek = None;
    if !live || v.find.open {
        state.stop();
    }
    if !live && state.search.open {
        v.find = Default::default();
        state.reset_search();
        state.search.open = false;
    }
    let size = v.source.size;
    let wide = ui.available_width() >= 620.;
    let strip = bar(ui).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.spacing_mut().item_spacing.x = 4.;
        ui::theme::control_row(ui, |ui| {
            if wide {
                ui::readonly_mark(ui);
                ui.add_space(6.);
            }
            ui.add_enabled_ui(live && !state.busy(), |ui| {
                if ui::secondary(ui, l("开头")) {
                    seek = Some(Seek::Head);
                }
                if ui
                    .add_enabled_ui(state.start > 0, |ui| ui::page_arrow(ui, true, l("上一页")))
                    .inner
                {
                    seek = Some(Seek::Before(state.start));
                }
                if ui
                    .add_enabled_ui(state.end < size, |ui| {
                        ui::page_arrow(ui, false, l("下一页"))
                    })
                    .inner
                {
                    seek = Some(Seek::After(state.end));
                }
                if ui::secondary(ui, l("末尾")) {
                    seek = Some(Seek::Tail);
                }
            });
            if seek.is_some() {
                state.stop();
                if state.search.open {
                    state.reset_search();
                    v.find = Default::default();
                }
            }
            if ui
                .add_enabled_ui(live && (!state.busy() || state.following), |ui| {
                    tool(ui, state.following, l("跟随")).on_hover_text(l(if state.search.open {
                        "回到最新"
                    } else {
                        "持续读取日志末尾，向上滚动时暂停"
                    }))
                })
                .inner
                .clicked()
            {
                if state.following {
                    state.stop();
                } else {
                    v.find = Default::default();
                    state.reset_search();
                    state.search.open = false;
                    state.following = true;
                    state.scroll = Some(true);
                    seek = Some(Seek::Tail);
                }
            }
            ui.separator();
            let page_open = v.find.open && !state.search.open;
            let page = l("本页查找");
            let whole = l("全文查找");
            let compact = ui.available_width()
                < tool_width(ui, page) + tool_width(ui, whole) + ui::theme::FIND_GAP;
            if tool(ui, page_open, if compact { l("本页") } else { page })
                .on_hover_text(l("在当前页查找"))
                .clicked()
            {
                state.stop();
                if page_open {
                    v.find = Default::default();
                } else {
                    if state.search.open {
                        state.reset_search();
                        state.search.open = false;
                        v.find.query = state.search.query.clone();
                        v.find.anchor = 0;
                        v.find.invalidate();
                    }
                    v.find.open = true;
                    v.find.focus = true;
                }
            }
            if ui
                .add_enabled_ui(live, |ui| {
                    tool(
                        ui,
                        state.search.open,
                        if compact { l("全文") } else { whole },
                    )
                    .on_hover_text(l("全文件查找"))
                    .clicked()
                })
                .inner
            {
                state.stop();
                state.search.open = !state.search.open;
                if state.search.open {
                    if v.find.open {
                        state.search.query = v.find.query.clone();
                    }
                    state.search.focus = true;
                } else {
                    state.reset_search();
                }
                v.find = Default::default();
            }
            if state.busy() && !state.following {
                ui::inline_loading(ui);
            }
            let label = if state.error.is_some() {
                l("读取失败").to_owned()
            } else if state.end == size && size > 0 {
                format!("{} · {}", l("末尾"), ui::ssh::file_size(size))
            } else if state.start == 0 && size > 0 {
                format!("{} · {}", l("开头"), ui::ssh::file_size(size))
            } else if size == 0 {
                "0 B".to_owned()
            } else {
                format!(
                    "{:.1}% · {}",
                    100. * state.end as f64 / size as f64,
                    ui::ssh::file_size(size)
                )
            };
            if ui.available_width() < 78. {
                return;
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.add(egui::Label::new(egui::RichText::new(label).size(12.).weak()).truncate())
                    .on_hover_text(format!(
                        "{}–{} / {} B",
                        state.start + u64::from(size != 0),
                        state.end,
                        size
                    ));
                if ui.available_width() > 180. {
                    ui.add_space(10.);
                    if state.cleaned {
                        ui.caption(l("控制字符已过滤"));
                    }
                    if v.result
                        .as_ref()
                        .is_some_and(|r| r.as_ref().is_ok_and(|page| page.wrapped))
                    {
                        ui.caption(l("长行已折行"));
                    }
                }
            });
        });
        if let Some(message) = state.error.filter(|_| matches!(v.result, Some(Ok(_)))) {
            ui.colored_label(ui.visuals().error_fg_color, l(message));
        } else if state.waiting > 0 {
            ui.caption(l("日志正在轮转，等待新文件。"));
        } else if state.changed {
            ui.caption(l("日志已截断，已读取新内容。"));
        }
    });
    ui.painter().hline(
        strip.response.rect.x_range(),
        strip.response.rect.bottom(),
        ui.visuals().widgets.noninteractive.bg_stroke,
    );
    if state.search.open
        && let Some(request) = full_search(ui, id, state, &mut v.find, (rt, p, &v.source))
    {
        seek = Some(request);
    }
    if state.due(ui.ctx()) {
        seek = Some(Seek::Tail);
    }
    if let Some(seek) = seek {
        v.request_log(rt, ui.ctx(), p, browser, seek);
    }
}

fn full_search(
    ui: &mut Ui,
    id: egui::Id,
    state: &mut crate::files::preview::log::Log,
    find: &mut crate::files::find::Find,
    (rt, p, source): (&Runtime, &Profile, &crate::files::preview::Source),
) -> Option<Seek> {
    use egui::{Align, Key, Modifiers, vec2};
    use ui::shortcuts::Action;
    let ctx = ui.ctx();
    let input_id = id.with("input");
    let ready = ui.is_enabled()
        && !egui::Popup::is_any_open(ctx)
        && ctx.memory(|m| m.top_modal_layer().is_none());
    if !ready {
        return None;
    }
    if let Some(result) = state.search.job.as_mut().and_then(crate::task::Task::poll) {
        state.search.job = None;
        if let Err(e) = result {
            state.reset_search();
            state.search.error = Some(e);
        }
    }
    let busy = state.busy();
    let s = &mut state.search;
    let composing = ui.input(|i| i.events.iter().any(|e| matches!(e, egui::Event::Ime(_))));
    let mut close = !composing && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape));
    s.focus |= Action::Find.take(ctx);
    let mut earlier = Action::Previous.take(ctx);
    let mut later = Action::Next.take(ctx);
    let enter = !composing
        && ui.memory(|m| m.has_focus(input_id))
        && ui.input_mut(|i| {
            if i.consume_key(Modifiers::SHIFT, Key::Enter) {
                later = true;
                false
            } else {
                i.consume_key(Modifiers::NONE, Key::Enter)
            }
        });
    let mut changed = false;
    let mut start = None;
    let mut jump = None;
    let mut stop = false;
    let (area, width, available_height) = ui::file_find::overlay(ui, id);
    area.default_width(width + 12.).show(ctx, |ui| {
        ui::theme::find_panel(ui, width, |ui| {
            let running = s.job.is_some();
            let (count, at, more) = s
                .results
                .try_lock()
                .map(|r| {
                    (
                        r.hits.len(),
                        s.selected
                            .and_then(|pos| r.hits.iter().position(|h| h.0.at == pos)),
                        r.start > 0,
                    )
                })
                .unwrap_or_default();
            let done = s.until.is_some() && !running;
            let counter = if !done || width < 300. {
                String::new()
            } else if let Some(i) = at {
                format!("{}/{}", i + 1, count)
            } else {
                count.to_string()
            };
            ui.horizontal(|ui| {
                let run = if running { l("停止") } else { l("查找") };
                let button = ui::controls::action_width(ui, l("停止"), ui::Role::Secondary).max(
                    ui::controls::action_width(ui, l("查找"), ui::Role::Secondary),
                );
                let field =
                    (width - button - ui::theme::FIND_GAP - ui::theme::FIND_STEP_WIDTH).max(70.);
                let input = ui
                    .allocate_ui_with_layout(
                        vec2(field, 28.),
                        egui::Layout::left_to_right(Align::Center),
                        |ui| {
                            ui.set_width(field);
                            ui::search_input(
                                ui,
                                input_id,
                                &mut s.query,
                                l("从末尾查找"),
                                &counter,
                                28.,
                                512,
                            )
                        },
                    )
                    .inner;
                if std::mem::take(&mut s.focus) {
                    input.request_focus();
                }
                changed = input.changed();
                let can_start = !s.query.is_empty() && !busy && !changed;
                if running {
                    stop = ui::theme::compact_option(ui, false, run, Some([button, 28.]), false)
                        .clicked();
                } else {
                    let scan = ui
                        .add_enabled_ui(can_start, |ui| {
                            ui::theme::compact_option(ui, false, run, Some([button, 28.]), false)
                                .on_hover_text(l("从末尾查找"))
                                .clicked()
                        })
                        .inner;
                    if can_start && (scan || (enter && (!done || count == 0))) {
                        start = Some((source.size, false));
                    } else if enter {
                        earlier = true;
                    }
                }
                let prev = can_start
                    && !running
                    && (at.is_none_or(|i| i + 1 < count) && count > 0
                        || more
                        || !done && state.start > 0);
                let next = can_start && !running && at.is_some_and(|i| i > 0);
                let step = ui::controls::search_arrows(ui, prev, next);
                earlier = prev && (earlier || step == Some(true));
                later = next && (later || step == Some(false));
                close |= ui::close_button(ui).clicked();
            });
            if changed || close {
                return;
            }
            if let Some(error) = s.error {
                ui.colored_label(ui::theme::colors(ui).failure, l(error));
            }
            if running {
                let area = ui
                    .allocate_exact_size(vec2(width, 2.), egui::Sense::hover())
                    .0;
                ui::progress_line(ui, area);
            }
            let Ok(r) = s.results.try_lock() else {
                ctx.request_repaint();
                return;
            };
            if earlier {
                if let Some(hit) = r.hits.get(at.map_or(0, |i| i + 1)) {
                    jump = Some(hit.0);
                } else {
                    start = Some((if done { r.start } else { state.start }, true));
                }
            } else if later && let Some(i) = at.and_then(|i| i.checked_sub(1)) {
                jump = r.hits.get(i).map(|hit| hit.0);
            }
            let Some(until) = s.until else {
                return;
            };
            if s.previous && !running && !busy {
                jump = r.hits.first().map(|hit| hit.0);
                s.previous = false;
            }
            ui.horizontal(|ui| {
                if !r.hits.is_empty() {
                    let title = l(if s.expanded {
                        "收起结果"
                    } else {
                        "显示结果"
                    });
                    if tool(ui, false, title).clicked() {
                        s.expanded = !s.expanded;
                    }
                } else if !running {
                    ui.caption(l("已查范围内未找到"));
                }
                ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                    if !r.hits.is_empty() {
                        ui::controls::copy_result(
                            ui,
                            l("复制本批匹配片段和字节位置"),
                            || r.snippets(),
                        );
                    }
                    if running {
                        ui.caption(format!(
                            "{} / {}",
                            ui::ssh::file_size(until.saturating_sub(r.start)),
                            ui::ssh::file_size(until)
                        ));
                    } else if r.start > 0
                        && ui
                            .add_enabled_ui(!busy, |ui| {
                                tool(ui, false, l("继续向前查找")).clicked()
                            })
                            .inner
                    {
                        start = Some((r.start, false));
                    }
                    if !running && until > r.start && ui.available_width() > 70. {
                        let range = format!("{}–{} B", r.start, until - 1);
                        let hint = format!("{} · {range}", l("已查范围"));
                        ui.add(
                            egui::Label::new(egui::RichText::new(range).size(12.).weak())
                                .truncate(),
                        )
                        .on_hover_text(hint);
                    }
                });
            });
            if s.expanded && !r.hits.is_empty() {
                ui.separator();
                // An Area remembers the previous frame's size. Reserve whole rows
                // explicitly so a newly populated list can grow past the input.
                let lines = (available_height / 96.)
                    .floor()
                    .clamp(1., 6.)
                    .min(r.hits.len() as f32);
                let height = lines * 32. - 4.;
                let offset_width =
                    ((until.to_string().len() as f32 + 2.) * 8. + 24.).min(width * 0.4);
                egui::ScrollArea::vertical()
                    .id_salt(("log-hits", until))
                    .max_height(height)
                    .min_scrolled_height(height)
                    .show_rows(ui, 28., r.hits.len(), |ui, range| {
                        for i in range {
                            let (hit, line, context) = &r.hits[i];
                            let (row, response) =
                                ui.allocate_exact_size(vec2(width - 6., 28.), egui::Sense::click());
                            let colors = ui::theme::colors(ui);
                            if response.hovered() || at == Some(i) {
                                ui.painter().rect_filled(row, 7., colors.hover);
                            }
                            let sep = row.left() + offset_width;
                            ui::cells::caption(
                                ui,
                                row.with_max_x(sep),
                                &format!("{} B", hit.at),
                                true,
                                colors.muted,
                            );
                            result_line(ui, row.with_min_x(sep), line, &s.query, hit.column);
                            if response
                                .on_hover_cursor(egui::CursorIcon::PointingHand)
                                .on_hover_text(format!("{} B\n{context}", hit.at))
                                .clicked()
                                && !busy
                            {
                                jump = Some(*hit);
                            }
                        }
                    });
            }
        });
    });
    if close || changed {
        state.reset_search();
        state.search.open = !close;
        *find = Default::default();
        ctx.request_repaint();
        return None;
    }
    if stop {
        s.job = None;
        s.previous = false;
    }
    if let Some((end, previous)) = start {
        *find = Default::default();
        s.start(rt, ctx, p, source, end, previous);
        s.expanded = !previous;
        s.focus = true;
        ctx.request_repaint();
    } else if let Some(hit) = jump.filter(|_| !busy) {
        s.selected = Some(hit.at);
        s.expanded = false;
        s.focus = true;
        *find = Default::default();
        return Some(Seek::Hit(hit));
    }
    None
}

// Keep the match visible even when a long timestamp or JSON prefix
// would otherwise take up the entire line.
fn result_line(ui: &Ui, rect: egui::Rect, line: &str, query: &str, at: usize) {
    let p = ui::theme::colors(ui);
    if query.is_empty() || !line.get(at..).is_some_and(|s| s.starts_with(query)) {
        ui::cells::caption(ui, rect, line, true, p.ink);
        return;
    };
    let mut layout = egui::text::LayoutJob::default();
    let font = egui::FontId::monospace(13.);
    let regular = egui::TextFormat::simple(font.clone(), p.ink);
    let mut mark = egui::TextFormat::simple(font, p.match_ink);
    mark.background = p.match_fill;
    let budget = ((rect.width() - 20.) / 8.).max(0.) as usize;
    let before = &line[..at];
    let prefix = before
        .char_indices()
        .rev()
        .nth(budget.saturating_sub(query.chars().count() + 3) * 2 / 3)
        .map_or(0, |(i, c)| i + c.len_utf8());
    if prefix > 0 {
        layout.append("…", 0., regular.clone());
    }
    layout.append(&before[prefix..], 0., regular.clone());
    layout.append(query, 0., mark);
    layout.append(&line[at + query.len()..], 0., regular);
    layout.wrap.max_rows = 1;
    layout.wrap.max_width = (rect.width() - 16.).max(1.);
    layout.wrap.break_anywhere = true;
    let text = ui.painter().layout_job(layout);
    let pos = rect.left_center() + egui::vec2(6., -text.size().y * 0.5);
    ui.painter_at(rect).galley(pos, text, p.ink);
}

#[cfg(test)]
mod tests;
