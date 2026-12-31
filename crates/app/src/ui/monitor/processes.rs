//! The first snapshot starts with the panel. Sorting preserves remote row IDs.
use crate::files::processes::{UNAVAILABLE, UNSUPPORTED, UNVERIFIED};
use crate::ui::theme::Caption as _;
use crate::{Profile, files::processes::Processes, locale::localize as l, ui};
use eframe::egui::{self, Sense, Ui, vec2};
use tokio::runtime::Runtime;

pub(super) fn show(ui: &mut Ui, state: &mut Processes, rt: &Runtime, p: &Profile) {
    state.advance(rt, ui.ctx(), p);
    ui.add_space(4.);
    ui.separator();
    ui.horizontal_wrapped(|ui| {
        ui.label(ui::bold(l("进程"), 14.));
        crate::ui::theme::choice(ui, &mut state.by_memory, false, "CPU");
        crate::ui::theme::choice(ui, &mut state.by_memory, true, l("内存"));
        if state.busy() && (state.rows.is_empty() || state.stopping) {
            ui::inline_loading(ui);
            ui.caption(l(if state.rows.is_empty() {
                "加载中…"
            } else {
                "正在发送 SIGTERM…"
            }));
        }
    });
    if state.notice.is_none() && !state.rows.is_empty() && !state.rows.iter().any(|r| r.allowed) {
        let reason = state.rows[0]
            .reason
            .filter(|r| matches!(*r, UNSUPPORTED | UNVERIFIED))
            .unwrap_or("当前没有可停止的进程。点击锁图标查看原因。");
        ui.caption(l(reason));
    }
    if let Some(notice) = state.notice {
        ui.horizontal_wrapped(|ui| {
            ui.label(l(notice));
            if notice == "无法读取进程。请检查 SSH 权限、Linux /proc 和 /usr/bin/python3。"
                && ui::secondary(ui, l("重试"))
            {
                state.refresh(rt, ui.ctx().clone(), p);
            }
        });
    }
    if !state.rows.is_empty() || !state.filter.is_empty() {
        let id = ui.make_persistent_id(("process-filter", p.id));
        process_list(ui, state, id);
    }
    if let Some(i) = state.review
        && let Some(row) = state.rows.get(i)
    {
        let mut confirm = false;
        let mut cancel = false;
        let result = ui::modal(ui.ctx(), "stop_process").show(ui.ctx(), |ui| {
            ui.set_width(392_f32.min((ui.ctx().content_rect().width() - 60.).max(200.)));
            ui.spacing_mut().item_spacing = vec2(8., 8.);
            crate::ui::theme::dialog_label(ui, ui::bold(l("确认停止"), 17.));
            ui::remote::target(ui, p, &format!("PID {} · {}", row.pid, row.name));
            ui.label(l("将发送 SIGTERM，可能中断服务或丢失未保存的数据。"));
            ui.add_space(4.);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                confirm = ui
                    .add_enabled_ui(state.can_stop(i), |ui| ui::danger(ui, l("确认停止")))
                    .inner;
                cancel = ui::secondary(ui, l("取消"));
            });
        });
        if result.should_close() || cancel {
            state.review = None;
        } else if confirm {
            state.confirm();
        }
    }
}

