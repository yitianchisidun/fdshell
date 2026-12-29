//! Edit only complete, validated Redis text. Keep the draft in its DB-specific tab until saved or reverted.
use super::value_format::{language, layout, styled};
use super::{Profile, localize as l, secondary};
use crate::keys::{self, Edit, Snapshot};
use crate::ui::theme::Caption as _;
use eframe::egui::{self, TextEdit, Ui};
use zeroize::Zeroizing;

pub(super) enum Intent {
    Idle,
    Refresh,
    Batch(bool),
    Segment(bool),
    Editing,
    Submit,
    Copied,
}

fn pretty_json(raw: &str) -> Option<Zeroizing<String>> {
    super::value_format::json(raw, false)
        .map(Zeroizing::new)
        .filter(|s| s.len() <= keys::EDIT_LIMIT && s.as_str() != raw)
}

// Cache only for the lifetime of the value. Scanning many distinct keys
// must not accumulate a new global UI entry per key or per refresh.
fn default_view(k: &mut Snapshot, editable: bool) -> bool {
    if k.edit.is_some() {
        return false;
    }
    let Some(value) = &mut k.string else {
        return false;
    };
    let raw = if editable {
        let Some(raw) = value.full.as_deref() else {
            return false;
        };
        raw
    } else {
        let part = &value.part;
        if part.hex || part.more || part.start != 0 {
            return false;
        }
        &part.display
    };
    if let Some(available) = value.format_available {
        return available;
    }
    if raw.len() > keys::EDIT_LIMIT || !raw.trim_start().starts_with(['{', '[']) {
        value.format_available = Some(false);
        return false;
    }
    value.formatted = pretty_json(raw);
    let available = value.formatted.is_some();
    value.format_available = Some(available);
    available
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FormatMode {
    Manual,
    Preview,
    Draft,
}

fn format_switch(
    ui: &mut Ui,
    raw: &str,
    view: &mut Option<Zeroizing<String>>,
    editable: bool,
    mode: FormatMode,
) -> bool {
    let lang = language(raw);
    let title = match lang {
        "json" => "JSON",
        "xml" => "XML",
        _ => {
            ui.label(super::bold(l("原始值"), 14.));
            return false;
        }
    };
    ui.label(super::bold(title, 14.));
    let restore = view.is_some();
    let compact = editable && mode != FormatMode::Preview && raw.contains('\n');
    let segmented = mode != FormatMode::Manual
        && lang == "json"
        && ui.available_width() >= if editable { 396. } else { 270. };
    let switched = if segmented {
        let initial = usize::from(!(restore || compact));
        let mut selection = initial;
        let alternate = if mode == FormatMode::Draft {
            l("压缩")
        } else {
            l("原始值")
        };
        ui.allocate_ui(egui::vec2(168., super::theme::CONTROL), |ui| {
            super::theme::segments(ui, &mut selection, &[l("格式化"), alternate]);
        });
        initial != selection
    } else {
        let label = if restore {
            "原始值"
        } else if compact {
            "压缩"
        } else if editable {
            "格式化"
        } else {
            "仅预览格式化结果"
        };
        let icon = if view.as_deref().map_or(compact, |s| s.contains('\n')) {
            "compress"
        } else {
            "format"
        };
        super::icon_button(ui, icon, l(label), super::TOOL_BUTTON).clicked()
    };
    if switched {
        if restore {
            *view = None;
        } else {
            let value = match lang {
                "json" => super::value_format::json(raw, compact),
                _ => super::value_format::xml(raw, compact),
            };
            let Some(text) = value.filter(|s| s.len() <= keys::EDIT_LIMIT) else {
                super::feedback::post(
                    ui.ctx(),
                    super::feedback::Tone::Failure,
                    "格式不支持或内容过大，保留原文。",
                );
                return false;
            };
            *view = Some(Zeroizing::new(text));
        }
    }
    if !segmented && !editable && view.is_some() {
        ui.caption(l("预览"));
    }
    switched
}

fn editor(ui: &mut Ui, k: &mut Snapshot, auto: bool) -> Intent {
    let Some(value) = &mut k.string else {
        return Intent::Idle;
    };
    let Some(original) = value.full.as_deref() else {
        return Intent::Idle;
    };
    // Borrow the original until an edit occurs; do not clone a 64 KiB value each frame.
    let mut raw = std::borrow::Cow::Borrowed(original);
    let mut draft = k.edit.take();
    let mut refresh = false;
    let mut undo = false;
    let mut submit = false;
    let mut switched = false;
    ui.allocate_ui_with_layout(
        egui::vec2(ui.available_width(), 30.),
        egui::Layout::left_to_right(egui::Align::Center).with_main_wrap(true),
        |ui| {
            let content = draft.as_ref().map_or(original, |d| d.text.as_str());
            let mode = if draft.is_some() {
                FormatMode::Draft
            } else if auto {
                FormatMode::Preview
            } else {
                FormatMode::Manual
            };
            switched = format_switch(ui, content, &mut value.formatted, true, mode);
            // Once a draft exists, explicit formatting acts on that draft.
            if let Some(edit) = &mut draft
                && let Some(text) = value.formatted.take()
            {
                edit.text = text;
            }
            let content = draft.as_ref().map_or(original, |d| d.text.as_str());
            ui.caption(format!("{} B", content.len()));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                submit = ui
                    .add_enabled_ui(draft.as_ref().is_some_and(|d| d.valid(original)), |ui| {
                        tool(ui, "cell-save", l("保存"))
                    })
                    .inner;
                undo = ui
                    .add_enabled_ui(content != original, |ui| tool(ui, "cell-undo", l("撤销")))
                    .inner;
                ui.separator();
                if tool(ui, "copy-path", l("复制")) {
                    ui.ctx().copy_text(
                        value
                            .formatted
                            .as_ref()
                            .map_or(content, |s| s.as_str())
                            .to_owned(),
                    );
                }
                if k.browsing {
                    refresh = ui
                        .add_enabled_ui(content == original, |ui| tool(ui, "reload", l("刷新")))
                        .inner;
                }
            });
        },
    );
    ui.separator();
    let h = (ui.clip_rect().bottom() - ui.cursor().top() - 18.).max(60.);
    let id = ui
        .id()
        .with(("value", k.target.id, k.target.db_index(), &k.key, k.started));
    // Changing display mode is not a text edit and must not populate undo history.
    if (switched && draft.is_none()) || undo {
        egui::text_edit::TextEditState::default().store(ui.ctx(), id);
    }
    egui::ScrollArea::vertical()
        .id_salt(id.with("scroll"))
        .max_height(h)
        .show(ui, |ui| {
            let text: &mut dyn egui::TextBuffer = if let Some(edit) = &mut draft {
                &mut *edit.text
            } else if let Some(preview) = &mut value.formatted {
                &mut **preview
            } else {
                &mut raw
            };
            let response = ui.add_sized(
                [ui.available_width(), h],
                TextEdit::multiline(text)
                    .char_limit(keys::EDIT_LIMIT + 1)
                    .id(id)
                    .layouter(&mut layout)
                    .font(egui::TextStyle::Monospace)
                    .desired_width(f32::INFINITY)
                    .frame(false)
                    .margin(8.),
            );
            if switched {
                response.request_focus();
            }
            if response.changed() && draft.is_none() {
                draft = Some(Edit {
                    text: value
                        .formatted
                        .take()
                        .unwrap_or_else(|| Zeroizing::new(raw.into_owned())),
                    ttl: None,
                    review: false,
                });
            }
            if response.has_focus() && crate::ui::shortcuts::Action::Save.take(ui.ctx()) {
                submit = true;
            }
        });
    if undo {
        value.formatted = None;
        k.error = None;
        return Intent::Idle;
    }
    if let Some(mut draft) = draft.filter(|d| d.text.as_str() != original) {
        if !draft.valid(original) {
            ui.colored_label(
                ui.visuals().error_fg_color,
                l("仅支持编辑不超过 64 KiB 的完整 UTF-8 文本。"),
            );
        }
        draft.review = submit && draft.valid(original);
        let intent = if draft.review {
            Intent::Submit
        } else {
            Intent::Editing
        };
        k.edit = Some(draft);
        return intent;
    }
    if refresh {
        Intent::Refresh
    } else {
        Intent::Idle
    }
}
pub(super) fn tool(ui: &mut Ui, id: &str, label: &str) -> bool {
    super::icon_button(ui, id, label, crate::ui::TOOL_BUTTON).clicked()
}
pub(super) fn show(
    ui: &mut Ui,
    p: &Profile,
    k: &mut Snapshot,
    visible: &mut bool,
    refreshable: bool,
) -> Intent {
    let Some(value) = &mut k.string else {
        return Intent::Idle;
    };
    if !*visible {
        if secondary(ui, l("显示预览")) {
            *visible = true;
        }
        return if k.edit.is_some() {
            Intent::Editing
        } else {
            Intent::Idle
        };
    }
    if value.loading() {
        super::progress_line(ui, ui.available_rect_before_wrap());
        super::hold_content(ui);
    }
    let editable = !p.protect && value.full.is_some();
    let auto = default_view(k, editable);
    if editable {
        return editor(ui, k, auto);
    }
    let Some(value) = &mut k.string else {
        return Intent::Idle;
    };
    let part = &value.part;
    ui.add_space(4.);
    let preview = part.display.as_str();
    let paged = part.more || part.start > 0;
    let mut copied = false;
    let mut refresh = false;
    let formatted = &mut value.formatted;
    ui.allocate_ui_with_layout(
        egui::vec2(ui.available_width(), 30.),
        egui::Layout::left_to_right(egui::Align::Center).with_main_wrap(true),
        |ui| {
            ui.add_space(6.);
            if !paged && !part.hex {
                let mode = if auto {
                    FormatMode::Preview
                } else {
                    FormatMode::Manual
                };
                format_switch(ui, preview, formatted, false, mode);
            } else {
                ui.label(super::bold(l("原始值"), 14.));
            }
            if refreshable {
                ui.caption(l("上次读取"))
                    .on_hover_text(l("当前为上次读取的内容，刷新后可继续操作。"));
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if paged {
                    ui.caption(format!("{}–{} B", part.start + 1, part.end));
                } else {
                    ui.caption(format!("{} B", part.end));
                }
                if part.hex {
                    ui.monospace("HEX");
                }
                if refreshable || (k.browsing && k.connection.is_some()) {
                    refresh = tool(ui, "reload", l("刷新"));
                }
            });
        },
    );
    ui.separator();
    ui.add_space(4.);
    ui.horizontal_top(|ui| {
        ui.add_space(6.);
        let viewport = ui.available_rect_before_wrap();
        ui.vertical(|ui| {
            ui.set_width(viewport.width());
            let previous = ui.data_mut(|d| {
                let id = egui::Id::new(("redis_preview_offset", p.id, p.db_index(), &k.key));
                let old = d.get_temp::<usize>(id);
                d.insert_temp(id, part.start);
                old
            });
            let mut area = egui::ScrollArea::vertical().id_salt((
                "string_preview",
                p.id,
                p.db_index(),
                &k.key,
            ));
            if previous != Some(part.start) {
                area = area.vertical_scroll_offset(0.);
            }
            // Reserve the same viewport for a short final segment so that
            // the arrows stay under the pointer across successive turns.
            let height = if paged {
                (ui.clip_rect().bottom() - ui.cursor().top() - if p.protect { 48. } else { 86. })
                    .max(72.)
            } else {
                (ui.clip_rect().bottom() - ui.cursor().top() - 18.).max(72.)
            };
            // The copy button occupies part of the content, not a separate
            // column beyond the scrollbar. Keep the scroll track at the edge.
            super::theme::edge_scroll(ui, 0., |ui, width| {
                area.max_height(height)
                    .auto_shrink([false, !paged])
                    .show(ui, |ui| {
                        ui.set_width((width - 40.).max(1.));
                        ui.set_min_height(super::TOOL_BUTTON.y);
                        if !paged && !part.hex && !preview.is_empty() {
                            let text = formatted.as_ref().map_or(preview, |s| s.as_str());
                            ui.add(
                                egui::Label::new(styled(ui, text, language(text)))
                                    .wrap()
                                    .selectable(true),
                            );
                            return;
                        }
                        let text = if preview.is_empty() {
                            l("空字符串")
                        } else {
                            preview
                        };
                        let label = egui::Label::new(
                            egui::RichText::new(text)
                                .monospace()
                                .size(15.)
                                .line_height(Some(27.))
                                .color(super::hash::tones(ui).1),
                        )
                        .wrap();
                        ui.add(label);
                    })
            });
        });
        if !preview.is_empty() {
            let target = egui::Rect::from_min_size(
                viewport.right_top() - egui::vec2(super::TOOL_BUTTON.x + 8., 0.),
                super::TOOL_BUTTON,
            );
            let mut actions = ui.new_child(egui::UiBuilder::new().max_rect(target));
            let label = if part.hex {
                "复制十六进制"
            } else if paged {
                "复制本段"
            } else {
                "复制"
            };
            if tool(&mut actions, "copy-path", l(label)) {
                ui.ctx().copy_text(
                    formatted
                        .as_ref()
                        .map_or(preview, |s| s.as_str())
                        .to_owned(),
                );
                copied = true;
            }
        }
    });
    if refresh {
        return Intent::Refresh;
    }
    if copied {
        return Intent::Copied;
    }
    if paged {
        let stale = value.needs_link() && !value.loading() && k.connection.is_none();
        let mut turn = None;
        ui.separator();
        ui.horizontal_wrapped(|ui| {
            ui.caption(l(if stale && refreshable {
                "当前为上次读取的内容，刷新后可继续操作。"
            } else if stale {
                keys::string::INTERRUPTED
            } else {
                "分段预览，远端内容可能变化。"
            }));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let ready = !stale && !value.loading() && value.error.is_none();
                if ui
                    .add_enabled_ui(ready && part.more, |ui| {
                        super::page_arrow(ui, false, l("下一段"))
                    })
                    .inner
                {
                    turn = Some(true);
                }
                if ui
                    .add_enabled_ui(ready && part.start > 0, |ui| {
                        super::page_arrow(
                            ui,
                            true,
                            l(if value.first_only() {
                                "回到首段"
                            } else {
                                "上一段"
                            }),
                        )
                    })
                    .inner
                {
                    turn = Some(false);
                }
            });
        });
        if let Some(forward) = turn {
            return Intent::Segment(forward);
        }
    }
    if !p.protect && value.full.is_none() {
        ui.caption(l("仅支持编辑不超过 64 KiB 的完整 UTF-8 文本。"));
    }
    Intent::Idle
}

