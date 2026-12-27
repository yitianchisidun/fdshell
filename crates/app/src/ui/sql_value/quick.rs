//! Cell-local shortcuts. Keep decimal digits and the original timestamp suffix intact.
use super::{BUTTON, Ui, egui, icon_button, l, secondary, vec2};

// JDBC returns uppercase names and may include precision. Keep the original
// metadata for display, normalizing only for editor choice and column sizing.
pub(in crate::ui) fn base_type(ty: &str) -> std::borrow::Cow<'_, str> {
    let ty = ty.trim();
    let base = ty.split_once('(').map_or(ty, |(s, _)| s.trim_end());
    let mut base = base;
    for suffix in [" zerofill", " unsigned", " signed"] {
        if let Some(n) = base.len().checked_sub(suffix.len())
            && base
                .get(n..)
                .is_some_and(|s| s.eq_ignore_ascii_case(suffix))
        {
            base = base[..n].trim_end();
        }
    }
    if ty
        .get(ty.len().saturating_sub(21)..)
        .is_some_and(|s| s.eq_ignore_ascii_case(" with local time zone"))
    {
        return "timestamp".into();
    }
    if ty
        .get(ty.len().saturating_sub(15)..)
        .is_some_and(|s| s.eq_ignore_ascii_case(" with time zone"))
    {
        return if base.eq_ignore_ascii_case("time")
            || base.eq_ignore_ascii_case("time with time zone")
        {
            "timetz".into()
        } else {
            "timestamptz".into()
        };
    }
    for (name, short) in [
        ("time without time zone", "time"),
        ("timestamp without time zone", "timestamp"),
    ] {
        if base.eq_ignore_ascii_case(name) {
            return short.into();
        }
    }
    if base.bytes().any(|c| c.is_ascii_uppercase()) {
        base.to_ascii_lowercase().into()
    } else {
        base.into()
    }
}
pub(in crate::ui) fn numeric(ty: &str) -> bool {
    matches!(
        base_type(ty).as_ref(),
        "int"
            | "integer"
            | "number"
            | "dec"
            | "real"
            | "double precision"
            | "smallint"
            | "bigint"
            | "tinyint"
            | "mediumint"
            | "serial"
            | "smallserial"
            | "bigserial"
            | "serial2"
            | "serial4"
            | "serial8"
            | "int1"
            | "int3"
            | "binary_float"
            | "binary_double"
            | "int2"
            | "int4"
            | "int8"
            | "decimal"
            | "numeric"
            | "double"
            | "float"
            | "float4"
            | "float8"
            | "year"
    )
}
pub(super) fn is_time(ty: &str) -> bool {
    matches!(
        base_type(ty).as_ref(),
        "date" | "time" | "timetz" | "datetime" | "timestamp" | "timestamptz"
    )
}
pub(in crate::ui) fn is_text(ty: &str) -> bool {
    matches!(
        base_type(ty).as_ref(),
        "text"
            | "clob"
            | "nclob"
            | "character"
            | "character varying"
            | "longvarchar"
            | "nchar"
            | "nvarchar"
            | "varchar2"
            | "nvarchar2"
            | "mediumtext"
            | "tinytext"
            | "longtext"
            | "char"
            | "varchar"
            | "bpchar"
            | "xml"
            | "json"
            | "jsonb"
            | "string"
            | ""
    )
}

