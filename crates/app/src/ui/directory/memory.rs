use super::*;
use crate::{
    keys::sample,
    task::Task,
    ui::{primary, theme},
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
            Ok(r) => a.result = Some(r),
            Err(e) => a.error = Some(e),
        }
    }
    let ctx = ui.ctx();
    let mut close = false;
    let dialog = theme::dialog(ctx, ui.id().with("sample")).show(ctx, |ui| {
        ui.set_width((ctx.content_rect().width() - 64.).clamp(240., 540.));
        theme::dialog_heading(
            ui,
            format!("{} · DB {}", l("内存采样"), page.target.db_index()),
        );
        ui.caption(l("仅统计样本，复合类型按 5 个元素估算。"));
        ui.add_enabled_ui(a.job.is_none(), |ui| {
            if crate::ui::search_box(ui, &mut a.prefix, l("前缀"), "", 28.).changed() {
                a.result = None;
            }
            ui.horizontal_wrapped(|ui| {
                ui.label(l("最多"));
                ui.add(theme::number(
                    egui::DragValue::new(&mut a.limit).range(1..=2000),
                ));
                ui.label(l("个键"));
                ui.add(theme::number(
                    egui::DragValue::new(&mut a.secs).range(1..=15).suffix(" s"),
                ));
                if primary(ui, l("开始采样")) {
                    a.result = None;
                    a.error = None;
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
        });
        if a.job.is_some() {
            ui.horizontal(|ui| {
                ui.spinner();
                if secondary(ui, l("停止")) {
                    a.job = None;
                }
            });
        }
        if let Some(e) = a.error {
            ui.colored_label(ui.visuals().error_fg_color, l(e));
        }
        if let Some(r) = &a.result {
            ui.separator();
            ui.horizontal_wrapped(|ui| {
                ui.label(format!(
                    "{} {} · {} {} · {} {} · {}",
                    r.entries.len(),
                    l("个键"),
                    r.skipped,
                    l("跳过"),
                    r.expired,
                    l("已过期"),
                    l(if r.exhausted {
                        "扫描结束"
                    } else {
                        "部分样本"
                    })
                ));
                if secondary(
                    ui,
                    l(if a.grouped {
                        "键名"
                    } else {
                        "按前缀分组"
                    }),
                ) {
                    a.grouped = !a.grouped;
                }
            });
            let count = if a.grouped {
                r.groups.len()
            } else {
                r.entries.len()
            };
            egui::ScrollArea::vertical()
                .id_salt(("sample", a.grouped))
                .max_height((ctx.content_rect().height() - 325.).clamp(40., 320.))
                .show_rows(ui, 26., count, |ui, range| {
                    for i in range {
                        let (name, bytes, info) = if a.grouped {
                            let (n, k, b) = &r.groups[i];
                            (
                                if n.is_empty() { "—" } else { n.as_str() },
                                *b,
                                format!("{k} {}", l("个键")),
                            )
                        } else {
                            let e = &r.entries[i];
                            (
                                e.name.as_str(),
                                e.bytes,
                                format!(
                                    "{} · {}",
                                    e.kind,
                                    if e.ttl < 0 {
                                        l("永久").to_string()
                                    } else {
                                        ttl_label(e.ttl as u64)
                                    }
                                ),
                            )
                        };
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.monospace(format!("{bytes} B"));
                            ui.caption(info);
                            if ui
                                .add(
                                    egui::Label::new(name)
                                        .truncate()
                                        .sense(egui::Sense::click()),
                                )
                                .on_hover_text(name)
                                .clicked()
                            {
                                ctx.copy_text(name.to_owned());
                            }
                        });
                    }
                });
        }
        ui.separator();
        close = secondary(ui, l("关闭"));
    });
    if close || theme::cancel_edit(&dialog) {
        a.job = None;
        a.open = false;
    }
}
