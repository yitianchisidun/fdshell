//! Text windows owned by the live terminal.
mod compare;
mod log;
mod placement;
pub(super) mod ruling;
use super::{Profile, localize as l};
use crate::files::preview::{Page, Preview};
use crate::files::text::{Confirm, Draft};
use crate::hints::Tone;
use crate::ui::theme::Caption as _;
use eframe::egui::{
    self, Color32, Ui, ViewportClass, ViewportCommand, ViewportId, text::LayoutJob,
};
use tokio::runtime::Runtime;

pub(super) fn windows(
    session: u64,
    ctx: &egui::Context,
    rt: &Runtime,
    p: &Profile,
    browser: &crate::files::Browser,
    views: &mut Vec<Preview>,
    live: bool,
) {
    views.retain_mut(|v| {
        let id = ViewportId::from_hash_of(("sftp-preview", session, &v.source.path));
        let title = format!("{} · {}", p.target(), v.source.path);
        let builder = placement::builder(ctx, &mut v.initial_bounds).with_title(&title);
        let mut close = false;
        let focus = std::mem::take(&mut v.focus);
        ctx.show_viewport_immediate(id, builder, |ctx, class| {
            if class == ViewportClass::Embedded {
                let mut open = true;
                let mut label = egui::RichText::new(&title);
                if v.draft.as_ref().is_some_and(Draft::dirty) {
                    label = label.color(super::theme::palette(ctx.style().visuals.dark_mode).warn);
                }
                super::theme::document_window(ctx, label)
                    .id(id.0)
                    .default_pos(placement::fit(ctx.content_rect(), ctx.content_rect()).min)
                    .default_size(placement::fit(ctx.content_rect(), ctx.content_rect()).size())
                    .open(&mut open)
                    .show(ctx, |ui| {
                        contents(ui, p, v, &mut close, live, (rt, browser))
                    });
                if !open {
                    if v.protected() {
                        if let Some(d) = v.draft.as_mut()
                            && !d.saving()
                        {
                            d.confirm = Confirm::Discard;
                        }
                    } else {
                        close = true;
                    }
                }
            } else {
                if focus {
                    ctx.send_viewport_cmd(ViewportCommand::Focus);
                }
                close |= ctx.input(|i| i.viewport().close_requested());
                let dirty = v.draft.as_ref().is_some_and(Draft::dirty);
                super::chrome::file_window(
                    ctx,
                    &title,
                    dirty,
                    live.then_some(v.save_hint).flatten().map(l),
                    |ui| contents(ui, p, v, &mut close, live, (rt, browser)),
                );
                super::feedback::finish(ctx);
            }
        });
        if !close {
            placement::shadow(ctx, id);
        }
        !close
    });
}
fn bar(ui: &Ui) -> egui::Frame {
    egui::Frame::NONE
        .inner_margin(egui::Margin::symmetric(14, 8))
        .fill(super::rail_color(ui))
}