// Add one unit to the integral part without converting BIGINT or DECIMAL to f64.
pub(super) fn step(s: &str, up: bool) -> Option<String> {
    let s = if s.is_empty() { "0" } else { s };
    let negative = s.starts_with('-');
    let unsigned = s.strip_prefix(['-', '+']).unwrap_or(s);
    let (whole, fraction) = unsigned.split_once('.').unwrap_or((unsigned, ""));
    if whole.is_empty()
        || !whole
            .bytes()
            .chain(fraction.bytes())
            .all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let whole = whole.trim_start_matches('0');
    let zero = whole.is_empty();
    let crosses = zero && negative == up;
    let add = negative != up;
    let mut digits = fraction.to_owned();
    let nonzero = digits.bytes().any(|b| b != b'0');
    if crosses && nonzero {
        let mut carry = 1;
        let mut result = Vec::with_capacity(digits.len());
        for b in digits.bytes().rev() {
            let next = b'9' - b + carry;
            result.push(b'0' + next % 10);
            carry = next / 10;
        }
        result.reverse();
        digits = String::from_utf8(result).ok()?;
    }
    let n = if crosses {
        if nonzero { "0" } else { "1" }.to_owned()
    } else {
        // Both the MySQL DECIMAL and PostgreSQL NUMERIC domains can exceed u128.
        let mut result = whole.as_bytes().to_vec();
        let mut carry = true;
        for b in result.iter_mut().rev() {
            if add && *b == b'9' {
                *b = b'0'
            } else if !add && *b == b'0' {
                *b = b'9'
            } else {
                *b = if add { *b + 1 } else { *b - 1 };
                carry = false;
                break;
            }
        }
        if carry {
            result.insert(0, b'1');
        }
        if result.len() > 1 && result.first() == Some(&b'0') {
            result.remove(0);
        }
        String::from_utf8(result).ok()?
    };
    let sign = if (negative != crosses) && (n != "0" || nonzero) {
        "-"
    } else {
        ""
    };
    Some(if digits.is_empty() {
        format!("{sign}{n}")
    } else {
        format!("{sign}{n}.{digits}")
    })
}

fn clock_parts(v: &str) -> Option<([u8; 3], &str)> {
    if v.is_empty() {
        return Some(([0; 3], ""));
    }
    let bytes = v.as_bytes();
    if bytes.get(2) != Some(&b':') {
        return None;
    }
    let h = v.get(..2)?.parse::<u8>().ok()?;
    let m = v.get(3..5)?.parse::<u8>().ok()?;
    let (s, tail) = if bytes.get(5) == Some(&b':') {
        (v.get(6..8)?.parse::<u8>().ok()?, v.get(8..)?)
    } else {
        (0, v.get(5..)?)
    };
    (h < 24
        && m < 60
        && s < 60
        && (tail.is_empty() || tail.trim_start().starts_with(['.', '+', '-', 'Z'])))
    .then_some(([h, m, s], tail))
}

fn precision(ty: &str, value: &str, declared: Option<u8>) -> usize {
    let explicit = ty
        .split_once('(')
        .and_then(|(_, s)| s.split_once(')'))
        .and_then(|(s, _)| s.trim().parse::<u8>().ok());
    declared
        .or(explicit)
        .map(usize::from)
        .unwrap_or_else(|| {
            value
                .split_once('.')
                .map_or(0, |(_, s)| s.bytes().take_while(u8::is_ascii_digit).count())
        })
        .min(9)
}

fn clock_value(ty: &str, t: &winsafe::SYSTEMTIME, scale: usize) -> String {
    let day = format!("{:04}-{:02}-{:02}", t.wYear, t.wMonth, t.wDay);
    if ty == "date" {
        return day;
    }
    let mut clock = format!("{:02}:{:02}:{:02}", t.wHour, t.wMinute, t.wSecond);
    if scale > 0 {
        clock.push('.');
        clock.push_str(&format!("{:03}000000", t.wMilliseconds)[..scale]);
    }
    if matches!(ty, "timetz" | "timestamptz") {
        clock.push_str("+00:00");
    }
    if matches!(ty, "time" | "timetz") {
        clock
    } else {
        format!("{day} {clock}")
    }
}

