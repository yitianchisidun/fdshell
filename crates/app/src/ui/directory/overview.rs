//! Redis DB overview. Empty databases are the complement of the sparse keyspace.
use super::{DbSite, Request, db_menu, l, ttl_label};
use crate::keys::logical::Databases;
use crate::ui::{action_symbol, cells, paint_glyph, theme};
use eframe::egui::{self, Rect, Ui, vec2};

pub(super) fn total(dbs: &Databases) -> u128 {
    dbs.counts
        .range(..dbs.total)
        .map(|(_, n)| u128::from(*n))
        .sum()
}

// Find an empty DB by rank without allocating a list for every configured DB.
fn empty_db(active: &[u32], rank: u32) -> u32 {
    let mut lo = 0;
    let mut hi = active.len();
    while lo < hi {
        let mid = (lo + hi) / 2;
        if active[mid] - mid as u32 <= rank {
            lo = mid + 1;
        } else {
            hi = mid;
        }
    }
    rank + lo as u32
}

fn button(ui: &Ui, r: Rect, db: u32, empty: bool) -> egui::Response {
    let hit = ui.interact(r, ui.id().with(("redis-db", db)), egui::Sense::click());
    let palette = theme::colors(ui);
    let label = format!("DB {db}");
    hit.widget_info(|| {
        egui::WidgetInfo::labeled(egui::WidgetType::Button, ui.is_enabled(), &label)
    });
    if empty {
        ui.painter()
            .rect_filled(r, theme::RADIUS, crate::ui::rail_color(ui));
    }
    theme::surface(ui, r, &hit, None, hit.context_menu_opened(), theme::RADIUS);
    let glyph = Rect::from_center_size(r.left_center() + vec2(20., 0.), vec2(18., 18.));
    let hot = hit.hovered() || hit.has_focus();
    if empty && !hot {
        action_symbol(ui, "redis-db", glyph, palette.muted);
    } else {
        paint_glyph(ui, "redis-db", glyph);
    }
    let space = if empty {
        r.width() - 22.
    } else {
        112_f32.min(r.width() * 0.45)
    };
    let clipped = cells::cell(
        ui,
        r.with_min_x(r.left() + 24.).with_max_x(r.left() + space),
        &label,
        false,
        if empty {
            palette.muted
        } else {
            palette.heading
        },
        false,
    );
    cells::overflow(&hit, clipped, &label);
    if hot {
        paint_glyph(
            ui,
            "next-page",
            Rect::from_center_size(r.right_center() - vec2(13., 0.), vec2(14., 14.)),
        );
    }
    hit.on_hover_cursor(egui::CursorIcon::PointingHand)
}

