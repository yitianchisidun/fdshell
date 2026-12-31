//! Shared table and query result surface. Only visible rows create widgets.
mod copy;
use super::theme::Caption as _;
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
    overlay: Option<Rect>,
    current: Option<usize>,
    column: Option<usize>,
    filter: Option<usize>,
    seek: bool,
    pub actions: Option<&'a mut crate::catalog::edit::Actions>,
    pub editor: Option<&'a mut crate::catalog::edit::Editor>,
    pub sort: Option<(usize, Option<bool>)>,
    pub writable: bool,
    pub notes: Option<&'a crate::catalog::edit::Scratch>,
    pub ansi_quotes: bool,
    pub edit: Option<(usize, usize)>,
    pub leave_editor: bool,
    pub detail: Option<(usize, usize)>,
    pub anchor: Option<(egui::Id, Rect)>,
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
fn column_list(v: &Preview, ansi_quotes: bool) -> String {
    let mut list = String::new();
    for (name, _) in &v.columns {
        if !list.is_empty() {
            list.push_str(", ");
        }
        list.push_str(&crate::query::quote(name, ansi_quotes));
    }
    list
}
// Stored locally per grid schema. Never reorder the backing columns or edit coordinates.
#[derive(Clone, Copy)]
struct Frozen {
    key: egui::Id,
    requested: usize,
    limit: usize,
}
impl Frozen {
    fn new(ui: &Ui, id: egui::Id, widths: &[f32], gutter_width: f32) -> Self {
        let key = id.with("freeze");
        let requested = ui.data(|d| d.get_temp::<usize>(key)).unwrap_or_default();
        let mut spare = ui.available_width() - gutter_width - 144.;
        let limit = widths
            .iter()
            .take(widths.len().saturating_sub(1))
            .take_while(|&&w| {
                spare -= w;
                spare >= 0.
            })
            .count();
        Self {
            key,
            requested,
            limit,
        }
    }
    fn menu(self, ui: &mut Ui, col: usize, count: usize, menu: super::MenuWidth) {
        ui.separator();
        if col + 1 < count && self.requested != col + 1 {
            let hit = ui
                .add_enabled_ui(col < self.limit, |ui| {
                    menu.item(ui, "pin-column", l("固定到此列"))
                })
                .inner
                .on_disabled_hover_text(l("请为右侧列保留足够空间"));
            if hit.clicked() {
                ui.data_mut(|d| d.insert_temp(self.key, col + 1));
                ui.close();
            }
        }
        if self.requested > 0 && menu.item(ui, "unpin-column", l("取消固定列")).clicked() {
            ui.data_mut(|d| d.remove::<usize>(self.key));
            ui.close();
        }
    }
}
fn header_actions(
    hit: &egui::Response,
    v: &Preview,
    j: usize,
    clipped: bool,
    sortable: bool,
    ansi_quotes: bool,
    frozen: Frozen,
) -> Option<Option<bool>> {
    let name = &v.columns[j].0;
    let mut sort = None;
    hit.context_menu(|ui| {
        let sql = l("复制全部列名 · SQL");
        let json = l("复制全部列名 · JSON");
        let menu = super::MenuWidth::fit(ui, &[sql, json, l("固定到此列"), l("恢复默认排序")]);
        if menu.item(ui, "copy-path", l("复制字段名")).clicked() {
            ui.ctx().copy_text(name.clone());
            ui.close();
        }
        if v.columns.len() > 1 {
            if menu.item(ui, "copy-ddl", sql).clicked() {
                ui.ctx().copy_text(column_list(v, ansi_quotes));
                ui.close();
            }
            if menu.item(ui, "copy", json).clicked() {
                let names: Vec<_> = v.columns.iter().map(|(name, _)| name).collect();
                ui.ctx().copy_text(serde_json::json!(names).to_string());
                ui.close();
            }
        }
        if frozen.requested > 0 || j + 1 < v.columns.len() {
            frozen.menu(ui, j, v.columns.len(), menu);
        }
        if sortable {
            ui.separator();
            for (value, label) in [
                (Some(false), "升序"),
                (Some(true), "降序"),
                (None, "恢复默认排序"),
            ] {
                let selected = match &v.order {
                    Some(order) => order.column == j && value == Some(order.descending),
                    None => value.is_none(),
                };
                if theme::option(ui, selected, l(label)).clicked() {
                    sort = Some(value);
                    ui.close();
                }
            }
        }
    });
    if !hit.hovered()
        || hit.dragged()
        || hit.context_menu_opened()
        || (!clipped && v.info.get(j).is_none_or(Option::is_none) && key_kind(v, j).is_none())
    {
        return sort;
    }
    hit.clone().on_hover_ui(|ui| {
        super::cells::detail_tip(ui, 324., |ui| column_tip(ui, v, j));
    });
    sort
}

