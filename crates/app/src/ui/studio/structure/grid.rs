//! The grid owns names and types. The inspector holds additional attributes.
use super::*;

fn attributes<'a>(data: &'a Snapshot, name: &str) -> &'a str {
    data.rows
        .iter()
        .find(|r| r.0 == "0" && r.1 == name)
        .map_or("", |r| r.2.as_str())
}

pub(super) fn types(driver: &str) -> impl Iterator<Item = &'static str> {
    let dm = driver == "dm";
    schema::types(driver == "postgres")
        .take(if dm { 0 } else { usize::MAX })
        .chain(schema::dm_types().take(if dm { usize::MAX } else { 0 }))
}

// Use the same spelling for PostgreSQL catalog names and exact search aliases.
fn canonical<'a>(driver: &str, ty: &'a str) -> &'a str {
    match (driver, ty) {
        ("dm" | "postgres", "INT") | ("postgres", "INT4") => "INTEGER",
        ("postgres", "INT2") => "SMALLINT",
        ("postgres", "INT8") => "BIGINT",
        ("postgres", "BOOL") => "BOOLEAN",
        ("postgres", "FLOAT4") => "REAL",
        ("postgres", "FLOAT8") => "DOUBLE PRECISION",
        ("postgres", "BPCHAR") => "CHAR",
        ("postgres", "SERIAL2") => "SMALLSERIAL",
        ("postgres", "SERIAL4") => "SERIAL",
        ("postgres", "SERIAL8") => "BIGSERIAL",
        _ => ty,
    }
}

pub(super) fn from_field(a: &Plan, data: &Snapshot, i: usize, driver: &str) -> Option<Column> {
    let pg = driver == "postgres";
    let f = a.fields.get(i)?;
    let def = attributes(data, &f.name).split("  ·  ").next()?;
    let ty = f.ty.trim_start_matches('_').to_ascii_uppercase();
    if matches!(ty.as_str(), "ENUM" | "SET" | "UNSUPPORTED") {
        return None;
    }
    let base = canonical(driver, &ty);
    // pg_catalog reports every interval typmod as the same underlying type.
    let interval;
    let base = if pg && base == "INTERVAL" && !def.is_empty() {
        interval = def
            .split('(')
            .next()?
            .trim_end_matches("[]")
            .to_ascii_uppercase();
        interval.as_str()
    } else {
        base
    };
    let kind = types(driver).position(|v| v == base)?;
    let args = def
        .split_once('(')
        .and_then(|(_, s)| s.split_once(')'))
        .map_or("", |(s, _)| s);
    let args = if matches!(
        base,
        "SMALLINT" | "INT" | "INTEGER" | "TINYINT" | "MEDIUMINT" | "BIGINT"
    ) {
        String::new()
    } else {
        args.into()
    };
    Some(Column {
        kind,
        args,
        array: pg && f.ty.starts_with('_'),
        ..Default::default()
    })
}

