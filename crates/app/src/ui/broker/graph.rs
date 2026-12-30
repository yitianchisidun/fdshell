//! Bounded numeric history. Use arrival time when it is unambiguous,
//! otherwise space messages by position and label them by sequence number.
use super::*;
use crate::ui::local_time;
use egui::{Align2, FontId, Rect, Sense, Stroke, pos2};

fn delta(n: f64) -> String {
    if n == 0. {
        return "0".into();
    }
    if n.abs() < 0.000001 || n.abs() > 1e12 {
        return format!("{n:+.5e}");
    }
    format!("{n:+.6}")
        .trim_end_matches('0')
        .trim_end_matches('.')
        .to_owned()
}
fn axis(v: f64, range: f64) -> String {
    if v == 0. {
        return "0".into();
    }
    if v.abs() < 0.0001 {
        return format!("{v:.3e}");
    }
    let places = if range == 0. {
        6
    } else {
        (3. - range.log10().floor()).clamp(2., 13.) as usize
    };
    format!("{v:.places$}")
        .trim_end_matches('0')
        .trim_end_matches('.')
        .to_owned()
}
fn csv(rows: &[trend::Sample], paths: &[String]) -> String {
    let mut out = String::from("message_id,timestamp_ms");
    for path in paths {
        out.push(',');
        // Keep JSON Pointer names unambiguous, even with commas and quotes.
        crate::query::exchange::csv(if path.is_empty() { "$" } else { path }, &mut out);
    }
    for r in rows {
        out.push_str(&format!("\r\n{},{}", r.seq, r.time));
        for v in &r.values[..paths.len()] {
            out.push(',');
            if let Some(value) = v {
                out.push_str(&value.to_string());
            }
        }
    }
    out
}

fn bounds(rows: &[trend::Sample], series: std::ops::Range<usize>) -> Option<(f64, f64)> {
    let mut points = rows
        .iter()
        .flat_map(|row| row.values[series.clone()].iter().flatten().copied());
    let first = points.next()?;
    Some(points.fold((first, first), |(lo, hi), v| (lo.min(v), hi.max(v))))
}

fn summary(ui: &mut Ui, rows: &[trend::Sample], (lo, hi): (f64, f64)) {
    let mut values = rows.iter().filter_map(|r| r.values[0].map(|v| (r.seq, v)));
    let Some((seq, first)) = values.next() else {
        return;
    };
    let mut last = (seq, first);
    let mut sum = first;
    let mut count = 1;
    for pair in values {
        last = pair;
        sum += pair.1;
        count += 1;
    }
    let items = [
        (l("最近一次取值"), last.1.to_string()),
        (
            l("首尾变化"),
            if count > 1 {
                delta(last.1 - first)
            } else {
                "—".into()
            },
        ),
        (l("样本数"), count.to_string()),
        (l("最小值"), lo.to_string()),
        (l("最大值"), hi.to_string()),
        (l("平均值"), axis(sum / count as f64, hi - lo)),
    ];
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 16.;
        for (i, (name, value)) in items.into_iter().enumerate() {
            let p = theme::colors(ui);
            let mut job = egui::text::LayoutJob::default();
            job.append(
                name,
                0.,
                egui::TextFormat::simple(FontId::proportional(12.), p.muted),
            );
            job.append(
                &value,
                6.,
                egui::TextFormat::simple(FontId::proportional(13.), p.ink),
            );
            let hit = ui.add(egui::Label::new(job).extend());
            if i == 0 {
                hit.on_hover_text(format!("#{}", last.0));
            }
        }
    });
}