fn column_tip(ui: &mut Ui, v: &Preview, j: usize) {
    let (name, ty) = &v.columns[j];
    let info = v.info.get(j).and_then(Option::as_ref);
    let palette = theme::colors(ui);
    let declaration = info
        .map(|i| i.declaration.as_str())
        .filter(|s| !s.is_empty())
        .unwrap_or(ty);
    ui.add(egui::Label::new(super::bold(name, 14.)).wrap());
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().interact_size.y = 18.;
        ui.spacing_mut().item_spacing.x = 8.;
        ui.add(
            egui::Label::new(
                egui::RichText::new(declaration)
                    .monospace()
                    .size(13.)
                    .color(palette.blue),
            )
            .wrap(),
        );
        if info.is_some_and(|i| i.utc) {
            ui.caption("UTC");
        }
        if let Some(kind) = key_kind(v, j) {
            let label = match kind {
                KeyKind::Primary => "主键",
                KeyKind::Unique => "唯一键",
                KeyKind::Composite => "联合唯一键",
                KeyKind::Index => "索引",
            };
            ui.caption(l(label));
        }
        if let Some(i) = info {
            ui.caption(if i.nullable { "NULL" } else { "NOT NULL" });
            if i.automatic {
                ui.caption(l("自动生成"));
            }
        }
    });
    if let Some(i) = info {
        if !i.automatic
            && let Some(value) = &i.default
        {
            ui.horizontal_wrapped(|ui| {
                ui.caption(l("默认值"));
                let value = if value.is_empty() { "''" } else { value };
                ui.add(egui::Label::new(egui::RichText::new(value).monospace().size(13.)).wrap());
            });
        }
        if !i.comment.is_empty() {
            ui.separator();
            ui.add(egui::Label::new(&i.comment).wrap());
        }
    }
}
// The chooser also has a metadata scope. Its hits never represent row offsets.
const COLUMN_NAMES: Option<usize> = Some(usize::MAX);
// Only integer batches produce several anonymous statement rows.
// A scalar SELECT has a single row of named, searchable fields.
fn statement_batch(v: &Preview) -> bool {
    !v.table.base && v.table.name.is_empty() && v.rows.len() > 1 && v.columns.len() == 1
}

