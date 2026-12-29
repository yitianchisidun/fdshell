//! Query outcome and SQL are scoped to the current document, never to the audit log.
use super::{egui, localize as l, theme};
use crate::query::Draft;
use egui::{Align, Layout, Ui, vec2};

pub(super) fn bar(ui: &mut Ui, d: &mut Draft, driver: &str) {
    let plan = d
        .result
        .as_ref()
        .is_some_and(|v| v.columns.first().is_some_and(|c| c.1 == "plan"));
    let labels = if plan {
        [l("摘要"), l("执行计划"), l("原文")]
    } else {
        [l("摘要"), l("结果 1"), ""]
    };
    let n = if plan {
        3
    } else if d.result.is_some() {
        2
    } else {
        1
    };
    d.pane = d.pane.min(n - 1);
    let spare = crate::ui::TOOL_BUTTON.x + 6.;
    let width = (n as f32 * 80. + 4.).min((ui.available_width() - spare).max(1.));
    ui.horizontal(|ui| {
        ui.set_height(38.);
        ui.spacing_mut().item_spacing.x = 0.;
        let gap = ui.available_width() - width;
        ui.add_space((gap * 0.5).min(gap - spare).max(0.));
        ui.allocate_ui_with_layout(vec2(width, 33.), Layout::top_down(Align::Min), |ui| {
            theme::segments(ui, &mut d.pane, &labels[..n]);
        });
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let insert =
                d.pane == 1 && !plan && d.result.as_ref().is_some_and(|v| v.can_insert_sql());
            let selected = d
                .view
                .as_ref()
                .map(|view| &view.selection.rows)
                .filter(|rows| !rows.is_empty());
            let shortcut = d.pane == 1
                && selected.is_some()
                && super::database::shortcuts(ui)
                && !ui.ctx().wants_keyboard_input()
                && ui.input(|i| i.events.contains(&egui::Event::Copy));
            let title = if insert && selected.is_some() {
                "复制选中行 INSERT SQL"
            } else if insert {
                "复制 INSERT SQL"
            } else if plan && d.pane > 0 {
                "复制执行计划"
            } else if d.pane == 0 {
                "复制 SQL"
            } else {
                "复制结果"
            };
            let can_copy = if d.pane == 0 {
                !d.statement.is_empty()
            } else {
                d.result.as_ref().is_some_and(|v| {
                    !v.rows.is_empty() && (!insert || !v.wide && !v.excluded.contains(&true))
                })
            };
            if ui
                .add_enabled_ui(can_copy, |ui| {
                    super::icon_button(
                        ui,
                        if insert || d.pane == 0 {
                            "copy-ddl"
                        } else {
                            "copy-path"
                        },
                        l(title),
                        crate::ui::TOOL_BUTTON,
                    )
                    .clicked()
                })
                .inner
                || can_copy && shortcut
            {
                if let Some(v) = &d.result
                    && d.pane != 0
                {
                    let rows =
                        (0..v.rows.len()).filter(|r| selected.is_none_or(|set| set.contains(r)));
                    if insert {
                        match v.insert_sql_for(driver, rows, None) {
                            Ok(sql) => ui.ctx().copy_text(sql),
                            Err(msg) => {
                                super::feedback::post(ui.ctx(), super::feedback::Tone::Warning, msg)
                            }
                        }
                    } else {
                        let mut lines = Vec::new();
                        if !plan {
                            lines.push(
                                v.columns
                                    .iter()
                                    .map(|c| c.0.as_str())
                                    .collect::<Vec<_>>()
                                    .join("\t"),
                            );
                        }
                        lines.extend(rows.map(|i| v.rows[i].join("\t")));
                        ui.ctx().copy_text(lines.join("\n"));
                    }
                } else {
                    ui.ctx().copy_text(d.statement.clone());
                }
            }
        });
    });
}