pub(super) fn time_picker(
    ui: &mut Ui,
    ty: &str,
    value: &str,
    info: Option<&crate::catalog::ColumnInfo>,
    null: Option<&mut bool>,
    space: f32,
) -> Option<String> {
    let scale = precision(ty, value, info.and_then(|i| i.time_precision));
    let kind = base_type(ty);
    let ty = kind.as_ref();
    let utc = info.is_some_and(|i| i.utc) || matches!(ty, "timetz" | "timestamptz");
    let now = if utc {
        winsafe::GetSystemTime()
    } else {
        winsafe::GetLocalTime()
    };
    let today = format!("{:04}-{:02}-{:02}", now.wYear, now.wMonth, now.wDay);
    let mut next = None;
    let date = value
        .get(..10)
        .filter(|v| v.as_bytes()[4] == b'-' && v.as_bytes()[7] == b'-')
        .unwrap_or(&today);
    let time_only = matches!(ty, "time" | "timetz");
    let time = if time_only {
        value
    } else {
        value.get(11..).unwrap_or("")
    };
    let zone = if utc && ty == "timestamp" { " UTC" } else { "" };
    let show_detail = ty != "date" && (scale > 0 || utc || time.len() > 8);
    let space = space - if show_detail { 21. } else { 0. };
    let blank = if time.is_empty() && ty != "date" {
        let mut midnight = now;
        midnight.wHour = 0;
        midnight.wMinute = 0;
        midnight.wSecond = 0;
        midnight.wMilliseconds = 0;
        Some(clock_value(
            if matches!(ty, "timetz" | "timestamptz") {
                "timetz"
            } else {
                "time"
            },
            &midnight,
            scale,
        ))
    } else {
        None
    };
    let time = blank.as_deref().unwrap_or(time);
    let expanded =
        ty != "date" && space >= if time_only { 96. } else { 334. } && ui.available_width() >= 250.;
    if !time_only {
        if let Some(chosen) = calendar(ui, value, &today, space - if expanded { 44. } else { 0. }) {
            next = Some(if ty == "date" {
                chosen
            } else {
                format!("{chosen} {time}")
            });
        }
        ui.separator();
    }
    if show_detail {
        let label = egui::RichText::new(format!("{time}{zone}"))
            .monospace()
            .size(12.);
        ui.add_sized(
            [ui.available_width(), 17.],
            egui::Label::new(label).truncate(),
        );
    }
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 3.;
        ui.spacing_mut().interact_size = vec2(30., 26.);
        if ty != "date" {
            let mut parts = clock_parts(time);
            if let Some((ref mut digits, suffix)) = parts {
                if super::theme::time_columns(ui, digits, expanded) {
                    let [h, m, s] = *digits;
                    let t = format!("{h:02}:{m:02}:{s:02}{suffix}");
                    next = Some(if time_only { t } else { format!("{date} {t}") });
                }
            } else {
                // Extended MySQL durations and partially typed times stay editable
                // as entered. Never coerce an out-of-day value into a clock.
                ui.add_sized(
                    [116., 26.],
                    egui::Label::new(egui::RichText::new(time).monospace()).truncate(),
                );
            }
        }
        if ui
            .with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let now = secondary(ui, l(if ty == "date" { "今天" } else { "现在" }));
                if let Some(null) = null
                    && crate::ui::theme::option(ui, *null, "NULL").clicked()
                {
                    *null = !*null;
                }
                now
            })
            .inner
        {
            next = Some(clock_value(ty, &now, scale));
        }
    });
    next
}
fn calendar(ui: &mut Ui, value: &str, today: &str, space: f32) -> Option<String> {
    let key = ui.id().with(("month", value.get(..7)));
    let parse = |v: &str| -> Option<(i32, i32)> {
        let y = v.get(..4)?.parse().ok()?;
        let m = v.get(5..7)?.parse().ok()?;
        ((1..=9999).contains(&y) && (1..=12).contains(&m)).then_some((y, m))
    };
    let (y, m) = ui
        .data(|d| d.get_temp(key))
        .or_else(|| parse(value))
        .or_else(|| parse(today))?;
    let mut chosen = None;
    let palette = super::theme::colors(ui);
    let width = ui.available_width();
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 4.;
        ui.spacing_mut().interact_size.y = 28.;
        let mut year = y;
        let mut month = m;
        for (n, digits, max) in [(&mut year, 4, 9999), (&mut month, 2, 12)] {
            if digits == 2 {
                ui.label("/");
            }
            ui.spacing_mut().interact_size.x = if digits == 4 { 54. } else { 36. };
            ui.spacing_mut().text_edit_width = ui.spacing().interact_size.x - 14.;
            ui.add(crate::ui::theme::number(
                egui::DragValue::new(n)
                    .speed(0.08)
                    .range(1..=max)
                    .update_while_editing(false)
                    .custom_formatter(move |n, _| format!("{:0digits$}", n as i32)),
            ))
            .on_hover_text(l(if digits == 4 {
                "切换年份"
            } else {
                "切换月份"
            }));
        }
        let mut move_by = 0;
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            for (icon, step) in [
                ("next-year", 12),
                ("next-page", 1),
                ("prev-page", -1),
                ("prev-year", -12),
            ] {
                let text = l(if step == 12 || step == -12 {
                    "切换年份"
                } else {
                    "切换月份"
                });
                if icon_button(ui, icon, text, BUTTON).clicked() {
                    move_by = step;
                }
            }
        });
        if (year, month) != (y, m) || move_by != 0 {
            let next = (year * 12 + month - 1 + move_by).clamp(12, 119999);
            ui.data_mut(|d| d.insert_temp(key, (next / 12, next % 12 + 1)));
            ui.ctx().request_repaint();
        }
    });
    let leap = y % 4 == 0 && (y % 100 != 0 || y % 400 == 0);
    let days = [
        31,
        28 + i32::from(leap),
        31,
        30,
        31,
        30,
        31,
        31,
        30,
        31,
        30,
        31,
    ];
    let a = y - 1;
    let first =
        (a * 365 + a / 4 - a / 100 + a / 400 + days[..m as usize - 1].iter().sum::<i32>()) % 7;
    let pitch = width / 7.;
    let rows = (first + days[m as usize - 1] + 6) / 7;
    // Popup.available_height reflects its previous frame. Use the anchor's
    // viewport budget instead, including the month bar, weekdays and time row.
    let height = ((space - 102.) / rows as f32).clamp(20., 28.);
    let (rect, _) = ui.allocate_exact_size(
        vec2(width, 21. + height * rows as f32),
        egui::Sense::hover(),
    );
    for (i, weekday) in ["一", "二", "三", "四", "五", "六", "日"]
        .iter()
        .enumerate()
    {
        let center = rect.min + vec2((i as f32 + 0.5) * pitch, 10.);
        ui.painter().text(
            center,
            egui::Align2::CENTER_CENTER,
            weekday,
            egui::FontId::proportional(12.),
            palette.muted,
        );
    }
    for day in 1..=days[m as usize - 1] {
        let index = first + day - 1;
        let tile = egui::Rect::from_min_size(
            rect.min
                + vec2(
                    (index % 7) as f32 * pitch,
                    21. + (index / 7) as f32 * height,
                ),
            vec2(pitch, height),
        )
        .shrink(1.);
        let hit = ui
            .interact(tile, key.with(day), egui::Sense::click())
            .on_hover_cursor(egui::CursorIcon::PointingHand);
        let date = format!("{y:04}-{m:02}-{day:02}");
        let selected = value.starts_with(&date);
        let radius = tile.height().min(tile.width()) * 0.5;
        let mark = egui::Rect::from_center_size(tile.center(), vec2(radius * 2., radius * 2.));
        if selected {
            ui.painter()
                .circle_filled(tile.center(), radius, palette.picked);
            if hit.has_focus() {
                super::theme::focus(ui, mark, radius);
            }
        } else {
            super::theme::surface(ui, mark, &hit, None, false, radius);
        }
        hit.widget_info(|| {
            egui::WidgetInfo::selected(
                egui::WidgetType::SelectableLabel,
                hit.enabled(),
                selected,
                &date,
            )
        });
        ui.painter().text(
            tile.center(),
            egui::Align2::CENTER_CENTER,
            day.to_string(),
            egui::FontId::proportional(13.),
            if selected || date == today {
                palette.primary
            } else if index % 7 >= 5 {
                palette.muted
            } else {
                palette.ink
            },
        );
        if hit.clicked() {
            chosen = Some(date);
        }
    }
    chosen
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn clock_preserves_zone_precision_and_extended_durations() {
        assert_eq!(
            clock_parts("23:59:58.004560+05:30"),
            Some(([23, 59, 58], ".004560+05:30"))
        );
        assert_eq!(clock_parts("08:12-02"), Some(([8, 12, 0], "-02")));
        for s in [
            "-12:32:00",
            "123:15:15",
            "24:00:00",
            "21:66:02",
            "1:2",
            "11:34:11abc",
        ] {
            assert!(clock_parts(s).is_none(), "{s}");
        }
        assert!(is_time("TIMESTAMP WITHOUT TIME ZONE"));
        assert!(is_time("TIME(6) WITH TIME ZONE"));
    }
    #[test]
    fn calendar_never_sizes_itself_from_the_previous_frame() {
        let ctx = egui::Context::default();
        crate::apply_mono(&ctx, crate::desktop_fonts(), Default::default());
        for value in ["2026-09-27", "2026-08-31", "2024-02-29"] {
            let mut last = None;
            for available in [600., 230., 210., 290.] {
                let _ = ctx.run(Default::default(), |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        let mut u = ui.new_child(egui::UiBuilder::new().max_rect(
                            egui::Rect::from_min_size(ui.cursor().min, vec2(256., available)),
                        ));
                        super::calendar(&mut u, value, "2026-12-19", 360.);
                        let h = u.min_rect().height();
                        if let Some(prev) = last {
                            assert_eq!(prev, h);
                        }
                        last = Some(h);
                    });
                });
            }
        }
    }
    #[test]
    fn time_values_match_column_scale_and_preserve_zone() {
        let mut t = winsafe::GetLocalTime();
        t.wYear = 2026;
        t.wMonth = 12;
        t.wDay = 27;
        t.wHour = 14;
        t.wMinute = 46;
        t.wSecond = 4;
        t.wMilliseconds = 7;
        assert_eq!(clock_value("datetime", &t, 3), "2026-12-27 14:46:04.007");
        assert_eq!(clock_value("timestamp", &t, 0), "2026-12-27 14:46:04");
        assert_eq!(clock_value("time", &t, 6), "14:46:04.007000");
        assert_eq!(
            clock_value("timestamptz", &t, 9),
            "2026-12-27 14:46:04.007000000+00:00"
        );
        assert_eq!(precision("datetime", "2026-05-22 09:12:25.000", None), 3);
        assert_eq!(precision("TIME(5) WITH TIME ZONE", "", None), 5);
        assert_eq!(precision("datetime", "01:00:00.1", Some(0)), 0);
        assert_eq!(
            step(&"9".repeat(65), true),
            Some(format!("1{}", "0".repeat(65)))
        );
        assert_eq!(
            step("-100000.000001", true).as_deref(),
            Some("-99999.000001")
        );
    }
    #[test]
    fn controls_follow_column_types() {
        for ty in [
            "timestamp",
            "date",
            "timestamptz",
            "time",
            "datetime",
            "DATETIME(6)",
            "TIMESTAMP(6) WITH TIME ZONE",
            "TIME WITH TIME ZONE",
        ] {
            assert!(is_time(ty) && !is_text(ty));
        }
        for ty in [
            "int8",
            "bigint",
            "double",
            "numeric",
            "NUMBER(38,0)",
            "INT",
            "INTEGER",
            "REAL",
            "DEC(12,2)",
            "BIGINT UNSIGNED",
            "INT UNSIGNED ZEROFILL",
            "BINARY_DOUBLE",
        ] {
            assert!(numeric(ty) && !is_text(ty));
        }
        assert!(is_text("varchar") && is_text("jsonb"));
        assert!(is_text("VARCHAR2(1024)") && is_text("CLOB") && !is_text("BLOB"));
        for (old, up, new) in [
            ("18446744073709551614", true, "18446744073709551615"),
            ("0.2510", false, "-0.7490"),
            ("-0.10", true, "0.90"),
            ("-1.000", true, "0.000"),
            ("0", false, "-1"),
        ] {
            assert_eq!(step(old, up).as_deref(), Some(new));
        }
    }
}

