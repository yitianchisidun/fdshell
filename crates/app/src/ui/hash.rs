//! A single editable cell. Never assemble partial values into a replacement.
use super::{Profile, localize as l, primary, redis_text::Intent, secondary};
use crate::keys::{
    self, Edit, Snapshot,
    hash::{Page, Row},
};
use crate::ui::theme::Caption as _;
use eframe::egui::{self, Align2, Color32, FontId, Rect, Sense, Ui, vec2};

pub(super) fn tones(ui: &Ui) -> (Color32, Color32, Color32) {
    let p = super::theme::colors(ui);
    (p.blue, p.gold, p.rose)
}

pub(super) fn heading(
    ui: &mut Ui,
    p: &Profile,
    k: &Snapshot,
) -> (bool, bool, egui::Response, egui::Response) {
    let (blue, _, red) = tones(ui);
    let (mut copy, mut back) = (false, false);
    let split = ui.available_width() < 540.;
    let name = |ui: &mut Ui, copy: &mut bool| {
        super::glyph(ui, if k.kind == "hash" { "hash" } else { "key" }, 17.);
        let mut label = egui::text::LayoutJob::default();
        for part in k.key.split_inclusive(':') {
            let (text, ns) = part.strip_suffix(':').map_or((part, false), |s| (s, true));
            label.append(
                text,
                0.,
                egui::TextFormat::simple(
                    FontId::monospace(15.),
                    if ns { blue } else { ui.visuals().text_color() },
                ),
            );
            if ns {
                label.append(
                    ":",
                    0.,
                    egui::TextFormat::simple(FontId::monospace(15.), red),
                );
            }
        }
        let budget = if split { 42. } else { 395. };
        let max = (ui.available_width() - budget).max(40.);
        let galley = egui::WidgetText::from(label).into_galley(
            ui,
            Some(egui::TextWrapMode::Truncate),
            max,
            egui::TextStyle::Body,
        );
        let (rect, hit) = ui.allocate_exact_size(vec2(galley.size().x, 28.), Sense::hover());
        if galley.elided {
            hit.on_hover_text(&k.key);
        }
        ui.painter_at(rect).galley(
            rect.left_center() - vec2(0., galley.size().y / 2.),
            galley,
            ui.visuals().text_color(),
        );
        *copy = super::icon_button(ui, "copy", l("复制键名"), super::TOOL_BUTTON).clicked();
    };
    if split {
        ui.allocate_ui_with_layout(
            vec2(ui.available_width(), 30.),
            egui::Layout::left_to_right(egui::Align::Center),
            |ui| name(ui, &mut copy),
        );
    }
    let (expiry, database) = ui
        .allocate_ui_with_layout(
            vec2(ui.available_width(), 30.),
            egui::Layout::left_to_right(egui::Align::Center),
            |ui| {
                ui.spacing_mut().item_spacing.x = 6.;
                if !split {
                    name(ui, &mut copy);
                    ui.separator();
                }
                ui.colored_label(
                    blue,
                    match k.kind.as_str() {
                        "hash" => "Hash",
                        "string" => "String",
                        "list" => "List",
                        "set" => "Set",
                        "zset" => "ZSet",
                        "stream" => "Stream",
                        s => s,
                    },
                );
                ui.separator();
                let database = ui
                    .scope(|ui| {
                        super::glyph(ui, "redis-db", 16.);
                        ui.label(format!("DB {}", p.db_index()));
                    })
                    .response
                    .interact(egui::Sense::click());
                ui.separator();
                let expiry = super::expiry::button(ui, p, k);
                if p.protect {
                    super::readonly_mark(ui);
                }
                if k.edit.is_none() {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        back = super::page_arrow(ui, true, l("返回键列表"));
                    });
                }
                (expiry, database)
            },
        )
        .inner;
    ui.separator();
    (copy, back, expiry, database)
}
fn clipped(text: &str) -> String {
    let s = &text[..text.floor_char_boundary(256.min(text.len()))];
    let mut clean = s.replace(['\n', '\t', '\r'], " ");
    if text.len() > s.len() {
        clean.push('…');
    }
    clean
}
fn line(
    ui: &mut Ui,
    row: Option<&Row>,
    index: usize,
    selected: bool,
    draft: Option<&mut Edit>,
) -> egui::Response {
    let head = row.is_none();
    let (rect, r) = ui.allocate_exact_size(
        vec2(ui.available_width(), 37.),
        if head || draft.is_some() {
            Sense::hover()
        } else {
            Sense::click()
        },
    );
    if !ui.is_rect_visible(rect) && draft.is_none() {
        return r;
    }
    let painter = ui.painter_at(rect);
    let (blue, amber, _) = tones(ui);
    let ink = ui.visuals().text_color();
    let muted = ui.visuals().weak_text_color();
    if head {
        painter.rect_filled(rect, 0., super::rail_color(ui));
    } else {
        super::theme::band(ui, rect, index);
        super::theme::table_row(ui, rect, &r, selected);
    }
    painter.hline(
        rect.x_range(),
        rect.bottom(),
        ui.visuals().widgets.noninteractive.bg_stroke,
    );
    let field = rect.left() + 42.;
    let val = field + (rect.width() - 115.).max(100.) * 0.38;
    let right = rect.right() - 10.;
    let y = rect.center().y;
    let cell = |start: f32, end: f32| {
        Rect::from_min_max(
            egui::pos2(start, rect.top() + 3.),
            egui::pos2(end, rect.bottom() - 3.),
        )
    };
    let font = if head {
        FontId::proportional(13.)
    } else {
        FontId::monospace(13.)
    };
    painter.text(
        egui::pos2(field - 22., y),
        Align2::CENTER_CENTER,
        if head {
            "#".into()
        } else {
            (index + 1).to_string()
        },
        FontId::proportional(12.),
        muted,
    );
    painter.with_clip_rect(cell(field, val - 9.)).text(
        egui::pos2(field, y),
        Align2::LEFT_CENTER,
        row.map_or_else(|| l("字段").into(), |f| clipped(&f.name)),
        font.clone(),
        if head { ink } else { blue },
    );
    let value = cell(val, right - 72.);
    if let Some(d) = draft {
        let id = ui.id().with(("hash-input", index));
        let mut layout = super::value_format::layout;
        let edit = crate::ui::theme::entry(
            crate::ui::theme::line_edit(&mut *d.text)
                .id(id)
                .layouter(&mut layout)
                .font(font)
                .char_limit(keys::EDIT_LIMIT + 1)
                .interactive(!d.review)
                .desired_width(value.width()),
        );
        ui.place(value, edit);
        if let Some(mut state) = egui::TextEdit::load_state(ui.ctx(), id) {
            state.clear_undoer();
            state.store(ui.ctx(), id);
        }
    } else {
        let text = match row {
            None => l("值").into(),
            Some(f) => match f.text.as_deref() {
                Some("") => l("空字符串").into(),
                Some(s) => clipped(s),
                None => l("已隐藏").into(),
            },
        };
        let lang = super::value_format::language(&text);
        if lang != "纯文本" && !head {
            let galley =
                ui.fonts_mut(|f| f.layout_job(super::value_format::styled(ui, &text, lang)));
            painter.with_clip_rect(value).galley(
                value.left_center() - vec2(0., galley.size().y / 2.),
                galley,
                ink,
            );
        } else {
            painter.with_clip_rect(value).text(
                value.left_center(),
                Align2::LEFT_CENTER,
                text,
                font,
                if head {
                    ink
                } else if row.is_some_and(|f| f.text.is_none()) {
                    muted
                } else {
                    amber
                },
            );
        }
    }
    painter.text(
        egui::pos2(right, y),
        Align2::RIGHT_CENTER,
        row.map_or_else(|| l("字节数").to_owned(), |f| f.bytes.to_string()),
        FontId::proportional(12.),
        if head { ink } else { muted },
    );
    r
}

