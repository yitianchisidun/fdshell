use super::*;
use crate::{
    keys::sample,
    task::Task,
    ui::{cells, primary, ssh::file_size, theme},
};
pub(super) fn show(ui: &Ui, page: &mut Page, rt: &tokio::runtime::Runtime) {
    let a = &mut page.analysis;
    if !a.open {
        return;
    }
    if a.limit == 0 {
        a.limit = 500;
        a.secs = 5;
    }
    if let Some(done) = a.job.as_mut().and_then(Task::poll) {
        a.job = None;
        match done {
            Ok(mut r) => {
                if a.permanent {
                    r.filter(true);
                }
                a.result = Some(r)
            }
            Err(e) => a.error = Some(e),
        }
    }
    let ctx = ui.ctx();
    let mut close = false;
    let dialog = theme::dialog(ctx, ui.id().with("sample")).show(ctx, |ui| {
        ui.set_width((ctx.content_rect().width() - 64.).clamp(240., 540.));
        ui.set_max_height((ctx.content_rect().height() - 64.).max(180.));
        close = theme::inspection_heading(
            ui,
            format!("{} · DB {}", l("内存采样"), page.target.db_index()),
        );
        ui.spacing_mut().item_spacing.y = 9.;
        ui.caption(l("仅统计样本，复合类型按 5 个元素估算。"));
        let active = a.job.is_some();
        ui.add_enabled_ui(!active, |ui| {
            let mut changed =
                crate::ui::search_box(ui, &mut a.prefix, l("键名前缀（可选）"), "", 30.).changed();
            let narrow = ui.available_width() < 476.;
            let mut begin = false;
            theme::control_row(ui, |ui| {
                let column = if narrow {
                    (ui.available_width() - 10.) * 0.5
                } else {
                    (ui.available_width() - 134.) * 0.5
                };
                for (text, value) in [
                    (
                        l("采样上限"),
                        theme::number(egui::DragValue::new(&mut a.limit).range(1..=2000)),
                    ),
                    (
                        l("采样时限"),
                        theme::number(egui::DragValue::new(&mut a.secs).range(1..=15).suffix(" s")),
                    ),
                ] {
                    ui.allocate_ui_with_layout(
                        egui::vec2(column, 30.),
                        egui::Layout::left_to_right(egui::Align::Center),
                        |ui| {
                            ui.set_width(column);
                            let field = column.min(78.).min((column * 0.47).max(56.));
                            let label_width =
                                (column - field - ui.spacing().item_spacing.x).max(1.);
                            ui.allocate_ui_with_layout(
                                egui::vec2(label_width, 28.),
                                egui::Layout::left_to_right(egui::Align::Center),
                                |ui| {
                                    ui.add(egui::Label::new(text).truncate())
                                        .on_hover_text(text);
                                },
                            );
                            changed |= ui.add_sized(egui::vec2(field, 28.), value).changed();
                        },
                    );
                }
                if !narrow && !active {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        begin = primary(ui, l("开始采样"))
                    });
                }
            });
            if narrow && !active {
                ui.allocate_ui_with_layout(
                    egui::vec2(ui.available_width(), theme::CONTROL),
                    egui::Layout::right_to_left(egui::Align::Center),
                    |ui| begin = primary(ui, l("开始采样")),
                );
            }
            if changed || begin {
                a.result = None;
                a.error = None;
            }
            if begin {
                let f = sample::sample(
                    page.target.clone(),
                    page.temporary.clone(),
                    a.prefix.clone(),
                    a.limit,
                    a.secs,
                );
                let timeout = std::time::Duration::from_secs(a.secs + 7);
                a.job = Some(Task::start(rt, ctx, sample::FAILED, async move {
                    tokio::time::timeout(timeout, f)
                        .await
                        .map_err(|_| sample::FAILED)?
                }));
            }
        });
        if a.job.is_some() {
            theme::control_row(ui, |ui| {
                crate::ui::inline_loading(ui);
                ui.caption(l("采样中…"));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if secondary(ui, l("停止")) {
                        a.job = None;
                    }
                });
            });
        }
        if let Some(e) = a.error {
            ui.colored_label(theme::colors(ui).failure, l(e));
        }
        if let Some(r) = &mut a.result {
            ui.separator();
            let narrow = ui.available_width() < 436.;
            let mut change = false;
            theme::control_row(ui, |ui| {
                let w = if narrow {
                    ui.available_width()
                } else {
                    ui.available_width() - 156.
                };
                ui.allocate_ui(egui::vec2(w, theme::CONTROL), |ui| {
                    ui.set_width(w);
                    theme::segments(ui, &mut a.breakdown, &[l("键名"), l("前缀"), l("类型")]);
                });
                if !narrow {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        change = theme::checkbox(ui, &mut a.permanent, l("仅看永久键")).changed();
                    });
                }
            });
            if narrow {
                change = theme::checkbox(ui, &mut a.permanent, l("仅看永久键")).changed();
            }
            if change {
                r.filter(a.permanent);
            }
            results(ui, r, a.breakdown, a.permanent);
        }
    });
    if close || theme::cancel_edit(&dialog) {
        a.job = None;
        a.open = false;
    }
}

