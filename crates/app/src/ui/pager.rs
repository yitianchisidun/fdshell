//! Shared numeric paging. The UI is one-based, backend requests are zero-based.
//! An estimate is never used to reject a page. Opaque remote cursors are not page numbers.
use super::controls::{Role, action_width};
use super::{Ui, egui, localize as l, theme};
use crate::catalog::paging::MAX_INDEX;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Total {
    Exact(u64),
    Estimate(u64),
    AtLeast(usize),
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

const WIDTH: f32 = 216.;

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
    let anchor = ui
        .add(super::plain(total.label(current)))
        .on_hover_text(l("跳转到页"));
    let id = anchor.id.with(("page", current));
    let width = WIDTH;
    theme::anchored_panel(ui, egui::Popup::menu(&anchor), anchor.rect, width).show(|ui| {
        let mut value = if anchor.clicked() {
            String::new()
        } else {
            ui.data_mut(|d| d.remove_temp::<String>(id))
                .unwrap_or_default()
        };
        theme::panel_body(ui, width);
        ui.label(super::bold(l("跳转到页"), theme::BODY));
        theme::control_row(ui, |ui| {
            // Allocate the complete editor, including its internal margins,
            // after reserving the actual translated label and button padding.
            let go = l("跳转");
            let field = ui.available_width()
                - ui.spacing().item_spacing.x
                - action_width(ui, go, Role::Primary);
            let input = ui.add_sized(
                [field, theme::CONTROL],
                theme::entry(
                    theme::line_edit(&mut value)
                        // Keep one excess digit so a long paste cannot jump to its prefix.
                        .char_limit(11)
                        .hint_text((current + 1).to_string()),
                ),
            );
            if anchor.clicked() || ui.is_sizing_pass() {
                input.request_focus();
            }
            let target = total
                .index(&value)
                .filter(|n| *n != current && range.as_ref().is_none_or(|r| r.contains(n)));
            let enter = input.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            if ui
                .add_enabled_ui(target.is_some(), |ui| super::primary(ui, go))
                .inner
                || enter
            {
                if let Some(index) = target {
                    result.page = Some(index);
                    ui.close();
                } else {
                    input.request_focus();
                }
            }
        });
        if let Some(range) = range {
            ui.weak(format!(
                "{} {}–{}",
                l("已加载页"),
                range.start() + 1,
                range.end() + 1
            ));
        } else if !matches!(total, Total::Exact(_)) {
            ui.weak(l(if matches!(total, Total::Estimate(_)) {
                "总页数为估算值"
            } else {
                "已知的最少页数"
            }));
        }
        if allow_count
            && ui
                .add_sized(
                    [ui.available_width(), theme::CONTROL],
                    super::plain(l("统计精确总数")).tint(theme::colors(ui).side),
                )
                .clicked()
        {
            result.count = true;
            ui.close();
        }
        ui.data_mut(|d| d.insert_temp(id, value));
    });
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
    assert_eq!(Total::known(3).index("4"), None);
    assert_eq!(Total::known(3).index("3"), Some(2));
}

#[test]
fn accepts_page_number_by_enter_and_click() -> Result<(), Box<dyn std::error::Error>> {
    use super::ops_lab::{click, frame, scene};
    for enter in [false, true] {
        let ctx = scene();
        let mut result = None;
        let mut draw = |ui: &mut Ui| {
            if let Some(n) = jump(ui, 0, Total::known(17), false).page {
                result = Some(n);
            }
        };
        click(&ctx, "1 / 17", &mut draw)?;
        frame(&ctx, vec![], &mut draw);
        frame(&ctx, vec![egui::Event::Text("13".into())], &mut draw);
        if enter {
            frame(
                &ctx,
                vec![egui::Event::Key {
                    key: egui::Key::Enter,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: Default::default(),
                }],
                &mut draw,
            );
        } else {
            click(&ctx, l("跳转"), &mut draw)?;
        }
        assert_eq!(result, Some(12), "enter {enter}");
    }
    Ok(())
}

#[cfg(test)]
mod layout;
