//! Full wire values stay separate from formatted, virtualized message bodies.
use super::*;
use egui::{Align2, FontId, Rect, TextFormat, pos2, text::LayoutJob};
use std::{borrow::Cow, cell::RefCell};

pub(super) enum Change {
    None,
    Selected,
    Removed(u64),
}

// Repainting a hovered button or stepping through a message must not rescan
// the whole history. Keep one bounded index per tab. No message bodies are
// retained, and a new sequence invalidates it even after a front eviction.
#[derive(Default)]
pub(super) struct Layout {
    stamp: Option<(u64, Option<u64>, Option<bool>)>,
    topic: Topic,
    field: scope::SearchField,
    query: String,
    pub(super) counts: [usize; 2],
    pub(super) indices: Vec<usize>,
    pub(super) offsets: Vec<f32>,
    columns: usize,
    gap: f32,
}
impl Layout {
    pub(super) fn matches(&self, h: &History) -> bool {
        self.stamp == Some((h.revision, h.paused, h.direction))
            && self.topic == h.scope
            && self.field == h.search_field
            && self.query == h.search
    }
}

impl History {
    pub(super) fn layout_rows(&mut self, metrics: &Metrics, gap: f32) {
        if !self.layout.matches(self) {
            let mut layout = std::mem::take(&mut self.layout);
            layout.stamp = Some((self.revision, self.paused, self.direction));
            layout.field = self.search_field;
            layout.query.clone_from(&self.search);
            if layout.topic != self.scope {
                layout.topic.clone_from(&self.scope);
            }
            layout.counts = [0, 0];
            layout.indices.clear();
            layout.offsets.clear();
            for (i, r) in self.rows.iter().enumerate() {
                if self.in_scope(r) {
                    layout.counts[usize::from(r.out)] += 1;
                    if self.direction.is_none_or(|out| r.out == out) {
                        layout.indices.push(i);
                    }
                }
            }
            self.layout = layout;
        }
        let layout = &mut self.layout;
        if layout.offsets.is_empty() || layout.columns != metrics.columns || layout.gap != gap {
            layout.columns = metrics.columns;
            layout.gap = gap;
            layout.offsets.clear();
            layout.offsets.push(0.);
            let mut total = 0.;
            for &i in &layout.indices {
                total += self.rows[i].preview.height(metrics) + gap;
                layout.offsets.push(total);
            }
        }
    }
}

#[test]
fn message_layout_tracks_filter_wrap_pause_and_eviction() {
    let mut h = History::default();
    let mut m = Metrics {
        columns: 80,
        size: 34.,
        gutter: 43.,
        limit: 600.,
    };
    let msg = |s: &str| Message {
        topic: s.into(),
        body: b"abcdefghij".to_vec(),
        ..Default::default()
    };
    h.push(msg("a"), false);
    h.push(msg("b"), true);
    h.layout_rows(&m, 4.);
    assert_eq!(h.layout.offsets, [0., 66., 132.]);
    h.direction = Some(true);
    h.layout_rows(&m, 4.);
    assert_eq!(h.layout.indices, [1]);
    assert_eq!(h.counts(), [1, 1]);
    m.columns = 5;
    h.layout_rows(&m, 2.);
    assert_eq!(h.layout.offsets, [0., 84.]);
    h.paused = Some(1);
    h.layout_rows(&m, 2.);
    assert_eq!(h.layout.offsets, [0.]);
    assert_eq!(h.counts(), [1, 0]);
    h.paused = None;
    h.direction = None;
    h.scope = Topic::Exact("b".into());
    h.layout_rows(&m, 2.);
    assert_eq!(h.layout.indices, [1]);
    h.search = "j".into();
    h.search_field = scope::SearchField::Key;
    h.layout_rows(&m, 2.);
    assert!(h.layout.indices.is_empty());
    h.search.clear();
    h.clear_visible();
    h.scope = Topic::All;
    for _ in 1..5000 {
        h.push(msg("c"), true);
    }
    h.layout_rows(&m, 2.);
    assert_eq!(h.counts(), [1, 4999]);
    h.push(msg("d"), true);
    h.layout_rows(&m, 2.);
    assert_eq!(h.counts(), [0, 5000]);
    h.search = "zzz".into();
    h.layout_rows(&m, 2.);
    assert!(h.layout.indices.is_empty());
}