fn locate(v: &Preview, term: &str, field: Option<usize>, hits: &mut Vec<usize>) {
    if term.is_empty() {
        return;
    }
    let lower = term.to_lowercase();
    if field == COLUMN_NAMES {
        hits.extend(
            v.columns
                .iter()
                .enumerate()
                .filter_map(|(i, (name, _))| crate::search::contains(name, &lower).then_some(i)),
        );
        return;
    }
    let columns = match field {
        Some(j) if j < v.columns.len() => j..j + 1,
        Some(_) => return,
        None => 0..v.columns.len(),
    };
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
    // Keep the grid's search state while DDL owns the foreground and Ctrl+F.
    if egui::Popup::is_id_open(ui.ctx(), id.with("definition")) {
        return grid;
    }
    let shortcuts = super::database::shortcuts(ui);
    let focus = shortcuts && crate::ui::shortcuts::Action::Find.take(ui.ctx());
    let key = id.with("find");
    let column_key = id.with(&v.columns).with("filter");
    let requested = ui.data_mut(|d| d.remove_temp::<usize>(column_key.with("choose")));
    let mut filtering = ui.data(|d| d.get_temp::<bool>(column_key).unwrap_or(false));
    if let Some(index) = requested {
        if !filtering || *field != Some(index) {
            term.clear();
        }
        *field = Some(index);
        filtering = true;
    } else if focus && filtering {
        term.clear();
        filtering = false;
    }
    let focus = focus || requested.is_some();
    let opened = ui.data(|d| d.get_temp::<usize>(key));
    if !ui.is_enabled() || (!focus && opened.is_none()) {
        return grid;
    }
    let mut at = opened.unwrap_or(0);
    let mut close =
        shortcuts && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
    // Opening find must not change the grid's viewport or move its footer.
    let bounds = ui.available_rect_before_wrap();
    let width = (bounds.width() - 28.).clamp(180., 460.);
    let mut step = None;
    let header = if statement_batch(v) { ROW } else { HEADER };
    let height = if width < 390. { 74. } else { 40. };
    // Anchor to the grid, never to the matching row. On very short panes
    // keep enough room for a whole result below the find controls.
    let top = bounds.top() + (bounds.height() - height - ROW - 52.).clamp(0., header + 6.);
    let panel = egui::Area::new(key.with("overlay"))
        .order(egui::Order::Foreground)
        .pivot(egui::Align2::RIGHT_TOP)
        .fixed_pos(egui::pos2(bounds.right() - 9., top))
        .movable(false)
        .show(ui.ctx(), |ui| {
            theme::find_panel(ui, width, |ui| {
                let field_before = *field;
                let choose = |ui: &mut Ui, field: &mut Option<usize>| {
                    let title = if *field == COLUMN_NAMES {
                        l("查找列名")
                    } else {
                        field
                            .and_then(|j| v.columns.get(j))
                            .map_or(l("全部字段"), |c| c.0.as_str())
                    };
                    theme::combo("field")
                        .width(if width < 390. { width } else { 112. })
                        .truncate()
                        .selected_text(title)
                        .show_ui(ui, |ui| {
                            if !filtering {
                                crate::ui::theme::choice(ui, field, None, l("全部字段"));
                                if !statement_batch(v) {
                                    theme::choice(ui, field, COLUMN_NAMES, l("查找列名"));
                                }
                                ui.separator();
                            }
                            for (j, col) in v.columns.iter().enumerate() {
                                if !filtering || !v.excluded[j] {
                                    crate::ui::theme::choice(ui, field, Some(j), &col.0);
                                }
                            }
                        });
                };
                if width < 390. {
                    ui.horizontal(|ui| choose(ui, field));
                }
                ui.horizontal(|ui| {
                    if width >= 390. {
                        choose(ui, field);
                    }
                    let n = cache.indices().len();
                    let count = if term.is_empty() || filtering {
                        String::new()
                    } else if n == 0 {
                        "0".into()
                    } else {
                        format!("{}/{}", (at + 1).min(n), n)
                    };
                    let input = ui
                        .allocate_ui_with_layout(
                            vec2(
                                (ui.available_width()
                                    - if filtering {
                                        theme::FIND_SLOT
                                    } else {
                                        theme::FIND_STEP_WIDTH
                                    })
                                .max(66.),
                                28.,
                            ),
                            egui::Layout::left_to_right(egui::Align::Center),
                            |ui| {
                                super::controls::search_input(
                                    ui,
                                    key.with("text"),
                                    term,
                                    if filtering {
                                        l("筛选本页")
                                    } else {
                                        l("搜索")
                                    },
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
                    if !filtering && let Some(back) = super::search_step(ui, n > 0) {
                        step = Some(back);
                        input.request_focus();
                    }
                    close |= crate::ui::close_button(ui).clicked();
                });
            });
        });
    if close {
        ui.data_mut(|d| {
            d.remove::<usize>(key);
            d.remove::<bool>(column_key);
        });
        if filtering {
            *field = None;
            term.clear();
        }
        ui.ctx().request_repaint();
        return grid;
    }
    ui.data_mut(|d| d.insert_temp(column_key, filtering));
    grid.hits = cache.indices();
    grid.overlay = Some(panel.response.rect);
    if filtering {
        grid.filter = field.filter(|&j| j < v.columns.len() && !term.is_empty());
        grid.seek |= focus;
        ui.data_mut(|d| d.insert_temp(key, 0usize));
        return grid;
    }
    let n = grid.hits.len();
    if let Some(prev) = step
        && n > 0
    {
        at = if prev { (at + n - 1) % n } else { (at + 1) % n };
        grid.seek = true;
        ui.ctx().request_repaint();
    }
    grid.seek |= focus;
    if *field == COLUMN_NAMES {
        grid.column = grid.hits.get(at).copied();
        grid.hits = &[];
    } else {
        grid.current = grid.hits.get(at).copied();
    }
    ui.data_mut(|d| d.insert_temp(key, at));
    grid
}

const ROW: f32 = 32.;
const HEADER: f32 = 44.;
#[cfg(test)]
impl Grid<'_> {
    pub fn seek_row(&mut self, cols: usize) -> Option<usize> {
        let row = self.current?.checked_div(cols)?;
        self.seek.then_some(row)
    }
}

// Keep just the last schema per grid. The cache stores sizes and alignment,
// never row values. A key change can add/remove the space for a header glyph.
fn column_metrics(ui: &Ui, id: egui::Id, v: &Preview) -> (Vec<f32>, Vec<bool>, bool) {
    let slot = ui.id().with("sql-column-metrics");
    let mut schema = id.with(&v.pk);
    for (j, column) in v.info.iter().enumerate() {
        if let Some(c) = column {
            schema = schema.with((j, c.key.is_some(), !c.comment.is_empty()));
        }
    }
    ui.data_mut(|d| {
        let manual = d.get_temp::<bool>(id).unwrap_or(false);
        let cache = d.get_temp_mut_or_default::<Option<(egui::Id, Vec<f32>, Vec<bool>)>>(slot);
        if cache.as_ref().is_some_and(|(key, _, _)| *key != schema) {
            *cache = None;
        }
        let (_, mut widths, numbers) = cache
            .get_or_insert_with(|| {
                let (widths, numbers) = v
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
                        let min = if v
                            .info
                            .get(j)
                            .and_then(Option::as_ref)
                            .is_some_and(|c| !c.comment.is_empty())
                        {
                            f32::max(min, 248.)
                        } else {
                            min
                        };
                        let width = (65.
                            + name
                                .chars()
                                .map(|c| if c.is_ascii() { 7.5 } else { 14. })
                                .sum::<f32>()
                            + if key_kind(v, j).is_some() { 20. } else { 0. })
                        .clamp(min, 330.);
                        (width, super::sql_value::numeric(ty))
                    })
                    .unzip();
                (schema, widths, numbers)
            })
            .clone();
        if manual {
            for (j, w) in widths.iter_mut().enumerate() {
                if let Some(value) = d.get_temp::<f32>(id.with(j)) {
                    *w = value;
                }
            }
        }
        (widths, numbers, manual)
    })
}
// The row header, frozen separator, hit targets and horizontal reveal all
// use the same width, including on pages past row 99,999,999.
fn row_header_width(ui: &Ui, last: usize) -> f32 {
    if last < 10_000 {
        return 48.;
    }
    let digits = last.ilog10() + 1;
    let widest = ui.fonts_mut(|fonts| {
        let font = egui::FontId::proportional(12.);
        ('0'..='9')
            .map(|ch| fonts.glyph_width(&font, ch))
            .fold(0_f32, f32::max)
    });
    (widest * digits as f32 + 14.).ceil().max(48.)
}

