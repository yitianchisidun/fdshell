//! Open a single cell without changing the table selection or scroll offset.
use super::*;
use crate::ui::value_format as format;
use crate::{
    catalog::{
        Preview,
        edit::{Expanded, FieldNote, VALUE_LIMIT},
    },
    ui::{self, theme::Caption as _},
};
#[derive(Clone)]
struct Inspect {
    owner: Option<u64>,
    anchor: egui::Rect,
    surface: egui::Id,
    layer: egui::LayerId,
    row: usize,
    col: usize,
    name: String,
    ty: String,
    result: Option<String>,
    partial: bool,
}
fn key() -> egui::Id {
    egui::Id::new("inspect-cell")
}
pub(in crate::ui) fn inspect(
    ui: &Ui,
    id: u64,
    row: usize,
    col: usize,
    name: &str,
    ty: &str,
    anchor: Option<(egui::Id, egui::Rect)>,
) {
    let Some((surface, anchor)) = anchor else {
        return;
    };
    ui.data_mut(|d| {
        d.insert_temp(
            key(),
            Inspect {
                surface,
                anchor,
                layer: ui.layer_id(),
                owner: Some(id),
                row,
                col,
                name: name.into(),
                ty: ty.into(),
                result: None,
                partial: false,
            },
        )
    });
    ui.ctx().request_repaint();
}
pub(in crate::ui) fn inspect_result(
    ui: &Ui,
    v: &Preview,
    row: usize,
    col: usize,
    anchor: Option<(egui::Id, egui::Rect)>,
) {
    let (name, ty) = v.columns[col].clone();
    let result = (!v.nulls[row][col]).then(|| v.rows[row][col].clone());
    let partial = v.excluded[col] || result.as_ref().is_some_and(|s| s.chars().count() > 256);
    let Some((surface, anchor)) = anchor else {
        return;
    };
    ui.data_mut(|d| {
        d.insert_temp(
            key(),
            Inspect {
                surface,
                anchor,
                layer: ui.layer_id(),
                owner: None,
                row,
                col,
                name,
                ty,
                result,
                partial,
            },
        )
    });
    ui.ctx().request_repaint();
}
pub(super) struct Detail {
    entry: Inspect,
    scope: Option<egui::Id>,
    loading: Option<Task<Expanded>>,
    original: Option<String>,
    text: String,
    null: bool,
    mode: usize,
    editable: bool,
    nullable: bool,
    error: Option<&'static str>,
    dirty: bool,
    typed: bool,
    snapshot: Option<(u64, std::time::Instant)>,
    source: Option<String>,
    php_decoded: bool,
}
impl Desktop {
    pub(super) fn inspect_ui(&mut self, ctx: &Context) {
        let request = ctx.data_mut(|d| {
            let e = d.get_temp::<Inspect>(key());
            d.remove::<Inspect>(key());
            e
        });
        let pass = ctx.cumulative_pass_nr();
        let visible =
            |entry: &Inspect| ctx.data(|m| m.get_temp::<u64>(entry.surface)) == Some(pass);
        if self
            .studio
            .detail
            .as_ref()
            .is_some_and(|d| request.is_some() || !visible(&d.entry) || !d.current(self))
            && let Some(d) = self.studio.detail.take()
        {
            d.suspend(self);
        }
        if let Some(entry) = request.filter(visible) {
            let mut d = Detail {
                text: entry.result.clone().unwrap_or_default(),
                null: entry.result.is_none(),
                mode: match entry.ty.as_str() {
                    "json" | "jsonb" => 1,
                    "xml" => 2,
                    _ => 0,
                },
                entry,
                scope: None,
                loading: None,
                original: None,
                editable: false,
                nullable: false,
                error: None,
                dirty: false,
                typed: false,
                snapshot: None,
                source: None,
                php_decoded: false,
            };
            if let Some(id) = d.entry.owner {
                let Some(b) = self.databases.get(&id).filter(|b| b.available()) else {
                    return;
                };
                d.nullable = b.preview.as_ref().is_some_and(|v| {
                    !v.pk.contains(&d.entry.col)
                        && v.info
                            .get(d.entry.col)
                            .and_then(Option::as_ref)
                            .is_none_or(|i| i.nullable)
                });
                let Some(slot) = b.slot() else { return };
                d.snapshot = Some((slot, b.scratch.revision));
                d.scope = Some(ui::sql_grid::data_id(b.target(), b));
                match b.expanded(d.entry.row, d.entry.col, &self.runtime, ctx) {
                    Ok(task) => d.loading = Some(task),
                    Err(msg) => d.error = Some(msg),
                }
            }
            self.studio.detail = Some(d);
        }
        let Some(mut d) = self.studio.detail.take() else {
            return;
        };
        if let Some(result) = d.loading.as_mut().and_then(Task::poll) {
            d.loading = None;
            match result {
                Ok(v) => {
                    d.entry.partial = v.incomplete;
                    d.editable = v.writable && !v.incomplete;
                    d.original = v.old;
                    d.null = v.current.is_none();
                    d.source = v.current;
                    d.restore(self);
                }
                Err(msg) => d.error = Some(msg),
            }
        }
        let mut close = false;
        let mut apply = false;
        let mut open = true;
        let bounds = ctx.content_rect();
        let space =
            (d.entry.anchor.top() - bounds.top()).max(bounds.bottom() - d.entry.anchor.bottom());
        // Never resize the popover based on edits or a change in line count.
        let width = (bounds.width() - 42.).clamp(215., 508.);
        let text = ui::sql_value::is_text(&d.entry.ty);
        let popup = key().with((d.entry.surface, d.entry.row, d.entry.col));
        egui::Popup::new(popup, ctx.clone(), d.entry.anchor, d.entry.layer)
            .open_bool(&mut open)
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
            .gap(4.)
            .width(if text { width } else { width.min(320.) })
            .frame(theme::popup_frame(&ctx.style()).inner_margin(10))
            .show(|ui| {
                ui.set_width(if text { width } else { width.min(320.) });
                ui.spacing_mut().item_spacing = vec2(6., 6.);
                ui.horizontal(|ui| {
                    let title = ui::bold(&d.entry.name, 14.);
                    let w = (ui.available_width() - if d.editable { 150. } else { 94. }).max(64.);
                    ui.allocate_ui_with_layout(
                        vec2(w, 28.),
                        egui::Layout::left_to_right(egui::Align::Center),
                        |ui| {
                            let hit = ui.add(egui::Label::new(title).truncate());
                            if ui.available_width() > 83. {
                                ui.caption(&d.entry.ty);
                            } else {
                                hit.on_hover_text(&d.entry.ty);
                            }
                        },
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if icon_button(ui, "copy-path", l("复制"), crate::ui::TOOL_BUTTON).clicked()
                        {
                            ctx.copy_text(if d.null {
                                "NULL".into()
                            } else {
                                d.text.clone()
                            });
                        }
                        if d.dirty
                            && icon_button(ui, "cell-undo", l("恢复原文"), ui::TOOL_BUTTON)
                                .clicked()
                        {
                            d.reset();
                        }
                        if !d.editable && d.loading.is_none() {
                            ui::readonly_mark(ui);
                        }
                        if d.editable
                            && d.nullable
                            && theme::checkbox(ui, &mut d.null, "NULL").changed()
                        {
                            d.typed = true;
                            d.dirty = true;
                        }
                    });
                });
                if d.loading.is_some() {
                    ui::inline_loading(ui);
                    return;
                }
                if !d.editable && d.error.is_none() {
                    let reason = match d.entry.owner.and_then(|id| self.databases.get(&id)) {
                        None => "查询结果为只读，请打开原表编辑。",
                        Some(b) if b.target().protect => "已开启只读保护",
                        Some(b) if b.preview.as_ref().is_some_and(|v| !v.table.base) => {
                            "视图为只读，请打开原表编辑。"
                        }
                        Some(b)
                            if b.preview
                                .as_ref()
                                .is_some_and(|v| v.excluded.get(d.entry.col) == Some(&true)) =>
                        {
                            "生成列或不支持的字段类型，无法直接编辑。"
                        }
                        _ => "无法唯一定位此行，请检查表的主键。",
                    };
                    ui.caption(l(reason));
                }
                if !d.editable && !text && !d.entry.partial && d.error.is_none() {
                    ui.horizontal(|ui| {
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(if d.null { "NULL" } else { &d.text })
                                    .monospace(),
                            )
                            .wrap(),
                        );
                        if ui::sql_value::numeric(&d.entry.ty) {
                            ui.add_enabled_ui(false, |ui| {
                                for icon in ["remove-rows", "add"] {
                                    icon_button(ui, icon, l("只读"), ui::TOOL_BUTTON);
                                }
                            });
                        }
                    });
                    return;
                }
                if text {
                    let mode = [l("文本"), "JSON", "XML", "PHP"];
                    ui.horizontal_wrapped(|ui| {
                        if width >= 320. {
                            ui.allocate_ui_with_layout(
                                vec2(width.min(326.), 33.),
                                egui::Layout::top_down(egui::Align::Min),
                                |ui| theme::segments(ui, &mut d.mode, &mode),
                            );
                        } else {
                            for (i, name) in mode.iter().enumerate() {
                                crate::ui::theme::choice(ui, &mut d.mode, i, *name);
                            }
                        }
                        if d.mode != 0 && !d.null {
                            if ui::secondary(ui, l("格式化")) {
                                d.format(false);
                            }
                            if ui::secondary(ui, l("压缩")) {
                                d.format(true);
                            }
                        }
                    });
                }
                let height = if text {
                    (space - 164.)
                        .clamp(90., 150.)
                        .min((bounds.height() - 180.).max(48.))
                } else {
                    38.
                };
                theme::field_frame(ui).inner_margin(9).show(ui, |ui| {
                    let width = ui.available_width();
                    egui::ScrollArea::vertical()
                        .max_height(height)
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            if d.editable {
                                // Preserve the draft behind the NULL checkbox until the user types.
                                ui.visuals_mut().selection.bg_fill = theme::text_selection(ui);
                                let mut empty = String::new();
                                let body = if d.null { &mut empty } else { &mut d.text };
                                let hit = ui.add(
                                    egui::TextEdit::multiline(body)
                                        .id_salt("field-body")
                                        .layouter(&mut ui::value_format::layout)
                                        .code_editor()
                                        .desired_width((width - 4.).max(1.))
                                        .desired_rows(1)
                                        .min_size(vec2(0., height))
                                        .frame(false),
                                );
                                if hit.changed() {
                                    if d.null {
                                        d.null = false;
                                        d.text = empty;
                                        d.php_decoded = false;
                                    }
                                    d.error = None;
                                    d.typed = true;
                                    d.dirty = true;
                                }
                            } else if d.null {
                                ui.monospace("NULL");
                            } else {
                                ui.add(
                                    egui::Label::new(ui::value_format::styled(
                                        ui,
                                        &d.text,
                                        ui::value_format::language(&d.text),
                                    ))
                                    .wrap()
                                    .selectable(true),
                                );
                            }
                        });
                });
                if !d.null && d.text.len() > VALUE_LIMIT {
                    ui.colored_label(theme::colors(ui).failure, l("内容超过 1 MiB，无法应用。"));
                } else if let Some(msg) = d.error {
                    ui.colored_label(theme::colors(ui).failure, l(msg));
                } else if d.entry.partial {
                    ui.caption(l("仅显示预览，请在有主键的原表中查看完整字段。"));
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if d.editable {
                        apply = ui
                            .add_enabled_ui(
                                d.dirty && (d.null || d.text.len() <= VALUE_LIMIT),
                                |ui| ui::primary(ui, l("应用")),
                            )
                            .inner;
                    }
                    close = ui::secondary(ui, l(if d.editable { "取消" } else { "关闭" }));
                    if d.typed && d.editable && ui.available_width() > 112. {
                        ui.caption(l("未应用的草稿"));
                    }
                });
            });
        if apply && d.php_decoded && !d.null {
            if let Some(encoded) = format::php(&d.text, true) {
                d.text = encoded;
                d.php_decoded = false;
            } else {
                apply = false;
                d.error = Some("PHP 数组格式不正确，未应用。");
            }
        }
        if apply
            && let Some(id) = d.entry.owner
            && let Some(b) = self.databases.get_mut(&id)
        {
            if d.scope != Some(ui::sql_grid::data_id(b.target(), b)) {
                d.error = Some("目标已变化，请重新打开。");
            } else {
                let p = b.target().clone();
                match b.apply_value(
                    &p,
                    d.entry.row,
                    d.entry.col,
                    d.original.clone(),
                    (!d.null).then(|| d.text.clone()),
                ) {
                    Ok(()) => {
                        close = true;
                        ctx.request_repaint();
                    }
                    Err(msg) => d.error = Some(msg),
                }
            }
        }
        if !close && open {
            self.studio.detail = Some(d);
        } else {
            if !close && !ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
                d.suspend(self);
            }
            ctx.request_repaint();
        }
    }
}
impl Detail {
    fn reset(&mut self) {
        let source = if self.entry.owner.is_some() {
            &self.source
        } else {
            &self.entry.result
        };
        self.text = source.clone().unwrap_or_default();
        self.null = source.is_none();
        self.dirty = false;
        self.typed = false;
        self.php_decoded = false;
        self.error = None;
    }
    fn current(&self, app: &Desktop) -> bool {
        self.entry.owner.is_none_or(|id| {
            app.databases.get(&id).is_some_and(|b| {
                self.scope == Some(ui::sql_grid::data_id(b.target(), b))
                    && self.snapshot == b.slot().map(|s| (s, b.scratch.revision))
            })
        })
    }
    fn notes<'a>(&self, app: &'a mut Desktop) -> Option<&'a mut crate::catalog::edit::Scratch> {
        let (slot, revision) = self.snapshot?;
        app.databases
            .get_mut(&self.entry.owner?)?
            .field_notes(slot, revision)
    }
    fn restore(&mut self, app: &mut Desktop) {
        if self.editable
            && let Some(note) = self
                .notes(app)
                .and_then(|notes| notes.cells.remove(&(self.entry.row, self.entry.col)))
                .filter(|n| n.source == self.source)
        {
            self.text = note.text;
            self.null = note.null;
            self.mode = note.mode;
            self.php_decoded = note.decoded;
            self.dirty = true;
            self.typed = true;
        } else {
            self.text = self.source.clone().unwrap_or_default();
        }
    }
    fn suspend(self, app: &mut Desktop) {
        // Formatting alone is a view operation until Apply. Preserve real edits
        // on an outside click without turning them into unrequested SQL updates.
        if self.typed
            && self.editable
            && let Some(notes) = self.notes(app)
        {
            notes.cells.insert(
                (self.entry.row, self.entry.col),
                FieldNote {
                    text: self.text,
                    null: self.null,
                    mode: self.mode,
                    decoded: self.php_decoded,
                    source: self.source,
                },
            );
        }
    }
    fn format(&mut self, compact: bool) {
        let result = match self.mode {
            1 => format::json(&self.text, compact),
            2 => format::xml(&self.text, compact),
            3 => format::php(&self.text, compact),
            _ => return,
        };
        match result {
            Some(text) if text.len() <= VALUE_LIMIT => {
                if self.mode == 3 {
                    self.php_decoded = !compact;
                }
                self.text = text;
                self.dirty = true;
                self.error = None;
            }
            _ => self.error = Some("格式不支持或内容过大，保留原文。"),
        }
    }
}

#[cfg(test)]
mod tests;