fn filtered(page: &mut Page) {
    if page.matches.update(&page.filter, None, |out| {
        let q = page.filter.to_lowercase();
        out.extend(page.rows.iter().enumerate().filter_map(|(i, f)| {
            (q.is_empty()
                || crate::search::contains(&f.name, &q)
                || f.text
                    .as_ref()
                    .is_some_and(|s| crate::search::contains(s, &q)))
            .then_some(i)
        }));
    }) {
        page.json_preview = None;
    }
}
fn formatted(page: &Page) -> Option<String> {
    let indices = page.matches.indices();
    let map: std::collections::BTreeMap<_, _> = indices
        .iter()
        .filter_map(|&i| {
            let f = &page.rows[i];
            Some((&f.name, f.text.as_ref()?))
        })
        .collect();
    serde_json::to_string_pretty(&map).ok()
}
fn json(ui: &mut Ui, page: &mut Page) -> bool {
    if page.json_preview.is_none() {
        let Some(data) = formatted(page) else {
            return false;
        };
        let data = zeroize::Zeroizing::new(data);
        page.json_preview = Some((
            zeroize::Zeroizing::new(keys::preview(&data).to_owned()),
            data.len() > keys::PREVIEW_LIMIT,
        ));
    }
    let Some((data, partial)) = page.json_preview.as_ref() else {
        return false;
    };
    let mut copied = false;
    ui.horizontal(|ui| {
        ui.caption(l("仅包含已加载的完整文本值"));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let (rect, _) = ui.allocate_exact_size(vec2(24., 24.), Sense::hover());
            ui.push_id("json-copy", |ui| {
                if super::copy_button(ui, rect).clicked()
                    && let Some(full) = formatted(page)
                {
                    ui.ctx().copy_text(full);
                    copied = true;
                }
            });
        });
    });
    egui::ScrollArea::vertical()
        .max_height(300.)
        .id_salt(("hash-json", page.index))
        .show(ui, |ui| {
            ui.add(
                egui::Label::new(super::value_format::styled(ui, data, "json"))
                    .selectable(true)
                    .wrap(),
            );
            if *partial {
                ui.caption(l("仅预览前 4 KiB"));
            }
        });
    copied
}
fn toolbar(ui: &mut Ui, page: &mut Page, reload: bool, cached: bool) -> bool {
    let mut refresh = false;
    let views = |ui: &mut Ui, json: &mut bool| {
        ui.spacing_mut().interact_size.y = 30.;
        super::glyph(ui, "grid", 14.);
        crate::ui::theme::choice(ui, json, false, l("字段"));
        crate::ui::theme::choice(ui, json, true, "{ }  JSON");
    };
    let mut search = |ui: &mut Ui, page: &mut Page| {
        let width = (ui.available_width() - if reload { 114. } else { 72. }).clamp(86., 225.);
        ui.allocate_ui_with_layout(
            vec2(width, 30.),
            egui::Layout::top_down(egui::Align::Min),
            |ui| {
                ui.set_width(width);
                let r = super::search_box(ui, &mut page.filter, l("筛选已加载的字段或值"), "", 30.);
                if r.changed() {
                    page.selected = None;
                }
            },
        );
        if reload {
            refresh = super::redis_text::tool(ui, "reload", l("刷新"));
        }
        filtered(page);
        ui.caption(format!(
            "{} / {}",
            page.matches.indices().len(),
            page.rows.len()
        ))
        .on_hover_text(l("字段"));
    };
    let width = ui.available_width();
    if width >= 434. {
        ui.horizontal(|ui| {
            views(ui, &mut page.json);
            let gap = (ui.available_width() - 338.).max(0.);
            if gap > 0. {
                ui.add_space(gap);
            }
            search(ui, page);
        });
    } else {
        ui.horizontal(|ui| views(ui, &mut page.json));
        ui.horizontal(|ui| search(ui, page));
    }
    if cached {
        ui.caption(l("当前为上次读取的内容，刷新后可继续操作。"));
    }
    refresh
}