pub(super) fn draw(
    ui: &mut Ui,
    height: f32,
    rows: &[trend::Sample],
    paths: &[String],
    overlay: bool,
    selected: u64,
) {
    let Some((lo, hi)) = bounds(rows, 0..paths.len()) else {
        ui.weak(l("需要数值样本"));
        return;
    };
    let top = ui.cursor().top();
    let count = paths.len();
    if count == 1 {
        summary(ui, rows, (lo, hi));
    }
    let end = rows.len() - 1;
    if end == 0 {
        ui.monospace(format!(
            "#{}   {}",
            rows[0].seq,
            local_time::format(rows[0].time, true, true)
        ));
        if count > 1 {
            for (i, path) in paths.iter().enumerate() {
                ui.monospace(format!(
                    "{}   {}",
                    trend::label(path),
                    rows[0].values[i].map_or("—".into(), |v| v.to_string())
                ));
            }
        }
        ui.weak(l("需要数值样本"));
        return;
    }
    let p = theme::colors(ui);
    let colors = [p.blue, p.success, p.rose, p.word];
    let font = FontId::monospace(11.5);
    let groups = if overlay { 1 } else { count };
    let width = ui.available_width();
    let legend_h = if count == 1 { 0. } else { 24. };
    let chart_h = ((height - (ui.cursor().top() - top) - 55. - legend_h * count as f32)
        / groups as f32)
        .max(if groups > 1 { 76. } else { 112. });
    let steps = if chart_h > 168. { 4 } else { 2 };
    let mut left = 0_f32;
    let panels: Vec<_> = (0..groups)
        .map(|i| {
            let range = if overlay { 0..count } else { i..i + 1 };
            let (low, high) = bounds(rows, range.clone()).unwrap_or((0., 0.));
            let span = high - low;
            let ticks: Vec<_> = (0..=steps)
                .filter(|i| span > 0. || i * 2 == steps)
                .map(|i| {
                    let fraction = i as f64 / steps as f64;
                    let v = if i == steps {
                        high
                    } else {
                        low + fraction * span
                    };
                    let g = ui
                        .painter()
                        .layout_no_wrap(axis(v, span), font.clone(), p.muted);
                    left = left.max(g.size().x + 12.);
                    (fraction as f32, g)
                })
                .collect();
            (range, low, span, ticks)
        })
        .collect();
    left = left.min(width * 0.47);
    if width - left < 50. {
        return;
    }
    let height = groups as f32 * chart_h + legend_h * count as f32 + 21.;
    let (rect, hit) = ui.allocate_exact_size(vec2(width, height), Sense::hover());
    let painter = ui.painter_at(rect);
    let time = rows.windows(2).all(|w| w[0].time < w[1].time)
        && rows[end].time - rows[0].time < 86400000
        && local_time::format(rows[0].time, false, true) != "—";
    let xs: Vec<_> = rows
        .iter()
        .enumerate()
        .map(|(i, r)| {
            let f = if time {
                (r.time - rows[0].time) as f32 / (rows[end].time - rows[0].time) as f32
            } else {
                i as f32 / end as f32
            };
            rect.left() + left + f * (width - left - 10.)
        })
        .collect();
    let index = hit
        .hover_pos()
        .filter(|pos| pos.x >= xs[0] - 6.)
        .and_then(|pos| {
            xs.iter()
                .enumerate()
                .min_by(|(_, a), (_, b)| (*a - pos.x).abs().total_cmp(&(*b - pos.x).abs()))
                .map(|(i, _)| i)
        })
        .unwrap_or_else(|| rows.iter().position(|r| r.seq == selected).unwrap_or(end));
    let sample = &rows[index];
    let mut y = rect.top();
    for (range, low, span, ticks) in panels {
        if count > 1 {
            for i in range.clone() {
                let row = Rect::from_min_size(pos2(rect.left(), y), vec2(width, legend_h));
                painter.circle_filled(row.left_center() + vec2(6., 0.), 4., colors[i]);
                let value = sample.values[i].map_or("—".into(), |v| v.to_string());
                let value_rect = painter.text(
                    row.right_center() - vec2(6., 0.),
                    Align2::RIGHT_CENTER,
                    value,
                    FontId::monospace(13.),
                    p.ink,
                );
                let name = trend::label(&paths[i]);
                let clipped = crate::ui::cells::cell(
                    ui,
                    row.with_min_x(row.left() + 14.)
                        .with_max_x(value_rect.left() - 6.),
                    name,
                    true,
                    p.ink,
                    false,
                );
                if clipped && hit.hover_pos().is_some_and(|p| row.contains(p)) {
                    hit.clone().on_hover_text(name);
                }
                y += legend_h;
            }
        }
        let plot = Rect::from_min_max(pos2(xs[0], y + 11.), pos2(xs[end], y + chart_h - 11.));
        y += chart_h;
        for (frac, label) in ticks {
            let y = plot.bottom() - plot.height() * frac;
            painter.hline(plot.x_range(), y, Stroke::new(1_f32, p.line));
            painter.galley(
                pos2(plot.left() - 10. - label.size().x, y - label.size().y * 0.5),
                label,
                p.muted,
            );
        }
        painter.vline(
            xs[index],
            plot.y_range(),
            Stroke::new(1_f32, p.muted.gamma_multiply(0.55)),
        );
        for i in range {
            let mut prev = None;
            for (j, r) in rows.iter().enumerate() {
                let Some(value) = r.values[i] else {
                    prev = None;
                    continue;
                };
                let frac = if span == 0. {
                    0.5
                } else {
                    ((value - low) / span) as f32
                };
                let point = pos2(xs[j], plot.bottom() - plot.height() * frac);
                if let Some(before) = prev {
                    painter.line_segment([before, point], Stroke::new(1.85_f32, colors[i]));
                }
                if j == index {
                    painter.circle_filled(point, 6., p.bg);
                    painter.circle_filled(point, 4., colors[i]);
                } else {
                    painter.circle_filled(
                        point,
                        if rows.len() <= 24 { 2.75 } else { 1.6 },
                        colors[i],
                    );
                }
                prev = Some(point);
            }
        }
    }
    let ms = time
        && (rows[end].time - rows[0].time < 6000
            || rows
                .windows(2)
                .any(|w| w[0].time / 1000 == w[1].time / 1000));
    let tick = |i: usize| {
        if time {
            local_time::format(rows[i].time, false, ms)
        } else {
            format!("#{}", rows[i].seq)
        }
    };
    let w = |s: String| painter.layout_no_wrap(s, font.clone(), p.muted).size().x;
    let mut right = xs[0] + w(tick(0)) + 12.;
    let limit = xs[end] - w(tick(end)) - 12.;
    for (i, &x) in xs.iter().enumerate() {
        let align = if i == 0 {
            Align2::LEFT_TOP
        } else if i == end {
            Align2::RIGHT_TOP
        } else {
            Align2::CENTER_TOP
        };
        if i == 0 && right <= limit + 12. || i == end || x - 42. > right && x + 42. < limit {
            painter.text(pos2(x, y), align, tick(i), font.clone(), p.muted);
            if i > 0 {
                right = x + 52.;
            }
        }
    }
    let mut info = format!(
        "#{}  {}",
        sample.seq,
        local_time::format(sample.time, !time, true)
    );
    if count == 1 {
        if let Some(v) = sample.values[0] {
            info.push_str(&format!("  {v}"));
            if index > 0
                && let Some(prev) = rows[index - 1].values[0]
            {
                info.push_str(&format!("  {} {}", l("较上一条"), delta(v - prev)));
            }
        } else {
            info.push_str("    —");
        }
    }
    ui.horizontal(|ui| {
        let width =
            (ui.available_width() - crate::ui::TOOL_BUTTON.x - ui.spacing().item_spacing.x).max(1.);
        ui.allocate_ui_with_layout(
            vec2(width, 28.),
            egui::Layout::left_to_right(egui::Align::Center),
            |ui| {
                ui.set_width(width);
                ui.add(
                    egui::Label::new(egui::RichText::new(&info).monospace().size(12.)).truncate(),
                )
                .on_hover_text(&info);
            },
        );
        crate::ui::controls::copy_result(ui, l("复制趋势数据为 CSV"), || csv(rows, paths));
    });
}

#[test]
fn trend_tick_precision() {
    assert_eq!(axis(51193560., 5.), "51193560");
    assert_eq!(axis(-1.25, 0.1), "-1.25");
    assert_eq!(axis(51193560.25, 1.), "51193560.25");
    assert_eq!(delta(0.3 - 0.2), "+0.1");
    assert_eq!(delta(0.), "0");
}

#[test]
fn trend_csv_preserves_missing_and_escaped_fields() {
    let rows = [trend::Sample {
        seq: 1,
        time: 1000,
        values: [Some(-7.), None, Some(0.), None],
    }];
    assert_eq!(
        csv(&rows, &["/a,b".into(), "/a\"b".into(), "/=cmd".into()]),
        "message_id,timestamp_ms,\"/a,b\",\"/a\"\"b\",\"/=cmd\"\r\n1,1000,-7,,0"
    );
}