struct Columns {
    keys: Rect,
    share: Option<Rect>,
    expiry: Vec<Rect>,
}
impl Columns {
    fn new(row: Rect, details: bool, complete: bool) -> Self {
        let w = row.width();
        let n = if !details {
            0
        } else if w >= 808. {
            3
        } else if w >= 675. {
            2
        } else {
            0
        };
        let mut x = row.left() + 112_f32.min(w * 0.45);
        let share = complete && w >= 410.;
        let end = row.right() - 23.;
        let key_width = (end - x).clamp(0., 131.);
        let mut next = |width: f32| {
            let rect = row.with_min_x(x).with_max_x(x + width);
            x += width;
            rect
        };
        let keys = next(key_width);
        let available = end - keys.right();
        let size = if n == 0 {
            0.
        } else {
            (available / (n + 2) as f32).min(137.)
        };
        let share = share.then(|| next(available - size * n as f32));
        let expiry = (0..n).map(|_| next(size)).collect();
        Self {
            keys,
            share,
            expiry,
        }
    }
    fn header(&self, ui: &Ui, r: Rect) {
        let ink = theme::colors(ui).muted;
        cells::header(ui, r, l("数据库"), ink, false);
        cells::header(ui, self.keys, l("键数"), ink, true);
        if let Some(span) = self.share {
            cells::header(ui, span, l("键数占比"), ink, true);
        }
        for (&area, name) in self
            .expiry
            .iter()
            .zip(["永久", "已设过期时间", "平均剩余时间"])
        {
            cells::header(ui, area, l(name), ink, true);
        }
        cells::line(ui, r);
    }
    fn values(&self, ui: &Ui, dbs: &Databases, db: u32, sum: u128, hit: &egui::Response) {
        let c = theme::colors(ui);
        let number = |r: Rect, n: Option<u64>| {
            let text = n.map_or_else(|| "—".to_owned(), |n| n.to_string());
            let clipped = cells::cell(
                ui,
                r,
                &text,
                true,
                if n.is_some() { c.heading } else { c.muted },
                true,
            );
            cells::overflow(hit, clipped, &text);
        };
        let keys = dbs.counts.get(&db).copied();
        number(self.keys, keys);
        if let (Some(span), Some(count)) = (self.share, keys)
            && sum > 0
        {
            let ratio = count as f64 / sum as f64;
            let percent = if ratio == 1. {
                "100%".into()
            } else if ratio < 0.001 {
                "<0.1%".into()
            } else if ratio > 0.999 {
                ">99.9%".into()
            } else {
                format!("{:.1}%", ratio * 100.)
            };
            let track = Rect::from_center_size(
                span.center() - vec2(25., 0.),
                vec2((span.width() - 100.).max(0.), 6.),
            );
            ui.painter().rect_filled(track, 3., c.line);
            ui.painter().rect_filled(
                track.with_max_x(track.left() + track.width() * ratio as f32),
                3.,
                c.indicator,
            );
            cells::cell(ui, span, &percent, true, c.ink, true);
        }
        let expires = dbs.expires.get(&db).copied();
        for (&r, n) in self.expiry.iter().zip([
            keys.zip(expires).and_then(|(a, b)| a.checked_sub(b)),
            expires,
        ]) {
            number(r, n);
        }
        if let Some(&r) = self.expiry.get(2) {
            let ttl = dbs
                .mean_ms
                .get(&db)
                .filter(|_| expires.is_some_and(|n| n > 0))
                .map_or_else(|| "—".into(), |ms| ttl_label(*ms));
            cells::cell(ui, r, &ttl, true, c.muted, true);
        }
    }
}

