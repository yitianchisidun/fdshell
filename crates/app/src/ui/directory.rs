//! Redis directory: split at most five levels, keep the exact name for reads and copy.
use super::{Desktop, Profile, TreeLevel, Ui, egui, localize as l, secondary};
use super::{MENU_WIDTH, menu_item};
use crate::keys::directory::{Node, Page, Request};
use crate::ui::theme::Caption as _;
use std::collections::BTreeSet;

mod memory;
#[derive(Clone, Copy)]
pub(super) enum DbSite {
    Catalog,
    Keys,
    Detail,
}

// Always use the clicked database, never the connection's configured default.
pub(super) fn db_menu(
    hit: &egui::Response,
    db: u32,
    site: DbSite,
    enabled: bool,
) -> Option<Request> {
    let mut request = None;
    hit.context_menu(|ui| {
        ui.set_width(MENU_WIDTH);
        ui.add_enabled_ui(enabled, |ui| {
            let keys = matches!(site, DbSite::Keys);
            let open = format!("{} DB {db}", l("打开"));
            if menu_item(
                ui,
                if keys { "reload" } else { "redis-db" },
                if keys { l("刷新键列表") } else { &open },
            )
            .clicked()
            {
                request = Some(if keys {
                    Request::First
                } else {
                    Request::Db(db)
                });
                ui.close();
            }
            let catalog = matches!(site, DbSite::Catalog);
            if menu_item(
                ui,
                if catalog { "reload" } else { "grid" },
                if catalog {
                    l("刷新库列表")
                } else {
                    l("返回库列表")
                },
            )
            .clicked()
            {
                request = Some(Request::Databases);
                ui.close();
            }
        });
        ui.separator();
        if menu_item(ui, "copy", l("复制库编号")).clicked() {
            ui.ctx().copy_text(db.to_string());
            ui.close();
        }
    });
    request
}

mod key_label;
pub(super) use key_label::key_label;

