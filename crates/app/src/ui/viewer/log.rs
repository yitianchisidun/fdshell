//! File log navigation shares the read-only viewer, find bar and row virtualisation.
use super::{Preview, Profile, Runtime, Ui, bar, egui, l};
use crate::{
    files::{Browser, preview::log::Seek},
    ui::{self, theme::Caption as _},
};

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
    let Some(state) = v.log.as_mut() else {
        return;
    };
    let mut seek = None;
    if !live || v.find.open {
        state.stop();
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
            }
            if ui
                .add_enabled_ui(live && (!state.busy() || state.following), |ui| {
                    ui::theme::option(ui, state.following, l("跟随"))
                        .on_hover_text(l("持续读取日志末尾，向上滚动时暂停"))
                })
                .inner
                .clicked()
            {
                if state.following {
                    state.stop();
                } else {
                    v.find.open = false;
                    state.following = true;
                    state.scroll = Some(true);
                    seek = Some(Seek::Tail);
                }
            }
            if ui::icon_button(ui, "search", l("在当前页查找"), egui::vec2(28., 28.)).clicked()
            {
                state.stop();
                v.find.open = true;
                v.find.focus = true;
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
    if state.due(ui.ctx()) {
        seek = Some(Seek::Tail);
    }
    if let Some(seek) = seek {
        v.request_log(rt, ui.ctx(), p, browser, seek);
    }
}

#[cfg(test)]
mod tests;
