//! Both columns use one virtual scroll position. The editor stays untouched.
use super::*;
use crate::files::text::compare::Comparison;
use crate::ui::{TOOL_BUTTON, feedback, icon_button, secondary, theme};

pub(super) fn panel(
    ui: &mut Ui,
    p: &Profile,
    v: &mut Preview,
    live: bool,
    rt: &Runtime,
    browser: &crate::files::Browser,
) -> bool {
    let Some(d) = v.draft.as_mut() else {
        return false;
    };
    let busy = d.confirm != Confirm::None || d.saving();
    let crlf = d.uses_crlf();
    let Some(r) = d.review.as_mut() else {
        return false;
    };
    if let Some(result) = r.export.as_mut().and_then(|job| job.poll()) {
        r.export = None;
        match result {
            Ok(true) => feedback::success(ui.ctx(), "已导出"),
            Err(e) => d.notice = Some(Err(e)),
            _ => {}
        }
    }
    if let Some(result) = r.loading.as_mut().and_then(|job| job.poll()) {
        r.loading = None;
        match result {
            Ok(view) => r.view = Some(view),
            Err(e) => d.notice = Some(Err(e)),
        }
    }
    let mut back = false;
    let mut adopt = false;
    let mut fetch = false;
    let mut export = false;
    let comparing = r.view.is_some() || r.loading.is_some();
    ui.add_enabled_ui(!busy, |ui| {
        ui.spacing_mut().item_spacing.y = 0.;
        let strip = super::bar(ui)
            .inner_margin(egui::Margin::symmetric(12, 5))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                theme::wrapped_controls(ui, |ui| {
                    if r.loading.is_some() {
                        ui.label(l("正在读取文件…"));
                        back = secondary(ui, l("取消"));
                    } else if let Some(view) = &mut r.view {
                        back = secondary(ui, l("返回编辑"));
                        let n = view.changes.len();
                        if n > 0 {
                            ui.label(format!("{} / {n}", view.current + 1));
                            for (id, label, step) in [
                                ("find-prev", "上一处差异", n - 1),
                                ("find-next", "下一处差异", 1),
                            ] {
                                if icon_button(ui, id, l(label), TOOL_BUTTON).clicked() {
                                    view.current = (view.current + step) % n;
                                    view.jump = true;
                                }
                            }
                        } else {
                            ui.label(l("内容相同"));
                        }
                        adopt = ui
                            .add_enabled_ui(live && r.export.is_none(), |ui| {
                                secondary(ui, l("更新比较基准"))
                            })
                            .inner;
                    } else {
                        let label = ui.strong(l("草稿已保留"));
                        if let Some(reason) = r.reason {
                            label.on_hover_text(l(reason));
                        }
                        fetch = ui
                            .add_enabled_ui(live && d.wide.is_none(), |ui| {
                                secondary(ui, l("查看差异"))
                            })
                            .inner;
                    }
                    export = ui
                        .add_enabled_ui(r.export.is_none() && d.wide.is_none(), |ui| {
                            secondary(ui, l("另存草稿"))
                        })
                        .inner;
                });
            });
        ui.painter().hline(
            strip.response.rect.x_range(),
            strip.response.rect.bottom() - 0.5,
            ui.visuals().widgets.noninteractive.bg_stroke,
        );
        if let Some(view) = &mut r.view {
            ui.caption(l("更新基准仅保留草稿，下次保存会替换比较中的远端版本。"));
            ui.separator();
            rows(ui, view, &d.text, if crlf { "CRLF" } else { "LF" });
        }
    });
    if back {
        r.view = None;
        r.loading = None;
    }
    if adopt {
        d.adopt(&mut v.source, &mut v.result);
    }
    if fetch {
        d.compare(rt, ui.ctx(), p, &v.source, browser);
    }
    if export && let Err(e) = d.export_draft(rt, ui.ctx()) {
        d.notice = Some(Err(e));
    }
    comparing
}

