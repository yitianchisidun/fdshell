//! MCP-only client and operation views.
use super::{
    Desktop,
    audit::{Filter, History, PAGE, RESULTS},
    cells::{caption, line},
    localize as l, rail_color, success,
};
use crate::mcp::Entry;
use crate::ui::theme::Caption as _;
use eframe::egui::{self, Align, Color32, Layout, Rect, Ui, vec2};
fn choose(ui: &mut Ui, id: &str, labels: &[&str], choice: &mut usize) {
    crate::ui::theme::combo(id)
        .width(110.)
        .truncate()
        .selected_text(l(labels[*choice]))
        .show_ui(ui, |ui| {
            for (i, label) in labels.iter().enumerate() {
                crate::ui::theme::choice(ui, choice, i, l(label));
            }
        });
}
fn modes(ui: &mut Ui, f: &mut Filter) {
    let mut choice = usize::from(f.current);
    let width = (ui.available_width() - 40.).clamp(164., 256.);
    ui.allocate_ui_with_layout(vec2(width, 33.), Layout::top_down(Align::Min), |ui| {
        ui.set_width(width);
        super::theme::segments(ui, &mut choice, &[l("操作记录"), l("在线客户端")]);
    });
    f.current = choice == 1;
}

fn toolbar(ui: &mut Ui, h: &mut History) {
    let old = h.filter.clone();
    egui::Frame::new()
        .inner_margin(egui::Margin::symmetric(14, 10))
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing = vec2(8., 9.);
            ui.horizontal(|ui| {
                modes(ui, &mut h.filter);
                if !h.filter.current && (!h.rows.is_empty() || h.page > 0) {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui
                            .add_enabled_ui(!h.deleting, |ui| {
                                super::icon_button(
                                    ui,
                                    "trash",
                                    l("清空全部记录"),
                                    super::TOOL_BUTTON,
                                )
                            })
                            .inner
                            .clicked()
                        {
                            h.confirm = Some(None);
                        }
                    });
                }
            });
            if !h.filter.current {
                let narrow = ui.available_width() < 430.;
                let width =
                    (ui.available_width() - if narrow { 0. } else { 248. }).clamp(96., 440.);
                let filters = |ui: &mut Ui, f: &mut Filter| {
                    ui.spacing_mut().interact_size.y = 32.;
                    choose(ui, "scope", &super::audit::scope_labels(), &mut f.scope);
                    choose(ui, "result", &RESULTS, &mut f.result);
                };
                ui.horizontal(|ui| {
                    let hit = ui
                        .allocate_ui_with_layout(
                            vec2(width, 32.),
                            Layout::top_down(Align::Min),
                            |ui| {
                                ui.set_width(width);
                                super::search_box(
                                    ui,
                                    &mut h.filter.text,
                                    l("搜索客户端或命令"),
                                    "",
                                    32.,
                                )
                            },
                        )
                        .inner;
                    if ui.is_enabled() && crate::ui::shortcuts::Action::Find.take(ui.ctx()) {
                        hit.request_focus();
                    }
                    if !narrow {
                        filters(ui, &mut h.filter);
                    }
                });
                if narrow {
                    ui.horizontal(|ui| filters(ui, &mut h.filter));
                }
            }
        });
    if old != h.filter {
        h.seek(0);
        if old.text != h.filter.text {
            h.invalidate(true);
        }
    }
}
fn pager(ui: &mut Ui, h: &mut History) {
    if h.page == 0 && h.rows.len() <= PAGE {
        return;
    }
    egui::TopBottomPanel::bottom("audit_pager")
        .exact_height(38.)
        .show_inside(ui, |ui| {
            ui.horizontal_centered(|ui| {
                ui.add_space(12.);
                ui.add_enabled_ui(h.pending.is_none(), |ui| {
                    let prev = ui
                        .add_enabled_ui(h.page > 0, |ui| super::page_arrow(ui, true, l("上一页")))
                        .inner;
                    let seek = super::pager::jump(
                        ui,
                        h.page,
                        super::pager::Total::known(h.total.div_ceil(PAGE)),
                        false,
                    )
                    .page;
                    let next = ui
                        .add_enabled_ui(h.rows.len() > PAGE, |ui| {
                            super::page_arrow(ui, false, l("下一页"))
                        })
                        .inner;
                    ui.add_space(12.);
                    let first = h.page * PAGE;
                    ui.caption(format!(
                        "{}–{} / {}",
                        first + usize::from(!h.rows.is_empty()),
                        first + h.rows.len().min(PAGE),
                        h.total
                    ));
                    if let Some(page) = seek {
                        h.seek(page);
                    } else if prev {
                        h.seek(h.page.saturating_sub(1));
                    } else if next {
                        h.seek(h.page + 1);
                    }
                });
            });
        });
}
fn color(ui: &Ui, result: usize) -> Color32 {
    match result {
        1 => success(ui),
        2 => ui.visuals().error_fg_color,
        3 => ui.visuals().weak_text_color(),
        _ => ui.visuals().warn_fg_color,
    }
}
fn badge(ui: &Ui, mut area: Rect, text: &str, ink: Color32) {
    ui.painter_at(area)
        .circle_filled(area.left_center() + vec2(14., 0.), 3., ink);
    area.min.x += 12.;
    caption(ui, area, l(text), false, ink);
}
fn row(ui: &mut Ui, selected: bool) -> (Rect, egui::Response) {
    let (r, response) =
        ui.allocate_exact_size(vec2(ui.available_width(), 41.), egui::Sense::click());
    super::theme::table_row(ui, r, &response, selected);
    line(ui, r);
    (r, response.on_hover_cursor(egui::CursorIcon::PointingHand))
}
fn columns(r: Rect) -> [Rect; 4] {
    let w = r.width();
    let edges = {
        let time = if w < 490. { 83. } else { 105. };
        let result = if w < 490. { 81. } else { 114. };
        [0., time, time + (w - time - result) * 0.36, w - result, w]
    };
    std::array::from_fn(|i| {
        Rect::from_min_size(
            r.min + vec2(edges[i], 0.),
            vec2(edges[i + 1] - edges[i], r.height()),
        )
    })
}
fn header(ui: &mut Ui) {
    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 41.), egui::Sense::hover());
    ui.painter().rect_filled(r, 0., rail_color(ui));
    let labels = ["时间", "客户端", "操作", "结果"];
    for (i, c) in columns(r).into_iter().enumerate() {
        let mut c = c;
        if i == 0 && r.width() > 540. {
            c.min.x += 14.;
        }
        let text = l(labels[i]).to_string();
        caption(ui, c, &text, false, ui.visuals().weak_text_color());
    }
    line(ui, r);
}
fn empty(ui: &mut Ui, text: &str) {
    super::empty_notice(ui, l(text));
}
pub(super) fn list(ui: &mut Ui, h: &mut History) {
    pager(ui, h);
    if h.pending.is_some() && !h.rows.is_empty() {
        super::progress_line(ui, ui.available_rect_before_wrap());
    }
    if h.rows.is_empty() {
        if h.pending.is_some() {
            super::loading_panel(ui, ui.available_rect_before_wrap(), false);
        } else {
            empty(
                ui,
                if h.filter == Filter::default() {
                    "客户端通过 MCP 接入或调用工具后，记录会显示在这里"
                } else {
                    "无匹配记录"
                },
            );
        }
        return;
    }
    header(ui);
    let mut area = egui::ScrollArea::vertical()
        .id_salt("mcp-events")
        .auto_shrink([false; 2]);
    if std::mem::take(&mut h.reset) {
        area = area.vertical_scroll_offset(0.);
    }
    area.show_rows(ui, 41., h.rows.len().min(PAGE), |ui, range| {
        for i in range {
            let (id, e) = &h.rows[i];
            let selected = h.selected == Some(*id);
            let (r, hit) = row(ui, selected);
            let [mut time, client, action, result] = columns(r);
            if r.width() > 540. {
                time.min.x += 14.;
            }
            caption(ui, time, &e.clock(), false, ui.visuals().weak_text_color());
            caption(ui, client, &e.client, false, ui.visuals().text_color());
            let operation = l(e.action);
            let summary = if e.target.is_some() && action.width() > 184. {
                format!("{}  ·  {operation}", e.service)
            } else {
                operation.to_owned()
            };
            caption(ui, action, &summary, false, ui.visuals().text_color());
            hit.widget_info(|| {
                egui::WidgetInfo::selected(
                    egui::WidgetType::SelectableLabel,
                    ui.is_enabled(),
                    selected,
                    format!(
                        "{} {} {} {}",
                        e.client,
                        e.service,
                        operation,
                        l(RESULTS[if e.ok { 1 } else { 2 }])
                    ),
                )
            });
            let state = if e.ok { 1 } else { 2 };
            badge(ui, result, RESULTS[state], color(ui, state));
            if hit.clicked() {
                h.selected = (!selected).then_some(*id);
                ui.ctx().request_repaint();
            }
        }
    });
}
fn detail(
    ui: &mut Ui,
    id: u64,
    e: &Entry,
    body: Option<&str>,
    confirm: &mut Option<Option<u64>>,
) -> bool {
    let result = if e.ok { 1 } else { 2 };
    let mut close = false;
    ui.painter().vline(
        ui.min_rect().left(),
        ui.max_rect().y_range(),
        ui.visuals().widgets.noninteractive.bg_stroke,
    );
    egui::Frame::new().inner_margin(18).show(ui, |ui| {
        ui.spacing_mut().item_spacing = vec2(8., 12.);
        ui.horizontal(|ui| {
            ui.caption(l("操作详情"));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                close = super::close_button(ui).clicked();
            });
        });
        super::theme::edge_scroll(ui, 18., |ui, content_width| {
            egui::ScrollArea::vertical()
                .id_salt(("detail", id))
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    ui.set_width(content_width);
                    ui.label(super::bold(l(e.action), 17.));
                    ui.add_space(4.);
                    if ui.available_height() < 280. {
                        ui.spacing_mut().item_spacing.y = 6.;
                    }
                    for (key, value) in [
                        ("结果", l(RESULTS[result]).to_owned()),
                        ("客户端", e.client.clone()),
                        (
                            "目标",
                            e.target
                                .map_or_else(|| "—".into(), |n| format!("{} #{n}", e.service)),
                        ),
                        ("来源", "MCP · stdio".to_owned()),
                        ("时间", e.stamp()),
                        ("事件编号", format!("#{id}")),
                    ] {
                        ui.horizontal_top(|ui| {
                            ui.allocate_ui_with_layout(
                                vec2(74., 20.),
                                Layout::top_down(Align::Min),
                                |ui| {
                                    ui.set_width(74.);
                                    ui.caption(l(key));
                                },
                            );
                            let ink = if key == "结果" {
                                color(ui, result)
                            } else {
                                ui.visuals().text_color()
                            };
                            ui.add(egui::Label::new(egui::RichText::new(value).color(ink)).wrap());
                        });
                    }
                    ui.separator();
                    if let Some(text) = e.command {
                        let loaded = body.filter(|s| !s.is_empty());
                        if e.detail.is_some() {
                            ui.caption(text.split_once('(').map_or(text, |p| p.0));
                        } else {
                            ui.caption(l("工具命令"));
                        }
                        let text = loaded.unwrap_or(text);
                        egui::Frame::new()
                            .fill(rail_color(ui))
                            .inner_margin(10)
                            .corner_radius(super::theme::RADIUS)
                            .show(ui, |ui| {
                                let bounds = ui.available_rect_before_wrap();
                                ui.set_width(bounds.width());
                                let button = Rect::from_min_size(
                                    bounds.right_top() - vec2(23., 2.),
                                    vec2(23., 23.),
                                );
                                ui.allocate_ui_with_layout(
                                    vec2((bounds.width() - 29.).max(1.), 23.),
                                    Layout::top_down(Align::Min),
                                    |ui| {
                                        ui.add(
                                            egui::Label::new(egui::RichText::new(text).monospace())
                                                .wrap(),
                                        );
                                    },
                                );
                                if super::copy_button(ui, button).clicked() {
                                    ui.ctx().copy_text(text.to_owned());
                                }
                            });
                        if e.detail.is_some() {
                            if text.contains("⟦…⟧") {
                                ui.caption(l("凭据或消息正文已遮蔽。"));
                            } else if loaded.is_none() {
                                ui.caption(l("正在加载…"));
                            }
                        } else if text.ends_with("(…)") {
                            ui.caption(l(if text == "fdshell_ssh_exec(…)" {
                                "自定义 SSH 命令可能包含密钥或密码，未保存原文。"
                            } else {
                                "仅记录操作类型，未保存具体参数。"
                            }));
                        }
                    }
                    if super::secondary(ui, l("删除记录")) {
                        *confirm = Some(Some(id));
                    }
                })
        });
    });
    close
}