fn id_for_search(ui: &Ui, p: &Profile, v: &Preview) -> egui::Id {
    egui::Id::new(("file-find", ui.ctx().viewport_id(), p.id, &v.source.path))
}
fn contents(
    ui: &mut Ui,
    p: &Profile,
    v: &mut Preview,
    close: &mut bool,
    live: bool,
    (rt, browser): (&Runtime, &crate::files::Browser),
) {
    let mut submit = false;
    ui.spacing_mut().item_spacing.y = 0.;
    let ink = ui.visuals().widgets.noninteractive.bg_stroke;
    if let Some(Ok(page)) = &mut v.result
        && let Some(pixels) = page.pixels.take()
    {
        v.texture = Some(ui.ctx().load_texture(
            "sftp-preview",
            pixels,
            egui::TextureOptions::LINEAR,
        ));
    }
    if let Some(image) = &v.texture {
        let available = ui.available_rect_before_wrap();
        let size = image.size_vec2() / ui.ctx().pixels_per_point();
        let scale = (available.width() / size.x)
            .min(available.height() / size.y)
            .min(1.);
        let rect = egui::Rect::from_center_size(available.center(), size * scale);
        ui.painter().image(
            image.id(),
            rect,
            egui::Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1., 1.)),
            Color32::WHITE,
        );
        return;
    }
    log::navigation(ui, v, live, rt, p, browser);
    let comparing = compare::panel(ui, p, v, live, rt, browser);
    if !comparing && matches!(v.result, Some(Ok(_))) {
        super::file_find::bar(ui, id_for_search(ui, p, v), v, rt.handle());
    }
    let text = v.result.as_ref().and_then(|r| r.as_ref().ok());
    let lang = text.map_or("", |text| {
        if v.log.is_some() && !text.wrapped && crate::files::preview::log::matches(&v.source.entry)
        {
            "log"
        } else {
            language(&v.source.entry.name, text.wrapped)
        }
    });
    let saving = v.draft.as_ref().is_some_and(Draft::saving);
    let show_status = v.log.is_none()
        && !saving
        && !v.loading()
        && text.is_some()
        && v.draft
            .as_ref()
            .is_none_or(|d| d.wide.as_ref().is_some_and(|w| !w.data.editable));
    let content = ui.available_rect_before_wrap();
    let height = (ui.available_height() - if show_status { 49. } else { 0. }).max(55.);
    let id = egui::Id::new((
        "edit-sftp",
        ui.ctx().viewport_id(),
        p.id,
        &v.source.path,
        v.draft.as_ref().map(|d| d.instance),
    ));
    if !comparing {
        ui.allocate_ui(egui::vec2(ui.available_width(), height), |ui| {
            ui.set_height(height);
            ui.set_clip_rect(ui.clip_rect().intersect(ui.max_rect()));
            egui::Frame::NONE
                .inner_margin(egui::Margin::ZERO)
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    match &v.result {
                        None => {
                            super::loading_panel(ui, ui.available_rect_before_wrap(), false);
                        }
                        Some(Err(crate::files::preview::UNSUPPORTED)) => {
                            super::empty_notice(ui, l(crate::files::preview::UNSUPPORTED))
                        }
                        Some(Err(reason)) => super::failure_notice(ui, l(reason)),
                        Some(Ok(body)) => {
                            if let Some(d) = v.draft.as_mut() {
                                let area = ui.available_rect_before_wrap();
                                if d.lines.is_some() || d.wide.is_some() {
                                    super::document::editor(
                                        ui,
                                        id,
                                        d,
                                        lang,
                                        &mut v.find,
                                        rt.handle(),
                                    );
                                } else {
                                    let row =
                                        v.find.selected().filter(|_| v.find.jump).and_then(|at| {
                                            d.text.as_bytes().get(..at as usize).map(|prefix| {
                                                prefix
                                                    .iter()
                                                    .filter(|&&b| b == b'\n')
                                                    .take(4)
                                                    .count()
                                            })
                                        });
                                    let leading =
                                        super::file_find::leading_rows(&mut v.find, row, false);
                                    let response = editor_with_inset(ui, id, d, lang, leading);
                                    if response.inner.response.changed() {
                                        d.note_edit();
                                        v.find.invalidate();
                                        if d.text.len() > 65536 {
                                            d.lines =
                                                Some(crate::files::document::Lines::new(&d.text));
                                        }
                                    } else if v.find.hits.len > 0 {
                                        if v.find.jump
                                            && let Some(byte) = v.find.selected()
                                        {
                                            let cursor = egui::text::CCursor::new(
                                                d.text[..byte as usize].chars().count(),
                                            );
                                            let r = response
                                                .inner
                                                .galley
                                                .pos_from_cursor(cursor)
                                                .translate(response.inner.galley_pos.to_vec2());
                                            let mut state = response.state;
                                            state.offset.y = (state.offset.y + r.center().y
                                                - response.inner_rect.center().y)
                                                .max(0.);
                                            state.offset.x = (state.offset.x + r.center().x
                                                - response.inner_rect.center().x)
                                                .max(0.);
                                            state.store(ui.ctx(), response.id);
                                            v.find.jump = false;
                                            ui.ctx().request_repaint();
                                        }
                                        super::file_find::marks(
                                            ui,
                                            &mut v.find,
                                            &response.inner,
                                            0,
                                            None,
                                        );
                                    }
                                }
                                if !saving
                                    && !d.cache_failed
                                    && d.wide.is_none()
                                    && d.text.len() > crate::files::preview::INLINE_BYTES
                                {
                                    d.rewrite(rt.handle(), ui.ctx(), None);
                                }
                                if d.replacing() || saving {
                                    super::progress_line(ui, area);
                                }
                            } else {
                                render(ui, body, lang, v.index, &mut v.find, v.log.as_deref_mut());
                            }
                        }
                    }
                });
        });
    }
    if v.loading() && text.is_some() && !v.find.open {
        let read = v
            .draft
            .as_ref()
            .and_then(|d| d.wide.as_ref())
            .and_then(|w| w.offsets.last());
        let label = read.map_or_else(
            || l("正在读取文件…").to_owned(),
            |p| {
                format!(
                    "{} {}%",
                    l("正在读取文件…"),
                    p.0.saturating_mul(100) / v.source.size.max(1)
                )
            },
        );
        let pos = content.right_top() + egui::vec2(-18., 12.);
        let galley = ui.painter().layout_no_wrap(
            label,
            egui::FontId::proportional(12.),
            ui.visuals().text_color(),
        );
        let at = pos - egui::vec2(galley.size().x, 0.);
        ui.painter().rect_filled(
            egui::Rect::from_min_size(at, galley.size()).expand(5.),
            5.,
            ui.visuals().panel_fill,
        );
        ui.painter().galley(at, galley, ui.visuals().text_color());
    }
    if show_status {
        let strip = bar(ui).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.set_min_height(33.);
            ui.horizontal_centered(|ui| {
                ui.spacing_mut().item_spacing.x = 10.;
                ui.style_mut().override_font_id = Some(egui::FontId::proportional(12.));
                {
                    super::readonly_mark(ui);
                    if text.is_some_and(|t| t.wrapped) {
                        ui.caption(l("长行已折行"));
                    }
                    if let Some(e) = v.blocked {
                        ui.add(egui::Label::new(l(e)).truncate());
                    }
                }
            });
        });
        ui.painter().hline(
            strip.response.rect.x_range(),
            strip.response.rect.top(),
            ink,
        );
    }
    let Some(d) = v.draft.as_mut() else { return };
    if !comparing && !*close && d.confirm == Confirm::None && d.save_intent(save_shortcut(ui)) {
        if !live {
            d.notice = Some(Err("连接已断开，请复制草稿后关闭。"));
        } else if d.cache_failed
            && d.wide.is_none()
            && d.text.len() > crate::files::preview::INLINE_BYTES
        {
            d.rewrite(rt.handle(), ui.ctx(), None);
        } else if d.request_save() {
            d.submit(rt.handle(), ui.ctx(), p, &v.source, v.index, browser);
        }
    }
    if let Some(result) = d.notice.take() {
        let (tone, message) = match result {
            Ok(()) => (super::feedback::Tone::Success, "已保存到远端"),
            Err(e) => (super::feedback::Tone::Failure, e),
        };
        super::feedback::centered(ui.ctx(), content, tone, message);
    }
    if *close && (d.dirty() || d.saving()) {
        *close = false;
        if ui.ctx().viewport_id() != ViewportId::ROOT {
            ui.ctx().send_viewport_cmd(ViewportCommand::CancelClose);
        }
        if !d.saving() {
            d.confirm = Confirm::Discard;
        }
    }
    if d.confirm != Confirm::None {
        let save = d.confirm == Confirm::Save;
        let mut cancel = false;
        let result = super::theme::dialog(ui.ctx(), id.with("review")).show(ui.ctx(), |ui| {
            ui.set_width((ui.ctx().content_rect().width() - 56.).clamp(220., 374.));
            ui.spacing_mut().item_spacing = egui::vec2(10., 10.);
            crate::ui::theme::dialog_label(
                ui,
                super::bold(l(if save { "保存更改" } else { "放弃更改" }), 16.),
            );
            super::remote::target(ui, p, &v.source.path);
            ui.colored_label(
                ui.visuals().warn_fg_color,
                l(if save {
                    "保存将清空文件内容，确定继续？"
                } else {
                    "关闭将丢弃未保存的文件更改，确定关闭？"
                }),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if save {
                    submit = ui
                        .add_enabled_ui(live, |ui| super::danger(ui, l("确认保存")))
                        .inner;
                } else if super::danger(ui, l("放弃更改")) {
                    *close = true;
                }
                cancel = super::secondary(ui, l("取消"));
            });
        });
        if cancel || result.should_close() {
            d.confirm = Confirm::None;
        } else if submit && live {
            d.submit(rt.handle(), ui.ctx(), p, &v.source, v.index, browser);
        }
    }
    if *close && let Some(mut state) = egui::TextEdit::load_state(ui.ctx(), id) {
        state.clear_undoer();
        state.store(ui.ctx(), id);
    }
}
// One explicit save per key press. Key repeats must never retry a failed write.
fn save_shortcut(ui: &mut Ui) -> bool {
    if !ui.is_enabled()
        || egui::Popup::is_any_open(ui.ctx())
        || ui.ctx().memory(|m| m.top_modal_layer().is_some())
    {
        return false;
    }
    crate::ui::shortcuts::Action::Save.take(ui.ctx())
}
pub(super) fn code_layout(
    ui: &Ui,
    buffer: &dyn egui::TextBuffer,
    lang: &str,
) -> std::sync::Arc<egui::Galley> {
    layout_rows(ui, buffer, lang, None)
}
pub(super) fn layout_rows(
    ui: &Ui,
    buffer: &dyn egui::TextBuffer,
    lang: &str,
    height: Option<u8>,
) -> std::sync::Arc<egui::Galley> {
    let value = buffer.as_str();
    let ink = ui.visuals().text_color();
    let dark = ui.visuals().dark_mode;
    // Reuse syntax sections during caret blinks, scrolling and progress paints.
    // A weak reference cannot extend the lifetime of editor contents. The font
    // system still owns glyph layout and invalidates it when DPI/fonts change.
    type Jobs = egui::cache::FramePublisher<egui::Id, std::sync::Weak<LayoutJob>>;
    let key = ui.id().with((lang, dark, ink, height));
    let previous = ui.memory_mut(|m| {
        m.caches
            .cache::<Jobs>()
            .get(&key)
            .and_then(std::sync::Weak::upgrade)
    });
    let job = match previous {
        Some(old) if old.text == value => (*old).clone(),
        _ => {
            let mut job = syntax_job(value, lang, dark, ink);
            if let Some(height) = height {
                for section in &mut job.sections {
                    section.format.line_height = Some(height as f32);
                }
            }
            job
        }
    };
    let galley = ui.fonts_mut(|f| f.layout_job(job));
    ui.memory_mut(|m| {
        m.caches
            .cache::<Jobs>()
            .set(key, std::sync::Arc::downgrade(&galley.job))
    });
    galley
}
pub(super) fn syntax_job(value: &str, lang: &str, dark: bool, ink: Color32) -> LayoutJob {
    let mut job = LayoutJob::default();
    if value.is_empty()
        || lang == "纯文本"
        || value.len() > 65536
        || (lang != "json" && value.lines().any(|s| s.len() > 4096))
    {
        job.append(
            value,
            0.,
            egui::TextFormat::simple(egui::FontId::monospace(14.), ink),
        );
    } else {
        for line in value.split_inclusive('\n') {
            if job.sections.len() > 4096 {
                job.append(
                    &value[job.text.len()..],
                    0.,
                    egui::TextFormat::simple(egui::FontId::monospace(14.), ink),
                );
                break;
            }
            let part = highlight(line, lang, dark, ink);
            for section in part.sections {
                job.append(&line[section.byte_range], 0., section.format);
            }
        }
    }
    for section in &mut job.sections {
        section.format.line_height = Some(20.);
    }
    job
}
#[cfg(test)]
pub(super) fn editor(
    ui: &mut Ui,
    id: egui::Id,
    d: &mut Draft,
    lang: &str,
) -> egui::scroll_area::ScrollAreaOutput<egui::text_edit::TextEditOutput> {
    editor_with_inset(ui, id, d, lang, 0)
}