pub(super) fn members(
    ui: &mut Ui,
    page: &keys::members::Members,
    kind: &str,
) -> Option<keys::members::Position> {
    let mut action = None;
    ui.horizontal(|ui| {
        if tool(ui, "reload", l("刷新")) {
            action = Some(Default::default());
        }
        ui.separator();
        ui.label(super::bold(
            l(match kind {
                "zset" => "分数",
                "stream" => "消息 ID",
                "list" => "索引",
                _ => "序号",
            }),
            13.,
        ));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if super::database::turn(ui, false, page.next.is_some()) {
                action = page.next.clone();
            }
            if ui
                .add_enabled_ui(page.offset > 0, |ui| {
                    super::page_arrow(ui, true, l("回到首段"))
                })
                .inner
            {
                action = Some(Default::default());
            }
            ui.caption(format!(
                "{}–{}",
                page.offset + usize::from(!page.rows.is_empty()),
                page.offset + page.rows.len()
            ));
        });
    });
    ui.separator();
    ui.spacing_mut().item_spacing.y = 0.;
    if page.rows.is_empty() {
        ui.caption(l(if page.next.is_some() {
            "本页无匹配项"
        } else {
            "暂无数据"
        }));
        return action;
    }
    let w = if kind == "stream" { 166. } else { 90. };
    egui::ScrollArea::vertical()
        .id_salt(("members", page.offset))
        .show_rows(ui, 32., page.rows.len(), |ui, range| {
            for i in range {
                let (key, text) = &page.rows[i];
                let rect = egui::Rect::from_min_size(
                    ui.cursor().min,
                    egui::vec2(ui.available_width(), 32.),
                );
                super::theme::band(ui, rect, i);
                ui.horizontal(|ui| {
                    ui.add_sized(
                        [w, 32.],
                        egui::Label::new(egui::RichText::new(key).monospace().weak()).truncate(),
                    );
                    ui.add_sized(
                        [(ui.available_width() - 40.).max(40.), 32.],
                        egui::Label::new(styled(ui, text, language(text)))
                            .truncate()
                            .selectable(true),
                    );
                    if tool(ui, "copy-path", l("复制")) {
                        ui.ctx().copy_text(text.clone());
                    }
                });
            }
        });
    action
}