#[cfg(test)]
mod capture {
    use super::*;

    #[test]
    fn clock_scroll_and_drag_preserve_column_boundaries() {
        let ctx = egui::Context::default();
        super::super::theme::install(&ctx);
        let mut values = [23, 59, 58];
        let mut rect = egui::Rect::NOTHING;
        for i in 0..9 {
            let origin = rect.center() + vec2(0., 22.);
            let pos = if i < 2 {
                egui::pos2(0., 0.)
            } else if i >= 6 {
                rect.center() - vec2(46., 0.)
            } else if i >= 3 {
                origin - vec2(0., 23.)
            } else {
                origin
            };
            let mut events = vec![egui::Event::PointerMoved(pos)];
            if matches!(i, 2 | 4) {
                events.push(egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: i == 2,
                    modifiers: egui::Modifiers::NONE,
                });
            }
            if i == 6 {
                events.push(egui::Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta: vec2(0., -30.),
                    modifiers: egui::Modifiers::NONE,
                });
            }
            let _ = ctx.run(
                egui::RawInput {
                    events,
                    time: Some(f64::from(i) / 60.),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        rect = egui::Rect::from_min_size(ui.cursor().min, vec2(138., 70.));
                        crate::ui::theme::time_columns(ui, &mut values, true);
                    });
                },
            );
            if i == 5 {
                assert_eq!(values, [23, 0, 58]);
            }
        }
        assert_eq!(values, [0, 0, 58]);
    }

    #[test]
    #[ignore = "Desktop date picker at physical DPI"]
    fn calendar_capture() -> Result<(), Box<dyn std::error::Error>> {
        let root = std::path::PathBuf::from(std::env::var("FDSHELL_GLASS_PATH")?);
        let rt = tokio::runtime::Runtime::new()?;
        for (mode, scheme) in [("light", egui::Theme::Light), ("dark", egui::Theme::Dark)] {
            let ctx = egui::Context::default();
            crate::apply_mono(&ctx, crate::desktop_fonts(), Default::default());
            crate::ui::theme::install(&ctx);
            crate::ui::theme::glass::set_enabled(&ctx, true);
            ctx.set_theme(scheme);
            let mut cap = crate::ui::test_frame::Capture::new(&rt, &ctx)?;
            for scale in [100, 125, 150, 175, 200] {
                for (kind, ty, space) in [
                    ("calendar", "timestamp", 410.),
                    ("compact", "datetime", 242.),
                    ("day", "DATE", 340.),
                    ("time", "timetz", 150.),
                ] {
                    let mut previous = egui::Rect::NOTHING;
                    for i in 0..4 {
                        let mut raw = egui::RawInput {
                            screen_rect: Some(egui::Rect::from_min_size(
                                egui::Pos2::ZERO,
                                vec2(336., space + 40.),
                            )),
                            ..Default::default()
                        };
                        raw.viewports
                            .entry(egui::ViewportId::ROOT)
                            .or_default()
                            .native_pixels_per_point = Some(scale as f32 / 100.);
                        let mut size = egui::Rect::NOTHING;
                        let out = ctx.run(raw, |ctx| {
                            egui::CentralPanel::default().show(ctx, |ui| {
                                let mut popup = ui.new_child(egui::UiBuilder::new().max_rect(
                                    egui::Rect::from_min_size(
                                        egui::pos2(32., 15.),
                                        vec2(272., space),
                                    ),
                                ));
                                let mut empty = false;
                                size = crate::ui::theme::popup(&popup)
                                    .inner_margin(8)
                                    .show(&mut popup, |ui| {
                                        ui.set_width(256.);
                                        ui.spacing_mut().item_spacing = vec2(4., 4.);
                                        let text = if kind == "time" {
                                            "23:59:59+08:00"
                                        } else {
                                            "2026-08-31 02:49:58.215+08:00"
                                        };
                                        assert!(
                                            time_picker(
                                                ui,
                                                ty,
                                                text,
                                                None,
                                                Some(&mut empty),
                                                space
                                            )
                                            .is_none()
                                        );
                                    })
                                    .response
                                    .rect;
                            });
                        });
                        if i > 1 {
                            assert_eq!(size, previous);
                        }
                        previous = size;
                        assert!(
                            size.width() <= 275. && size.bottom() <= space + 39.,
                            "{mode} {scale} {kind} {size:?}"
                        );
                        let path = root.join(format!("date-{mode}-{scale}-{kind}.png"));
                        cap.push(&ctx, &out, (i == 3).then_some(path.as_path()))?;
                    }
                }
            }
        }
        Ok(())
    }
}