fn pager(ui: &mut Ui, page: &Page, enabled: bool) -> Option<Intent> {
    if page.index == 0 && !page.more() && !page.loading() {
        return None;
    }
    let mut action = None;
    ui.horizontal_wrapped(|ui| {
        ui.caption(l("仅筛选当前批次"));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui
                .add_enabled_ui(enabled && page.more(), |ui| {
                    super::page_arrow(ui, false, l("下一批"))
                })
                .inner
            {
                action = Some(Intent::Batch(false));
            }
            ui.caption(super::pager::Total::remote(page.index, page.more()).label(page.index));
            if ui
                .add_enabled_ui(enabled && page.index > 0, |ui| {
                    super::page_arrow(ui, true, l("回到首批"))
                })
                .inner
            {
                action = Some(Intent::Batch(true));
            }
        });
    });
    action
}
pub(super) fn show(
    ui: &mut Ui,
    p: &Profile,
    k: &mut Snapshot,
    visible: &mut bool,
    refreshable: bool,
) -> Intent {
    let Some(page) = &mut k.hash else {
        return Intent::Idle;
    };
    if !*visible {
        if let Some(note) = page.note {
            match note {
                Ok(()) => {
                    ui.colored_label(super::success(ui), l("字段已更新，重新读取后可继续编辑。"));
                }
                Err(e) => {
                    ui.colored_label(ui.visuals().error_fg_color, l(e));
                }
            }
        }
        if secondary(ui, l("显示预览")) {
            *visible = true;
        }
        return if k.edit.is_some() || page.note.is_some() {
            Intent::Editing
        } else {
            Intent::Idle
        };
    }
    if page.loading() {
        super::progress_line(ui, ui.available_rect_before_wrap());
        super::hold_content(ui);
    }
    let live = !p.protect && k.connection.is_some();
    let editing = k.edit.is_some();
    let refresh = ui
        .add_enabled_ui(!editing && !page.loading(), |ui| {
            toolbar(
                ui,
                page,
                refreshable || (k.browsing && k.connection.is_some()),
                refreshable,
            )
        })
        .inner;
    if refresh {
        return Intent::Refresh;
    }
    ui.add_space(4.);
    if page.partial {
        ui.caption(l("已跳过无法安全显示的字段名。"));
    }
    if page.json {
        if json(ui, page) {
            return Intent::Copied;
        }
    } else {
        let indices = page.matches.indices();
        ui.scope(|ui| {
            ui.spacing_mut().item_spacing.y = 0.;
            line(ui, None, 0, false, None);
            let reserve = if editing { 190. } else { 125. };
            let height =
                (ui.ctx().content_rect().bottom() - ui.cursor().top() - reserve).clamp(86., 620.);
            egui::ScrollArea::vertical()
                .id_salt(("hash-values", page.index))
                .max_height((height / 37.).floor() * 37.)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    for &i in indices {
                        let f = &page.rows[i];
                        let draft = if page.editing == Some(i) {
                            k.edit.as_mut()
                        } else {
                            None
                        };
                        let r = line(ui, Some(f), i, page.selected == Some(i), draft);
                        if !editing && r.clicked() {
                            page.selected = Some(i);
                        }
                        if !editing
                            && live
                            && r.double_clicked()
                            && let Some(s) = &f.text
                            && !s.contains(['\n', '\r'])
                        {
                            page.editing = Some(i);
                            page.selected = Some(i);
                            k.edit = Some(Edit {
                                text: zeroize::Zeroizing::new(s.clone()),
                                ttl: None,
                                review: false,
                            });
                            ui.memory_mut(|m| m.request_focus(ui.id().with(("hash-input", i))));
                        }
                    }
                });
        });
        if indices.is_empty() {
            ui.caption(l("没有匹配的字段"));
        }
    }
    ui.add_space(6.);
    if let Some(intent) = pager(ui, page, !editing && k.connection.is_some()) {
        return intent;
    }
    if page.loading() {
        return Intent::Editing;
    }
    if page.rows.iter().any(|f| f.text.is_none()) {
        ui.caption(l("已隐藏超限或非文本值，不可编辑。"));
    }
    if let Some(status) = page.note {
        match status {
            Ok(()) => {
                ui.colored_label(super::success(ui), l("字段已更新，重新读取后可继续编辑。"));
                return Intent::Editing;
            }
            Err(e) => {
                ui.colored_label(ui.visuals().error_fg_color, l(e));
                if !editing {
                    return Intent::Editing;
                }
            }
        }
    }
    let Some(i) = page.editing else {
        if (page.more() || page.index > 0) && !refreshable && p.protect && k.connection.is_none() {
            ui.caption(l("浏览已超时，请重新读取。"));
        }
        if live {
            ui.caption(l("双击单行值编辑，保存需要 Redis 8.0 或更高版本。"));
        }
        return Intent::Idle;
    };
    let Some(d) = &mut k.edit else {
        return Intent::Idle;
    };
    let row = &page.rows[i];
    let mut cancel = ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
    let mut submit = false;
    ui.add_space(4.);
    if !live && page.note.is_none() {
        ui.caption(l("编辑已超时，请重新读取。"));
    }
    if d.review {
        ui.colored_label(
            ui.visuals().warn_fg_color,
            format!(
                "{} · {} / DB {} / {} / {} · {} → {} B · {}",
                p.name,
                p.target(),
                if p.database.is_empty() {
                    "0"
                } else {
                    &p.database
                },
                k.key,
                row.name,
                row.bytes,
                d.text.len(),
                l("保留原到期时间")
            ),
        );
    }
    if d.text.len() > keys::EDIT_LIMIT {
        ui.caption(l("内容超过 64 KiB"));
    }
    ui.horizontal_wrapped(|ui| {
        let valid =
            live && row.text.as_ref().is_some_and(|s| d.valid(s)) && !d.text.contains(['\n', '\r']);
        if ui
            .add_enabled_ui(valid, |ui| {
                primary(
                    ui,
                    l(if d.review {
                        "确认修改"
                    } else {
                        "保存更改"
                    }),
                )
            })
            .inner
            && valid
        {
            if d.review {
                submit = true;
            } else {
                d.review = true;
            }
        }
        cancel |= secondary(ui, l("取消"));
        ui.caption(format!("{} B", d.text.len()));
    });
    if cancel {
        if d.review {
            d.review = false;
        } else {
            k.edit = None;
            page.editing = None;
        }
    }
    if submit {
        Intent::Submit
    } else {
        Intent::Editing
    }
}