fn results(ui: &mut Ui, r: &sample::ResultSet, mode: usize, permanent: bool) {
    let status = l(if r.exhausted {
        "扫描结束"
    } else {
        "部分样本"
    });
    let mut summary = format!(
        "{status}  ·  {} {}  ·  {}",
        r.visible.len(),
        l("个键"),
        file_size(r.total)
    );
    if r.skipped > 0 {
        summary.push_str(&format!("  ·  {} {}", l("跳过"), r.skipped));
    }
    if r.expired > 0 {
        summary.push_str(&format!("  ·  {} {}", l("已过期"), r.expired));
    }
    ui.caption(summary);
    let groups = match mode {
        1 => Some(&r.groups),
        2 => Some(&r.kinds),
        _ => None,
    };
    let count = groups.map_or(r.visible.len(), Vec::len);
    if count == 0 {
        ui.vertical_centered(|ui| {
            ui.weak(l("无匹配记录"));
        });
        return;
    }
    let height = (ui.ctx().content_rect().height()
        - if ui.available_width() < 476. {
            360.
        } else {
            290.
        })
    .clamp(30., 320.);
    let height = (height / 30.).floor() * 30.;
    let p = theme::colors(ui);
    ui.spacing_mut().item_spacing.y = 0.;
    egui::ScrollArea::vertical()
        .id_salt(("sample", mode, permanent))
        .max_height(height)
        .min_scrolled_height(height.min(count as f32 * 30.))
        .show_rows(ui, 30., count, |ui, range| {
            for i in range {
                let (name, bytes, info) = if let Some(rows) = groups {
                    let (name, n, b) = &rows[i];
                    (name.as_str(), *b, format!("{n} {}", l("个键")))
                } else {
                    let e = &r.entries[r.visible[i]];
                    let time = if e.ttl < 0 {
                        l("永久").to_owned()
                    } else {
                        ttl_label(e.ttl as u64)
                    };
                    (e.name.as_str(), e.bytes, format!("{} · {time}", e.kind))
                };
                let (row, hit) = ui.allocate_exact_size(
                    egui::vec2(ui.available_width() - 6., 30.),
                    egui::Sense::click(),
                );
                theme::table_row(ui, row, &hit, false);
                let info_width = if row.width() < 330. {
                    0.
                } else {
                    (row.width() * 0.36).min(162.)
                };
                let end = row.right() - 102.;
                let start = end - info_width;
                cells::caption(
                    ui,
                    row.with_max_x(start),
                    if name.is_empty() { "—" } else { name },
                    true,
                    p.ink,
                );
                if info_width > 0. {
                    cells::caption(
                        ui,
                        row.with_min_x(start).with_max_x(end),
                        &info,
                        false,
                        p.muted,
                    );
                }
                cells::cell(
                    ui,
                    row.with_min_x(end),
                    &file_size(bytes),
                    true,
                    p.ink,
                    true,
                );
                if hit
                    .on_hover_text(format!("{name}\n{info}  ·  {bytes} B"))
                    .clicked()
                    && !name.is_empty()
                {
                    ui.ctx().copy_text(name.to_owned());
                }
            }
        });
}