pub(super) fn plan(ui: &mut Ui, v: &crate::catalog::Preview, raw: bool) {
    let p = theme::colors(ui);
    let w = ui.available_width();
    if raw || v.steps.is_empty() {
        egui::Frame::NONE
            .fill(crate::ui::rail_color(ui))
            .inner_margin(10)
            .corner_radius(theme::RADIUS)
            .show(ui, |ui| {
                egui::ScrollArea::both()
                    .id_salt("plan-raw")
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        for row in &v.rows {
                            ui.add(
                                egui::Label::new(egui::RichText::new(&row[0]).monospace())
                                    .extend()
                                    .selectable(true),
                            );
                        }
                    });
            });
        return;
    }
    let peak = v
        .steps
        .iter()
        .filter_map(|s| s.cost.parse::<f32>().ok())
        .filter(|v| v.is_finite())
        .fold(0_f32, f32::max);
    let narrow = w < 610.;
    let spans = if narrow {
        [0.55, 0.23, 0.22]
    } else {
        [0.58, 0.22, 0.20]
    };
    let header = "步骤";
    let widths = spans.map(|s| s * (w - 12.));
    let (head, _) = ui.allocate_exact_size(vec2(w, 29.), egui::Sense::hover());
    ui.painter()
        .rect_filled(head, 0., crate::ui::rail_color(ui));
    let mut x = head.left();
    for (j, title) in [header, "估算行数", "估算成本"].iter().enumerate() {
        let r = head.with_min_x(x).with_max_x(x + widths[j]);
        if !narrow && j == 0 {
            let a = r.left() + widths[0] * 0.42;
            let b = r.left() + widths[0] * 0.67;
            super::cells::caption(ui, r.with_max_x(a), l("步骤"), false, p.muted);
            super::cells::caption(
                ui,
                r.with_min_x(a).with_max_x(b),
                l("访问方式"),
                false,
                p.muted,
            );
            super::cells::caption(ui, r.with_min_x(b), l("索引"), false, p.muted);
        } else {
            super::cells::header(ui, r, l(title), p.muted, j > 0);
        }
        x += widths[j];
    }
    egui::ScrollArea::vertical()
        .id_salt("plan-nodes")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.;
            for (i, step) in v.steps.iter().enumerate() {
                let key = ui.id().with(("step", i, &step.label));
                let open = ui.data(|d| d.get_temp::<bool>(key)).unwrap_or(false);
                let two_lines = narrow && (!step.access.is_empty() || !step.index.is_empty());
                let (row, hit) = ui.allocate_exact_size(
                    vec2(ui.available_width(), if two_lines { 52. } else { 37. }),
                    egui::Sense::click(),
                );
                theme::band(ui, row, i);
                theme::table_row(ui, row, &hit, false);
                if hit.clicked() {
                    ui.data_mut(|d| d.insert_temp(key, !open));
                }
                let x = row.left() + step.depth.min(5) as f32 * 12. + 14.;
                let y = row.top() + if two_lines { 14. } else { 18. };
                let c = egui::pos2(x, y);
                let arrow = if open {
                    [vec2(-4., -2.), vec2(0., 2.), vec2(4., -2.)]
                } else {
                    [vec2(-2., -4.), vec2(2., 0.), vec2(-2., 4.)]
                };
                ui.painter().add(egui::Shape::line(
                    arrow.into_iter().map(|v| c + v).collect(),
                    egui::Stroke::new(1.4_f32, p.muted),
                ));
                let scan = matches!(step.access.as_str(), "ALL" | "Seq Scan");
                let access = match step.access.as_str() {
                    "ALL" | "Seq Scan" => l("全表扫描"),
                    "index" => l("全索引扫描"),
                    "ref" => l("索引查找"),
                    "range" => l("范围扫描"),
                    v => v,
                };
                let first = row.with_max_x(row.left() + widths[0]).with_min_x(x + 2.);
                let title = if two_lines {
                    first.with_max_y(row.top() + 27.)
                } else {
                    first
                };
                let a = row.left() + widths[0] * 0.42;
                let b = row.left() + widths[0] * 0.67;
                let mut clipped = super::cells::cell(
                    ui,
                    if narrow { title } else { title.with_max_x(a) },
                    &step.label,
                    false,
                    p.heading,
                    false,
                );
                let tone = if scan { p.warn } else { p.muted };
                if !narrow {
                    clipped |= super::cells::cell(
                        ui,
                        first.with_min_x(a).with_max_x(b),
                        access,
                        false,
                        tone,
                        false,
                    );
                    clipped |= super::cells::cell(
                        ui,
                        first.with_min_x(b),
                        &step.index,
                        true,
                        p.ink,
                        false,
                    );
                } else if two_lines {
                    clipped |= super::cells::cell(
                        ui,
                        row.with_min_x(x + 2.).with_min_y(row.top() + 25.),
                        &format!("{}  {}", access, step.index),
                        false,
                        tone,
                        false,
                    );
                }
                if clipped {
                    super::cells::overflow(
                        &hit,
                        true,
                        &format!("{}  {}  {}", step.label, access, step.index),
                    );
                }
                let mut right = row.left() + widths[0];
                for (j, value) in [&step.rows, &step.cost].iter().enumerate() {
                    let r = title.with_min_x(right).with_max_x(right + widths[j + 1]);
                    if j == 1
                        && peak > 0.
                        && let Ok(cost) = value.parse::<f32>()
                        && cost.is_finite()
                        && cost > 0.
                    {
                        let track = r.shrink2(vec2(8., 6.));
                        ui.painter().rect_filled(
                            track.with_min_x(track.right() - track.width() * cost / peak),
                            3.,
                            p.focus.gamma_multiply(0.105),
                        );
                    }
                    super::cells::cell(
                        ui,
                        r,
                        if value.is_empty() { "—" } else { value },
                        true,
                        if j == 0 { p.ink } else { p.focus },
                        true,
                    );
                    right += widths[j + 1];
                }
                if open {
                    egui::Frame::NONE
                        .fill(crate::ui::rail_color(ui))
                        .inner_margin(10)
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            let cols = ((ui.available_width() / 235.) as usize).clamp(1, 4);
                            let metrics = step
                                .detail
                                .iter()
                                .filter(|(_, v)| !v.is_empty())
                                .collect::<Vec<_>>();
                            if metrics.is_empty() {
                                ui.label(egui::RichText::new(&step.label).monospace());
                            }
                            for chunk in metrics.chunks(cols) {
                                ui.columns(cols, |columns| {
                                    for (col, (key, value)) in columns.iter_mut().zip(chunk) {
                                        let label = match key.as_str() {
                                            "data_read_per_join" => "读取数据量",
                                            "eval_cost" => "计算成本",
                                            "read_cost" => "读取成本",
                                            "prefix_cost" => "累计成本",
                                            "filtered" => "过滤后占比 (%)",
                                            "key_length" => "索引长度",
                                            "used_key_parts" => "索引列",
                                            "possible_keys" => "候选索引",
                                            "attached_condition" => "过滤条件",
                                            "Plan Width" => "估算行宽",
                                            "Startup Cost" => "启动成本",
                                            "Filter" => "过滤条件",
                                            "Index Cond" => "索引条件",
                                            "Join Type" => "连接方式",
                                            "Schema" => "模式",
                                            k => k,
                                        };
                                        col.horizontal(|ui| {
                                            ui.add_sized(
                                                [104., 29.],
                                                egui::Label::new(
                                                    egui::RichText::new(l(label))
                                                        .color(p.muted)
                                                        .small(),
                                                )
                                                .truncate()
                                                .halign(egui::Align::Min),
                                            )
                                            .on_hover_text(key);
                                            let text = ui.add(
                                                egui::Label::new(
                                                    egui::RichText::new(value).monospace(),
                                                )
                                                .truncate()
                                                .selectable(true),
                                            );
                                            super::cells::overflow(
                                                &text,
                                                text.intrinsic_size
                                                    .is_some_and(|s| s.x > text.rect.width()),
                                                value,
                                            );
                                        });
                                    }
                                });
                            }
                        });
                }
                super::cells::line(ui, row);
            }
        });
}
pub(super) fn summary(ui: &mut Ui, d: &Draft) {
    let p = theme::colors(ui);
    let count = d.result.as_ref().map_or(0, |v| v.rows.len());
    let bytes = d.view.as_ref().map_or(0, |v| v.bytes);
    let ok = d.error.is_none() && (d.result.is_some() || d.affected.is_some());
    let elapsed = format!("{} ms", d.duration.as_millis());
    let result = if let Some(n) = d.affected {
        format!("{} {n} {}", l("已插入"), l("行"))
    } else if let Some(v) = &d.result
        && !v.steps.is_empty()
    {
        format!("{} {}", v.steps.len(), l("个步骤"))
    } else {
        format!("{} {} · {}", count, l("行"), super::ssh::file_size(bytes))
    };
    let status = if ok { l("成功") } else { l("失败") };
    let tone = if ok {
        super::success(ui)
    } else {
        ui.visuals().error_fg_color
    };
    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            egui::Frame::NONE
                .inner_margin(egui::Margin::symmetric(14, 10))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing.x = 12.;
                        egui::Frame::new()
                            .fill(tone.gamma_multiply(0.09))
                            .inner_margin(egui::Margin::symmetric(8, 4))
                            .corner_radius(6.)
                            .show(ui, |ui| {
                                ui.spacing_mut().item_spacing.x = 6.;
                                let (dot, _) =
                                    ui.allocate_exact_size(vec2(8., 14.), egui::Sense::hover());
                                ui.painter().circle_filled(dot.center(), 3., tone);
                                ui.label(egui::RichText::new(status).strong().color(tone));
                            });
                        ui.label(egui::RichText::new(elapsed).monospace().color(p.muted));
                        if ok {
                            ui.separator();
                            ui.label(result);
                        }
                    });
                    if let Some(e) = d.error {
                        ui.add_space(8.);
                        ui.colored_label(tone, l(e));
                    }
                    if !d.statement.trim().is_empty() {
                        ui.add_space(10.);
                        egui::Frame::new()
                            .inner_margin(12)
                            .corner_radius(theme::RADIUS)
                            .fill(crate::ui::rail_color(ui))
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                let job = super::viewer::syntax_job(
                                    d.statement.trim(),
                                    "sql",
                                    ui.visuals().dark_mode,
                                    p.ink,
                                );
                                ui.add(egui::Label::new(job).wrap().selectable(true));
                            });
                    }
                });
        });
}