// Keep a record and an intra-message offset so history eviction never moves
// the reader. Only live arrivals at the tail use easing, never wheel input.
#[derive(Default)]
pub(super) struct Position {
    anchor: Option<(u64, f32)>,
    following: bool,
    pub(super) stopped: bool,
}

impl Position {
    pub(super) fn detached(&self) -> bool {
        self.stopped || (self.anchor.is_some() && !self.following)
    }

    pub(super) fn target(
        &self,
        ui: &Ui,
        rows: &VecDeque<Record>,
        layout: &Layout,
        bottom: f32,
        reveal: bool,
        live: bool,
    ) -> f32 {
        if reveal {
            return bottom;
        }
        let Some((seq, local)) = self.anchor else {
            return if self.stopped { 0. } else { bottom };
        };
        let offsets = &layout.offsets;
        let y = match layout.indices.binary_search_by_key(&seq, |&i| rows[i].seq) {
            Ok(i) => offsets[i] + local,
            Err(i) => offsets[i],
        }
        .min(bottom);
        if !live || self.detached() {
            return y;
        }
        let backlog = bottom - y;
        if !theme::motion_enabled(ui) || backlog <= 0.75 || backlog > 1200. {
            return bottom;
        }
        let dt = ui.input(|i| i.stable_dt.clamp(0.001, 0.05));
        ui.ctx().request_repaint();
        bottom - backlog * (-21. * dt).exp()
    }

    pub(super) fn track(
        &mut self,
        rows: &VecDeque<Record>,
        layout: &Layout,
        y: f32,
        target: f32,
        bottom: f32,
        inspecting: bool,
    ) {
        let offsets = &layout.offsets;
        let i = offsets.partition_point(|top| *top <= y).saturating_sub(1);
        self.anchor = layout
            .indices
            .get(i)
            .map(|&idx| (rows[idx].seq, y - offsets[i]));
        // An animation or a pointer hold can lag behind the tail. Reading a
        // selected record instead pins the viewport until the reader returns.
        self.following =
            y >= bottom - 0.5 || (!inspecting && self.following && (y - target).abs() < 0.01);
    }
}

const LINE: f32 = 20.;
const CHROME: f32 = 42.;

pub(super) struct Metrics {
    size: f32,
    gutter: f32,
    limit: f32,
    pub(super) columns: usize,
}
impl Metrics {
    pub(super) fn new(ui: &Ui) -> Self {
        let lane = ui.available_width() - 12.;
        let size = if lane < 360. { 28. } else { 34. };
        let gutter = size + 9.;
        let limit = (lane - gutter - (lane * 0.17).clamp(gutter + 24., 200.) - 24.).max(1.);
        let advance = ui.fonts_mut(|f| f.glyph_width(&FontId::monospace(13.), '0'));
        let columns = ((limit - 4.) / advance.max(1.)).floor().max(1.) as usize;
        Self {
            size,
            gutter,
            limit,
            columns,
        }
    }
}

#[derive(Default)]
struct Wrap {
    columns: usize,
    starts: Vec<u32>,
}

