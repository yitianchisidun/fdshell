//! Shared table and query result surface. Only visible rows create widgets.
use super::{
    cells::{caption, line},
    egui, localize as l, theme,
};
use crate::catalog::{KeyKind, Preview, paging::Order};
use egui::{Rect, Ui, vec2};

pub(super) fn data_id(p: &super::Profile, b: &crate::catalog::Browser) -> egui::Id {
    egui::Id::new(("data-grid", p.id, b.scope()))
}
pub(super) fn separator(ui: &Ui, rect: Rect) {
    ui.painter().vline(
        rect.left(),
        rect.y_range(),
        ui.visuals().widgets.noninteractive.bg_stroke,
    );
}

#[derive(Default)]
pub(super) struct Grid<'a> {
    id: Option<egui::Id>,
    hits: &'a [usize],
    current: Option<usize>,
    seek: bool,
    pub actions: Option<&'a mut crate::catalog::edit::Actions>,
    pub editor: Option<&'a mut crate::catalog::edit::Editor>,
    pub sort: Option<(usize, Option<bool>)>,
    pub writable: bool,
    pub edit: Option<(usize, usize)>,
    pub leave_editor: bool,
    pub detail: Option<(usize, usize)>,
    pub anchor: Option<Rect>,
    pub search_offset: usize,
    pub viewport_height: Option<f32>,
    pub stepping: bool,
}

fn key_kind(v: &Preview, j: usize) -> Option<KeyKind> {
    v.info
        .get(j)
        .and_then(Option::as_ref)
        .and_then(|info| info.key)
        .or_else(|| v.pk.contains(&j).then_some(KeyKind::Primary))
}
fn header_actions(
    hit: &egui::Response,
    v: &Preview,
    j: usize,
    clipped: bool,
    sortable: bool,
) -> Option<Option<bool>> {
    let (name, ty) = &v.columns[j];
    let mut sort = None;
    hit.context_menu(|ui| {
        if super::menu_item(ui, "copy-path", l("复制字段名")).clicked() {
            ui.ctx().copy_text(name.clone());
            ui.close();
        }
        if sortable {
            ui.separator();
            for (value, label) in [
                (Some(false), "升序"),
                (Some(true), "降序"),
                (None, "恢复默认排序"),
            ] {
                let active = v
                    .order
                    .as_ref()
                    .filter(|order| order.column == j)
                    .map(|order| order.descending);
                if crate::ui::theme::option(ui, active == value, l(label)).clicked() {
                    sort = Some(value);
                    ui.close();
                }
            }
        }
    });
    if !hit.hovered() || hit.dragged() || hit.context_menu_opened() {
        return sort;
    }
    hit.clone().on_hover_ui(|ui| {
        let palette = theme::colors(ui);
        ui.set_max_width(316.);
        ui.spacing_mut().item_spacing = vec2(7., 5.);
        if clipped {
            ui.add(egui::Label::new(super::bold(name, 14.)).wrap());
        }
        let accent = if matches!(key_kind(v, j), Some(KeyKind::Primary)) {
            palette.warn
        } else {
            palette.blue
        };
        let info = v.info.get(j).and_then(Option::as_ref);
        ui.horizontal_wrapped(|ui| {
            ui.label(
                egui::RichText::new(info.map_or(ty.as_str(), |i| &i.declaration))
                    .monospace()
                    .color(palette.blue),
            );
            if info.is_some_and(|i| i.utc) {
                ui.monospace("UTC");
            }
            if let Some(kind) = key_kind(v, j) {
                let label = match kind {
                    KeyKind::Primary => "主键",
                    KeyKind::Unique => "唯一键",
                    KeyKind::Composite => "联合唯一键",
                    KeyKind::Index => "索引",
                };
                egui::Frame::new()
                    .inner_margin(egui::Margin::symmetric(5, 1))
                    .corner_radius(4.)
                    .fill(accent.gamma_multiply(0.12))
                    .show(ui, |ui| {
                        ui.label(
                            egui::RichText::new(l(label))
                                .strong()
                                .size(12.)
                                .color(accent),
                        );
                    });
            }
            if let Some(i) = info {
                ui.weak(if i.nullable { "NULL" } else { "NOT NULL" });
            }
        });
        if let Some(i) = info {
            if !i.comment.is_empty() {
                ui.add(egui::Label::new(&i.comment).wrap());
            }
            if i.automatic {
                ui.weak(l("自动生成"));
            } else if let Some(value) = &i.default {
                ui.horizontal_wrapped(|ui| {
                    ui.weak(l("默认值"));
                    let value = if value.is_empty() {
                        "''"
                    } else {
                        value.as_str()
                    };
                    ui.add(egui::Label::new(egui::RichText::new(value).monospace()).wrap());
                });
            }
        }
    });
    sort
}
fn locate(v: &Preview, term: &str, field: Option<usize>, hits: &mut Vec<usize>) {
    if term.is_empty() {
        return;
    }
    let columns = match field {
        Some(j) if j < v.columns.len() => j..j + 1,
        Some(_) => return,
        None => 0..v.columns.len(),
    };
    let lower = term.to_lowercase();
    for (i, row) in v.rows.iter().enumerate() {
        for j in columns.clone() {
            if let Some(text) = row.get(j)
                && !v.excluded[j]
                && !v.nulls[i][j]
                && crate::search::contains(text, &lower)
            {
                hits.push(i * v.columns.len() + j);
            }
        }
    }
}

