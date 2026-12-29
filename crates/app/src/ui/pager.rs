//! Shared numeric paging. The UI is one-based, backend requests are zero-based.
//! An estimate is never used to reject a page. Opaque remote cursors are not page numbers.
use super::{Ui, egui, localize as l, theme};
use crate::catalog::paging::MAX_INDEX;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Total {
    Exact(u64),
    Estimate(u64),
    AtLeast(usize),
    Unknown,
}
impl Total {
    pub(crate) fn known(n: usize) -> Self {
        Self::Exact(n.max(1) as u64)
    }
    pub(crate) fn remote(index: usize, more: bool) -> Self {
        if more {
            Self::AtLeast(index + 2)
        } else {
            Self::known(index + 1)
        }
    }
    pub(crate) fn remote_page(index: usize, more: bool, empty: bool) -> Self {
        if index > 0 && empty {
            Self::Unknown
        } else {
            Self::remote(index, more)
        }
    }
    pub(super) fn rows(
        index: usize,
        size: usize,
        more: bool,
        counted: Option<u64>,
        estimate: Option<u64>,
    ) -> Self {
        if !more {
            return Self::known(index + 1);
        }
        let pages = |n: u64| n.div_ceil(size.max(1) as u64);
        let min = (index + 2) as u64;
        if let Some(n) = counted.map(pages).filter(|&n| n >= min) {
            Self::Exact(n)
        } else if let Some(n) = estimate.map(pages).filter(|&n| n >= min) {
            Self::Estimate(n)
        } else {
            Self::AtLeast(index + 2)
        }
    }
    pub(super) fn label(self, current: usize) -> String {
        let page = current + 1;
        match self {
            Self::Exact(n) => format!("{page} / {n}"),
            Self::Estimate(n) => format!("{page} / ≈{n}"),
            Self::AtLeast(n) => format!("{page} / ≥{n}"),
            Self::Unknown => format!("{page} / —"),
        }
    }
    fn index(self, value: &str) -> Option<usize> {
        if value.len() > 10 {
            return None;
        }
        let value = value.trim();
        if !value.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let n = value.parse::<usize>().ok()?.checked_sub(1)?;
        (n <= MAX_INDEX && !matches!(self,Self::Exact(p) if n as u64>=p)).then_some(n)
    }
}

#[derive(Default)]
pub(crate) struct Selection {
    pub page: Option<usize>,
    pub count: bool,
}

pub(crate) fn jump(ui: &mut Ui, current: usize, total: Total, allow_count: bool) -> Selection {
    select(ui, current, total, allow_count, None)
}

/// A sequential cursor can revisit cached pages without walking the remote stream.
pub(super) fn cached(
    ui: &mut Ui,
    current: usize,
    range: std::ops::RangeInclusive<usize>,
    more: bool,
) -> Option<usize> {
    let total = Total::remote(*range.end(), more);
    if range.start() == range.end() {
        use super::theme::Caption as _;
        ui.caption(total.label(current));
        return None;
    }
    select(ui, current, total, false, Some(range)).page
}