fn stop_button(ui: &mut Ui, width: f32, pid: u32) -> bool {
    let (slot, _) = ui.allocate_exact_size(vec2(width, 25.), Sense::hover());
    let rect = egui::Rect::from_center_size(slot.center(), vec2(25., 25.));
    let hit = ui
        .interact(rect, ui.id().with("stop"), Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(l("停止"));
    hit.widget_info(|| {
        egui::WidgetInfo::labeled(
            egui::WidgetType::Button,
            ui.is_enabled(),
            format!("{} PID {pid}", l("停止")),
        )
    });
    let color = ui.visuals().error_fg_color;
    ui::icon_background(ui, &hit, rect);
    ui.painter()
        .circle_stroke(rect.center(), 6., egui::Stroke::new(1.25_f32, color));
    ui.painter().rect_filled(
        egui::Rect::from_center_size(rect.center(), vec2(5., 5.)),
        0.7,
        color,
    );
    hit.clicked()
}
fn process_list(ui: &mut Ui, state: &mut Processes, id: egui::Id) {
    let hint = format!("{} / PID", l("名称"));
    // egui relinquishes focus before drawing the frame that contains Escape.
    let clear = ui.is_enabled()
        && !egui::Popup::is_any_open(ui.ctx())
        && ui.ctx().memory(|m| m.top_modal_layer().is_none())
        && ui.memory(|m| m.had_focus_last_frame(id))
        && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
    if clear {
        state.filter.clear();
        ui.memory_mut(|m| m.surrender_focus(id));
    }
    let field = ui::search_input(ui, id, &mut state.filter, &hint, "", 28., 128);
    table(ui, state, field.changed() || clear);
}

fn table(ui: &mut Ui, state: &mut Processes, reset: bool) {
    let count = state.sorted_indices().len();
    let width = (ui.available_width() - 8.).max(205.);
    let widths = [width - 160., 52., 56., 52.];
    let metric = if state.by_memory { "MiB" } else { "CPU %" };
    egui::ScrollArea::horizontal()
        .id_salt("process_columns")
        .show(ui, |ui| {
            ui.set_width(width);
            ui.spacing_mut().item_spacing = vec2(0., 0.);
            ui.horizontal(|ui| {
                let header = egui::Rect::from_min_size(ui.cursor().min, vec2(width, 25.));
                ui.painter().rect_filled(header, 0., ui::rail_color(ui));
                for (w, label) in widths
                    .into_iter()
                    .zip([l("名称"), "PID", metric, l("操作")])
                {
                    ui.add_sized(
                        [w, 25.],
                        egui::Label::new(egui::RichText::new(label).size(11.).weak()).truncate(),
                    );
                }
            });
            if count == 0 && !state.rows.is_empty() {
                ui.allocate_ui_with_layout(
                    vec2(width, 175.),
                    egui::Layout::centered_and_justified(egui::Direction::TopDown),
                    |ui| ui.caption(l("无匹配项")),
                );
                return;
            }
            let mut scroll = egui::ScrollArea::vertical()
                .id_salt("process_rows")
                .auto_shrink([false, false])
                .min_scrolled_height(175.)
                .max_height(175.);
            if reset {
                scroll = scroll.vertical_scroll_offset(0.);
            }
            scroll.show_rows(ui, 25., count, |ui, range| {
                for index in range {
                    let i = state.sorted_indices()[index];
                    let allowed = state.can_stop(i);
                    let busy = state.busy();
                    let r = &state.rows[i];
                    ui.push_id((r.pid, r.start_ticks), |ui| {
                        ui.horizontal(|ui| {
                            let name = ui
                                .add_sized(
                                    [widths[0], 25.],
                                    egui::Label::new(&r.name).truncate().sense(Sense::click()),
                                )
                                .on_hover_cursor(egui::CursorIcon::PointingHand)
                                .on_hover_text(l("复制名称"));
                            if name.clicked() {
                                ui.ctx().copy_text(r.name.clone());
                            }
                            let value = if state.by_memory {
                                format!("{:.1}", r.rss as f64 / 1_048_576.)
                            } else {
                                format!("{:.1}", f64::from(r.tenths) / 10.)
                            };
                            for (w, text) in widths[1..3].iter().zip([r.pid.to_string(), value]) {
                                ui.add_sized([*w, 25.], egui::Label::new(&text).truncate());
                            }
                            let copy = ui::icon_button(ui, "copy", l("复制 PID"), vec2(26., 25.));
                            if copy.clicked() {
                                ui.ctx().copy_text(r.pid.to_string());
                                copy.show_tooltip_text(l("已复制"));
                            }
                            if allowed {
                                if stop_button(ui, 26., r.pid) {
                                    state.review = Some(i);
                                }
                            } else {
                                let reason = r.reason.unwrap_or(if busy {
                                    "加载中…"
                                } else {
                                    UNAVAILABLE
                                });
                                let lock =
                                    ui::icon_button(ui, "read-only", l(reason), vec2(26., 25.));
                                if lock.clicked() {
                                    lock.show_tooltip_text(format!(
                                        "{} · PID {}\n{}",
                                        r.name,
                                        r.pid,
                                        l(reason)
                                    ));
                                }
                            }
                        });
                    });
                }
            });
        });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::files::processes::Row;

    #[test]
    fn sort_changes_keep_remote_indices_stable() {
        let mut state = Processes::default();
        for (pid, tenths, rss) in [(17, 70, 4), (10, 20, 8), (5, 70, 2)] {
            state.rows.push(Row {
                pid,
                start_ticks: 1,
                name: "worker".into(),
                tenths,
                rss,
                allowed: false,
                reason: Some(UNAVAILABLE),
            });
        }
        assert_eq!(state.sorted_indices(), [2, 0, 1]);
        state.by_memory = true;
        assert_eq!(state.sorted_indices(), [1, 0, 2]);
        assert_eq!(state.rows[1].pid, 10);
        state.by_memory = false;
        assert_eq!(state.sorted_indices(), [2, 0, 1]);
        state.filter = " WORk ".into();
        assert_eq!(state.sorted_indices(), [2, 0, 1]);
        state.filter = "10".into();
        assert_eq!(state.sorted_indices(), [1]);
        state.by_memory = true;
        assert_eq!(state.sorted_indices(), [1]);
        state.filter = "absent".into();
        assert!(state.sorted_indices().is_empty());
    }
    #[test]
    fn filtering_pid_and_escape_keep_the_panel_stable() {
        let ctx = egui::Context::default();
        let id = egui::Id::new("process-filter-test");
        let mut state = Processes::default();
        state.rows.extend((10..22).map(|pid| Row {
            pid,
            start_ticks: 1,
            name: "worker".into(),
            allowed: false,
            reason: Some(UNAVAILABLE),
            tenths: 5,
            rss: 200,
        }));
        let frame = |state: &mut Processes, events: Vec<egui::Event>| {
            let mut height = 0.;
            let _ = ctx.run(
                egui::RawInput {
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        ui.allocate_ui(vec2(220., 255.), |ui| {
                            process_list(ui, state, id);
                            assert!(ui.min_size().x <= 221.);
                            height = ui.min_size().y;
                        });
                    });
                },
            );
            height
        };
        let height = frame(&mut state, vec![]);
        ctx.memory_mut(|m| m.request_focus(id));
        assert_eq!(
            frame(&mut state, vec![egui::Event::Text("20".into())]),
            height
        );
        assert_eq!(state.sorted_indices(), [10]);
        let escape = egui::Event::Key {
            key: egui::Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        assert_eq!(frame(&mut state, vec![escape]), height);
        assert!(state.filter.is_empty());
        assert_eq!(state.sorted_indices().len(), 12);
    }
    #[test]
    fn only_selected_metric_is_present() {
        for (memory, shown, hidden) in [(false, "CPU %", "MiB"), (true, "MiB", "CPU %")] {
            let ctx = egui::Context::default();
            let mut state = Processes::default();
            state.by_memory = memory;
            let out = ctx.run(Default::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| table(ui, &mut state, false));
            });
            let has = |text: &str| {
                out.shapes.iter().any(
                    |shape| matches!(&shape.shape,egui::Shape::Text(t) if t.galley.text()==text),
                )
            };
            assert!(has(shown) && !has(hidden));
        }
    }
    #[test]
    fn process_table_has_seven_visible_rows_and_stays_inside_sidebar() {
        let mut state = Processes::default();
        state.rows.extend((1..=128).map(|pid| Row {
            pid,
            start_ticks: 1,
            name: "编译任务".repeat(12),
            allowed: false,
            reason: Some(UNAVAILABLE),
            tenths: 2000,
            rss: 8_123_456,
        }));
        for theme in [egui::Theme::Dark, egui::Theme::Light] {
            let ctx = egui::Context::default();
            ctx.set_theme(theme);
            let _ = ctx.run(Default::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    for width in [220., 265., 340.] {
                        ui.allocate_ui(vec2(width, 255.), |ui| {
                            table(ui, &mut state, false);
                            let size = ui.min_size();
                            assert!(size.x <= width + 1., "width {width}: {size:?}");
                            assert!((199. ..=222.).contains(&size.y), "{size:?}");
                        });
                    }
                });
            });
        }
    }
}