pub(super) fn find<'a>(
    ui: &mut Ui,
    id: egui::Id,
    v: &Preview,
    term: &mut String,
    field: &mut Option<usize>,
    cache: &'a mut crate::search::Rows,
) -> Grid<'a> {
    let mut grid = Grid {
        id: Some(id),
        ..Default::default()
    };
    let shortcuts = super::database::shortcuts(ui);
    let focus = shortcuts && crate::ui::shortcuts::Action::Find.take(ui.ctx());
    let key = id.with("find");
    let opened = ui.data(|d| d.get_temp::<usize>(key));
    if !ui.is_enabled() || (!focus && opened.is_none()) {
        return grid;
    }
    let mut at = opened.unwrap_or(0);
    let mut close =
        shortcuts && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
    let anchor = ui.available_rect_before_wrap().right_top() - vec2(10., 32.);
    let width = (ui.available_width() - 34.).clamp(244., 460.);
    let mut step = None;
    egui::Area::new(key)
        .order(egui::Order::Foreground)
        .pivot(egui::Align2::RIGHT_TOP)
        .fixed_pos(anchor)
        .movable(false)
        .show(ui.ctx(), |ui| {
            theme::popup(ui).show(ui, |ui| {
                ui.set_width(width);
                ui.spacing_mut().item_spacing = vec2(3., 4.);
                ui.spacing_mut().interact_size.y = 28.;
                let field_before = *field;
                let choose = |ui: &mut Ui, field: &mut Option<usize>| {
                    let title = field
                        .and_then(|j| v.columns.get(j))
                        .map_or(l("全部字段"), |c| c.0.as_str());
                    theme::combo("field")
                        .width(if width < 390. { width } else { 112. })
                        .truncate()
                        .selected_text(title)
                        .show_ui(ui, |ui| {
                            crate::ui::theme::choice(ui, field, None, l("全部字段"));
                            for (j, col) in v.columns.iter().enumerate() {
                                crate::ui::theme::choice(ui, field, Some(j), &col.0);
                            }
                        });
                };
                if width < 390. {
                    choose(ui, field);
                }
                ui.horizontal(|ui| {
                    if width >= 390. {
                        choose(ui, field);
                    }
                    let n = cache.indices().len();
                    let count = if term.is_empty() {
                        String::new()
                    } else if n == 0 {
                        "0".into()
                    } else {
                        format!("{}/{}", (at + 1).min(n), n)
                    };
                    let input = ui
                        .allocate_ui_with_layout(
                            vec2((ui.available_width() - 93.).max(108.), 28.),
                            egui::Layout::left_to_right(egui::Align::Center),
                            |ui| {
                                super::controls::search_input(
                                    ui,
                                    key.with("text"),
                                    term,
                                    l("搜索"),
                                    &count,
                                    28.,
                                    256,
                                )
                            },
                        )
                        .inner;
                    if focus || field_before != *field {
                        input.request_focus();
                    }
                    if shortcuts
                        && input.lost_focus()
                        && ui.input(|i| i.key_pressed(egui::Key::Enter))
                    {
                        step = Some(ui.input(|i| i.modifiers.shift));
                        input.request_focus();
                    }
                    if shortcuts && input.has_focus() {
                        if crate::ui::shortcuts::Action::Previous.take(ui.ctx()) {
                            step = Some(true);
                        } else if crate::ui::shortcuts::Action::Next.take(ui.ctx()) {
                            step = Some(false);
                        }
                    }
                    if cache.update(term, *field, |out| locate(v, term, *field, out)) {
                        at = 0;
                        grid.seek = true;
                    }
                    let n = cache.indices().len();
                    at = at.min(n.saturating_sub(1));
                    if input.changed() || field_before != *field {
                        ui.ctx().request_repaint();
                    }
                    if let Some(back) = super::search_step(ui, n > 0) {
                        step = Some(back);
                        input.request_focus();
                    }
                    close |= super::icon_button(ui, "dismiss", l("关闭"), crate::ui::TOOL_BUTTON)
                        .clicked();
                });
            });
        });
    if close {
        ui.data_mut(|d| d.remove::<usize>(key));
        return grid;
    }
    grid.hits = cache.indices();
    let n = grid.hits.len();
    if let Some(prev) = step
        && n > 0
    {
        at = if prev { (at + n - 1) % n } else { (at + 1) % n };
        grid.seek = true;
    }
    grid.seek |= focus;
    grid.current = grid.hits.get(at).copied();
    ui.data_mut(|d| d.insert_temp(key, at));
    grid
}