fn editor_with_inset(
    ui: &mut Ui,
    id: egui::Id,
    d: &mut Draft,
    lang: &str,
    leading: usize,
) -> egui::scroll_area::ScrollAreaOutput<egui::text_edit::TextEditOutput> {
    // Keep padding outside TextEdit. Its automatic scroll-to-caret includes
    // its own margin, which otherwise pushes a visible first row downward.
    // The small buffer is bounded at 64 KiB. Only a new digit changes the inset.
    let count = d.text.as_bytes().iter().filter(|&&b| b == b'\n').count() + 1;
    let rows = ruling::Ruling::new(ui, count, false);
    let padding = egui::Margin {
        left: rows.left as i8,
        right: 14,
        top: 12 + 20 * leading as i8,
        bottom: 12,
    };
    let area = (ui.available_size() - padding.sum()).max(egui::Vec2::splat(1.));
    let output = egui::ScrollArea::both()
        .id_salt(id)
        .auto_shrink([false, false])
        .show(ui, |ui| {
            rows.clip(ui);
            egui::Frame::NONE
                .inner_margin(padding)
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing = egui::Vec2::ZERO;
                    let mut layouter = |ui: &Ui, buffer: &dyn egui::TextBuffer, _width: f32| {
                        code_layout(ui, buffer, lang)
                    };
                    let active = d.can_type();
                    let edit = egui::TextEdit::multiline(&mut d.text)
                        .id(id)
                        .frame(false)
                        .margin(egui::Margin::ZERO)
                        .desired_width(area.x)
                        .min_size(area)
                        .code_editor()
                        .font(egui::FontId::monospace(super::theme::BODY))
                        .cursor_at_end(false)
                        .layouter(&mut layouter);
                    ui.add_enabled_ui(active, |ui| rows.edit(ui, edit, 0, usize::MAX))
                        .inner
                })
                .inner
        });
    super::chrome::protect_scroll(ui.ctx(), &output);
    output
}
fn language(name: &str, plain: bool) -> &'static str {
    if plain {
        return "纯文本";
    }
    super::file_mark::language(name).unwrap_or("纯文本")
}
fn render(
    ui: &mut Ui,
    body: &Page,
    lang: &str,
    index: u64,
    search: &mut crate::files::find::Find,
    mut log: Option<&mut crate::files::preview::log::Log>,
) {
    let rows = ruling::Ruling::new(
        ui,
        body.len(),
        body.wrapped || log.as_ref().is_some_and(|s| s.start != 0),
    );
    ui.spacing_mut().item_spacing.y = 2.;
    let mut scroll = egui::ScrollArea::both()
        .id_salt(("file", index))
        .animated(false);
    if let Some(tail) = log.as_mut().and_then(|state| state.scroll.take()) {
        scroll = scroll.vertical_scroll_offset(if tail {
            (body.len() + 2) as f32 * 22.
        } else {
            0.
        });
    }
    let reveal = search.jump;
    let selected = search.selected().map(|at| body.row_at(at as usize));
    // Give a hit at the start of the page enough scroll room to clear the
    // fixed search panel. Synthetic rows never enter the gutter or copy text.
    let leading = super::file_find::leading_rows(
        search,
        selected,
        log.as_ref().is_some_and(|s| s.search.open),
    );
    if reveal && let Some(row) = selected {
        scroll = scroll.vertical_scroll_offset(
            ((row + leading) as f32 * 22. - ui.available_height() * 0.5).max(0.),
        );
        search.jump = false;
    }
    let output = scroll.auto_shrink([false, false]).show_rows(
        ui,
        20.,
        body.len() + 1 + leading,
        |ui, range| {
            if range.start < leading {
                ui.add_space((leading - range.start) as f32 * 22.);
            }
            let range = range.start.saturating_sub(leading)..range.end.saturating_sub(leading);
            rows.clip(ui);
            let slot = rows.reserve();
            let first = range.start;
            let origin = ui.cursor().min.y + 11.;
            rows.draw(
                slot,
                range.clone().take_while(|i| *i < body.len()).map(|i| {
                    let top = origin + 22. * (i - first) as f32;
                    (i, top, top + 22.)
                }),
            );
            egui::Frame::NONE
                .inner_margin(egui::Margin {
                    left: rows.left as i8,
                    right: 14,
                    top: 12,
                    bottom: 0,
                })
                .show(ui, |ui| {
                    for i in range.take_while(|i| *i < body.len()) {
                        // When pinned to the log tail, the viewport height
                        // need not be an integer number of text rows.
                        if log.is_some() && ui.cursor().min.y < ui.clip_rect().min.y {
                            ui.allocate_space(egui::vec2(0., 20.));
                            continue;
                        }
                        let line = body.line(i);
                        let job = highlight(
                            line,
                            lang,
                            ui.visuals().dark_mode,
                            ui.visuals().text_color(),
                        );
                        let galley = ui.fonts_mut(|f| f.layout_job(job));
                        let hit =
                            ui.add(egui::Label::new(galley.clone()).extend().selectable(true));
                        let base = body.offset(i);
                        for n in search.hits.lower(base as u64)..search.hits.len {
                            let Some(at) = search.hits.get(n) else {
                                break;
                            };
                            let start = at as usize - base;
                            if start >= line.len() {
                                break;
                            }
                            let pos = |byte| {
                                galley.pos_from_cursor(egui::text::CCursor::new(
                                    line[..byte].chars().count(),
                                ))
                            };
                            let a = pos(start);
                            let b = pos((start + search.query.len()).min(line.len()));
                            let mark = a.union(b).translate(hit.rect.min.to_vec2());
                            if n == search.current {
                                let clip = ui.clip_rect();
                                if reveal
                                    && (mark.right() > clip.right() || mark.left() < clip.left())
                                {
                                    ui.scroll_to_rect(mark, Some(egui::Align::Center));
                                }
                            }
                            ui.painter().rect_filled(
                                mark,
                                2.,
                                super::file_find::ink(ui, n == search.current),
                            );
                        }
                    }
                });
        },
    );
    if let Some(state) = log
        && state.following
        && output.state.offset.y + output.inner_rect.height() + 2. < output.content_size.y
    {
        state.stop();
    }
    super::chrome::protect_scroll(ui.ctx(), &output);
}