#[test]
fn memory_sample_frames() -> crate::ui::ops_lab::TestResult {
    use crate::ui::{ops_lab::scene, test_frame::Capture};
    use egui::{Pos2, Rect, vec2};
    let root = std::env::var_os("FDSHELL_PICKER_PREVIEW").map(std::path::PathBuf::from);
    let rt = tokio::runtime::Runtime::new()?;
    for (scheme, name, width) in [
        (egui::Theme::Light, "light", 740.),
        (egui::Theme::Dark, "dark", 410.),
    ] {
        let ctx = scene();
        ctx.set_theme(scheme);
        theme::reduce_motion(&ctx, true);
        let mut page = Page::fixture();
        page.analysis.open = true;
        let mut cap = root.as_ref().map(|_| Capture::new(&rt, &ctx)).transpose()?;
        for frame in 0..25 {
            let a = &mut page.analysis;
            match frame {
                4 => a.error = Some(sample::FAILED),
                8 => {
                    a.error = None;
                    a.job = Some(Task::start(
                        &rt,
                        &ctx,
                        sample::FAILED,
                        std::future::pending(),
                    ));
                }
                12 => {
                    a.job = None;
                    let mut r = sample::ResultSet::default();
                    for i in 0..19 {
                        r.entries.push(sample::Entry {
                            name: format!("app:session:device:{i:04}"),
                            kind: if i % 2 == 0 { "string" } else { "hash" }.into(),
                            bytes: 143248 - i * 1200,
                            ttl: if i % 3 == 0 { -1 } else { 90000 },
                        });
                    }
                    r.filter(false);
                    a.result = Some(r);
                }
                16 => a.breakdown = 2,
                20 => a.result = Some(Default::default()),
                _ => {}
            }
            let out = ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(width, 640.))),
                    time: Some(frame as f64 * 0.1),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| show(ui, &mut page, &rt));
                },
            );
            if let (Some(root), Some(cap)) = (&root, &mut cap) {
                let path = root.join(format!("sample-{name}-{frame}.png"));
                cap.push(&ctx, &out, (frame % 4 == 3).then_some(path.as_path()))?;
            }
            if frame % 4 == 3 {
                let close = ctx
                    .data(|d| d.get_temp::<Rect>(egui::Id::new("inspection-close")))
                    .ok_or("sample close")?;
                assert!(close.right() <= width && close.left() > width * 0.65 && close.top() >= 0.);
                let caption = out
                    .shapes
                    .iter()
                    .find_map(|s| match &s.shape {
                        egui::Shape::Text(t)
                            if t.galley
                                .text()
                                .starts_with(l("仅统计样本，复合类型按 5 个元素估算。")) =>
                        {
                            Some(t.pos)
                        }
                        _ => None,
                    })
                    .ok_or("sample caption")?;
                assert!(
                    caption.y >= close.bottom(),
                    "{name} {frame} {close:?} {caption:?}"
                );
                if frame == 3 {
                    assert!(close.top() > 160.);
                }

                for shape in &out.shapes {
                    if let egui::Shape::Text(t) = &shape.shape {
                        assert!(
                            t.pos.x + t.galley.size().x <= width + 1.,
                            "{} outside {width}",
                            t.galley.text()
                        );
                    }
                }
            }
        }
    }
    Ok(())
}