pub(super) struct Preview {
    pub(super) text: String,
    lang: &'static str,
    pub(super) binary: bool,
    lines: usize,
    longest: usize,
    wrap: RefCell<Wrap>,
}
impl Preview {
    pub(super) fn new(bytes: &[u8]) -> Self {
        let utf8 = std::str::from_utf8(bytes).ok().filter(|s| {
            !s.chars()
                .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
        });
        let (lang, text) = if let Some(raw) = utf8 {
            let lang = value_format::language(raw);
            let formatted = match lang {
                "json" => value_format::json(raw, false),
                "xml" => value_format::xml(raw, false),
                _ => None,
            };
            // Bound indentation amplification for deeply nested payloads.
            let text = formatted
                .filter(|v| v.len() <= raw.len().saturating_mul(6))
                .unwrap_or_else(|| {
                    raw.replace("\r\n", "\n")
                        .replace('\r', "\n")
                        .replace('\t', "    ")
                });
            (lang, text)
        } else {
            use std::fmt::Write;
            let mut text = String::from("HEX");
            for (i, byte) in bytes.iter().enumerate() {
                let sep = if i > 0 && i % 16 == 0 { '\n' } else { ' ' };
                let _ = write!(text, "{sep}{byte:02X}");
            }
            ("纯文本", text)
        };
        let mut lines = 0;
        let mut longest = 0;
        for line in text.split('\n') {
            lines += 1;
            longest = longest.max(line.len());
        }
        Self {
            text,
            lang,
            binary: utf8.is_none(),
            lines,
            longest,
            wrap: RefCell::default(),
        }
    }

    // Store byte boundaries, never a galley for each of the 5000 history entries.
    // Most formatted objects fit without soft wrapping and need no extra index.
    fn indexed(&self, columns: usize) -> bool {
        self.longest > columns || self.lines > 64
    }

    pub(super) fn height(&self, metrics: &Metrics) -> f32 {
        let columns = metrics.columns;
        let count = if self.indexed(columns) {
            let mut wrap = self.wrap.borrow_mut();
            if wrap.columns != columns {
                wrap.columns = columns;
                wrap.starts.clear();
                wrap.starts.push(0);
                let mut col = 0;
                for (i, c) in self.text.char_indices() {
                    if c == '\n' {
                        wrap.starts.push((i + 1) as u32);
                        col = 0;
                        continue;
                    }
                    let width = if c.is_ascii() { 1 } else { 2 };
                    if col > 0 && col + width > columns {
                        wrap.starts.push(i as u32);
                        col = 0;
                    }
                    col += width;
                }
            }
            wrap.starts.len()
        } else {
            self.lines
        };
        CHROME + count as f32 * LINE
    }

    // Reuse the same soft wrap boundaries for display, scrolling and highlights.
    pub(super) fn hit_center(&self, metrics: &Metrics, byte: usize) -> f32 {
        let row = if self.indexed(metrics.columns) {
            self.wrap
                .borrow()
                .starts
                .partition_point(|&b| b as usize <= byte)
                .saturating_sub(1)
        } else {
            self.text.as_bytes()[..byte]
                .iter()
                .filter(|&&b| b == b'\n')
                .count()
        };
        32. + (row as f32 + 0.5) * LINE
    }
    fn visible_text(&self, columns: usize, start: usize, end: usize) -> std::borrow::Cow<'_, str> {
        if !self.indexed(columns) {
            return self.text.as_str().into();
        }
        let wrap = self.wrap.borrow();
        let mut result = String::new();
        for i in start..end.min(wrap.starts.len()) {
            if i != start {
                result.push('\n');
            }
            let a = wrap.starts[i] as usize;
            let b = wrap
                .starts
                .get(i + 1)
                .map_or(self.text.len(), |n| *n as usize);
            result.push_str(self.text[a..b].trim_end_matches('\n'));
        }
        result.into()
    }
}

fn line(ui: &Ui, mut job: LayoutJob, width: f32) -> std::sync::Arc<egui::Galley> {
    job.wrap.max_width = width.max(1.);
    job.wrap.max_rows = 1;
    job.wrap.break_anywhere = true;
    ui.fonts_mut(|f| f.layout_job(job))
}