fn select(
    ui: &mut Ui,
    current: usize,
    total: Total,
    allow_count: bool,
    range: Option<std::ops::RangeInclusive<usize>>,
) -> Selection {
    let mut result = Selection::default();
    if total == Total::Exact(1) {
        use super::theme::Caption as _;
        ui.caption(total.label(current));
        return result;
    }
    let id = ui.id().with(("page", ui.next_auto_id(), current));
    let mut value = ui
        .data_mut(|d| d.remove_temp::<String>(id))
        .unwrap_or_else(|| (current + 1).to_string());
    let parse = |text: &str| {
        total
            .index(text)
            .filter(|n| range.as_ref().is_none_or(|r| r.contains(n)))
    };
    let suffix = match total {
        Total::Exact(n) => format!("/ {n}"),
        Total::Estimate(n) => format!("/ ≈{n}"),
        Total::AtLeast(n) => format!("/ ≥{n}"),
        Total::Unknown => "/ —".into(),
    };
    let colors = theme::colors(ui);
    let clickable = allow_count && !matches!(total, Total::Exact(_));
    let font = egui::FontId::proportional(theme::BODY);
    let width = ui
        .painter()
        .layout_no_wrap(suffix.clone(), font.clone(), colors.muted)
        .size()
        .x
        .ceil();
    let digits = suffix
        .chars()
        .filter(char::is_ascii_digit)
        .count()
        .max((current + 1).to_string().len())
        .max(value.len().min(10));
    let field = (digits as f32 * 9. + 16.).max(40.);
    let h = 26.;
    ui.allocate_ui_with_layout(
        egui::vec2(field + 5. + width, h),
        egui::Layout::left_to_right(egui::Align::Center),
        |ui| {
            ui.spacing_mut().item_spacing.x = 5.;
            ui.spacing_mut().interact_size.y = h;
            let invalid = parse(&value).is_none();
            let mut input = theme::entry(
                theme::line_edit(&mut value)
                    .id(id)
                    .font(font.clone())
                    .horizontal_align(egui::Align::Center)
                    .margin(egui::Margin::symmetric(5, 1))
                    .desired_width(field - 10.)
                    .min_size(egui::vec2(field, h))
                    // Preserve one overflow digit to reject truncated pastes.
                    .char_limit(11)
                    .text_color_opt(invalid.then_some(ui.visuals().error_fg_color)),
            )
            .show(ui);
            let hit = input.response;
            if hit.gained_focus() || hit.clicked() {
                input
                    .state
                    .cursor
                    .set_char_range(Some(egui::text::CCursorRange::two(
                        egui::text::CCursor::new(0),
                        egui::text::CCursor::new(value.chars().count()),
                    )));
                input.state.store(ui.ctx(), id);
            }
            // Single-line editors surrender focus on Enter. Never navigate on
            // blur (for instance, when a user presses an adjacent arrow).
            if hit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                if let Some(n) = parse(&value) {
                    result.page = (n != current).then_some(n);
                } else {
                    hit.request_focus();
                }
            }
            if hit.has_focus() {
                ui.data_mut(|d| d.insert_temp(id, value));
            }
            if let Some(r) = &range {
                hit.on_hover_text(format!(
                    "{} {}–{}",
                    l("已加载页"),
                    r.start() + 1,
                    r.end() + 1
                ));
            } else {
                hit.on_hover_text(l("跳转到页"));
            }
            let label = egui::RichText::new(suffix).font(font).color(if clickable {
                ui.visuals().hyperlink_color
            } else {
                colors.muted
            });
            let total_hit = ui.add(egui::Label::new(label).selectable(false).extend().sense(
                if clickable {
                    egui::Sense::click()
                } else {
                    egui::Sense::hover()
                },
            ));
            if clickable {
                result.count = total_hit
                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                    .on_hover_text(l("统计精确总数"))
                    .clicked();
            } else if matches!(total, Total::AtLeast(_) | Total::Estimate(_)) {
                total_hit.on_hover_text(l(if matches!(total, Total::Estimate(_)) {
                    "总页数为估算值"
                } else {
                    "已知的最少页数"
                }));
            }
        },
    );
    result
}

#[test]
fn pages_do_not_treat_estimates_as_bounds() {
    assert_eq!(
        Total::rows(4, 300, true, None, Some(2199)).label(4),
        "5 / ≈8"
    );
    assert_eq!(
        Total::rows(4, 300, true, Some(1900), None).label(4),
        "5 / 7"
    );
    assert_eq!(Total::rows(4, 300, true, None, Some(10)).label(4), "5 / ≥6");
    assert_eq!(
        Total::rows(4, 300, false, None, Some(99999)).label(4),
        "5 / 5"
    );
    for bad in [
        "",
        "-1",
        "0",
        "1.1",
        "+3",
        "4294967296",
        "x",
        "2 7",
        "00000000012",
    ] {
        assert_eq!(Total::AtLeast(2).index(bad), None);
    }
    assert_eq!(Total::Estimate(3).index("9"), Some(8));
    assert_eq!(Total::remote_page(8, false, true).label(8), "9 / —");
    assert_eq!(Total::remote_page(8, false, true).index("1"), Some(0));
    assert_eq!(Total::known(3).index("4"), None);
    assert_eq!(Total::known(3).index("3"), Some(2));
}

#[test]
fn selects_current_page_inline_and_only_commits_on_enter() -> Result<(), Box<dyn std::error::Error>>
{
    use super::ops_lab::{click, frame, scene};
    for key in [egui::Key::Escape, egui::Key::Enter] {
        let ctx = scene();
        let mut result = None;
        let mut draw = |ui: &mut Ui| {
            if let Some(n) = jump(ui, 1, Total::known(17), false).page {
                result = Some(n);
            }
        };
        click(&ctx, "2", &mut draw)?;
        assert!(!egui::Popup::is_any_open(&ctx));
        frame(&ctx, vec![egui::Event::Text("13".into())], &mut draw);
        frame(&ctx, vec![layout::press(key)], &mut draw);
        assert_eq!(result, (key == egui::Key::Enter).then_some(12));
    }
    Ok(())
}

#[cfg(test)]
mod layout;