impl Desktop {
    pub(super) fn audit_page(&mut self, ui: &mut Ui) {
        let mut h = std::mem::take(&mut self.shell.history);
        let escape_blocked = h.confirm.is_some()
            || egui::Popup::is_any_open(ui.ctx())
            || ui.ctx().wants_keyboard_input();
        toolbar(ui, &mut h);
        if let Some(db) = self.journal.as_ref().filter(|db| !db.failed()) {
            h.refresh(ui.ctx(), db);
            h.command_detail(db);
            if let Some(target) = h.confirm {
                let r = super::modal(ui.ctx(), "audit-delete").show(ui.ctx(), |ui| {
                    ui.set_width((ui.ctx().content_rect().width() - 54.).clamp(228., 340.));
                    ui.spacing_mut().item_spacing = vec2(10., 14.);
                    crate::ui::theme::dialog_label(
                        ui,
                        super::bold(
                            l(if target.is_some() {
                                "删除记录"
                            } else {
                                "清空全部记录"
                            }),
                            17.,
                        ),
                    );
                    if let Some(id) = target {
                        ui.monospace(format!("#{id}"));
                    }
                    ui.label(l(if target.is_some() {
                        "删除后无法恢复。"
                    } else {
                        "将删除全部 MCP 记录，包括筛选外的记录。"
                    }));
                    ui.allocate_ui_with_layout(
                        vec2(ui.available_width(), super::theme::CONTROL),
                        Layout::right_to_left(Align::Center),
                        |ui| {
                            let confirm = super::danger(
                                ui,
                                l(if target.is_some() {
                                    "确认删除"
                                } else {
                                    "清空全部记录"
                                }),
                            );
                            if super::secondary(ui, l("取消")) {
                                h.confirm = None;
                            }
                            if confirm {
                                h.pending = Some(db.delete(target));
                                h.deleting = true;
                                h.confirm = None;
                                h.selected = None;
                            }
                        },
                    );
                });
                if r.should_close() {
                    h.confirm = None;
                }
            }
            if h.filter.current {
                if self.mcp.slots.iter().all(|ep| ep.client.is_empty())
                    && !self.mcp.access.pairings().has_entries()
                {
                    empty(ui, "当前没有在线的 MCP 客户端");
                } else {
                    egui::ScrollArea::vertical()
                        .id_salt("online-sessions")
                        .auto_shrink([false, true])
                        .show(ui, |ui| {
                            egui::Frame::new()
                                .inner_margin(egui::Margin::symmetric(14, 0))
                                .show(ui, |ui| {
                                    ui.set_width(ui.available_width());
                                    super::agent::sessions(
                                        ui,
                                        &mut self.mcp,
                                        &self.book.profiles,
                                        self.journal.as_ref(),
                                    );
                                });
                        });
                }
            } else {
                if ui.is_enabled()
                    && !escape_blocked
                    && h.selected.is_some()
                    && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
                {
                    h.selected = None;
                }
                let width = ui.available_width();
                let drawer = if h.selected.is_none() {
                    0.
                } else if width < 750. {
                    width
                } else {
                    328.
                };
                let height = ui.available_height();
                ui.spacing_mut().item_spacing = vec2(0., 0.);
                ui.horizontal_top(|ui| {
                    if drawer < width {
                        ui.allocate_ui_with_layout(
                            vec2(width - drawer, height),
                            Layout::top_down(Align::Min),
                            |ui| {
                                ui.set_width(width - drawer);
                                list(ui, &mut h);
                            },
                        );
                    }
                    if drawer > 0.
                        && let Some((id, e)) = h.rows.iter().find(|(id, _)| Some(*id) == h.selected)
                    {
                        let close = ui
                            .allocate_ui_with_layout(
                                vec2(drawer, height),
                                Layout::top_down(Align::Min),
                                |ui| {
                                    ui.set_width(drawer);
                                    detail(
                                        ui,
                                        *id,
                                        e,
                                        h.loaded
                                            .as_ref()
                                            .filter(|(k, _)| k == id)
                                            .map(|(_, s)| s.as_str()),
                                        &mut h.confirm,
                                    )
                                },
                            )
                            .inner;
                        if close {
                            h.selected = None;
                        }
                    }
                });
            }
        } else {
            empty(ui, "审计存储不可用，已禁用接入");
        }
        self.shell.history = h;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore = "GPU audit details gallery, FDSHELL_GLASS_PATH"]
    fn command_detail_capture() -> Result<(), Box<dyn std::error::Error>> {
        let folder = std::path::PathBuf::from(std::env::var("FDSHELL_GLASS_PATH")?);
        std::fs::create_dir_all(&folder)?;
        let rt = tokio::runtime::Builder::new_current_thread().build()?;
        let ctx = egui::Context::default();
        crate::apply_mono(&ctx, crate::desktop_fonts(), Default::default());
        super::super::theme::install(&ctx);
        let mut capture = super::super::test_frame::Capture::new(&rt, &ctx)?;
        for (driver, tool, cmd) in [
            ("SSH / SFTP", "fdshell_ssh_exec(…)", "pwd | head -n 1"),
            (
                "PostgreSQL",
                "fdshell_sql_query(…)",
                "SELECT id, total\nFROM public.orders\nWHERE id = 42 LIMIT 1",
            ),
        ] {
            let event = Entry {
                at: std::time::UNIX_EPOCH + std::time::Duration::from_secs(1672510010),
                client: "Codex #1024".into(),
                target: Some(2),
                service: driver,
                action: "执行完成",
                command: Some(tool),
                ok: true,
                detail: Some(String::new()),
            };
            for scale in [100, 125, 150, 175, 200] {
                let dark = driver == "PostgreSQL";
                ctx.set_theme(if dark {
                    egui::Theme::Dark
                } else {
                    egui::Theme::Light
                });
                let mut input = egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(330., 540.))),
                    ..Default::default()
                };
                input
                    .viewports
                    .entry(egui::ViewportId::ROOT)
                    .or_default()
                    .native_pixels_per_point = Some(scale as f32 / 100.);
                let out = ctx.run(input, |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        detail(ui, 1, &event, Some(cmd), &mut None);
                    });
                });
                assert!(
                    out.shapes
                        .iter()
                        .any(|s| matches!(&s.shape,egui::Shape::Text(t) if t.galley.text()==cmd))
                );
                let file = folder.join(format!(
                    "audit-{}-{scale}.png",
                    if dark { "postgres" } else { "ssh" }
                ));
                capture.push(&ctx, &out, Some(&file))?;
            }
        }
        Ok(())
    }
    #[test]
    fn audit_switch_preserves_filters_and_stays_in_bounds() -> Result<(), &'static str> {
        for (width, scale) in [(336., 1.), (740., 1.25), (960., 2.)] {
            let ctx = egui::Context::default();
            ctx.set_fonts(crate::desktop_fonts());
            super::super::theme::install(&ctx);
            ctx.set_pixels_per_point(scale);
            // egui applies a zoom change on the next pass using the previous screen rect.
            let _ = ctx.run(Default::default(), |_| {});
            let mut history = History::default();
            history.page = 1;
            history.filter.scope = 2;
            history.filter.text = "demo".into();
            let mut draw = |events| {
                ctx.run(
                    egui::RawInput {
                        events,
                        screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(width, 420.))),
                        ..Default::default()
                    },
                    |ctx| {
                        egui::CentralPanel::default().show(ctx, |ui| {
                            toolbar(ui, &mut history);
                            assert!(ui.min_rect().right() <= width, "width {width}");
                        });
                    },
                )
            };
            let frame = draw(vec![]);
            let pos = frame
                .shapes
                .iter()
                .find_map(|s| match &s.shape {
                    egui::Shape::Text(t) if t.galley.text() == l("在线客户端") => {
                        Some(t.pos + t.galley.size() * 0.5)
                    }
                    _ => None,
                })
                .ok_or("missing switch")?;
            for pressed in [true, false] {
                draw(vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    },
                ]);
            }
            assert!(history.filter.current);
            assert_eq!(history.filter.scope, 2);
            assert_eq!(history.filter.text, "demo");
            assert!(history.confirm.is_none());
        }
        Ok(())
    }
}