impl Record {
    pub(super) fn copy_label(&self) -> &'static str {
        l(if self.preview.binary {
            "复制为 Base64"
        } else {
            "复制正文"
        })
    }
    pub(super) fn copy_body(&self, ui: &Ui) {
        let body = &self.msg.body;
        if body.is_empty() {
            return;
        }
        let text = if self.preview.binary {
            STANDARD.encode(body)
        } else {
            std::str::from_utf8(body).map_or_else(|_| STANDARD.encode(body), str::to_owned)
        };
        ui.ctx().copy_text(text);
    }
    // Use the trusted workspace driver, never a publisher's Content-Type
    // or a parsed row caption. The latter can include a truncated key.
    fn identifier(&self, driver: &str) -> Option<(&'static str, Cow<'_, str>)> {
        let (label, field) = match driver {
            "mqtt" => return Some((l("复制主题"), self.msg.topic.as_str().into())),
            "kafka" => {
                let raw = self.packet.as_ref()?.fields.key.as_deref()?;
                if raw.is_empty() {
                    return None;
                }
                let bytes = STANDARD.decode(raw).ok()?;
                return if let Ok(text) = String::from_utf8(bytes)
                    && !text.chars().any(char::is_control)
                {
                    Some((l("复制 Key"), text.into()))
                } else {
                    Some((l("复制 Key 为 Base64"), raw.into()))
                };
            }
            "rocketmq" => (l("复制 Key"), "Key"),
            "rabbitmq" => (l("复制路由键"), "Routing key"),
            _ => return None,
        };
        let (_, value) = self
            .msg
            .properties
            .iter()
            .find(|(key, value)| key == field && !value.is_empty())?;
        Some((label, value.as_str().into()))
    }
    pub(super) fn copy_menu(&self, ui: &mut Ui, driver: &str) {
        let body = !self.msg.body.is_empty();
        if body && menu_item(ui, "copy", self.copy_label()).clicked() {
            self.copy_body(ui);
            ui.close();
        }
        let identifier = self.identifier(driver);
        if body || identifier.is_some() {
            if let Some((label, value)) = identifier
                && menu_item(ui, "copy", label).clicked()
            {
                ui.ctx().copy_text(value.into_owned());
                ui.close();
            }
            ui.separator();
        }
    }
    pub(super) fn stamp(&self) -> String {
        crate::ui::local_time::format(self.time, false, true)
    }
    pub(super) fn label(&self) -> &'static str {
        l(if self.out { "发送" } else { "接收" })
    }
    fn badge(&self, ui: &Ui, rect: Rect) {
        let p = theme::colors(ui);
        let (fill, ink) = if self.out {
            (p.primary, p.on_primary)
        } else {
            (p.success.gamma_multiply(0.11), p.success)
        };
        ui.painter().rect_filled(rect, 6., fill);
        let mid = rect.center().y;
        super::super::icons::action_symbol(
            ui,
            if self.out { "mqtt-out" } else { "mqtt-in" },
            Rect::from_center_size(pos2(rect.left() + 15., mid), vec2(16., 16.)),
            ink,
        );
        ui.painter().text(
            pos2(rect.center().x + 9., mid),
            Align2::CENTER_CENTER,
            self.label(),
            FontId::proportional(13.),
            ink,
        );
    }
    fn badge_size(&self) -> egui::Vec2 {
        vec2(if self.label().is_ascii() { 86. } else { 64. }, 26.)
    }
    pub(super) fn direction(&self, ui: &mut Ui) {
        let (rect, _) = ui.allocate_exact_size(self.badge_size(), egui::Sense::hover());
        self.badge(ui, rect);
    }
    pub(super) fn row(
        &self,
        ui: &mut Ui,
        selected: bool,
        metrics: &Metrics,
        find: Option<&find::BodyFind>,
    ) -> (egui::Response, Rect) {
        let p = theme::colors(ui);
        let m = &self.msg;
        let stamp = self.stamp();
        let (_, slot) = ui.allocate_space(vec2(ui.available_width(), self.preview.height(metrics)));
        let lane = slot.shrink2(vec2(6., 1.));
        let Metrics {
            size,
            gutter,
            limit,
            columns,
        } = *metrics;
        let avatar_x = if self.out {
            lane.right() - size * 0.5
        } else {
            lane.left() + size * 0.5
        };
        let avatar =
            Rect::from_center_size(pos2(avatar_x, lane.top() + size * 0.5), vec2(size, size));
        ui.painter().circle_filled(
            avatar.center(),
            size * 0.5,
            if self.out { p.primary } else { p.success },
        );
        super::super::icons::action_symbol(
            ui,
            if self.out {
                "mqtt-sender"
            } else {
                "mqtt-broker"
            },
            avatar.shrink(7.),
            p.on_primary,
        );
        let mut header = LayoutJob::default();
        let name = &m.topic[..m.topic.floor_char_boundary(512.min(m.topic.len()))];
        let split = name.rfind('/').map_or(0, |n| n + 1);
        header.append(
            &name[..split],
            0.,
            TextFormat::simple(FontId::monospace(13.), p.muted),
        );
        header.append(
            &name[split..],
            0.,
            TextFormat::simple(FontId::monospace(13.), p.heading),
        );
        if name.len() < m.topic.len() {
            header.append("…", 0., TextFormat::simple(FontId::monospace(13.), p.muted));
        }
        let mut info = LayoutJob::default();
        if m.retain && limit >= 215. {
            info.append(
                l("保留"),
                0.,
                TextFormat::simple(FontId::proportional(12.), p.warn),
            );
        }
        if limit >= 342. {
            let size = super::super::ssh::file_size(m.body.len() as u64);
            info.append(
                &if m.content_type == "fdshell/queue" {
                    size
                } else {
                    format!("QoS {} · {size}", m.qos)
                },
                9.,
                TextFormat::simple(FontId::proportional(12.), p.muted),
            );
        }
        if limit >= 175. {
            info.append(
                if limit >= 540. {
                    &stamp
                } else {
                    stamp.get(..8).unwrap_or(&stamp)
                },
                12.,
                TextFormat::simple(FontId::monospace(12.), p.muted),
            );
        }
        let meta = line(ui, info, limit * 0.52);
        let reserved = meta.size().x + 10.;
        let title = line(ui, header, limit - reserved);
        let body_y = lane.top() + 31.;
        let first = if self.preview.indexed(columns) {
            ((ui.clip_rect().top() - body_y) / LINE).floor().max(0.) as usize
        } else {
            0
        };
        let end = first + (ui.clip_rect().height() / LINE).ceil() as usize + 2;
        let text = self.preview.visible_text(columns, first, end);
        let mut body = if m.body.is_empty() {
            let label = if self.packet.as_ref().is_some_and(|packet| packet.null_body) {
                "Value · NULL"
            } else if self.out && m.retain {
                l("清除保留消息")
            } else {
                l("空载荷")
            };
            LayoutJob::simple_singleline(label.into(), FontId::proportional(13.), p.muted)
        } else {
            value_format::styled(ui, &text, self.preview.lang)
        };
        for part in &mut body.sections {
            part.format.font_id = FontId::monospace(13.);
            part.format.line_height = Some(LINE);
        }
        let body = ui.fonts_mut(|f| f.layout_job(body));
        let width = if self.preview.indexed(columns) {
            limit
        } else {
            body.size().x.max(title.size().x + reserved).min(limit)
        } + 24.;
        let x = if self.out {
            lane.right() - gutter - width
        } else {
            lane.left() + gutter
        };
        let bubble = Rect::from_min_size(pos2(x, lane.top()), vec2(width, lane.height()));
        // A row keeps its identity across scrolling, filtering and front eviction.
        // Only the bubble changes colour. A floating tooltip must never intercept
        // the pointer over a tall, partially visible record.
        let id = ui.make_persistent_id(("message-row", self.seq));
        let hit = ui.interact(slot, id, egui::Sense::click());
        let brush = ui.painter_at(bubble);
        let mut corners = egui::CornerRadius::same(11);
        if self.out {
            corners.ne = 3;
        } else {
            corners.nw = 3;
        }
        let fill = if self.out {
            p.bg.lerp_to_gamma(p.selection, 0.52)
        } else {
            p.side
        };
        let fill = if selected {
            p.picked
        } else if hit.hovered() {
            fill.lerp_to_gamma(p.picked, 0.42)
        } else {
            fill
        };
        brush.rect_filled(bubble, corners, fill);
        if hit.has_focus() && theme::keyboard_focus(ui) {
            brush.rect_stroke(
                bubble,
                corners,
                ui.visuals().selection.stroke,
                egui::StrokeKind::Inside,
            );
        }
        let left = x + 12.;
        let top = bubble.top() + 16.;
        brush.galley(pos2(left, top - title.size().y * 0.5), title, p.ink);
        brush.galley(
            pos2(
                bubble.right() - 12. - meta.size().x,
                top - meta.size().y * 0.5,
            ),
            meta,
            p.muted,
        );
        let pos = pos2(left, body_y + first as f32 * LINE);
        if let Some(find) = find
            && find.hits.len > 0
        {
            let wrap = self.preview.wrap.borrow();
            let starts = if self.preview.indexed(columns) {
                &wrap.starts[..]
            } else {
                &[]
            };
            find.paint(ui, &brush, pos, &body, starts, first);
        }
        brush.galley(pos, body, p.ink);
        hit.widget_info(|| {
            let caption = format!(
                "{} · {} · {} B · {}",
                self.label(),
                name,
                m.body.len(),
                crate::ui::local_time::format(self.time, true, true)
            );
            egui::WidgetInfo::labeled(egui::WidgetType::Button, true, caption)
        });
        (hit.on_hover_cursor(egui::CursorIcon::PointingHand), bubble)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn end_button_resumes_only_the_filtered_list_and_preserves_freeze() {
        use crate::ui::ops_lab::{frame, scene};
        use egui::{Event, PointerButton};
        let ctx = scene();
        theme::reduce_motion(&ctx, true);
        let mut h = History::default();
        let msg = |topic: &str| Message {
            topic: topic.into(),
            body: b"sample".to_vec(),
            ..Default::default()
        };
        for _ in 0..20 {
            h.push(msg("included"), false);
        }
        h.search = "included".into();
        let wheel_pos = pos2(90., 130.);
        let draw = |h: &mut History, wheel, events| {
            let mut button = egui::Pos2::ZERO;
            frame(&ctx, events, |ui| {
                ui.spacing_mut().item_spacing.x = 7.;
                let width = 116.;
                button = ui.cursor().min + vec2(width - 14., theme::CONTROL * 0.5);
                h.search_bar(ui, width);
                ui.input_mut(|i| i.smooth_scroll_delta.y = wheel);
                h.list(ui, 200., "mqtt");
            });
            button
        };
        let click = |h: &mut History, pos| {
            draw(h, 0., vec![Event::PointerMoved(pos)]);
            for pressed in [true, false] {
                draw(
                    h,
                    0.,
                    vec![Event::PointerButton {
                        pos,
                        button: PointerButton::Primary,
                        pressed,
                        modifiers: Default::default(),
                    }],
                );
            }
        };
        draw(&mut h, 0., vec![Event::PointerMoved(wheel_pos)]);
        let pos = draw(&mut h, 280., vec![Event::PointerMoved(wheel_pos)]);
        assert!(h.position.detached());
        let anchor = h.position.anchor;
        h.push(msg("included"), false);
        h.push(msg("hidden"), false);
        draw(&mut h, 0., vec![]);
        assert_eq!(h.position.anchor, anchor);
        h.select(15, 1);
        click(&mut h, pos);
        assert!(!h.position.detached());
        assert!(h.selected.is_none());
        assert_eq!(h.search, "included");
        assert_eq!(h.layout.indices.last(), Some(&20));
        click(&mut h, pos);
        assert!(h.position.stopped);
        let stopped = h.position.anchor;
        h.push(msg("included"), false);
        draw(&mut h, 0., vec![]);
        assert_eq!(stopped, h.position.anchor);
        click(&mut h, pos);
        assert!(!h.position.detached());
        assert_ne!(stopped, h.position.anchor);
        h.remove_local(h.seq);
        h.paused = Some(h.seq);
        draw(&mut h, 0., vec![Event::PointerMoved(wheel_pos)]);
        draw(&mut h, 280., vec![Event::PointerMoved(wheel_pos)]);
        h.push(msg("included"), false);
        draw(&mut h, 0., vec![]);
        assert!(h.position.detached());
        assert_eq!(h.paused, Some(23));
        assert_eq!(h.layout.indices.last(), Some(&20));
    }

    #[test]
    fn message_scroll_tracks_arrivals_until_the_reader_scrolls_up() -> Result<(), &'static str> {
        let ctx = egui::Context::default();
        crate::apply_mono(&ctx, crate::desktop_fonts(), Default::default());
        theme::install(&ctx);
        let mut history = History::default();
        let msg = || Message {
            topic: "sensor/a".into(),
            body: br#"{"seq":239,"active":true}"#.to_vec(),
            ..Default::default()
        };
        for n in 0..5000 {
            history.push(msg(), n % 2 == 0);
        }
        let render = |h: &mut History, frame: usize, wheel: f32| -> Result<f32, &'static str> {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    vec2(720., 380.),
                )),
                time: Some(frame as f64 / 60.),
                events: vec![egui::Event::PointerMoved(egui::pos2(150., 120.))],
                ..Default::default()
            };
            let _ = ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    ui.input_mut(|i| i.smooth_scroll_delta.y = wheel);
                    h.list(ui, 340., "mqtt");
                });
            });
            // Read the visible row after scrolling, independent of the panel's UI id.
            let (seq, local) = h.position.anchor.ok_or("visible message")?;
            let i = h
                .layout
                .indices
                .binary_search_by_key(&seq, |&i| h.rows[i].seq)
                .map_err(|_| "visible row")?;
            Ok(h.layout.offsets[i] + local)
        };
        let end = render(&mut history, 0, 0.)?;
        assert!(end > 500000.);
        history.push(msg(), false);
        let easing = render(&mut history, 1, 0.)?;
        assert!(easing < end && easing > end - 130., "{easing} {end}");
        let mut y = easing;
        for frame in 2..24 {
            let next = render(&mut history, frame, 0.)?;
            assert!(next >= y && next <= end);
            y = next;
        }
        let up = render(&mut history, 24, 90.)?;
        assert!(up < y);
        history.push(msg(), true);
        let anchored = render(&mut history, 25, 0.)?;
        assert!((up - anchored - 127.).abs() < 4.);
        Ok(())
    }

    #[test]
    fn complete_multiline_bodies_wrap_without_losing_the_tail() {
        let ctx = egui::Context::default();
        let raw = format!("{} END", "中文☀ 0123456789 ".repeat(1200));
        let p = feed::Preview::new(raw.as_bytes());
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let mut m = feed::Metrics::new(ui);
                for columns in [20, 140, 34] {
                    m.columns = columns;
                    let height = p.height(&m);
                    assert!(height > 600.);
                    let display = p.visible_text(columns, 0, usize::MAX);
                    assert_eq!(display.replace('\n', ""), raw);
                }
            });
        });
    }
}