#[cfg(test)]
mod visual;

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Event, Key, Modifiers, PointerButton};

    #[test]
    #[ignore = "Disposable Redis instance only. Uses a random list in DB 2."]
    fn redis_lab_connection() -> crate::ui::ops_lab::TestResult {
        use crate::{
            adapter::Report,
            ui::{
                expiry,
                ops_lab::{check_form, click, frame, scene},
            },
        };
        use keys::{Change, Expiry};
        let mut p = Profile::new("redis");
        p.name = "loopback-redis".into();
        p.host = "127.0.0.1".into();
        p.port = std::env::var("LOOP_PORT")?.parse()?;
        p.database = "2".into();
        p.tls = false;
        p.protect = false;
        let pass = Zeroizing::new(std::env::var("LOOP_PASS")?);
        check_form(&p, &pass)?;
        let rt = tokio::runtime::Runtime::new()?;
        let name = format!("fixture-{}", getrandom::u64().map_err(|_| "random")?);
        let mut link = rt.block_on(keys::wire::connect(&p, &pass))?;
        let values = (0..35).map(|i| format!("item-{i}")).collect::<Vec<_>>();
        assert_eq!(
            rt.block_on(
                redis::cmd("RPUSH")
                    .arg(&name)
                    .arg(&values)
                    .query_async::<usize>(&mut link.inner)
            )?,
            35
        );
        let Report::Key(mut snapshot) = rt.block_on(keys::read(link, &p, name.clone()))? else {
            return Err("list".into());
        };
        let ctx = scene();
        let page = snapshot.members.as_ref().ok_or("missing list")?;
        let mut next = None;
        let mut draw = |ui: &mut Ui| {
            next = members(ui, page, "list");
        };
        let output = frame(&ctx, vec![], &mut draw);
        assert!(
            output
                .shapes
                .iter()
                .any(|s| matches!(&s.shape,egui::Shape::Text(t) if t.galley.text()=="item-0"))
        );
        let pos = egui::pos2(1258., 22.);
        frame(&ctx, vec![Event::PointerMoved(pos)], &mut draw);
        for pressed in [true, false] {
            frame(
                &ctx,
                vec![Event::PointerButton {
                    pos,
                    pressed,
                    button: PointerButton::Primary,
                    modifiers: Modifiers::NONE,
                }],
                &mut draw,
            );
        }
        let mut reader = rt.block_on(keys::wire::connect(&p, &pass))?;
        let last = rt
            .block_on(keys::members::read(
                &mut reader,
                "list",
                &name,
                next.ok_or("next")?,
            ))?
            .ok_or("last")?;
        assert_eq!(last.offset, 32);
        assert_eq!(last.rows.len(), 3);
        let mut dialog = expiry::ExpiryDialog::current(snapshot.ttl);
        let mut selected = None;
        for label in ["15 分钟", "应用"] {
            click(&ctx, l(label), |ui| {
                let anchor = expiry::button(ui, &p, &snapshot);
                selected = dialog.show(ui, &p, &snapshot, &anchor).1;
            })?;
        }
        assert!(matches!(selected, Some(Expiry::Seconds(900))));
        let expiry = Change::Expiry(selected.ok_or("expiry")?);
        let Report::Key(saved) = rt.block_on(keys::commit(p.clone(), snapshot, expiry))? else {
            return Err("saved".into());
        };
        assert!(saved.updated.is_some());
        let Report::Key(new) = rt.block_on(keys::read(reader, &p, name.clone()))? else {
            return Err("refresh".into());
        };
        snapshot = new;
        assert!(matches!(snapshot.ttl, 898..=900));
        snapshot.started -= keys::LEASE;
        let Report::Key(stale) = rt.block_on(keys::commit(
            p.clone(),
            snapshot,
            Change::Expiry(Expiry::Permanent),
        ))?
        else {
            return Err("stale".into());
        };
        assert!(stale.error.is_some() && stale.updated.is_none());
        let mut link = rt.block_on(keys::wire::connect(&p, &pass))?;
        assert!(
            rt.block_on(
                redis::cmd("TTL")
                    .arg(&name)
                    .query_async::<i64>(&mut link.inner)
            )? > 0
        );
        rt.block_on(
            redis::cmd("DEL")
                .arg(&name)
                .query_async::<()>(&mut link.inner),
        )?;
        Ok(())
    }

    #[test]
    fn empty_member_pages_can_advance_without_clipping() -> Result<(), &'static str> {
        for (width, scale, theme) in [
            (330., 1.5, egui::Theme::Dark),
            (820., 1., egui::Theme::Light),
        ] {
            let ctx = egui::Context::default();
            ctx.set_fonts(crate::desktop_fonts());
            crate::ui::theme::install(&ctx);
            ctx.set_theme(theme);
            ctx.set_pixels_per_point(scale);
            let run = |more: bool, events| {
                let mut action = None;
                let page = keys::members::Members {
                    rows: Vec::new(),
                    next: more.then(Default::default),
                    offset: 0,
                };
                let out = ctx.run(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(width, 200.),
                        )),
                        events,
                        ..Default::default()
                    },
                    |ctx| {
                        egui::CentralPanel::default().show(ctx, |ui| {
                            action = members(ui, &page, "set");
                        });
                    },
                );
                (out, action)
            };
            run(true, vec![]);
            let (frame, _) = run(true, vec![]);
            let empty = frame
                .shapes
                .iter()
                .find_map(|s| match &s.shape {
                    egui::Shape::Text(t) if t.galley.text() == l("本页无匹配项") => {
                        Some(t.pos)
                    }
                    _ => None,
                })
                .ok_or("empty state")?;
            assert!(empty.x > 0. && empty.y < 180.);
            let pos = egui::pos2(width - 22., 22.);
            let event = |pressed| Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            };
            for more in [true, false] {
                run(more, vec![Event::PointerMoved(pos)]);
                run(more, vec![event(true)]);
                assert_eq!(run(more, vec![event(false)]).1.is_some(), more);
            }
        }
        Ok(())
    }
    #[test]
    fn formatted_value_stays_editable_until_explicit_save() -> Result<(), &'static str> {
        for (raw, protect) in [
            (r#"{"id":9223372036854775808,"id":1,"s":"测试"}"#, false),
            ("<root><child>测试</child></root>", false),
            (r#"{"id":"测试"}"#, true),
        ] {
            let ctx = egui::Context::default();
            ctx.set_fonts(crate::desktop_fonts());
            crate::ui::theme::install(&ctx);
            let mut p = Profile::new("redis");
            p.protect = protect;
            let mut k = Snapshot {
                temporary: None,
                key: "sample".into(),
                browsing: true,
                kind: "string".into(),
                ttl: -1,
                string: Some(keys::string::Value::fixture(raw)),
                hash: None,
                members: None,
                edit: None,
                error: None,
                updated: None,
                started: std::time::Instant::now(),
                target: p.clone(),
                connection: None,
            };
            let draw = |k: &mut Snapshot, events| {
                let mut intent = Intent::Idle;
                let frame = ctx.run(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(820., 460.),
                        )),
                        time: Some(ctx.cumulative_frame_nr() as f64 * 0.31),
                        events,
                        ..Default::default()
                    },
                    |ctx| {
                        egui::CentralPanel::default().show(ctx, |ui| {
                            intent = show(ui, &p, k, &mut true, false);
                        });
                    },
                );
                (frame, intent)
            };
            let (frame, _) = draw(&mut k, vec![]);
            let pos = frame
                .shapes
                .iter()
                .find_map(|s| match &s.shape {
                    egui::Shape::Text(t) if matches!(t.galley.text(), "JSON" | "XML") => {
                        Some(t.pos + egui::vec2(t.galley.size().x + 18., t.galley.size().y / 2.))
                    }
                    _ => None,
                })
                .ok_or("format icon")?;
            let click = |k: &mut Snapshot, pos| {
                for pressed in [true, false] {
                    draw(
                        k,
                        vec![
                            Event::PointerMoved(pos),
                            Event::PointerButton {
                                pos,
                                button: PointerButton::Primary,
                                pressed,
                                modifiers: Modifiers::NONE,
                            },
                        ],
                    );
                }
            };
            let toggle = |frame: &egui::FullOutput, label| {
                frame.shapes.iter().find_map(|s| match &s.shape {
                    egui::Shape::Text(t) if t.galley.text() == l(label) => {
                        Some(t.pos + 0.5 * t.galley.size())
                    }
                    _ => None,
                })
            };
            if raw.starts_with('{') {
                assert!(k.string.as_ref().is_some_and(|v| v.formatted.is_some()));
            } else {
                click(&mut k, pos);
            }
            assert!(k.edit.is_none());
            assert!(
                k.string
                    .as_ref()
                    .and_then(|v| v.formatted.as_ref())
                    .is_some_and(|s| s.contains('\n'))
            );
            click(&mut k, toggle(&frame, "原始值").unwrap_or(pos));
            assert!(k.edit.is_none() && k.string.as_ref().is_some_and(|v| v.formatted.is_none()));
            draw(&mut k, vec![]);
            assert!(k.string.as_ref().is_some_and(|v| v.formatted.is_none()));
            click(&mut k, toggle(&frame, "格式化").unwrap_or(pos));
            let key = |key| Event::Key {
                key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::COMMAND,
            };
            let (formatted, _) = draw(&mut k, vec![]);
            let caret = formatted
                .shapes
                .iter()
                .find_map(|s| {
                    let egui::Shape::Text(t) = &s.shape else {
                        return None;
                    };
                    let (prefix, _) = t.galley.text().split_once("测试")?;
                    let cursor = egui::text::CCursor::new(prefix.chars().count());
                    Some(t.pos + t.galley.pos_from_cursor(cursor).center().to_vec2())
                })
                .ok_or("formatted text")?;
            click(&mut k, caret);
            let (_, result) = draw(&mut k, vec![Event::Text("新".into())]);
            assert_eq!(k.string.as_ref().and_then(|v| v.full.as_deref()), Some(raw));
            if protect {
                assert!(matches!(result, Intent::Idle) && k.edit.is_none());
                continue;
            }
            assert!(matches!(result, Intent::Editing));
            let draft = k.edit.as_ref().ok_or("draft")?;
            assert!(draft.text.contains('\n') && !draft.review);
            assert!(draft.text.contains("新测试"));
            if raw.starts_with('{') {
                assert_eq!(
                    crate::ui::value_format::json(&draft.text, true).as_deref(),
                    Some(raw.replace("测试", "新测试").as_str())
                );
            }
            let (edited, _) = draw(&mut k, vec![]);
            click(&mut k, toggle(&edited, "压缩").unwrap_or(pos));
            let compact = k.edit.as_ref().ok_or("compact draft")?;
            assert_eq!(compact.text.as_str(), raw.replace("测试", "新测试"));
            click(&mut k, toggle(&edited, "格式化").unwrap_or(pos));
            assert!(
                k.edit
                    .as_ref()
                    .is_some_and(|d| d.text.contains("新测试") && d.text.contains('\n'))
            );
            assert!(matches!(draw(&mut k, vec![key(Key::S)]).1, Intent::Submit));
            assert!(k.edit.as_ref().is_some_and(|v| v.review && v.ttl.is_none()));
        }
        Ok(())
    }
}