fn rows(ui: &mut Ui, view: &mut Comparison, draft: &str, eol: &str) {
    ui.columns(2, |cols| {
        for (col, local) in cols.iter_mut().zip([true, false]) {
            col.horizontal(|ui| {
                let name = if local {
                    l("本地草稿")
                } else {
                    l("远端版本")
                };
                ui.strong(name);
                ui.caption(if local { eol } else { view.endings() });
                if let Some(range) = view.changes.get(view.current)
                    && view.rows[range.clone()]
                        .iter()
                        .any(|r| if local { r.0.is_some() } else { r.1.is_some() })
                    && icon_button(ui, "copy", l("复制当前差异"), TOOL_BUTTON).clicked()
                {
                    ui.ctx().copy_text(view.block(draft, local));
                }
            });
        }
    });
    let mut scroll = egui::ScrollArea::vertical().id_salt("remote-diff");
    ui.spacing_mut().item_spacing.y = 0.;
    let h = ui.text_style_height(&egui::TextStyle::Monospace).max(16.) + 6.;
    if std::mem::take(&mut view.jump) {
        let start = view
            .changes
            .get(view.current)
            .map_or(0, |r| r.start.saturating_sub(2));
        scroll = scroll.vertical_scroll_offset(start as f32 * h);
    }
    let stripes = theme::reading_stripes(ui);
    let gutter = ruling::Gutter::new(ui, view.rows.len(), false, ui.available_width() * 0.5 - 8.);
    scroll.show_rows(ui, h, view.rows.len(), |ui, range| {
        ui.visuals_mut().selection.bg_fill = theme::text_selection(ui);
        for j in range {
            let (a, b, changed) = view.rows[j];
            let current = view
                .changes
                .get(view.current)
                .is_some_and(|r| r.contains(&j));
            let (row, _) =
                ui.allocate_exact_size(egui::vec2(ui.available_width(), h), egui::Sense::hover());
            for (line, local) in [(a, true), (b, false)] {
                let mut rect = row;
                if local {
                    rect.max.x = row.center().x - 2.;
                } else {
                    rect.min.x = row.center().x + 2.;
                }
                let colors = theme::colors(ui);
                let color = if local {
                    colors.failure
                } else {
                    colors.success
                };
                if changed {
                    ui.painter().rect_filled(
                        rect,
                        0.,
                        color.gamma_multiply(if current { 0.16 } else { 0.07 }),
                    );
                    if current {
                        ui.painter()
                            .vline(rect.left() + 1., rect.y_range(), (2., color));
                    }
                }
                if !changed && stripes[j % 2] != egui::Color32::TRANSPARENT {
                    ui.painter().rect_filled(rect, 0., stripes[j % 2]);
                }
                gutter.paint(ui.painter(), rect, colors.line);
                if let Some(i) = line {
                    let content = view.line(draft, local, i);
                    let s = content.strip_suffix('\n').unwrap_or(content);
                    let end = if s.len() == content.len() {
                        "  [EOF]"
                    } else {
                        ""
                    };
                    let visible = &s[..s.floor_char_boundary(2048)];
                    let text = format!(
                        "{visible}{}{end}",
                        if visible.len() < s.len() { "…" } else { "" }
                    );
                    let mut col = ui.new_child(
                        egui::UiBuilder::new()
                            .max_rect(rect.shrink2(egui::vec2(4., 0.)))
                            .layout(egui::Layout::left_to_right(egui::Align::Center)),
                    );
                    col.set_clip_rect(ui.clip_rect().intersect(rect));
                    gutter.label(col.painter(), rect, (i + 1).to_string(), colors.muted);
                    col.add_space(gutter.left - 4.);
                    col.add(
                        egui::Label::new(egui::RichText::new(text).monospace())
                            .truncate()
                            .selectable(true),
                    );
                }
            }
        }
    });
}