pub(super) fn type_choice(
    ui: &mut Ui,
    c: &mut Column,
    driver: &str,
    filter: &mut String,
    title: &str,
    alter: bool,
) -> bool {
    let mut picked = false;
    let response = theme::combo("field-type")
        .width(ui.available_width())
        .truncate()
        .selected_text(title)
        .show_ui(ui, |ui| {
            ui.add(crate::ui::theme::entry(
                crate::ui::theme::line_edit(filter)
                    .hint_text("搜索类型")
                    .desired_width(170.),
            ));
            let q = filter.trim().to_ascii_uppercase();
            let alias = canonical(driver, &q);
            for (i, v) in types(driver).enumerate() {
                if alter && schema::serial(v) {
                    continue;
                }
                let current = i == c.kind;
                if (v.contains(&q) || v == alias)
                    && crate::ui::theme::option(ui, current, v).clicked()
                {
                    if !current {
                        c.kind = i;
                        c.args.clear();
                        c.auto = false;
                        c.unsigned = false;
                        if schema::serial(v) {
                            c.array = false;
                            c.nullable = false;
                        }
                        picked = true;
                    }
                    filter.clear();
                }
            }
        });
    if response.response.clicked() {
        filter.clear();
    }
    picked
}
fn slot<R>(ui: &mut Ui, row: egui::Rect, id: usize, show: impl FnOnce(&mut Ui) -> R) -> R {
    let r = row.shrink2(vec2(5., 2.));
    let mut child = ui.new_child(
        egui::UiBuilder::new()
            .id_salt(id)
            .max_rect(r)
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
    );
    child.shrink_clip_rect(row);
    show(&mut child)
}
fn cells(row: egui::Rect) -> [egui::Rect; 6] {
    let spare = (row.width() - 540.).max(0.);
    let mut x = row.left();
    [
        40.,
        148. + spare * 0.34,
        148. + spare * 0.22,
        56.,
        56.,
        92. + spare * 0.44,
    ]
    .map(|w| {
        let r = row.with_min_x(x).with_max_x(x + w);
        x += w;
        r
    })
}
fn tick(ui: &mut Ui, r: egui::Rect, id: usize, v: &mut bool, title: &str, editable: bool) -> bool {
    slot(ui, r, id, |ui| {
        ui.add_space(8.);
        ui.add_enabled_ui(editable, |ui| {
            theme::check_slot(ui, v, title, egui::Vec2::splat(20.)).on_hover_text(title)
        })
        .inner
        .changed()
    })
}
fn name_cell(ui: &mut Ui, r: egui::Rect, value: &mut String) -> egui::Response {
    slot(ui, r, 1, |ui| {
        ui.add(crate::ui::theme::entry(
            crate::ui::theme::line_edit(value)
                .desired_width(ui.available_width())
                .hint_text("字段名")
                .frame(false),
        ))
    })
}
impl Sheet {
    pub(super) fn field_grid(&mut self, ui: &mut Ui, enabled: bool) {
        let driver = self.form.p.driver.as_str();
        let pg = driver == "postgres";
        let dirty = self.dirty();
        let a = &mut self.form.plan;
        let creating = a.op == Action::Create && a.table.is_none();
        let alter = a.op == Action::Alter;
        let adding = enabled && alter && a.change == 0;
        let n = if creating {
            a.columns.len()
        } else {
            a.fields.len() + usize::from(adding)
        };
        let p = theme::colors(ui);
        let w = (ui.available_width() - theme::SCROLLBAR).max(540.);
        let mut selected = None;
        ScrollArea::horizontal()
            .id_salt("field-columns")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 0.;
                let (r, _) = ui.allocate_exact_size(vec2(w, 32.), egui::Sense::hover());
                ui.painter().rect_filled(r, 0., crate::ui::rail_color(ui));
                for (j, (rect, title)) in cells(r)
                    .into_iter()
                    .zip(["#", "字段名", "类型", "可空", "主键", "属性"])
                    .enumerate()
                {
                    slot(ui, rect, j, |ui| ui.strong(title));
                }
                let mut rows = ScrollArea::vertical().id_salt("field-rows");
                if self.focus_new {
                    rows = rows
                        .vertical_scroll_offset((n as f32 * 36. - ui.available_height()).max(0.));
                }
                rows.auto_shrink([false, false])
                    .show_rows(ui, 36., n, |ui, range| {
                        for i in range {
                            ui.push_id(i, |ui| {
                                let (r, hit) =
                                    ui.allocate_exact_size(vec2(w, 36.), egui::Sense::click());
                                let [num, name, ty, null, pk, other] = cells(r);
                                let fresh = creating || i == a.fields.len();
                                let active = if adding { fresh } else { i == a.selected };
                                theme::band(ui, r, i);
                                theme::table_row(ui, r, &hit, active);
                                let may_select = creating || !dirty;
                                let mut select = hit.clicked() && may_select;
                                ui.painter().text(
                                    num.center(),
                                    egui::Align2::CENTER_CENTER,
                                    (i + 1).to_string(),
                                    egui::FontId::monospace(12.),
                                    if active { p.focus } else { p.muted },
                                );
                                if fresh {
                                    let c = &mut a.columns[if creating { i } else { 0 }];
                                    ui.add_enabled_ui(enabled, |ui| {
                                        let edit = name_cell(ui, name, &mut c.name);
                                        if self.focus_new && i + 1 == n {
                                            edit.request_focus();
                                            self.focus_new = false;
                                        }
                                        select |= edit.clicked() || edit.gained_focus();
                                        let label = types(driver).nth(c.kind).unwrap_or("—");
                                        select |= slot(ui, ty, 2, |ui| {
                                            type_choice(
                                                ui,
                                                c,
                                                driver,
                                                &mut self.filter,
                                                label,
                                                false,
                                            )
                                        });
                                        select |= tick(
                                            ui,
                                            null,
                                            3,
                                            &mut c.nullable,
                                            "允许 NULL",
                                            !c.primary
                                                && !types(driver)
                                                    .nth(c.kind)
                                                    .is_some_and(schema::serial),
                                        );
                                        if tick(ui, pk, 4, &mut c.primary, "主键", true) {
                                            select = true;
                                            if c.primary {
                                                c.nullable = false;
                                            } else {
                                                c.auto = false;
                                            }
                                        }
                                        let desc = [
                                            c.auto.then_some("自增"),
                                            c.unsigned.then_some("无符号"),
                                            c.array.then_some("数组"),
                                            (!c.args.is_empty()).then_some(&c.args),
                                            c.default.as_deref(),
                                            (!c.comment.is_empty()).then_some(&c.comment),
                                        ]
                                        .into_iter()
                                        .flatten()
                                        .collect::<Vec<_>>()
                                        .join(" · ");
                                        slot(ui, other, 5, |ui| {
                                            ui.add(egui::Label::new(&desc).truncate())
                                        });
                                    });
                                } else {
                                    let field = &a.fields[i];
                                    let attr = attributes(&self.data, &field.name);
                                    let (label, more) =
                                        attr.split_once("  ·  ").unwrap_or((attr, ""));
                                    let label = if label.is_empty() {
                                        field.ty.as_str()
                                    } else {
                                        label
                                    };
                                    let mut primary = more
                                        .split("  ·  ")
                                        .take(if pg { 2 } else { 1 })
                                        .any(|s| matches!(s, "PRI" | "PK"));
                                    let mut nullable = field.nullable;
                                    let editable = enabled && alter;
                                    let free = editable && !dirty;
                                    if editable && (free || active && a.change == 1) {
                                        let mut value = if active && a.change == 1 && dirty {
                                            a.name.clone()
                                        } else {
                                            field.name.clone()
                                        };
                                        let resp = name_cell(ui, name, &mut value);
                                        select |= resp.clicked() || resp.gained_focus();
                                        if resp.changed() {
                                            a.change = 1;
                                            self.cleared_name = value.is_empty();
                                            a.name = if value == field.name {
                                                String::new()
                                            } else {
                                                value
                                            };
                                            select = true;
                                        }
                                    } else {
                                        slot(ui, name, 1, |ui| {
                                            ui.add(egui::Label::new(&field.name).truncate())
                                        });
                                    }
                                    let seed = from_field(a, &self.data, i, driver);
                                    if free && !select {
                                        let mut c = seed.clone().unwrap_or(Column {
                                            kind: usize::MAX,
                                            ..Default::default()
                                        });
                                        if slot(ui, ty, 2, |ui| {
                                            type_choice(
                                                ui,
                                                &mut c,
                                                driver,
                                                &mut self.filter,
                                                label,
                                                true,
                                            )
                                        }) {
                                            a.change = 6;
                                            a.columns[0] = c;
                                            select = true;
                                        }
                                    } else {
                                        let pending = active && a.change == 6;
                                        let text = if pending {
                                            if driver == "dm" {
                                                a.columns[0].dm_ty()
                                            } else {
                                                a.columns[0].ty(pg)
                                            }
                                            .unwrap_or_else(|_| "…".into())
                                        } else {
                                            label.into()
                                        };
                                        slot(ui, ty, 2, |ui| {
                                            ui.add(
                                                egui::Label::new(
                                                    egui::RichText::new(text).color(if pending {
                                                        p.focus
                                                    } else {
                                                        p.ink
                                                    }),
                                                )
                                                .truncate(),
                                            )
                                        });
                                    }
                                    if active && a.change == 13 {
                                        nullable = !nullable;
                                    }
                                    if active && a.change == 5 {
                                        primary = true;
                                    }
                                    if tick(
                                        ui,
                                        null,
                                        3,
                                        &mut nullable,
                                        "允许 NULL",
                                        free && !select && !primary && (pg || seed.is_some()),
                                    ) {
                                        a.change = 13;
                                        a.columns[0] = seed.unwrap_or_default();
                                        select = true;
                                    }
                                    let can_set = free && !select && !primary;
                                    if tick(ui, pk, 4, &mut primary, "设为主键", can_set) {
                                        a.change = 5;
                                        select = true;
                                    }
                                    slot(ui, other, 5, |ui| {
                                        ui.add(egui::Label::new(more).truncate())
                                    });
                                    if active && a.change == 2 {
                                        ui.painter().line_segment(
                                            [name.left_center(), r.right_center()],
                                            egui::Stroke::new(1.4_f32, p.failure),
                                        );
                                    }
                                }
                                if select {
                                    selected = Some(i);
                                }
                                ui.painter().hline(
                                    r.x_range(),
                                    r.bottom(),
                                    egui::Stroke::new(1_f32, p.line),
                                );
                            });
                        }
                    });
            });
        if let Some(i) = selected.filter(|i| creating || *i < a.fields.len()) {
            a.selected = i;
            self.form.confirm.clear();
            self.form.error = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn designer_aliases_are_scoped_to_the_dialect() {
        for (alias, expected) in [
            ("INT2", "SMALLINT"),
            ("INT4", "INTEGER"),
            ("INT8", "BIGINT"),
            ("FLOAT4", "REAL"),
            ("FLOAT8", "DOUBLE PRECISION"),
            ("BOOL", "BOOLEAN"),
            ("SERIAL2", "SMALLSERIAL"),
            ("SERIAL4", "SERIAL"),
            ("SERIAL8", "BIGSERIAL"),
        ] {
            assert_eq!(canonical("postgres", alias), expected);
            assert!(types("postgres").any(|v| v == expected));
            assert_eq!(canonical("mysql", alias), alias);
            assert_eq!(canonical("dm", alias), alias);
        }
    }

    #[test]
    fn designer_interval_preserves_qualifier_precision_and_array() {
        let mut plan = Plan::new(Action::Alter, None);
        plan.fields.push(manage::Field {
            name: "elapsed".into(),
            ty: "_interval".into(),
            nullable: true,
            generated: false,
        });
        let data = Snapshot {
            rows: vec![(
                "0".into(),
                "elapsed".into(),
                "interval day to second(4)[]  ·  PK".into(),
            )],
            ..Default::default()
        };
        let ty = from_field(&plan, &data, 0, "postgres").and_then(|c| c.ty(true).ok());
        assert_eq!(ty.as_deref(), Some("INTERVAL DAY TO SECOND(4)[]"));
    }
}