pub(super) fn list(
    ui: &mut Ui,
    dbs: &Databases,
    id: egui::Id,
    filtered: bool,
    complete: bool,
) -> Option<Request> {
    let active: Vec<_> = dbs
        .counts
        .range(..dbs.total)
        .filter_map(|(&db, &n)| (n > 0).then_some(db))
        .collect();
    let main = if complete {
        active.len()
    } else {
        dbs.total as usize
    };
    let empty = if filtered {
        0
    } else {
        dbs.total as usize - main
    };
    if main + empty == 0 {
        crate::ui::empty_notice(ui, l("没有匹配项"));
        return None;
    }
    let sum = total(dbs);
    let details = !dbs.expires.is_empty();
    let max = if details { 1000. } else { 800. };
    let width = (ui.available_width() - 32.).clamp(1., max);
    let columns = ((width + 8.) / 148.).floor().clamp(1., 5.) as usize;
    let first = main + usize::from(main > 0);
    let rows = first + usize::from(empty > 0) + empty.div_ceil(columns);
    let mut chosen = None;
    let mut interact = |hit: egui::Response, db| {
        if crate::ui::navigation_click(&hit) {
            chosen = Some(Request::Db(db));
        } else if let Some(request) = db_menu(&hit, db, DbSite::Catalog, hit.enabled()) {
            chosen = Some(request);
        }
    };
    let out = egui::ScrollArea::vertical()
        .id_salt((id, filtered))
        .auto_shrink([false, false])
        .show_rows(ui, 48., rows, |ui, range| {
            for index in range {
                let (line, _) =
                    ui.allocate_exact_size(vec2(ui.available_width(), 48.), egui::Sense::hover());
                let r = Rect::from_center_size(line.center(), vec2(width, 40.));
                if index < first {
                    let cols = Columns::new(r, details, complete);
                    if index == 0 {
                        cols.header(ui, r);
                        continue;
                    }
                    let db = if complete {
                        active[index - 1]
                    } else {
                        (index - 1) as u32
                    };
                    theme::band(ui, r, index - 1);
                    let hit = button(ui, r, db, false);
                    cols.values(ui, dbs, db, sum, &hit);
                    interact(hit, db);
                } else if index == first {
                    cells::header(
                        ui,
                        r,
                        &format!("{}   {empty}", l("空库")),
                        theme::colors(ui).muted,
                        false,
                    );
                } else {
                    let stride = (width + 8.) / columns as f32;
                    for col in 0..columns {
                        let rank = (index - first - 1) * columns + col;
                        if rank >= empty {
                            break;
                        }
                        let db = empty_db(&active, rank as u32);
                        let tile = Rect::from_min_size(
                            r.min + vec2(stride * col as f32, 0.),
                            vec2(stride - 8., r.height()),
                        );
                        interact(button(ui, tile, db, true), db);
                    }
                }
            }
        });
    crate::ui::chrome::protect_scroll(ui.ctx(), &out);
    chosen
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sparse_grid_maps_back_to_real_databases() {
        for mask in 0..256 {
            let active: Vec<_> = (0..8).filter(|i| mask & (1 << i) != 0).collect();
            for (rank, db) in (0..8).filter(|i| !active.contains(i)).enumerate() {
                assert_eq!(empty_db(&active, rank as u32), db);
            }
        }
        assert_eq!(empty_db(&[0, 3, 4, 100], 1_000_000), 1_000_004);
    }
    #[test]
    fn headers_fit_and_share_stays_clear_of_values() {
        for width in [220., 340., 410., 674., 675., 808., 1050.] {
            let r = Rect::from_min_size(egui::Pos2::ZERO, vec2(width, 40.));
            let c = Columns::new(r, true, true);
            let mut end = c.keys.right();
            for v in c.share.iter().chain(c.expiry.iter()) {
                assert!(v.left() >= end - 0.1 && v.width() > 100. && v.right() <= width - 22.);
                end = v.right();
            }
        }
    }

    #[test]
    fn empty_tile_opens_exact_db_and_unknown_is_never_empty() -> Result<(), &'static str> {
        let mut d = Databases {
            total: 16,
            ..Default::default()
        };
        d.counts.insert(0, 3006);
        let ctx = egui::Context::default();
        ctx.set_fonts(crate::desktop_fonts());
        let run = |complete, events| {
            let mut selected = None;
            let frame = ctx.run(
                egui::RawInput {
                    events,
                    screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(900., 470.))),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        ui.spacing_mut().item_spacing.y = 0.;
                        selected = list(ui, &d, ui.id(), false, complete);
                    });
                },
            );
            (selected, frame)
        };
        let locate = |frame: &egui::FullOutput, label: &str| {
            frame.shapes.iter().find_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.text() == label => {
                    Some(t.pos + t.galley.size() / 2.)
                }
                _ => None,
            })
        };
        let (_, unknown) = run(false, vec![]);
        assert!(locate(&unknown, "100%").is_none() && locate(&unknown, "—").is_some());
        let (_, known) = run(true, vec![]);
        assert!(locate(&known, "100%").is_some());
        let pos = locate(&known, "DB 14").ok_or("DB 14 missing")?;
        let click = |pos, button| {
            let event = |pressed| egui::Event::PointerButton {
                pos,
                button,
                pressed,
                modifiers: egui::Modifiers::NONE,
            };
            run(true, vec![egui::Event::PointerMoved(pos), event(true)]);
            run(true, vec![event(false)]).0
        };
        let left = egui::PointerButton::Primary;
        let right = egui::PointerButton::Secondary;
        assert!(matches!(click(pos, left), Some(Request::Db(14))));
        assert!(click(pos, right).is_none());
        let (_, menu) = run(true, vec![]);
        let open = locate(&menu, &format!("{} DB 14", l("打开"))).ok_or("missing DB command")?;
        assert!(locate(&menu, l("刷新库列表")).is_some());
        assert!(locate(&menu, l("复制库编号")).is_some());
        assert!(matches!(click(open, left), Some(Request::Db(14))));
        let db0 = locate(&known, "DB 0").ok_or("DB 0 missing")?;
        assert!(click(db0, right).is_none());
        let (_, menu) = run(true, vec![]);
        let refresh = locate(&menu, l("刷新库列表")).ok_or("missing refresh")?;
        assert!(matches!(click(refresh, left), Some(Request::Databases)));
        Ok(())
    }
}