fn highlight(line: &str, lang: &str, dark: bool, ink: Color32) -> LayoutJob {
    let [key, string, number, keyword] =
        [Tone::Path, Tone::Host, Tone::Number, Tone::Command].map(|tone| tone.shell(dark));
    let comment = super::theme::palette(dark).comment;
    let mut job = LayoutJob::default();
    let mut rest = line;
    let mut color = |s: &str, c| {
        job.append(
            s,
            0.,
            egui::TextFormat {
                line_height: Some(20.),
                ..egui::TextFormat::simple(egui::FontId::monospace(14.), c)
            },
        )
    };
    let hash = matches!(
        lang,
        "bash"
            | "yaml"
            | "ini"
            | "python"
            | "powershell"
            | "ruby"
            | "perl"
            | "dockerfile"
            | "makefile"
            | "nginx"
    );
    if lang == "纯文本" || line.is_empty() {
        color(line, ink);
        return job;
    }
    if lang == "ini" && line.trim_start().starts_with('[') {
        color(line, keyword);
        return job;
    }
    if lang == "diff" && line.starts_with(['+', '-', '@']) {
        color(
            line,
            if line.starts_with('+') {
                string
            } else if line.starts_with('-') {
                number
            } else {
                key
            },
        );
        return job;
    }
    if lang == "csv" {
        let mut quoted = false;
        let mut start = 0;
        let mut alternate = false;
        let mut columns = 0;
        for (i, c) in line.char_indices() {
            if c == '"' {
                quoted = !quoted;
            }
            if !quoted && matches!(c, ',' | '\t') {
                color(&line[start..i], if alternate { key } else { ink });
                color(&line[i..i + 1], comment);
                alternate = !alternate;
                start = i + 1;
                columns += 1;
                if columns >= 256 {
                    break;
                }
            }
        }
        color(&line[start..], if alternate { key } else { ink });
        return job;
    }
    if lang == "markdown" && line.trim_start().starts_with('#') {
        color(line, key);
        return job;
    }
    for _ in 0..512 {
        let Some(first) = rest.chars().next() else {
            return job;
        };
        if (hash && first == '#')
            || (lang == "ini" && first == ';')
            || (lang == "xml" && rest.starts_with("<!--"))
            || (matches!(lang, "sql" | "dm" | "lua") && rest.starts_with("--"))
            || (!hash
                && !matches!(lang, "sql" | "dm" | "markdown" | "log" | "xml")
                && rest.starts_with("//"))
        {
            color(rest, comment);
            return job;
        }
        let (end, tone) = if lang == "dm" && (matches!(first, '\'' | '"') || rest.starts_with("/*"))
        {
            let end = crate::query::layout::scan_span(rest, lang).unwrap_or(rest.len());
            (
                end,
                match first {
                    '"' => key,
                    '/' => comment,
                    _ => string,
                },
            )
        } else if matches!(first, '\'' | '"' | '\x60') {
            let mut escape = false;
            let mut end = rest.len();
            for (pos, ch) in rest.char_indices().skip(1) {
                if !escape && ch == first {
                    end = pos + 1;
                    break;
                }
                escape = !escape && ch == '\\';
            }
            (
                end,
                if rest[end..].trim_start().starts_with(':') {
                    key
                } else {
                    string
                },
            )
        } else if matches!(lang, "bash" | "powershell") && first == '$' {
            let tail = &rest[1..];
            let n = if tail.starts_with('{') {
                tail.find('}').map_or(1, |i| i + 1)
            } else {
                tail.find(|c: char| !c.is_alphanumeric() && c != '_')
                    .unwrap_or(tail.len())
            };
            (1 + n, keyword)
        } else if lang == "json" && (first == '-' || first.is_ascii_digit()) {
            (
                rest.find(|c: char| {
                    !c.is_ascii_digit() && !matches!(c, '.' | 'e' | 'E' | '+' | '-')
                })
                .unwrap_or(rest.len()),
                number,
            )
        } else if first.is_alphanumeric() || first == '_' {
            let end = rest
                .find(|c: char| {
                    !(c.is_alphanumeric() || c == '_' || (lang == "dm" && matches!(c, '$' | '#')))
                })
                .unwrap_or(rest.len());
            let word = &rest[..end];
            let tone = if lang == "log"
                && matches!(
                    word,
                    "ERROR" | "FATAL" | "PANIC" | "WARN" | "WARNING" | "INFO" | "DEBUG" | "TRACE"
                ) {
                let palette = super::theme::palette(dark);
                match word {
                    "ERROR" | "FATAL" | "PANIC" => palette.failure,
                    "WARNING" | "WARN" => palette.warn,
                    "INFO" => palette.success,
                    _ => comment,
                }
            } else if matches!(lang, "sql" | "dm")
                && [
                    "select",
                    "from",
                    "where",
                    "join",
                    "insert",
                    "update",
                    "delete",
                    "into",
                    "set",
                    "values",
                    "and",
                    "or",
                    "by",
                    "as",
                    "group",
                    "order",
                    "limit",
                    "create",
                    "table",
                    "alter",
                    "having",
                    "left",
                    "right",
                    "on",
                    "drop",
                    "distinct",
                    "fetch",
                    "first",
                    "next",
                    "rows",
                    "only",
                    "offset",
                    "explain",
                    "null",
                    "date",
                    "timestamp",
                    "default",
                    "primary",
                    "key",
                    "identity",
                ]
                .iter()
                .any(|w| word.eq_ignore_ascii_case(w))
                || lang == "dm"
                    && [
                        "hextoraw",
                        "rawtohex",
                        "varchar2",
                        "clob",
                        "blob",
                        "number",
                        "rownum",
                        "sysdate",
                        "dual",
                        "identity_insert",
                    ]
                    .iter()
                    .any(|w| word.eq_ignore_ascii_case(w))
                || (lang == "json" && matches!(word, "true" | "false" | "null"))
            {
                keyword
            } else if first.is_ascii_digit()
                || matches!(word, "true" | "false" | "null" | "None" | "False" | "True")
            {
                number
            } else if rest[end..].trim_start().starts_with([':', '=', '('])
                || (lang == "xml" && line[..line.len() - rest.len()].ends_with(['<', '/']))
            {
                key
            } else if matches!(
                word,
                "fn" | "let"
                    | "pub"
                    | "const"
                    | "struct"
                    | "type"
                    | "def"
                    | "class"
                    | "import"
                    | "from"
                    | "use"
                    | "return"
                    | "func"
                    | "if"
                    | "else"
                    | "for"
                    | "while"
                    | "match"
                    | "function"
                    | "export"
                    | "var"
                    | "async"
                    | "await"
                    | "echo"
                    | "public"
                    | "private"
                    | "static"
                    | "final"
                    | "void"
                    | "new"
                    | "throw"
                    | "try"
                    | "catch"
                    | "finally"
                    | "interface"
                    | "switch"
                    | "case"
                    | "break"
                    | "default"
                    | "this"
                    | "extends"
                    | "implements"
                    | "then"
                    | "fi"
                    | "do"
                    | "done"
                    | "in"
                    | "elif"
                    | "esac"
                    | "local"
                    | "end"
                    | "RUN"
                    | "COPY"
                    | "WORKDIR"
                    | "ENTRYPOINT"
                    | "CMD"
                    | "EXPOSE"
                    | "ENV"
                    | "ARG"
                    | "CREATE"
                    | "REPLACE"
                    | "ALTER"
                    | "VIEW"
                    | "PROCEDURE"
                    | "FUNCTION"
                    | "RETURNS"
                    | "RETURN"
                    | "LANGUAGE"
                    | "BEGIN"
                    | "END"
                    | "DETERMINISTIC"
                    | "IN"
                    | "OUT"
                    | "INOUT"
                    | "SQL"
                    | "SECURITY"
                    | "DEFINER"
                    | "INVOKER"
                    | "ALGORITHM"
                    | "WITH"
                    | "CHECK"
                    | "OPTION"
                    | "VALUES"
                    | "INTO"
                    | "SELECT"
                    | "FROM"
                    | "WHERE"
                    | "ORDER"
                    | "LIMIT"
                    | "AND"
                    | "OR"
                    | "JOIN"
                    | "BY"
                    | "AS"
                    | "INSERT"
                    | "UPDATE"
                    | "DELETE"
            ) {
                keyword
            } else {
                ink
            };
            (end, tone)
        } else if first.is_whitespace() {
            (
                rest.find(|c: char| !c.is_whitespace())
                    .unwrap_or(rest.len()),
                ink,
            )
        } else {
            (first.len_utf8(), ink)
        };
        color(&rest[..end], tone);
        rest = &rest[end..];
    }
    if !rest.is_empty() {
        color(rest, ink);
    }
    job
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "Native file editor gallery, requires a graphics adapter and FDSHELL_GLASS_PATH"]
    fn filewindow_capture() -> Result<(), Box<dyn std::error::Error>> {
        let root = std::path::PathBuf::from(std::env::var("FDSHELL_GLASS_PATH")?);
        std::fs::create_dir_all(&root)?;
        let rt = tokio::runtime::Runtime::new()?;
        for (mode, dark) in [("light", false), ("dark", true)] {
            let ctx = egui::Context::default();
            crate::apply_mono(&ctx, crate::desktop_fonts(), Default::default());
            crate::ui::theme::install(&ctx);
            ctx.set_theme(if dark {
                egui::Theme::Dark
            } else {
                egui::Theme::Light
            });
            let mut cap = crate::ui::test_frame::Capture::new(&rt, &ctx)?;
            let mut d = Draft::new(
                "# Example shell settings\nexport LANG=en_US.UTF-8\n\nif [ -n \"$TERM\" ]; then\n    printf '%s\\n' \"$TERM\"\nfi\n",
            )?;
            for scale in [100, 125, 150, 175, 200] {
                let mut raw = egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(560., 260.),
                    )),
                    ..Default::default()
                };
                raw.viewports
                    .entry(egui::ViewportId::ROOT)
                    .or_default()
                    .native_pixels_per_point = Some(scale as f32 / 100.);
                let out = ctx.run(raw, |ctx| {
                    crate::ui::chrome::file_window(
                        ctx,
                        "demo · /srv/app/example.sh",
                        false,
                        None,
                        |ui| {
                            editor(ui, egui::Id::new("doc-proof"), &mut d, "bash");
                        },
                    )
                });
                let path = root.join(format!("filewindow-{mode}-{scale}.png"));
                cap.push(&ctx, &out, Some(&path))?;
                let pix = image::open(&path)?.into_rgb8();
                assert_ne!(
                    pix.get_pixel(pix.width() / 2, 5),
                    pix.get_pixel(pix.width() / 2, pix.height() - 10)
                );
            }
        }
        Ok(())
    }
    #[test]
    #[ignore = "File window screenshots require a graphics adapter and FDSHELL_GLASS_PATH"]
    fn filewindow_capture_rows() -> Result<(), Box<dyn std::error::Error>> {
        use crate::files::{find::Find, preview::log::Log};
        let root = std::path::PathBuf::from(std::env::var("FDSHELL_GLASS_PATH")?);
        std::fs::create_dir_all(&root)?;
        let rt = tokio::runtime::Runtime::new()?;
        let sample = "name: preview\n\nservices:\n  web:\n    image: nginx:stable\n    restart: unless-stopped\n    ports:\n      - \"127.0.0.1:8080:80\"\n    environment:\n      APP_NAME: \"本地预览\"\n      DEBUG: \"false\"\n    volumes:\n      - ./site:/usr/share/nginx/html:ro\n      - ./logs:/var/log/nginx\n";
        for (mode, dark) in [("light", false), ("dark", true)] {
            let ctx = egui::Context::default();
            crate::apply_mono(&ctx, crate::desktop_fonts(), Default::default());
            crate::ui::theme::install(&ctx);
            ctx.set_theme(if dark {
                egui::Theme::Dark
            } else {
                egui::Theme::Light
            });
            let mut cap = crate::ui::test_frame::Capture::new(&rt, &ctx)?;
            let mut cache = crate::ui::theme::reading::Cache::default();
            let mut d = Draft::new(sample)?;
            let mut chunk = Draft::new(&sample.repeat(500))?;
            assert!(chunk.lines.is_some());
            let mut search = Find::default();
            let mut log = Log::default();
            log.start = 2048;
            let page = Page::new("09:40:01 INFO  starting\n09:40:02 INFO  ready\n\n09:40:03 WARN  retry\n09:40:04 INFO  completed\n".repeat(10));
            for (name, file) in [
                ("compose", "compose.yaml"),
                ("large", "batch.yaml"),
                ("log", "server.log"),
            ] {
                for scale in [100, 125, 150, 175, 200] {
                    let custom = crate::model::Reading {
                        odd_color: Some([81, 142, 229]),
                        odd_tint: 100,
                        color: Some([185, 151, 223]),
                        tint: 100,
                        protect: false,
                        ..Default::default()
                    };
                    let mut hidden = custom.clone();
                    hidden.hide_stripes = true;
                    for (suffix, prefs) in [
                        ("-custom", custom),
                        ("-off", hidden),
                        ("", Default::default()),
                    ] {
                        cache.sync(&ctx, &prefs, None);
                        let mut raw = egui::RawInput {
                            screen_rect: Some(egui::Rect::from_min_size(
                                egui::Pos2::ZERO,
                                egui::vec2(640., 380.),
                            )),
                            ..Default::default()
                        };
                        raw.viewports
                            .entry(egui::ViewportId::ROOT)
                            .or_default()
                            .native_pixels_per_point = Some(scale as f32 / 100.);
                        let out = ctx.run(raw, |ctx| {
                            crate::ui::chrome::file_window(
                                ctx,
                                &format!("demo · /srv/app/{file}"),
                                false,
                                None,
                                |ui| match name {
                                    "compose" => {
                                        editor(ui, egui::Id::new(name), &mut d, "yaml");
                                    }
                                    "large" => crate::ui::document::editor(
                                        ui,
                                        egui::Id::new(name),
                                        &mut chunk,
                                        "yaml",
                                        &mut search,
                                        rt.handle(),
                                    ),
                                    _ => {
                                        render(ui, &page, "纯文本", 0, &mut search, Some(&mut log))
                                    }
                                },
                            )
                        });
                        let path = root.join(format!("{name}-{mode}-{scale}{suffix}.png"));
                        cap.push(&ctx, &out, Some(&path))?;
                        let pix = image::open(&path)?.into_rgb8();
                        // A single framebuffer pixel can differ by one code point
                        // due to GPU dithering. Compare exact channel medians in
                        // the empty part of the row, away from text and the glare.
                        let px = |y: u32| {
                            image::Rgb(std::array::from_fn::<_, 3, _>(|ch| {
                                let mut channel = std::array::from_fn::<_, 51, _>(|x| {
                                    pix.get_pixel(pix.width() * 3 / 4 + x as u32, y * scale / 100)
                                        [ch]
                                });
                                channel.sort_unstable();
                                channel[25]
                            }))
                        };
                        match suffix {
                            "-custom" => {
                                assert_eq!(px(57).0, [81, 142, 229], "{path:?}");
                                assert_eq!(px(79).0, [185, 151, 223], "{path:?}");
                            }
                            "-off" => assert_eq!(px(57), px(79), "{path:?}"),
                            _ => assert_ne!(px(57), px(79), "{path:?}"),
                        }
                        assert_eq!(px(57), px(100), "{path:?}");
                    }
                }
            }
        }
        Ok(())
    }

    #[test]
    fn editor_copy_excludes_ruling_and_preserves_spaces() -> Result<(), &'static str> {
        let ctx = egui::Context::default();
        let id = egui::Id::new("copy-doc");
        let sample = "name: 例子\n\n  key: true\n";
        let mut d = Draft::new(sample)?;
        let mut output = Vec::new();
        for frame in 0..3 {
            let mut raw = egui::RawInput::default();
            if frame == 1 {
                let modifiers = egui::Modifiers {
                    ctrl: true,
                    command: true,
                    ..Default::default()
                };
                raw.modifiers = modifiers;
                raw.events.push(egui::Event::Key {
                    key: egui::Key::A,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers,
                });
            }
            if frame == 2 {
                raw.events.push(egui::Event::Copy);
            }
            let out = ctx.run(raw, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    if frame == 0 {
                        ui.memory_mut(|m| m.request_focus(id));
                    }
                    editor(ui, id, &mut d, "yaml");
                });
            });
            for cmd in out.platform_output.commands {
                if let egui::OutputCommand::CopyText(s) = cmd {
                    output.push(s);
                }
            }
        }
        assert_eq!(output, [sample]);
        assert!(!d.dirty());
        Ok(())
    }

    #[test]
    fn editing_text_and_saving_requires_an_explicit_shortcut() -> Result<(), &'static str> {
        let ctx = egui::Context::default();
        let id = egui::Id::new("test-remote-editor");
        let mut d = Draft::new("# sample")?;
        let mut saves = 0;
        for frame in 0..5 {
            let mut input = egui::RawInput::default();
            if frame == 1 {
                input.events.push(egui::Event::Text(" updated".into()));
            }
            if frame >= 2 {
                let modifiers = egui::Modifiers {
                    command: true,
                    ctrl: true,
                    ..Default::default()
                };
                input.modifiers = modifiers;
                input.events.push(egui::Event::Key {
                    key: egui::Key::S,
                    physical_key: None,
                    pressed: true,
                    repeat: frame == 3,
                    modifiers,
                });
            }
            let _ = ctx.run(input, |ctx| {
                crate::ui::chrome::file_title(ctx, "local · /tmp/example.sh", d.dirty(), None);
                egui::CentralPanel::default().show(ctx, |ui| {
                    if frame == 0 {
                        ui.memory_mut(|m| m.request_focus(id));
                    }
                    editor(ui, id, &mut d, "bash");
                    if frame == 4 {
                        egui::Popup::open_id(ctx, id.with("actions"));
                    }
                    if save_shortcut(ui) {
                        saves += 1;
                    }
                });
            });
        }
        assert!(d.dirty() && d.text.contains("updated"));
        assert_eq!(saves, 1);
        assert!(d.request_save());
        Ok(())
    }
    #[test]
    fn editor_click_on_visible_row_inserts_on_that_row() -> Result<(), &'static str> {
        for scale in [1., 1.25, 1.5, 1.75, 2.] {
            for scrolled in [false, true] {
                let ctx = egui::Context::default();
                let id = egui::Id::new("editor-click");
                let mut d = Draft::new(&"key = '内容' # comment\n".repeat(120))?;
                let mut clicked = egui::Pos2::ZERO;
                let mut expected = 0;
                for frame in 0..26 {
                    let mut raw = egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(640., 360.),
                        )),
                        ..Default::default()
                    };
                    raw.viewports
                        .get_mut(&ViewportId::ROOT)
                        .ok_or("missing viewport")?
                        .native_pixels_per_point = Some(scale);
                    if (7..=8).contains(&frame) {
                        let pos = clicked;
                        raw.events.push(egui::Event::PointerMoved(pos));
                        raw.events.push(egui::Event::PointerButton {
                            pos,
                            button: egui::PointerButton::Primary,
                            pressed: frame == 7,
                            modifiers: egui::Modifiers::NONE,
                        });
                    }
                    if frame == 9 {
                        raw.events.push(egui::Event::Text("!".into()));
                    }
                    let _ = ctx.run(raw, |ctx| {
                        crate::ui::chrome::file_title(
                            ctx,
                            "local · /tmp/test.toml",
                            d.dirty(),
                            None,
                        );
                        egui::CentralPanel::default()
                            .frame(egui::Frame::NONE)
                            .show(ctx, |ui| {
                                ui.spacing_mut().item_spacing.y = 0.;
                                let area = ui.available_rect_before_wrap();
                                let result = editor(ui, id, &mut d, "ini");
                                if scrolled && frame == 2 {
                                    let mut state = result.state;
                                    state.offset.y = 792.;
                                    state.store(ctx, result.id);
                                }
                                if frame == 25 {
                                    let inserted = &result.inner.galley.rows[expected];
                                    let center =
                                        inserted.rect().center().y + result.inner.galley_pos.y;
                                    let target = clicked;
                                    assert!(
                                        (center - target.y).abs() < 1.,
                                        "scale={scale} clicked={target:?} caret={center}"
                                    );
                                }
                                if frame == 6 {
                                    let Some((index, row)) =
                                        result.inner.galley.rows.iter().enumerate().find(
                                            |(_, row)| {
                                                row.rect().center().y + result.inner.galley_pos.y
                                                    > area.top() + 7.
                                            },
                                        )
                                    else {
                                        return;
                                    };
                                    expected = index;
                                    let center = row.rect().left_center()
                                        + result.inner.galley_pos.to_vec2();
                                    clicked = center + egui::vec2(18., 0.);
                                }
                            });
                    });
                }
                assert_eq!(
                    d.text.lines().position(|v| v.contains('!')),
                    Some(expected),
                    "scale={scale}, scrolled={scrolled}"
                );
                if scrolled {
                    assert!(expected > 30);
                }
            }
        }
        Ok(())
    }

    #[test]
    fn repeated_paints_keep_source_and_invalidate_on_edit_or_language_change() {
        let ctx = egui::Context::default();
        let _ = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let text = "select 12 from demo;\n".repeat(240);
                let first = code_layout(ui, &text, "sql");
                let again = code_layout(ui, &text, "sql");
                assert!(std::sync::Arc::ptr_eq(&first, &again));
                let plain = code_layout(ui, &text, "纯文本");
                assert!(first.job.sections.len() > plain.job.sections.len());
                let changed = text.replace("12", "34");
                assert_eq!(code_layout(ui, &changed, "sql").text(), changed);
            });
        });
    }
    #[test]
    fn dm_identifiers_and_string_literals_keep_separate_colors() {
        let sample = r#"SELECT "a""b", 'C:\', HEXTORAW('FF') FROM V$SESSION"#;
        for dark in [true, false] {
            let job = highlight(sample, "dm", dark, Color32::GRAY);
            assert_eq!(job.text, sample);
            let color = |token: &str| {
                job.sections
                    .iter()
                    .find(|s| &job.text[s.byte_range.clone()] == token)
                    .map(|s| s.format.color)
            };
            assert_eq!(color(r#""a""b""#), Some(Tone::Path.shell(dark)));
            assert_eq!(color(r#"'C:\'"#), Some(Tone::Host.shell(dark)));
            assert_eq!(color("HEXTORAW"), Some(Tone::Command.shell(dark)));
        }
    }
    #[test]
    fn format_preserves_source_and_styles() {
        for (name, sample) in [
            (".env.local", "URL=\"host\" # ok"),
            ("Cargo.toml", "[package]"),
            ("a.log", "INFO 124 WARN ERROR"),
            ("data.csv", "a,\"b,c\",d"),
            ("app.sql", "select 1 from t"),
            ("service.sh", "echo \"$PATH\" ${测试}"),
            ("compose.yml", "key: true"),
            ("a.json", "{\"test\":true}"),
        ] {
            let lang = language(name, false);
            for dark in [true, false] {
                let job = highlight(sample, lang, dark, Color32::GRAY);
                assert_eq!(job.text, sample);
                assert!(
                    job.sections.iter().any(|s| s.format.color != Color32::GRAY),
                    "{name}"
                );
            }
        }
    }
    #[test]
    fn language_and_fallback() {
        assert_eq!(language("config.yaml", false), "yaml");
        assert_eq!(language("config.yaml", true), "纯文本");
        assert_eq!(language("main.py", true), "纯文本");
        for text in [
            r#"{"test": "中文", "flag": true}"#,
            "# heading",
            "🚀 🚀",
            &"x+".repeat(1000),
        ] {
            for dark in [true, false] {
                let job = highlight(text, "json", dark, Color32::GRAY);
                assert_eq!(job.text, text);
                assert!(job.sections.len() <= 513);
            }
        }
    }
}