const ROW: f32 = 32.;
impl Grid<'_> {
    pub fn seek_row(&mut self, cols: usize) -> Option<usize> {
        let row = self.current?.checked_div(cols)?;
        self.seek.then_some(row)
    }
}

pub(super) fn draw(
    ui: &mut Ui,
    mut scroll: egui::ScrollArea,
    v: &Preview,
    rows: &[usize],
    offset: usize,
    grid: &mut Grid<'_>,
) -> Rect {
    // Anonymous integer batches label statements. Named views have real
    // column metadata even though they cannot be sorted or edited here.
    let statements = !v.table.base && v.table.name.is_empty();
    let id = grid.id.unwrap_or_else(|| ui.id()).with(&v.columns);
    let mut widths: Vec<f32> = v
        .columns
        .iter()
        .enumerate()
        .map(|(j, (name, ty))| {
            let min = match super::sql_value::base_type(ty).as_ref() {
                "timestamp" | "datetime" => 239.,
                "time" | "interval" => 168.,
                "timetz" => 212.,
                "timestamptz" => 275.,
                "bigint" | "int8" | "number" | "decimal" | "dec" | "numeric" => 188.,
                "uuid" => 324.,
                _ => 120.,
            };
            let auto = (45.
                + name
                    .chars()
                    .map(|c| if c.is_ascii() { 7.5 } else { 14. })
                    .sum::<f32>()
                + if key_kind(v, j).is_some() { 20. } else { 0. })
            .clamp(min, 330.);
            ui.data(|d| d.get_temp::<f32>(id.with(j))).unwrap_or(auto)
        })
        .collect();
    let base = 48. + widths.iter().sum::<f32>();
    let extra = (ui.available_width() - base - 3.).max(0.) / widths.len().max(1) as f32;
    if !ui.data(|d| d.get_temp::<bool>(id).unwrap_or(false)) {
        for w in &mut widths {
            *w += extra;
        }
    }
    let width = 48. + widths.iter().sum::<f32>();
    if let Some(e) = grid.editor.as_mut()
        && std::mem::take(&mut e.reveal)
        && e.position().0 >= v.rows.len()
    {
        let (r, c) = e.position();
        scroll = scroll
            .vertical_scroll_offset(
                ((r + 2) as f32 * ROW
                    - grid
                        .viewport_height
                        .unwrap_or_else(|| ui.available_height())
                    + 10.)
                    .max(0.),
            )
            .horizontal_scroll_offset(
                (48. + widths[..c].iter().sum::<f32>() + widths[c] - ui.available_width() + 16.)
                    .max(0.),
            );
    } else if grid.seek
        && let Some(cell) = grid.current
        && !widths.is_empty()
    {
        let col = cell % widths.len();
        let x = 48. + widths[..col].iter().sum::<f32>() + widths[col] * 0.5;
        let y = ROW * ((cell / widths.len()).saturating_sub(grid.search_offset) as f32 + 1.5);
        scroll = scroll
            .horizontal_scroll_offset((x - ui.available_width() * 0.5).max(0.))
            .vertical_scroll_offset((y - ui.available_height() * 0.45).max(0.));
    }
    ui.spacing_mut().item_spacing.y = 0.;
    scroll
        .show_viewport(ui, |ui, viewport| {
            let p = theme::colors(ui);
            let (ink, muted, blue) = (p.ink, p.muted, p.blue);
            let origin = ui.next_widget_position();
            ui.set_min_size(vec2(width, (1 + rows.len()) as f32 * ROW));
            let clip = ui.clip_rect();
            let first = (viewport.min.y / ROW).floor() as usize;
            let last = ((viewport.max.y / ROW).ceil() as usize).min(rows.len());
            let head = origin.y + viewport.min.y;
            let mut left = 48.;
            let mut first_col = 0;
            while first_col < widths.len() && left + widths[first_col] < viewport.min.x - 5. {
                left += widths[first_col];
                first_col += 1;
            }
            let selected_id = id.with(("selected-cell", v.index, offset));
            let inspect_id = selected_id.with("inspecting");
            let inspecting = ui.data(|d| d.get_temp::<(usize, usize)>(inspect_id));
            if inspecting.is_some()
                && ui.input(|s| s.key_pressed(egui::Key::Escape) || s.pointer.any_click())
            {
                ui.data_mut(|d| d.remove::<(usize, usize)>(inspect_id));
                ui.ctx().request_repaint();
            }
            let picked = ui.data(|d| d.get_temp::<(usize, usize)>(selected_id));
            // The header shares the horizontal offset, but never scrolls off vertically.
            for visible in (first + 1..=last).chain(std::iter::once(0)) {
                let (i, y) = if visible == 0 {
                    (0, head)
                } else {
                    (rows[visible - 1] + 1, origin.y + visible as f32 * ROW)
                };
                ui.set_clip_rect(if i == 0 {
                    clip
                } else {
                    clip.with_min_y((head + ROW).max(clip.top()))
                });
                let rect = Rect::from_min_size(egui::pos2(origin.x, y), vec2(width, ROW));
                if !ui.is_rect_visible(rect) {
                    continue;
                }
                let hit = ui.interact(rect, id.with(("grid-row", i)), egui::Sense::hover());
                let marked = i != 0
                    && grid
                        .actions
                        .as_ref()
                        .is_some_and(|a| a.rows.contains(&(i - 1)));
                let removed = i > 0
                    && grid
                        .editor
                        .as_ref()
                        .is_some_and(|e| e.removed.contains(&(i - 1)));
                if removed {
                    ui.painter().rect_filled(
                        rect,
                        0.,
                        muted.gamma_multiply(if marked { 0.24 } else { 0.13 }),
                    );
                    if marked {
                        ui.painter()
                            .rect_filled(rect.with_max_x(rect.left() + 2.), 0., p.focus);
                    }
                } else if i == 0 {
                    ui.painter().rect_filled(rect, 0., super::rail_color(ui));
                } else if marked {
                    ui.painter().rect_filled(rect, 0., p.selection);
                    ui.painter()
                        .rect_filled(rect.with_max_x(rect.left() + 2.), 0., p.focus);
                } else {
                    super::theme::band(ui, rect, offset + visible - 1);
                    super::theme::table_row(
                        ui,
                        rect,
                        &hit,
                        grid.actions.is_none() && picked.is_some_and(|(r, _)| r == i),
                    );
                }
                let gutter = rect.with_max_x(rect.min.x + 48.);
                if i > 0
                    && let Some(a) = grid.actions.as_mut()
                    && ui
                        .interact(gutter, id.with(("row", i)), egui::Sense::click())
                        .clicked()
                {
                    a.select(i - 1, ui.input(|s| s.modifiers));
                    grid.leave_editor = true;
                }
                let text = if removed {
                    let c = gutter.center();
                    ui.painter().add(egui::Shape::line(
                        vec![c + vec2(-5., 0.), c + vec2(-1.5, 3.5), c + vec2(5., -3.5)],
                        egui::Stroke::new(1.5_f32, muted),
                    ));
                    String::new()
                } else if i == 0 {
                    if !statements {
                        "#".into()
                    } else {
                        l("语句").into()
                    }
                } else if i > v.rows.len() {
                    "+".into()
                } else {
                    (visible + offset).to_string()
                };
                ui.painter().text(
                    gutter.center(),
                    egui::Align2::CENTER_CENTER,
                    text,
                    egui::FontId::proportional(12.),
                    if marked && !removed {
                        p.selection_ink
                    } else {
                        muted
                    },
                );
                let mut x = left;
                for (j, (name, ty)) in v.columns.iter().enumerate().skip(first_col) {
                    if x > viewport.max.x + 5. {
                        break;
                    }
                    let cell = Rect::from_min_size(rect.min + vec2(x, 0.), vec2(widths[j], ROW));
                    x += widths[j];
                    if !ui.is_rect_visible(cell) {
                        continue;
                    }
                    separator(ui, cell);
                    if i == 0 {
                        let edge = Rect::from_center_size(cell.right_center(), vec2(8., ROW));
                        let h = ui
                            .interact(edge, id.with(("resize", j)), egui::Sense::click_and_drag())
                            .on_hover_cursor(egui::CursorIcon::ResizeHorizontal);
                        if h.hovered() || h.dragged() {
                            ui.painter().vline(
                                cell.right(),
                                cell.y_range(),
                                egui::Stroke::new(2_f32, p.focus),
                            );
                        }
                        if h.dragged() {
                            let changed = (widths[j] + h.drag_delta().x).clamp(72., 1200.);
                            ui.data_mut(|d| {
                                if !d.get_temp::<bool>(id).unwrap_or(false) {
                                    for (k, &w) in widths.iter().enumerate() {
                                        d.insert_temp(id.with(k), w);
                                    }
                                    d.insert_temp(id, true);
                                }
                                d.insert_temp(id.with(j), changed);
                            });
                        } else if h.double_clicked() {
                            ui.data_mut(|d| d.remove::<f32>(id.with(j)));
                        }
                    }
                    let numeric = super::sql_value::numeric(ty);
                    let right = numeric;
                    if i == 0 {
                        let mut area = cell;
                        if let Some(kind) = key_kind(v, j) {
                            let pos = cell.left_center() + vec2(16., 0.);
                            let ink = match kind {
                                KeyKind::Primary => p.warn,
                                KeyKind::Unique | KeyKind::Composite => p.blue,
                                KeyKind::Index => p.muted,
                            };
                            if kind == KeyKind::Primary {
                                super::action_symbol(
                                    ui,
                                    "field-key",
                                    Rect::from_center_size(pos, vec2(15., 15.)),
                                    ink,
                                );
                            } else if kind == KeyKind::Index {
                                for dy in [-4.0_f32, 0., 4.] {
                                    ui.painter().hline(
                                        pos.x - 5. ..=pos.x + 5. - dy.abs() * 0.6,
                                        pos.y + dy,
                                        egui::Stroke::new(1.4_f32, ink),
                                    );
                                }
                            } else {
                                let points =
                                    [vec2(0., -5.), vec2(5., 0.), vec2(0., 5.), vec2(-5., 0.)]
                                        .map(|v| pos + v);
                                ui.painter().add(egui::Shape::closed_line(
                                    points.to_vec(),
                                    egui::Stroke::new(1.4_f32, ink),
                                ));
                                if kind == KeyKind::Unique {
                                    ui.painter().circle_filled(pos, 1.5, ink);
                                }
                            }
                            area.min.x += 17.;
                        }
                        if !statements {
                            let h = ui.interact(
                                cell.shrink2(vec2(5., 0.)),
                                id.with(("sort", j)),
                                egui::Sense::click(),
                            );
                            let sortable = v.table.base
                                && !v.excluded[j]
                                && grid
                                    .editor
                                    .as_ref()
                                    .is_none_or(|e| !e.dirty() && !e.saving());
                            if v.table.base && !v.excluded[j] {
                                area.max.x -= 16.;
                            }
                            if sortable {
                                h.clone().on_hover_cursor(egui::CursorIcon::PointingHand);
                                if h.clicked() {
                                    grid.sort = Some((j, Order::cycle(v, j).map(|o| o.descending)));
                                }
                            }
                            let order = v.order.as_ref().filter(|o| o.column == j);
                            if order.is_some() || (sortable && h.hovered()) {
                                let c = cell.right_center() - vec2(14., 0.);
                                let arrow = |y: f32, dy: f32, ink| {
                                    ui.painter().add(egui::Shape::line(
                                        vec![
                                            c + vec2(-3.5, y + dy),
                                            c + vec2(0., y - dy),
                                            c + vec2(3.5, y + dy),
                                        ],
                                        egui::Stroke::new(1.4_f32, ink),
                                    ));
                                };
                                if let Some(o) = order {
                                    arrow(0., if o.descending { -2. } else { 2. }, p.focus);
                                } else {
                                    arrow(-3., 1.4, muted);
                                    arrow(3., -1.4, muted);
                                }
                            }
                            let clipped = super::cells::header(ui, area, name, p.heading, false);
                            if let Some(direction) = header_actions(&h, v, j, clipped, sortable) {
                                grid.sort = Some((j, direction));
                            }
                        } else {
                            caption(ui, area, l("结果"), false, ink);
                        }
                    } else {
                        let content = cell;
                        if let Some(editor) = grid.editor.as_mut()
                            && editor.inline
                            && editor.position() == (i - 1, j)
                        {
                            if super::sql_value::inline(
                                ui,
                                cell,
                                editor,
                                right,
                                v.info.get(j).and_then(Option::as_ref),
                            ) {
                                grid.detail = Some((i - 1, j));
                                grid.anchor = Some(cell);
                            }
                            if let Some(back) = editor.tab.take() {
                                let n = v.columns.len();
                                if let Some(next) = (1..n)
                                    .map(|step| {
                                        if back {
                                            (j + n - step) % n
                                        } else {
                                            (j + step) % n
                                        }
                                    })
                                    .find(|&col| !v.excluded[col])
                                {
                                    grid.edit = Some((i - 1, next));
                                    grid.stepping = true;
                                }
                            }
                            continue;
                        }
                        let draft = grid.editor.as_ref().and_then(|e| e.staged(i - 1, j));
                        let value = draft.unwrap_or_else(|| {
                            v.rows.get(i - 1).map_or_else(
                                || {
                                    v.info
                                        .get(j)
                                        .and_then(Option::as_ref)
                                        .map_or("", |info| info.hint())
                                },
                                |row| row[j].as_str(),
                            )
                        });
                        let n = (i - 1) * widths.len() + j;
                        let selected = grid.current == Some(n);
                        let matched = selected || grid.hits.binary_search(&n).is_ok();
                        if matched {
                            ui.painter().rect_filled(
                                cell.shrink(1.),
                                2.,
                                if selected { p.current } else { p.match_fill },
                            );
                        }
                        let action =
                            ui.interact(content, id.with(("value", i, j)), egui::Sense::click());
                        if action.clicked() {
                            grid.leave_editor = true;
                            if let Some(a) = grid.actions.as_mut() {
                                a.select(i - 1, ui.input(|s| s.modifiers));
                            }
                            ui.data_mut(|d| d.insert_temp(selected_id, (i, j)));
                            ui.ctx().request_repaint();
                        }
                        if picked == Some((i, j)) {
                            // Keep the active column legible without boxing in the cell.
                            let edge = cell.shrink2(vec2(3., 0.));
                            ui.painter().rect_filled(
                                edge.with_min_y(edge.bottom() - 2.),
                                1.,
                                if marked { p.current_ink } else { p.indicator },
                            );
                        }
                        if !removed
                            && grid.editor.as_ref().is_none_or(|e| !e.saving())
                            && ui.input(|s| s.modifiers.is_none())
                            && super::activate_item(&action, (selected_id, i, j))
                        {
                            if grid.writable
                                && v.table.base
                                && !v.excluded[j]
                                && (i > v.rows.len() || !v.pk.is_empty())
                            {
                                grid.edit = Some((i - 1, j));
                            } else {
                                ui.data_mut(|d| d.insert_temp(inspect_id, (i, j)));
                            }
                            grid.anchor = Some(cell);
                        }
                        let color = if removed {
                            muted
                        } else if selected {
                            p.current_ink
                        } else if matched {
                            p.match_ink
                        } else if marked {
                            p.selection_ink
                        } else if draft.is_some() {
                            p.warn
                        } else if i > v.rows.len() || v.nulls[i - 1][j] || v.excluded[j] {
                            muted
                        } else if v.pk.contains(&j) {
                            blue
                        } else {
                            ink
                        };
                        let clipped =
                            super::cells::styled(ui, cell, value, true, color, right, removed);
                        if !removed && inspecting == Some((i, j)) && picked == inspecting {
                            let more = super::sql_value::field_button(ui, cell, (i - 1, j));
                            if more.clicked() {
                                grid.detail = Some((i - 1, j));
                                grid.anchor = Some(cell);
                                ui.data_mut(|d| d.insert_temp(inspect_id, (i, j)));
                            }
                        } else {
                            super::cells::overflow(&action, clipped, value);
                        }
                        if !removed && draft.is_some() {
                            ui.painter().hline(
                                cell.x_range(),
                                cell.bottom() - 1.5,
                                egui::Stroke::new(2_f32, p.warn),
                            );
                        }
                    }
                }
                line(ui, rect);
            }
            ui.set_clip_rect(clip);
            if rows.is_empty() {
                ui.painter().text(
                    clip.center(),
                    egui::Align2::CENTER_CENTER,
                    l("没有匹配项"),
                    egui::FontId::proportional(13.),
                    muted,
                );
            }
        })
        .inner_rect
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn shortcut_search_preserves_focus_and_wraps() {
        use egui::{Event, Key, Modifiers};
        let key = |key, modifiers| Event::Key {
            key,
            modifiers,
            physical_key: None,
            pressed: true,
            repeat: false,
        };
        let ctx = egui::Context::default();
        let mut v = Preview::fixture();
        v.rows[1][0] = "中文".into();
        v.rows[40][4] = "中文".into();
        let n = v.columns.len();
        let id = egui::Id::new("table");
        let mut term = String::new();
        let mut field = None;
        let mut cache = Default::default();
        let mut frame = |events| {
            let mut current = None;
            let _ = ctx.run(
                egui::RawInput {
                    events,
                    screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(680., 450.))),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        current = find(ui, id, &v, &mut term, &mut field, &mut cache).current;
                    });
                },
            );
            current
        };
        assert_eq!(frame(vec![]), None);
        frame(vec![key(Key::F, Modifiers::COMMAND)]);
        frame(vec![]);
        for ch in ["中", "文"] {
            assert_eq!(frame(vec![Event::Text(ch.into())]), Some(n));
            assert!(ctx.memory(|m| m.has_focus(id.with("find").with("text"))));
        }
        assert_eq!(
            frame(vec![key(Key::Enter, Modifiers::NONE)]),
            Some(40 * n + 4)
        );
        assert_eq!(frame(vec![key(Key::Enter, Modifiers::SHIFT)]), Some(n));
        assert_eq!(
            frame(vec![key(Key::Enter, Modifiers::SHIFT)]),
            Some(40 * n + 4)
        );
        assert_eq!(frame(vec![key(Key::F3, Modifiers::NONE)]), Some(n));
        assert_eq!(
            frame(vec![key(Key::F3, Modifiers::SHIFT)]),
            Some(40 * n + 4)
        );
        assert_eq!(frame(vec![key(Key::Escape, Modifiers::NONE)]), None);
        assert_eq!(frame(vec![]), None);
    }

    #[test]
    fn locate_columns_and_ignore_omitted_values() {
        let mut v = Preview::fixture();
        v.rows[1][1] = "TEST中文".into();
        v.rows[5][2] = "test中文".into();
        v.rows[7][2] = "test中文".into();
        v.nulls[7][2] = true;
        let n = v.columns.len();
        let mut hits = vec![];
        locate(&v, "Test中文", None, &mut hits);
        assert_eq!(hits, [n + 1, 5 * n + 2]);
        hits.clear();
        locate(&v, "中文", Some(2), &mut hits);
        assert_eq!(hits, [5 * n + 2]);
        hits.clear();
        v.excluded[2] = true;
        locate(&v, "中文", Some(2), &mut hits);
        assert!(hits.is_empty());
        v.rows[0][n - 1] = "中文".into();
        v.rows[1].truncate(n - 1);
        locate(&v, "中文", Some(n - 1), &mut hits);
        assert_eq!(hits, [n - 1]);
        hits.clear();
        locate(&v, "中文", Some(usize::MAX), &mut hits);
        assert!(hits.is_empty());
    }
}