pub(super) fn draw(
    ui: &mut Ui,
    mut scroll: egui::ScrollArea,
    v: &Preview,
    rows: &[usize],
    offset: usize,
    grid: &mut Grid<'_>,
) -> Rect {
    let statements = statement_batch(v);
    let id = grid.id.unwrap_or_else(|| ui.id()).with(&v.columns);
    // A value popover can only outlive its opening frame while its grid is visible.
    // This also covers read-only query grids and view editors without a Browser.
    let surface = id.with(("inspect-surface", v.index, offset));
    let pass = ui.ctx().cumulative_pass_nr();
    ui.data_mut(|m| m.insert_temp(surface, pass));
    let header = if statements { ROW } else { HEADER };
    let (mut widths, numbers, manual) = column_metrics(ui, id, v);
    let gutter_width = row_header_width(ui, offset.saturating_add(rows.len()));
    // Keep source row coordinates, including on later result pages. Row operations
    // must never include invisible rows when shift-selecting a filtered range.
    let filtered;
    let showing = if let Some(col) = grid.filter {
        let matches = |r: usize| {
            r >= v.rows.len()
                || grid
                    .hits
                    .binary_search(&(r * v.columns.len() + col))
                    .is_ok()
        };
        filtered = rows
            .iter()
            .copied()
            .filter(|&r| matches(r))
            .collect::<Vec<_>>();
        if let Some(actions) = grid.actions.as_mut() {
            actions.rows.retain(|&r| matches(r));
        }
        filtered.as_slice()
    } else {
        rows
    };
    let base = gutter_width + widths.iter().sum::<f32>();
    let extra = (ui.available_width() - base - 3.).max(0.) / widths.len().max(1) as f32;
    if !manual {
        for w in &mut widths {
            *w += extra;
        }
    }
    let width = gutter_width + widths.iter().sum::<f32>();
    let frozen = Frozen::new(ui, id, &widths, gutter_width);
    let pins = frozen.requested.min(frozen.limit);
    let fixed = if pins == 0 {
        0.
    } else {
        gutter_width + widths[..pins].iter().sum::<f32>()
    };
    let seek_column = |col: usize| {
        let start = gutter_width + widths[..col].iter().sum::<f32>();
        let room = (ui.available_width() - fixed - widths[col] - 8.).max(0.);
        // Start on a complete column when possible. A wide column must keep
        // its leading text visible, even when it is wider than the viewport.
        let mut previous = 0.;
        for &width in widths[pins..col].iter().rev() {
            if previous + width > room || previous + width * 0.5 > room * 0.5 {
                break;
            }
            previous += width;
        }
        if pins == 0 && col == 0 {
            0.
        } else {
            (start - fixed - previous).max(0.)
        }
    };
    let fixed_origin = ui.available_rect_before_wrap().min;
    let height = grid
        .viewport_height
        .unwrap_or_else(|| ui.available_height());
    let target = grid.current.and_then(|cell| {
        let row = cell.checked_div(widths.len())?;
        Some((showing.binary_search(&row).ok()?, cell % widths.len()))
    });
    // Only add scrollable leading space when the first results would
    // otherwise be hidden behind the panel. The header and footer never move.
    let clearance = grid.overlay.map_or(0., |panel| {
        let covered = (panel.bottom() + 6. - fixed_origin.y - header).max(0.);
        if grid.filter.is_some() && !showing.is_empty() {
            return covered;
        }
        let Some((row, col)) = target else { return 0. };
        if row as f32 * ROW < covered {
            let x = if col < pins {
                0.
            } else {
                seek_column(col).min((width - ui.available_width()).max(0.))
            };
            let right = fixed_origin.x + gutter_width + widths[..=col].iter().sum::<f32>() - x;
            if right + 5. <= panel.left() {
                return 0.;
            }
        }
        covered
    });
    let inset = (clearance - target.map_or(0., |(row, _)| row as f32 * ROW)).max(0.);
    let data_top = header + inset;
    if let Some(e) = grid.editor.as_mut()
        && std::mem::take(&mut e.reveal)
        && e.position().1 < widths.len()
    {
        let (r, c) = e.position();
        if c >= pins {
            scroll = scroll.horizontal_scroll_offset(seek_column(c));
        }
        if r >= v.rows.len() {
            scroll = scroll.vertical_scroll_offset(
                (data_top
                    + (showing.iter().position(|&row| row == r).unwrap_or(r) + 1) as f32 * ROW
                    - height
                    + 10.)
                    .max(0.),
            );
        }
    } else if grid.seek && grid.filter.is_some() {
        scroll = scroll.vertical_scroll_offset(0.);
    } else if grid.seek
        && let Some(col) = grid.column
        && (pins..widths.len()).contains(&col)
    {
        scroll = scroll.horizontal_scroll_offset(seek_column(col));
    } else if grid.seek
        && let Some((row, col)) = target
    {
        if col >= pins {
            scroll = scroll.horizontal_scroll_offset(seek_column(col));
        }
        let free = (height - header - clearance - ROW).max(0.);
        scroll = scroll
            .vertical_scroll_offset((inset + row as f32 * ROW - clearance - free * 0.45).max(0.));
    }
    ui.spacing_mut().item_spacing.y = 0.;
    // The scrolled origin is rounded to pixels. Adding the fractional
    // offset back to it would make fixed rows and columns oscillate.
    scroll
        .show_viewport(ui, |ui, viewport| {
            let p = theme::colors(ui);
            let (ink, muted, blue) = (p.ink, p.muted, p.blue);
            let origin = ui.next_widget_position();
            ui.set_min_size(vec2(width, data_top + showing.len() as f32 * ROW));
            let clip = ui
                .clip_rect()
                .intersect(Rect::from_min_size(fixed_origin, viewport.size()));
            let first = ((viewport.min.y - inset).max(0.) / ROW).floor() as usize;
            let last = (((viewport.max.y - data_top) / ROW).ceil() as usize).min(showing.len());
            let head = fixed_origin.y;
            let mut left = fixed.max(gutter_width);
            let mut first_col = pins;
            while first_col < widths.len() && left + widths[first_col] < viewport.min.x + fixed - 5.
            {
                left += widths[first_col];
                first_col += 1;
            }
            let selected_id = id.with(("selected-cell", v.index, offset));
            let stored = ui.data(|d| d.get_temp::<(usize, usize)>(selected_id));
            // Tab and keyboard editing can move the active cell without a click.
            let editing = grid.editor.as_ref().filter(|e| e.inline).map(|e| {
                let (row, col) = e.position();
                (row + 1, col)
            });
            let picked = editing.or_else(|| {
                stored.filter(|&(row, _)| {
                    grid.actions
                        .as_ref()
                        .is_none_or(|a| a.rows.contains(&(row - 1)))
                })
            });
            let mut next_pick = picked;
            let mut labels = super::cells::GridText::default();
            let plain_click = ui.input(|s| s.modifiers.is_none());
            // The header shares the horizontal offset, but never scrolls off vertically.
            for visible in (first + 1..=last).chain(std::iter::once(0)) {
                let (i, y) = if visible == 0 {
                    (0, head)
                } else {
                    (
                        showing[visible - 1] + 1,
                        origin.y + data_top + (visible - 1) as f32 * ROW,
                    )
                };
                ui.set_clip_rect(if i == 0 {
                    clip
                } else {
                    clip.with_min_y((head + header).max(clip.top()))
                });
                let rect = Rect::from_min_size(
                    egui::pos2(origin.x, y),
                    vec2(width, if i == 0 { header } else { ROW }),
                );
                if !ui.is_rect_visible(rect) {
                    continue;
                }
                let hit = ui.interact(rect, id.with(("grid-row", i)), egui::Sense::hover());
                let marked = i != 0
                    && (picked.is_some_and(|(row, _)| row == i)
                        || grid
                            .actions
                            .as_ref()
                            .is_some_and(|a| a.rows.contains(&(i - 1))));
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
                } else if i == 0 {
                    ui.painter().rect_filled(rect, 0., super::rail_color(ui));
                } else if marked {
                    ui.painter().rect_filled(
                        rect,
                        0.,
                        if ui.visuals().selection.bg_fill.is_opaque() {
                            p.selection
                        } else {
                            ui.visuals().selection.bg_fill
                        },
                    );
                } else {
                    super::theme::band(ui, rect, offset + visible - 1);
                    super::theme::table_row(ui, rect, &hit, false);
                }
                if marked {
                    ui.painter().rect_filled(
                        rect.with_min_x(clip.left()).with_max_x(clip.left() + 2.),
                        0.,
                        p.focus,
                    );
                }
                let displacement = if pins > 0 {
                    fixed_origin.x - origin.x
                } else {
                    0.
                };
                let gutter = rect
                    .with_max_x(rect.min.x + gutter_width)
                    .translate(vec2(displacement, 0.));
                if i > 0
                    && let Some(a) = grid.actions.as_mut()
                    && ui
                        .interact(gutter, id.with(("row", i)), egui::Sense::click())
                        .clicked()
                {
                    a.select(i - 1, ui.input(|s| s.modifiers));
                    if grid.filter.is_some() {
                        a.rows.retain(|r| showing.binary_search(r).is_ok());
                    }
                    next_pick = None;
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
                    if grid.filter.is_some() {
                        (rows.binary_search(&(i - 1)).unwrap_or(visible - 1) + 1 + offset)
                            .to_string()
                    } else {
                        (visible + offset).to_string()
                    }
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
                let row_clip = ui.clip_rect();
                let divide = origin.x + displacement + fixed;
                let mut x = displacement + gutter_width;
                for j in (0..pins).chain(first_col..widths.len()) {
                    if j == first_col {
                        x = left;
                        if pins > 0 {
                            ui.shrink_clip_rect(row_clip.with_min_x(divide));
                        }
                    }
                    let name = &v.columns[j].0;
                    if x > viewport.max.x + 5. {
                        break;
                    }
                    let cell =
                        Rect::from_min_size(rect.min + vec2(x, 0.), vec2(widths[j], rect.height()));
                    x += widths[j];
                    if !ui.is_rect_visible(cell) {
                        continue;
                    }
                    separator(ui, cell);
                    if i == 0 {
                        let edge = Rect::from_center_size(cell.right_center(), vec2(8., header));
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
                    if i == 0 {
                        if grid.column == Some(j) {
                            ui.painter().rect_filled(cell.shrink(1.), 2., p.match_fill);
                            ui.painter().hline(
                                cell.x_range(),
                                cell.bottom() - 1.,
                                egui::Stroke::new(2_f32, p.indicator),
                            );
                        }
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
                            if grid.id.is_some() && !v.excluded[j] && area.width() >= 76. {
                                let pos = area.right_center() - vec2(17., 0.);
                                let button = ui
                                    .interact(
                                        Rect::from_center_size(pos, vec2(22., 30.)),
                                        id.with(("funnel", j)),
                                        egui::Sense::click(),
                                    )
                                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                                    .on_hover_text(l("筛选本页"));
                                let active = button.hovered() || grid.filter == Some(j);
                                super::action_symbol(
                                    ui,
                                    "column-filter",
                                    Rect::from_center_size(pos, vec2(15., 15.)),
                                    if active { blue } else { muted },
                                );
                                if button.clicked() {
                                    ui.data_mut(|d| {
                                        d.insert_temp(id.with("filter").with("choose"), j)
                                    });
                                    ui.ctx().request_repaint();
                                }
                                area.max.x -= 22.;
                            }
                            if sortable {
                                h.clone().on_hover_cursor(egui::CursorIcon::PointingHand);
                                if h.clicked() {
                                    grid.sort = Some((j, Order::cycle(v, j).map(|o| o.descending)));
                                }
                            }
                            let order = v.order.as_ref().filter(|o| o.column == j);
                            if order.is_some() || sortable {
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
                            let visible =
                                area.with_max_y(cell.top() + 24.).intersect(ui.clip_rect());
                            let name_clipped = visible.width() < 24.
                                || super::cells::cell(ui, visible, name, true, p.heading, false);
                            let meta = v.info.get(j).and_then(Option::as_ref);
                            let ty = meta
                                .map(|m| m.declaration.as_str())
                                .filter(|t| !t.is_empty())
                                .unwrap_or(&v.columns[j].1);
                            let detail_clipped = super::cells::column_detail(
                                ui,
                                area.with_min_y(cell.top() + 21.)
                                    .with_max_y(cell.bottom() - 2.),
                                ty,
                                meta.map_or("", |m| &m.comment),
                            );
                            if let Some(direction) = header_actions(
                                &h,
                                v,
                                j,
                                name_clipped || detail_clipped,
                                sortable,
                                grid.ansi_quotes,
                                frozen,
                            ) {
                                grid.sort = Some((j, direction));
                            }
                        } else {
                            caption(ui, area, l("结果"), false, ink);
                        }
                    } else {
                        let content = cell;
                        let right = numbers[j];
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
                                grid.anchor = Some((surface, cell));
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
                        let draft = grid.editor.as_ref().and_then(|e| e.pending_cell(i - 1, j));
                        let original = v.rows.get(i - 1).map_or_else(
                            || {
                                v.info
                                    .get(j)
                                    .and_then(Option::as_ref)
                                    .map_or("", |info| info.hint())
                            },
                            |row| row[j].as_str(),
                        );
                        let value = draft.map_or(original, |v| v.unwrap_or("NULL"));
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
                        if !removed
                            && i <= v.rows.len()
                            && (action.secondary_clicked() || action.context_menu_opened())
                        {
                            action.context_menu(|ui| copy::menu(ui, v, grid, showing, i - 1, j));
                        }
                        if !removed
                            && grid.notes.is_some_and(|s| {
                                !s.cells.is_empty() && s.cells.contains_key(&(i - 1, j))
                            })
                        {
                            ui.painter()
                                .circle_filled(cell.left_top() + vec2(4., 4.), 2.5, p.warn);
                            action.clone().on_hover_text(l("未应用的草稿"));
                        }
                        if action.clicked() {
                            grid.leave_editor = true;
                            if let Some(a) = grid.actions.as_mut() {
                                a.select(i - 1, ui.input(|s| s.modifiers));
                                if grid.filter.is_some() {
                                    a.rows.retain(|r| showing.binary_search(r).is_ok());
                                }
                            }
                            next_pick = grid
                                .actions
                                .as_ref()
                                .is_none_or(|a| a.rows.contains(&(i - 1)))
                                .then_some((i, j));
                            ui.ctx().request_repaint();
                        }
                        let active = !removed && picked == Some((i, j));
                        if active {
                            super::sql_value::active_cell(ui, cell, matched);
                        }
                        if !removed
                            && grid.editor.as_ref().is_none_or(|e| !e.saving())
                            && plain_click
                            && super::activate_item(&action, (selected_id, i, j))
                        {
                            if grid.writable
                                && v.table.base
                                && !v.excluded[j]
                                && (i > v.rows.len() || v.has_row_key(i - 1))
                            {
                                grid.edit = Some((i - 1, j));
                            } else {
                                grid.detail = Some((i - 1, j));
                            }
                            grid.anchor = Some((surface, cell));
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
                        // Use the typed null flag: the actual text "NULL" remains visible.
                        let hide_null = active
                            && draft.map_or_else(
                                || {
                                    if i <= v.rows.len() {
                                        !v.excluded[j] && v.nulls[i - 1][j]
                                    } else {
                                        v.info.get(j).and_then(Option::as_ref).is_some_and(|info| {
                                            info.nullable && info.default.is_none()
                                        })
                                    }
                                },
                                |v| v.is_none(),
                            );
                        let clipped = if hide_null {
                            false
                        } else if removed || draft.is_some() {
                            super::cells::styled(ui, cell, value, true, color, right, removed)
                        } else {
                            labels.draw(ui, cell, original, color, right)
                        };
                        if active {
                            let more = super::sql_value::field_button(ui, cell, (i - 1, j));
                            if more.clicked() {
                                grid.detail = Some((i - 1, j));
                                grid.anchor = Some((surface, cell));
                            }
                        } else {
                            super::cells::overflow(&action, clipped, value);
                        }
                        if active && draft.is_some() {
                            ui.painter()
                                .circle_filled(cell.left_top() + vec2(4., 4.), 2.5, p.warn);
                        } else if !removed && draft.is_some() {
                            ui.painter().hline(
                                cell.x_range(),
                                cell.bottom() - 1.5,
                                egui::Stroke::new(2_f32, p.warn),
                            );
                        }
                    }
                }
                ui.set_clip_rect(row_clip);
                if pins > 0 {
                    ui.painter().vline(
                        divide,
                        rect.y_range(),
                        egui::Stroke::new(1.5_f32, p.muted.gamma_multiply(0.56)),
                    );
                }
                line(ui, rect);
            }
            if next_pick != stored {
                ui.data_mut(|d| match next_pick {
                    Some(pos) => d.insert_temp(selected_id, pos),
                    None => d.remove::<(usize, usize)>(selected_id),
                });
                ui.ctx().request_repaint();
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
mod header_tests;
#[cfg(test)]
mod selection_tests;
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn nine_digit_row_headers_fit_without_covering_the_first_cell()
    -> std::result::Result<(), &'static str> {
        let ctx = crate::ui::ops_lab::scene();
        let out = crate::ui::ops_lab::frame(&ctx, vec![], |ui| {
            let v = Preview::fixture();
            draw(
                ui,
                egui::ScrollArea::both(),
                &v,
                &[0],
                99_999_999,
                &mut Grid::default(),
            );
        });
        let text = |label: &str| {
            out.shapes.iter().find_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.text() == label => {
                    Some(Rect::from_min_size(t.pos, t.galley.size()))
                }
                _ => None,
            })
        };
        let row = text("100000000").ok_or("row number missing")?;
        let header = text("#").ok_or("row header missing")?;
        assert!((row.center().x - header.center().x).abs() < 1.);
        assert!(row.left() >= 13.);
        Ok(())
    }
    #[test]
    fn fixed_column_hits_dont_select_the_scrolled_cell_behind_them() {
        let ctx = crate::ui::ops_lab::scene();
        let v = Preview::fixture();
        let rows: Vec<_> = (0..v.rows.len()).collect();
        let id = egui::Id::new("pinned");
        let grid_id = id.with(&v.columns);
        ctx.data_mut(|d| d.insert_temp(grid_id.with("freeze"), 2usize));
        let mut time = 0.;
        let mut frame = |events, delay| {
            time += delay;
            let mut edited = None;
            let _ = ctx.run(
                egui::RawInput {
                    events,
                    time: Some(time),
                    screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(1000., 300.))),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        let mut g = Grid {
                            id: Some(id),
                            writable: true,
                            ..Default::default()
                        };
                        draw(
                            ui,
                            egui::ScrollArea::both().horizontal_scroll_offset(1200.),
                            &v,
                            &rows,
                            0,
                            &mut g,
                        );
                        edited = g.edit;
                    });
                },
            );
            edited
        };
        frame(vec![], 0.05);
        let mut click = |x, pressed, delay| {
            let pos = egui::pos2(x, 8. + HEADER + ROW / 2.);
            frame(
                vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
                delay,
            )
        };
        // Separate double-click pairs so the input backend never sees a triple-click.
        for (x, col) in [(90., 0), (228., 1), (330., 12)] {
            click(x, true, 0.65);
            assert_eq!(click(x, false, 0.04), None);
            click(x, true, 0.04);
            assert_eq!(click(x, false, 0.04), Some((0, col)));
        }
    }
    #[test]
    fn freeze_column_menu_and_copy_preserve_source_order() {
        use egui::PointerButton::{Primary, Secondary};
        let v = Preview::fixture();
        let rows: Vec<_> = (0..v.rows.len()).collect();
        let mut locked = false;
        let mut unlocked = false;
        let copied = crate::ui::queries::tests::click_labels(
            |ui| {
                let id = ui.id().with(&v.columns);
                let n = Frozen::new(ui, id, &[120.; 24], 48.).requested;
                if n == 2 {
                    locked = true;
                }
                if n == 0 && locked {
                    unlocked = true;
                }
                draw(
                    ui,
                    egui::ScrollArea::both(),
                    &v,
                    &rows,
                    0,
                    &mut Grid::default(),
                );
            },
            &[
                ("field_1", Secondary),
                (l("固定到此列"), Primary),
                ("field_0", Secondary),
                (l("复制全部列名 · SQL"), Primary),
                ("field_1", Secondary),
                (l("取消固定列"), Primary),
                ("field_1", Primary),
            ],
        );
        assert!(locked && unlocked);
        assert_eq!(copied, [column_list(&v, false)]);
    }

    #[test]
    #[ignore = "Temporary loopback PostgreSQL with public.fdshell_columns"]
    fn postgres_column_navigation() -> crate::ui::ops_lab::TestResult {
        let mut p = crate::Profile::new("postgres");
        p.host = "127.0.0.1".into();
        p.port = std::env::var("FDSHELL_COLUMN_PORT")?.parse()?;
        p.database = "postgres".into();
        p.user = "demo".into();
        p.protect = true;
        p.tls = false;
        let table = crate::catalog::Table {
            schema: "public".into(),
            name: "fdshell_columns".into(),
            comment: String::new(),
            base: true,
        };
        let plan = crate::query::read::parse_for(
            "SELECT * FROM public.fdshell_columns LIMIT 50",
            &p,
            std::iter::once(&table),
        )?;
        let rt = tokio::runtime::Runtime::new()?;
        let v =
            rt.block_on(async { crate::adapter::sql_link(&p, "").await?.execute(plan).await })?;
        assert_eq!((v.columns.len(), v.rows.len()), (24, 50));
        assert_eq!(v.rows[0][0], "1");
        column_frames(v, Some("postgres"))?;
        Ok(())
    }
    #[test]
    fn funnel_filters_only_current_column_and_esc_restores_rows() -> crate::ui::ops_lab::TestResult
    {
        use crate::ui::ops_lab::{frame, scene};
        use egui::{Event, Key, Modifiers};
        let ctx = scene();
        let id = egui::Id::new("filter-lab");
        let mut v = Preview::fixture();
        v.rows[1][1] = "needle".into();
        v.rows[4][3] = "needle".into();
        let rows = (0..v.rows.len()).collect::<Vec<_>>();
        let (mut term, mut field, mut cache) = (String::new(), None, Default::default());
        let mut paint = |ui: &mut Ui| {
            let mut grid = find(ui, id, &v, &mut term, &mut field, &mut cache);
            draw(ui, egui::ScrollArea::both(), &v, &rows, 0, &mut grid);
            assert_eq!(grid.sort, None);
        };
        frame(&ctx, vec![], &mut paint);
        frame(&ctx, vec![], &mut paint);
        let pos = ctx
            .read_response(id.with(&v.columns).with(("funnel", 1usize)))
            .ok_or("filter")?
            .rect
            .center();
        for pressed in [true, false] {
            frame(
                &ctx,
                vec![
                    Event::PointerMoved(pos),
                    Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: Modifiers::NONE,
                    },
                ],
                &mut paint,
            );
        }
        frame(&ctx, vec![], &mut paint);
        frame(&ctx, vec![], &mut paint);
        let out = frame(&ctx, vec![Event::Text("needle".into())], &mut paint);
        let has = |out: &egui::FullOutput, text: &str| {
            out.shapes.iter().any(|s|matches!(&s.shape,egui::Shape::Text(t) if t.galley.text()==text && s.clip_rect.contains(t.pos)))
        };
        assert!(has(&out, "24") && !has(&out, "96") && !has(&out, "0"));
        frame(
            &ctx,
            vec![Event::Key {
                key: Key::Escape,
                physical_key: None,
                modifiers: Modifiers::NONE,
                pressed: true,
                repeat: false,
            }],
            &mut paint,
        );
        let out = frame(&ctx, vec![], &mut paint);
        assert!(has(&out, "96") && has(&out, "0"));
        Ok(())
    }

    #[test]
    fn find_column_frames() -> crate::ui::ops_lab::TestResult {
        let mut v = Preview::fixture();
        v.info = (0..v.columns.len()).map(|_| None).collect();
        v.info[3] = Some(crate::catalog::ColumnInfo {
            declaration: "numeric(10,2)".into(),
            time_precision: None,
            utc: false,
            key: None,
            nullable: true,
            choices: Vec::new(),
            default: None,
            automatic: false,
            literal: false,
            comment: "作业半径，单位米".into(),
        });
        v.columns[18].0 = "warehouse_id".into();
        v.columns[23].0 = "warehouse_name".into();
        column_frames(v, None)
    }
    fn column_frames(v: Preview, prefix: Option<&str>) -> crate::ui::ops_lab::TestResult {
        use crate::ui::{ops_lab, test_frame::Capture};
        use egui::{Event, Key, Modifiers};
        let dir = std::env::var_os("FDSHELL_PICKER_PREVIEW").map(std::path::PathBuf::from);
        let rt = tokio::runtime::Runtime::new()?;
        let key = |key, modifiers| Event::Key {
            key,
            modifiers,
            physical_key: None,
            pressed: true,
            repeat: false,
        };
        for (name, width, scheme, glass) in [
            ("wide", 850., egui::Theme::Light, true),
            ("dark", 640., egui::Theme::Dark, true),
            ("narrow", 368., egui::Theme::Light, false),
        ] {
            let ctx = ops_lab::scene();
            ctx.set_theme(scheme);
            theme::reduce_motion(&ctx, true);
            theme::glass::set_enabled(&ctx, glass);
            let mut cap = dir.as_ref().map(|_| Capture::new(&rt, &ctx)).transpose()?;
            let name = format!("{}-{name}", prefix.unwrap_or("cols"));
            let id = egui::Id::new("preview-cols");
            let pin = id.with(&v.columns).with("freeze");
            ctx.data_mut(|d| d.insert_temp(pin, 2usize));
            let mut term = String::new();
            let mut field = COLUMN_NAMES;
            let mut cache = Default::default();
            let rows: Vec<_> = (0..v.rows.len()).collect();
            for frame in 0..14 {
                let events = match frame {
                    1 => vec![key(Key::F, Modifiers::COMMAND)],
                    3 => vec![Event::Text("WareHouse".into())],
                    6 => vec![key(Key::Enter, Modifiers::NONE)],
                    9 => vec![key(Key::F3, Modifiers::SHIFT)],
                    12 => vec![key(Key::Escape, Modifiers::NONE)],
                    _ => vec![],
                };
                let out = ctx.run(
                    egui::RawInput {
                        time: Some(frame as f64 * 0.1),
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            vec2(width, 365.),
                        )),
                        events,
                        ..Default::default()
                    },
                    |ctx| {
                        egui::CentralPanel::default().show(ctx, |ui| {
                            let mut g = find(ui, id, &v, &mut term, &mut field, &mut cache);
                            assert_eq!(g.seek_row(v.columns.len()), None);
                            assert!(g.current.is_none());
                            if (3..12).contains(&frame) {
                                assert_eq!(
                                    g.column,
                                    Some(if (6..9).contains(&frame) { 23 } else { 18 })
                                );
                            }
                            let scroll = egui::ScrollArea::both().auto_shrink([false, false]);
                            draw(ui, scroll, &v, &rows, 0, &mut g);
                        });
                    },
                );
                if let (Some(dir), Some(cap)) = (&dir, &mut cap) {
                    let path = dir.join(format!("columns-{name}-{frame}.png"));
                    cap.push(
                        &ctx,
                        &out,
                        ([0, 5, 8, 13].contains(&frame)).then_some(path.as_path()),
                    )?;
                }
                if frame == 0 && width > 800. && prefix.is_none() {
                    assert!(out.shapes.iter().any(|s|matches!(&s.shape,egui::Shape::Text(t) if t.galley.text().contains("作业半径") && s.clip_rect.contains(t.pos))));
                }
                if [5, 8, 11].contains(&frame) {
                    let visible = |name: &str| {
                        out.shapes.iter().any(|s|matches!(&s.shape,egui::Shape::Text(t) if t.galley.text()==name && s.clip_rect.contains(t.pos)))
                    };
                    assert!(visible("field_0"), "{name} first col");
                    assert_eq!(visible("field_1"), width > 400., "{name} second col");
                    let label = if frame == 8 {
                        "warehouse_name"
                    } else {
                        "warehouse_id"
                    };
                    assert!(visible(label), "{name} {label}");
                }
            }
        }
        Ok(())
    }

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