fn display(name: &str) -> &str {
    if name.is_empty() { "∅" } else { name }
}
fn key_row(
    ui: &mut Ui,
    short: &str,
    name: &str,
    selected: bool,
    hash: bool,
    style: super::RowStyle,
) -> bool {
    let pick = ui.id().with(name);
    let selected = selected || super::picked(ui, pick);
    let tree = matches!(style, super::RowStyle::TreeCode);
    let (row, hit) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), if name == short { 32. } else { 28. }),
        egui::Sense::click(),
    );
    let hit = hit.on_hover_cursor(egui::CursorIcon::PointingHand);
    hit.widget_info(|| {
        egui::WidgetInfo::selected(
            egui::WidgetType::SelectableLabel,
            ui.is_enabled(),
            selected,
            name,
        )
    });
    if ui.is_rect_visible(row) {
        super::theme::surface(ui, row, &hit, None, selected, super::theme::RADIUS);
        let (inset, gap) = if tree {
            (super::TREE_ARROW, super::TREE_GAP)
        } else {
            (10., 10.)
        };
        let icon = egui::Rect::from_center_size(
            row.left_center() + egui::vec2(inset + 8., 0.),
            egui::vec2(16., 16.),
        );
        super::paint_glyph(ui, if hash { "hash" } else { "key" }, icon);
        let bounds = row
            .with_min_x(icon.right() + gap)
            .with_max_x(row.right() - gap);
        if bounds.width() > 0. {
            let layer = key_label::depth(&name[..name.len() - short.len()]);
            let (label, clipped) = key_label(ui, display(short), bounds.width(), 13., layer);
            ui.painter_at(bounds).galley(
                bounds.left_center() - egui::vec2(0., label.size().y / 2.),
                label,
                ui.visuals().text_color(),
            );
            if clipped || name != short {
                hit.clone().on_hover_ui(|ui| {
                    ui.set_max_width(420.);
                    ui.add(egui::Label::new(egui::RichText::new(name).monospace()).wrap());
                });
            }
        }
    }
    let mut open = false;
    hit.context_menu(|ui| {
        ui.set_width(MENU_WIDTH);
        if menu_item(ui, if hash { "hash" } else { "key" }, l("打开")).clicked() {
            open = true;
            ui.close();
        }
        ui.separator();
        if menu_item(ui, "copy", l("复制键名")).clicked() {
            ui.ctx().copy_text(name.to_owned());
            ui.close();
        }
    });
    if super::navigation_click(&hit) {
        super::pick(ui, &hit, pick);
        open = true;
    }
    open
}
struct Tree<'a> {
    names: &'a [String],
    open: &'a mut BTreeSet<String>,
    hashes: &'a BTreeSet<String>,
    active: Option<&'a str>,
    chosen: Option<String>,
    filter: super::navigation::Filter<'a>,
}
impl Tree<'_> {
    fn matched_count(&self, node: &Node) -> usize {
        node.leaves
            .iter()
            .filter(|(i, _)| self.filter.accepts(&self.names[*i]))
            .count()
            + node
                .groups
                .values()
                .map(|sub| self.matched_count(sub))
                .sum::<usize>()
    }
    fn render(&mut self, ui: &mut Ui, node: &Node, depth: TreeLevel) {
        for (prefix, child) in &node.groups {
            let prefix = prefix.as_str();
            let short = prefix[..prefix.len() - 1]
                .rsplit(':')
                .next()
                .unwrap_or_default();
            let count = if self.filter.active() {
                self.matched_count(child)
            } else {
                child.count
            };
            if count == 0 {
                continue;
            }
            let id = ui.id().with(("search-key-group", prefix));
            let expanded = self.filter.open(ui, id, self.open.contains(prefix));
            let toggle = ui
                .horizontal(|ui| {
                    depth.indent(ui);
                    let layer = key_label::depth(&prefix[..prefix.len() - 1]);
                    let hit = super::navigation::branch_row(
                        ui,
                        "folder",
                        (display(short), Some(key_label::segment_color(ui, layer))),
                        &count.to_string(),
                        expanded,
                        false,
                        None,
                    )
                    .on_hover_text(prefix);
                    let mut toggle = super::navigation_click(&hit);
                    hit.context_menu(|ui| {
                        ui.set_width(MENU_WIDTH);
                        let (icon, title) = if expanded {
                            ("collapse", l("收起目录"))
                        } else {
                            ("expand", l("展开目录"))
                        };
                        if menu_item(ui, icon, title).clicked() {
                            toggle = true;
                            ui.close();
                        }
                        ui.separator();
                        if menu_item(ui, "copy", l("复制前缀")).clicked() {
                            ui.ctx().copy_text(prefix.to_owned());
                            ui.close();
                        }
                    });
                    toggle
                })
                .inner;
            if toggle {
                if self.filter.active() {
                    self.filter.set(ui, id, !expanded);
                } else if !self.open.remove(prefix) {
                    self.open.insert(prefix.to_owned());
                }
            }
            if expanded {
                self.render(ui, child, depth.child());
            }
        }
        for &(index, start) in &node.leaves {
            if !self.filter.accepts(&self.names[index]) {
                continue;
            }
            if super::navigation::skip_leaf(ui) {
                continue;
            }
            let name = self.names[index].as_str();
            let short = &name[start..];
            ui.horizontal(|ui| {
                depth.indent(ui);
                if key_row(
                    ui,
                    short,
                    name,
                    self.active == Some(name),
                    self.hashes.contains(name),
                    super::RowStyle::TreeCode,
                ) {
                    self.chosen = Some(name.to_owned());
                }
            });
        }
    }
}
pub(super) fn tree(
    ui: &mut Ui,
    page: &mut Page,
    active: Option<&str>,
    depth: TreeLevel,
    enabled: bool,
    filter: super::navigation::Filter<'_>,
) -> Option<String> {
    let mut state = Tree {
        filter,
        names: &page.names,
        open: &mut page.open,
        hashes: &page.hashes,
        active,
        chosen: None,
    };
    ui.add_enabled_ui(enabled, |ui| state.render(ui, &page.groups, depth.child()));
    state.chosen
}
fn ttl_label(ms: u64) -> String {
    match ms {
        0..=999 => format!("{ms} ms"),
        1000..=59999 => format!("{} s", ms / 1000),
        60000..=3599999 => format!("{} min", ms / 60000),
        3600000..=86399999 => format!("{} h {} min", ms / 3600000, ms / 60000 % 60),
        _ => format!("{} d {} h", ms / 86400000, ms / 3600000 % 24),
    }
}
fn overview(ui: &mut Ui, page: &Page, busy: bool) -> Option<Request> {
    let mut request = None;
    let dbs = &page.dbs;
    let filter_id = ui.id().with(("db-nonempty", page.target.id));
    let available = dbs.known || dbs.counts.len() == dbs.total as usize;
    let mut filtered = available && ui.data(|d| d.get_temp::<bool>(filter_id).unwrap_or(false));
    super::database::tools(ui, |ui| {
        if super::icon_button(ui, "reload", l("刷新"), super::TOOL_BUTTON).clicked()
            || (super::database::shortcuts(ui) && super::shortcuts::Action::Refresh.take(ui.ctx()))
        {
            request = Some(Request::Databases);
        }
        ui.separator();
        if page.target.protect {
            super::readonly_mark(ui);
        }
        if dbs.cluster {
            ui.label(super::bold("Redis Cluster", 14.));
        } else if available {
            let mut choice = usize::from(filtered);
            ui.allocate_ui(egui::vec2(180., 28.), |ui| {
                super::theme::segments(ui, &mut choice, &[l("全部"), l("有数据")]);
            });
            filtered = choice == 1;
            ui.data_mut(|d| d.insert_temp(filter_id, filtered));
        }
        if available && ui.available_width() > 190. {
            let total = overview::total(dbs);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.caption(format!("{} DB   ·   {} {}", dbs.total, total, l("键")));
            });
        }
    });
    if busy {
        super::progress_line(ui, ui.available_rect_before_wrap());
        super::hold_content(ui);
    }
    overview::list(ui, dbs, filter_id, filtered, available).or(request)
}
mod overview;
fn metadata(ui: &Ui, row: egui::Rect, info: Option<&crate::keys::logical::Info>) -> f32 {
    let n = if row.width() >= 700. {
        3
    } else if row.width() >= 510. {
        2
    } else if row.width() >= 350. {
        1
    } else {
        0
    };
    let width = (row.width() * 0.17).clamp(86., 190.);
    let labels = [l("类型"), l("有效期"), l("大小 / 元素数")];
    for (i, title) in labels.into_iter().take(n).enumerate() {
        let edge = row.right() - width * (n - i) as f32;
        let text = if let Some(v) = info {
            match i {
                0 => v.kind.to_ascii_uppercase(),
                1 => match v.ttl {
                    Some(-1) => l("永久").to_owned(),
                    Some(-2) => l("已过期").to_owned(),
                    Some(t) => format!("{t} s"),
                    _ => String::new(),
                },
                _ => v
                    .length
                    .map(|n| {
                        if v.kind == "string" {
                            format!("{n} B")
                        } else {
                            n.to_string()
                        }
                    })
                    .unwrap_or_default(),
            }
        } else {
            title.to_owned()
        };
        let color = if i == 0 && info.is_some() {
            ui.visuals().hyperlink_color
        } else {
            ui.visuals().text_color()
        };
        let cell = row.with_min_x(edge + 6.).with_max_x(edge + width - 6.);
        ui.painter_at(cell).text(
            cell.left_center(),
            egui::Align2::LEFT_CENTER,
            text,
            egui::FontId::proportional(12.),
            color,
        );
    }
    width * n as f32
}
impl Desktop {
    pub(super) fn directory_page(&mut self, ui: &mut Ui, p: Profile) {
        let held = self.held_key(p.id);
        let Some(page) = &mut self.directory else {
            return;
        };
        let mut request = None;
        let mut close = false;
        let busy = self.probe.is_some();
        let active = held.is_none() && !busy;
        if page.overview {
            ui.spacing_mut().item_spacing.y = 0.;
            if let Some(r) = overview(ui, page, busy) {
                self.browse_keys(ui.ctx(), p, r)
            }
            return;
        }
        ui.spacing_mut().item_spacing.y = 0.;
        super::database::tools(ui, |ui| {
            if busy {
                if super::icon_button(ui, "dismiss", l("取消"), crate::ui::TOOL_BUTTON).clicked()
                {
                    self.probe = None;
                    self.check.access.cancelled();
                }
                super::hold_content(ui);
            } else if held.is_some() {
                close = secondary(ui, l("返回当前键"));
            } else if super::icon_button(ui, "reload", l("刷新"), crate::ui::TOOL_BUTTON).clicked()
                || (super::database::shortcuts(ui)
                    && super::shortcuts::Action::Refresh.take(ui.ctx()))
            {
                request = Some(Request::First);
            }
            ui.separator();
            if p.protect {
                super::readonly_mark(ui);
            }
            let db = page.target.db_index();
            let hit = super::action(ui, &format!("DB {db}"), super::Role::Secondary);
            if active && hit.clicked() {
                request = Some(Request::Databases);
            }
            if let Some(r) = db_menu(&hit, db, DbSite::Keys, active) {
                request = Some(r);
            }
            if secondary(ui, l("内存采样")) && active {
                page.analysis.open = true;
                if page.analysis.result.is_none() {
                    page.analysis.prefix = page.filter.clone();
                }
            }
            let width = (ui.available_width() - 108.).clamp(100., 360.);
            ui.allocate_ui(egui::vec2(width, 28.), |ui| {
                let search = super::search_box(
                    ui,
                    &mut page.filter,
                    l("搜索键名"),
                    if page.prefix.is_empty() {
                        ""
                    } else {
                        l("前缀")
                    },
                    28.,
                );
                if active
                    && (search.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter))
                        || search.changed() && page.filter.is_empty() && !page.prefix.is_empty())
                {
                    request = Some(Request::Prefix(page.filter.clone()));
                }
            });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if page.more() && super::database::turn(ui, false, active) {
                    request = Some(Request::Next);
                }
                let count = ui.caption(format!("{} {}", page.names.len(), l("个键")));
                if page.skipped > 0 {
                    count.on_hover_text(format!("{} {}", l("已跳过不支持的键名"), page.skipped));
                }
            });
        });
        memory::show(ui, page, &self.runtime);
        if busy {
            super::progress_line(
                ui,
                ui.available_rect_before_wrap()
                    .translate(egui::vec2(0., -2.)),
            );
            super::hold_content(ui);
        }
        let width = ui.available_width();
        let (head, _) = ui.allocate_exact_size(egui::vec2(width, 32.), egui::Sense::hover());
        ui.painter().rect_filled(head, 0., super::rail_color(ui));
        super::cells::header(
            ui,
            head.shrink2(egui::vec2(6., 0.)),
            l("键名"),
            ui.visuals().weak_text_color(),
            false,
        );
        super::cells::line(ui, head);
        metadata(ui, head, None);
        page.matches.update(&page.filter, None, |rows| {
            let query = page.filter.to_lowercase();
            rows.extend(
                page.names
                    .iter()
                    .enumerate()
                    .filter_map(|(i, name)| crate::search::contains(name, &query).then_some(i)),
            );
        });
        let visible = page.matches.indices();
        ui.spacing_mut().item_spacing.y = 0.;
        if visible.is_empty() {
            super::empty_notice(ui, l("本批没有匹配的键"));
        } else {
            ui.add_enabled_ui(active, |ui| {
                super::theme::edge_scroll(ui, 0., |ui, content_width| {
                    egui::ScrollArea::vertical()
                        .id_salt(("redis-page", p.id, page.target.db_index(), page.cursor))
                        .auto_shrink([false, false])
                        .show_rows(ui, 32., visible.len(), |ui, range| {
                            ui.set_width(content_width);
                            for i in range {
                                let index = visible[i];
                                let row = egui::Rect::from_min_size(
                                    ui.cursor().min,
                                    egui::vec2(content_width, 32.),
                                );
                                super::theme::band(ui, row, i);
                                let name = &page.names[index];
                                let extra = page
                                    .info
                                    .get(index)
                                    .map_or(0., |info| metadata(ui, row, Some(info)));
                                if ui
                                    .allocate_ui(
                                        egui::vec2((content_width - extra).max(60.), 32.),
                                        |ui| {
                                            key_row(
                                                ui,
                                                name,
                                                name,
                                                false,
                                                page.hashes.contains(name),
                                                super::RowStyle::Code,
                                            )
                                        },
                                    )
                                    .inner
                                {
                                    for (index, _) in name.match_indices(':').take(5) {
                                        page.open.insert(name[..=index].to_owned());
                                    }
                                    request = Some(Request::Open(name.clone()));
                                }
                            }
                        })
                });
            });
        }
        if close {
            if let Some((owner, n)) = held {
                self.focus_key(owner, n);
            }
        } else if let Some(r) = request {
            self.browse_keys(ui.ctx(), p, r);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn preserves_parent_key_empty_parts_and_deep_suffixes() {
        let names = ["x", "x:", "x::a", "x:b:c:d:e:f:g"].map(str::to_owned);
        let root = Node::build(&names);
        assert_eq!(root.leaves, [(0, 0)]);
        let x = &root.groups["x:"];
        assert_eq!(x.count, 3);
        assert_eq!(x.leaves, [(1, 2)]);
        assert_eq!(x.groups["x::"].leaves, [(2, 3)]);
        assert_eq!(
            x.groups["x:b:"].groups["x:b:c:"].groups["x:b:c:d:"].groups["x:b:c:d:e:"].leaves,
            [(3, 10)]
        );
    }
}