#[test]
fn save_failure_layout() -> crate::ui::ops_lab::TestResult {
    use crate::files::text::compare::{Review, sample};
    let rt = Runtime::new()?;
    let p = Profile::new("ssh");
    let browser = crate::files::Browser::default();
    let text = "server {\n    listen 8889;\n    server_name localhost;\n}\n";
    let root = std::env::var_os("FDSHELL_PICKER_PREVIEW").map(std::path::PathBuf::from);
    for (theme, width) in [(egui::Theme::Light, 960.), (egui::Theme::Dark, 410.)] {
        let ctx = crate::ui::ops_lab::scene();
        ctx.set_theme(theme);
        let mut d = Draft::new("server")?;
        d.text = text.into();
        let src = sample(text, "server")?.source_copy();
        let mut v = Preview::new(src, true);
        let reason = "远端内容已变化，未覆盖原文件。";
        d.review = Some(Box::new(Review {
            reason: Some(reason),
            ..Default::default()
        }));
        d.notice = Some(Err(reason));
        v.draft = Some(d);
        v.result = Some(Ok(Page::new("server".into())));
        let mut cap = root
            .as_ref()
            .map(|_| crate::ui::test_frame::Capture::new(&rt, &ctx))
            .transpose()?;
        for f in 0..5 {
            let out = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(width, 320.),
                    )),
                    time: Some(f as f64 * 0.1),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default()
                        .frame(egui::Frame::central_panel(&ctx.style()).inner_margin(0))
                        .show(ctx, |ui| {
                            contents(ui, &p, &mut v, &mut false, true, (&rt, &browser));
                        });
                    feedback::finish(ctx);
                },
            );
            if f == 4 {
                let pos = |s: &str| {
                    out.shapes.iter().find_map(|shape| match &shape.shape {
                        egui::Shape::Text(t) if t.galley.text() == l(s) => {
                            Some(t.pos + t.galley.size() * 0.5)
                        }
                        _ => None,
                    })
                };
                let title = pos("草稿已保留").ok_or("draft")?;
                let diff = pos("查看差异").ok_or("diff")?;
                let export = pos("另存草稿").ok_or("export")?;
                assert!(
                    title.x > 35.
                        && (title.y - diff.y).abs() < 2.
                        && (diff.y - export.y).abs() < 2.,
                    "{title:?} {diff:?} {export:?}"
                );
                assert!(export.x < width - 20.);
            }
            if let (Some(root), Some(cap)) = (&root, &mut cap) {
                let path = root.join(format!("draft-{width}.png"));
                cap.push(&ctx, &out, (f == 4).then_some(path.as_path()))?;
            }
        }
        let d = v.draft.as_mut().ok_or("draft")?;
        assert!(d.can_type() && d.dirty() && d.replace(0..6, "location"));
        assert!(!d.save_intent(false));
    }
    Ok(())
}

#[test]
fn comparison_controls_preserve_the_document() -> crate::ui::ops_lab::TestResult {
    use crate::files::text::compare::{Review, sample};
    use crate::ui::ops_lab::{click, frame, scene};
    let rt = Runtime::new()?;
    let p = Profile::new("ssh");
    let browser = crate::files::Browser::default();
    let text = "[server]\nport = 8100\nworkers = 4\n\n[logging]\nlevel = debug\n";
    let remote = "[server]\r\nport = 9000\r\nworkers = 8\r\n\r\n[logging]\r\nlevel = info\r\nformat = json\r\n";
    for (mode, name) in [(egui::Theme::Light, "light"), (egui::Theme::Dark, "dark")] {
        let ctx = scene();
        ctx.set_theme(mode);
        crate::ui::theme::glass::set_enabled(&ctx, true);
        let mut d = Draft::new("server")?;
        d.text = text.into();
        let src = sample(text, remote)?.source_copy();
        let mut v = Preview::new(src, true);
        d.review = Some(Box::new(Review {
            view: Some(sample(text, remote)?),
            ..Default::default()
        }));
        v.draft = Some(d);
        v.result = Some(Ok(Page::new("server".into())));
        let mut show = |ui: &mut Ui| {
            contents(ui, &p, &mut v, &mut false, true, (&rt, &browser));
        };
        if let Some(root) = std::env::var_os("FDSHELL_PICKER_PREVIEW") {
            let path = std::path::PathBuf::from(root).join(format!("diff-{name}.png"));
            let mut cap = crate::ui::test_frame::Capture::new(&rt, &ctx)?;
            for i in 0..5 {
                let out = frame(&ctx, vec![], &mut show);
                cap.push(&ctx, &out, (i == 4).then_some(path.as_path()))?;
            }
        }
        click(&ctx, l("更新比较基准"), &mut show)?;
        let d = v.draft.as_ref().ok_or("retained draft")?;
        assert!(d.can_type() && d.dirty() && !d.saving() && d.uses_crlf());
        assert_eq!(d.text, text);
    }
    Ok(())
}
