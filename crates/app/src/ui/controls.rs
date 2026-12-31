//! Shared actions, rows, fields and loading states.
use super::*;

/// Reserve the same space before and after pasting a long value. Only the
/// field scrolls. Keep its focus ring outside the scrolled content.
pub(crate) fn form_lines(ui: &mut Ui, edit: egui::TextEdit<'_>, rows: usize) -> egui::Response {
    let height = ui
        .text_style_height(&egui::TextStyle::Monospace)
        .max(ui.text_style_height(&egui::TextStyle::Body))
        * rows as f32
        + 2.;
    let field_id = ui.next_auto_id().with("form-lines");
    let mut frame = theme::field_frame(ui)
        .inner_margin(egui::Margin::symmetric(8, 6))
        .begin(ui);
    let response = egui::ScrollArea::vertical()
        .id_salt(field_id)
        .min_scrolled_height(height)
        .max_height(height)
        .auto_shrink([false, false])
        .show(&mut frame.content_ui, |ui| {
            ui.add(
                edit.frame(false)
                    .margin(egui::Margin::ZERO)
                    .desired_width(f32::INFINITY)
                    .desired_rows(rows),
            )
        })
        .inner;
    if response.has_focus() {
        frame.frame.stroke.color = theme::colors(ui).primary.gamma_multiply(0.7);
    }
    frame.end(ui);
    response
}

#[test]
fn form_lines_never_displace_following_controls() {
    for scale in [1., 1.25, 1.5, 1.75, 2.] {
        let ctx = egui::Context::default();
        theme::install(&ctx);
        let mut raw = egui::RawInput::default();
        raw.viewports
            .entry(egui::ViewportId::ROOT)
            .or_default()
            .native_pixels_per_point = Some(scale);
        let mut top = None;
        for mut text in [String::new(), "A".repeat(16384), "item\n".repeat(500)] {
            let expected = text.clone();
            let _ = ctx.run(raw.clone(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    ui.set_width(298.);
                    form_lines(
                        ui,
                        egui::TextEdit::multiline(&mut text).font(egui::TextStyle::Monospace),
                        4,
                    );
                    let y = ui.button("mTLS").rect.top();
                    assert!((y - *top.get_or_insert(y)).abs() < 1.);
                    assert!(y < 135.);
                });
            });
            assert_eq!(text, expected);
        }
    }
}

pub(crate) fn modal(ctx: &egui::Context, key: &str) -> theme::Dialog {
    theme::dialog(ctx, egui::Id::new(key))
}
pub(crate) fn bold(text: &str, size: f32) -> RichText {
    RichText::new(text)
        .font(egui::FontId::new(
            size,
            egui::FontFamily::Name("display".into()),
        ))
        .strong()
}
pub(super) fn success(ui: &Ui) -> Color32 {
    theme::colors(ui).success
}
pub(crate) fn rail_color(ui: &Ui) -> Color32 {
    ui.visuals().faint_bg_color
}
// Keep placeholders local to their surface. A busy toolbar must not obscure the
// last successful result, and a pending panel must not move adjacent controls.
pub(super) fn progress_track(ui: &mut Ui, value: Option<f32>, color: egui::Color32, active: bool) {
    let width = ui.available_width();
    let (track, hit) = ui.allocate_exact_size(egui::vec2(width, 4.), egui::Sense::hover());
    hit.widget_info(|| {
        let mut info = egui::WidgetInfo::new(egui::WidgetType::ProgressIndicator);
        info.value = value.map(|v| f64::from(v.clamp(0., 1.)) * 100.);
        info
    });
    ui.painter().rect_filled(
        track,
        2.,
        ui.visuals().widgets.noninteractive.bg_stroke.color,
    );
    let Some(value) = value else {
        let span = width * 0.28;
        let position = theme::phase(ui, track).map_or(0.5, |_| {
            ui.input(|i| (1. - (i.time * std::f64::consts::PI).cos()) as f32 * 0.5)
        });
        let start = track.left() + (width - span) * position;
        ui.painter().rect_filled(
            egui::Rect::from_min_size(egui::pos2(start, track.top()), egui::vec2(span, 4.)),
            2.,
            color,
        );
        return;
    };
    if value <= 0. || width <= 0. {
        return;
    }
    let fill = egui::Rect::from_min_size(
        track.min,
        egui::vec2((width * value).max(3.).min(width), 4.),
    );
    ui.painter().rect_filled(fill, 2., color);
    if active && let Some(t) = theme::phase(ui, track) {
        let w = (fill.width() * 0.28).min(40.);
        let pulse = egui::Rect::from_min_size(
            fill.min + egui::vec2((fill.width() + w) * t - w, 0.),
            egui::vec2(w, 4.),
        );
        ui.painter().rect_filled(
            pulse.intersect(fill),
            2.,
            egui::Color32::from_white_alpha(120),
        );
    }
}

pub(super) fn progress_ring(ui: &Ui, center: egui::Pos2, radius: f32) {
    let rect = egui::Rect::from_center_size(center, vec2(radius * 2. + 3., radius * 2. + 3.));
    if !ui.is_rect_visible(rect) || ui.input(|i| i.viewport().minimized == Some(true)) {
        return;
    }
    let start = theme::phase(ui, rect).unwrap_or_default() * std::f32::consts::TAU;
    let pen = egui::Stroke::new(2_f32, theme::colors(ui).focus);
    ui.painter().circle_stroke(
        center,
        radius,
        egui::Stroke::new(2_f32, ui.visuals().widgets.noninteractive.bg_stroke.color),
    );
    let points = (0..=16)
        .map(|i| {
            center + egui::Vec2::angled(start + i as f32 * std::f32::consts::PI / 16.) * radius
        })
        .collect();
    ui.painter().add(egui::Shape::line(points, pen));
}
pub(super) fn inline_loading(ui: &mut Ui) {
    let (r, response) = ui.allocate_exact_size(vec2(18., 18.), egui::Sense::hover());
    progress_ring(ui, r.center(), 6.5);
    response.on_hover_text(localize("加载中…"));
}
// Clip to the viewport, never the scroll area's potentially unbounded extent.
// Each row has a handful of non-interactive paint primitives and no widget state.
pub(super) fn loading_panel(ui: &Ui, rect: egui::Rect, cancel: bool) {
    let rect = rect
        .intersect(ui.clip_rect())
        .intersect(ui.ctx().content_rect());
    if rect.width() < 32.
        || rect.height() < 8.
        || ui.input(|i| i.viewport().minimized == Some(true))
    {
        return;
    }
    progress_line(ui, rect);
    let body = rect.shrink2(vec2(12., 6.));
    let phase = theme::phase(ui, body);
    let painter = ui.painter_at(body);
    let columns = if body.width() > 620. {
        4
    } else if body.width() > 310. {
        2
    } else {
        1
    };
    let width = body.width() / columns as f32;
    let palette = theme::colors(ui);
    for row in 0..((body.height() / 32.) as usize).min(96) {
        let y = body.top() + row as f32 * 32. + 16.;
        if cancel && (y - rect.center().y).abs() < 30. {
            continue;
        }
        let alpha = phase.map_or(0.15, |t| {
            0.15 + 0.045 * ((t - row as f32 * 0.037) * std::f32::consts::TAU).sin()
        });
        for col in 0..columns {
            let ratio = [0.64, 0.44, 0.72, 0.53, 0.37][(row * 3 + col) % 5];
            let bar = egui::Rect::from_min_size(
                egui::pos2(body.left() + col as f32 * width, y - 4.),
                vec2(width * ratio, 8.),
            );
            painter.rect_filled(bar, 4., palette.muted.gamma_multiply(alpha));
        }
    }
}
// Paint in the existing divider. No widget, focus target, layout or timer state.
pub(super) fn progress_line(ui: &Ui, rect: egui::Rect) {
    let rect = rect.intersect(ui.clip_rect());
    if rect.width() < 2. || rect.height() < 2. || ui.input(|i| i.viewport().minimized == Some(true))
    {
        return;
    }
    let bar = rect.with_max_y(rect.top() + 2.);
    let ink = theme::colors(ui).focus;
    // A sticky header painted later must not cover the activity indicator.
    let painter = if ui.layer_id().order == egui::Order::Background {
        ui.ctx()
            .layer_painter(egui::LayerId::new(
                egui::Order::Middle,
                ui.id().with("activity-track"),
            ))
            .with_clip_rect(bar)
    } else {
        ui.painter_at(bar)
    };
    painter.rect_filled(bar, 0., ink.gamma_multiply(0.13));
    let span = (bar.width() * 0.48).clamp(54., 740.).min(bar.width());
    let t = theme::phase(ui, bar).map_or(0.5, |_| {
        ui.input(|i| (i.time / (2.5 * f64::from(theme::CYCLE))).fract() as f32)
    });
    let x = bar.left() - span + (bar.width() + span) * t;
    let mut mesh = egui::Mesh::default();
    for i in 0..=24_u32 {
        let f = i as f32 / 24.;
        let color = ink.gamma_multiply((std::f32::consts::PI * f).sin().powi(2) * 0.88);
        for y in [bar.top(), bar.bottom()] {
            mesh.colored_vertex(egui::pos2(x + f * span, y), color);
        }
        if i > 0 {
            let k = 2 * i;
            mesh.add_triangle(k - 2, k - 1, k);
            mesh.add_triangle(k - 1, k, k + 1);
        }
    }
    painter.add(egui::Shape::mesh(mesh));
}
pub(super) fn hold_content(ui: &mut Ui) {
    ui.visuals_mut().disabled_alpha = 1.;
    ui.disable();
}
// Center both label and interaction within the owning content rectangle.
pub(super) fn loading_content(ui: &mut Ui, cancel: bool) -> bool {
    let rect = ui.available_rect_before_wrap().intersect(ui.clip_rect());
    let show = cancel && rect.height() >= 90.;
    loading_panel(ui, rect, show);
    show && ui
        .put(
            egui::Rect::from_center_size(rect.center(), vec2(78., 26.)),
            plain(localize("取消")),
        )
        .clicked()
}
pub(crate) fn page_arrow(ui: &mut Ui, first: bool, name: &str) -> bool {
    icon_button(
        ui,
        if first { "prev-page" } else { "next-page" },
        name,
        vec2(28., 28.),
    )
    .clicked()
}
/// Keep the owner active through a foreground completion click, but never
/// take focus back from an unrelated control or a different editor.
pub(crate) fn choosing_completion(ui: &Ui, owner: &egui::Response, id: egui::Id) -> bool {
    owner.lost_focus()
        && ui.memory(|m| m.focused().is_none())
        && ui.input(|i| i.pointer.primary_pressed() || i.pointer.primary_clicked())
        && ui
            .input(|i| i.pointer.interact_pos())
            .and_then(|p| ui.ctx().layer_id_at(p))
            == Some(egui::LayerId::new(egui::Order::Foreground, id))
}

pub(crate) fn row(
    ui: &mut Ui,
    icon: &str,
    text: &str,
    selected: bool,
    height: f32,
) -> egui::Response {
    styled_row(ui, icon, text, selected, height, RowStyle::Label, "")
}
pub(crate) enum RowStyle {
    Label,
    Menu,
    Section,
    TreeLabel,
    TreeCode,
    Code,
    Completion,
    Shortcut,
}
pub(crate) fn styled_row(
    ui: &mut Ui,
    icon: &str,
    text: &str,
    selected: bool,
    height: f32,
    style: RowStyle,
    suffix: &str,
) -> egui::Response {
    let tree = matches!(style, RowStyle::TreeLabel | RowStyle::TreeCode);
    let compact = !tree && ui.available_width() < 140.;
    let gap = if tree {
        TREE_GAP
    } else if compact {
        8.
    } else {
        10.
    };
    let section = matches!(style, RowStyle::Section);
    let menu = matches!(style, RowStyle::Menu);
    let sense = if section {
        egui::Sense::click_and_drag()
    } else {
        egui::Sense::click()
    };
    let (r, response) = ui.allocate_exact_size(vec2(ui.available_width(), height), sense);
    let radius = if menu || section {
        theme::choice_radius(r)
    } else {
        theme::RADIUS
    };
    if menu && ui.is_visible() {
        let slide = theme::Slide::menu(ui);
        if response.enabled()
            && (response.hovered()
                || (response.contains_pointer() && ui.input(|i| i.pointer.primary_down()))
                || (response.has_focus() && theme::keyboard_focus(ui)))
        {
            // Track visually like all options. Commands still require a real
            // click on their own target, especially destructive actions.
            slide.command(ui, r, &response);
        }
        if response.has_focus() {
            theme::focus(ui, r, radius);
        }
    } else if section && (selected || ui.input(|i| i.pointer.primary_down())) {
        // The section strip has one captured lens. A second pressed surface
        // above the travelling layer would mask the refraction and the label.
        if response.has_focus() {
            theme::focus(ui, r, radius);
        }
    } else {
        theme::surface(ui, r, &response, None, selected, radius);
    }
    let mut bounds = r.shrink2(vec2(gap, 0.));
    if tree {
        bounds.min.x = r.left() + TREE_ARROW;
    }
    let painter = ui.painter_at(r);
    if !icon.is_empty() {
        paint_glyph(
            ui,
            icon,
            egui::Rect::from_center_size(bounds.left_center() + vec2(8., 0.), vec2(16., 16.)),
        );
        bounds.min.x += 16. + gap;
    }
    // Measure the primary label first. Secondary text can only use the remainder.
    let code = matches!(
        style,
        RowStyle::Code | RowStyle::TreeCode | RowStyle::Completion
    );
    let size = if compact { 12.5 } else { 13.5 };
    let label = if matches!(icon, "trash" | "empty-table") {
        RichText::new(text)
            .size(size)
            .color(ui.visuals().error_fg_color)
    } else if code {
        let mono = RichText::new(text).size(13.).monospace();
        if selected { mono.strong() } else { mono }
    } else if selected {
        bold(text, size)
    } else {
        RichText::new(text).size(size)
    };
    let mut clipped = false;
    if bounds.width() > 0. {
        // Connection times stay readable even when the server name is long.
        let primary_width = if matches!(style, RowStyle::TreeLabel) && !suffix.is_empty() {
            let width = painter
                .layout_no_wrap(
                    suffix.into(),
                    egui::FontId::proportional(12.),
                    ui.visuals().weak_text_color(),
                )
                .size()
                .x;
            (bounds.width() - width.max(20.) - gap - 2.).max(1.)
        } else {
            bounds.width()
        };
        let galley = egui::WidgetText::from(label).into_galley(
            ui,
            Some(egui::TextWrapMode::Truncate),
            primary_width,
            egui::TextStyle::Body,
        );
        clipped = galley.elided;
        if !suffix.is_empty() {
            let remaining = bounds.width() - galley.size().x - gap;
            if remaining >= 20. {
                let note = egui::WidgetText::from(RichText::new(suffix).size(12.).weak())
                    .into_galley(
                        ui,
                        Some(egui::TextWrapMode::Truncate),
                        remaining,
                        egui::TextStyle::Body,
                    );
                clipped |= note.elided;
                // Never advertise a partial shortcut or a lone ellipsis.
                if !note.elided || (remaining >= 44. && matches!(style, RowStyle::Completion)) {
                    painter.galley(
                        bounds.right_center() - vec2(note.size().x, note.size().y / 2.),
                        note,
                        ui.visuals().weak_text_color(),
                    );
                }
            } else {
                clipped = true;
            }
        }
        painter.galley(
            bounds.left_center() - vec2(0., galley.size().y / 2.),
            galley,
            ui.visuals().text_color(),
        );
    }
    response.widget_info(|| {
        egui::WidgetInfo::selected(
            egui::WidgetType::SelectableLabel,
            ui.is_enabled(),
            selected,
            text,
        )
    });
    let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
    if clipped
        && matches!(
            style,
            RowStyle::Code | RowStyle::Completion | RowStyle::Shortcut
        )
    {
        response.on_hover_ui(|ui| {
            ui.set_max_width(320.);
            if code {
                ui.monospace(text);
            } else {
                ui.label(text);
            }
            if !suffix.is_empty() {
                ui.label(suffix);
            }
        })
    } else {
        response
    }
}
/// Explicit tint prevents the global text override from painting hints as values.
pub(crate) fn placeholder(ui: &Ui, hint: &str) -> RichText {
    let tint = theme::colors(ui).placeholder;
    RichText::new(hint).color(tint)
}
pub(crate) fn search_box(
    ui: &mut Ui,
    value: &mut String,
    hint: &str,
    end: &str,
    height: f32,
) -> egui::Response {
    let id = ui.next_auto_id().with("query");
    search_input(ui, id, value, hint, end, height, 128)
}
pub(super) fn readonly_mark(ui: &mut Ui) {
    let (r, hit) = ui.allocate_exact_size(vec2(20., 20.), egui::Sense::hover());
    paint_glyph(
        ui,
        "read-only",
        egui::Rect::from_center_size(r.center(), vec2(16., 16.)),
    );
    hit.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Label, true, localize("只读")));
    hit.on_hover_text(localize("只读"));
}
pub(super) const TOOL_BUTTON: egui::Vec2 = vec2(28., 28.);

/// Format only on demand. The confirmation uses the original button's hit box.
pub(super) fn copy_result(ui: &mut Ui, hint: &str, make: impl FnOnce() -> String) {
    let hit = super::icon_button(ui, "copy", hint, TOOL_BUTTON);
    if hit.clicked() {
        ui.ctx().copy_text(make());
        hit.show_tooltip_text(localize("已复制"));
    }
}

pub(super) fn search_step(ui: &mut Ui, enabled: bool) -> Option<bool> {
    search_arrows(ui, enabled, enabled)
}
pub(super) fn search_arrows(ui: &mut Ui, previous: bool, next: bool) -> Option<bool> {
    let mut step = None;
    for (icon, label, back, enabled) in [
        ("find-prev", "上一个", true, previous),
        ("find-next", "下一个", false, next),
    ] {
        if ui
            .add_enabled_ui(enabled, |ui| {
                icon_button(ui, icon, localize(label), TOOL_BUTTON).clicked()
            })
            .inner
        {
            step = Some(back);
        }
    }
    step
}

/// Consume navigation before the single-line editor can surrender focus.
pub(super) fn picker_keys(ui: &Ui, id: egui::Id) -> (i8, bool) {
    use egui::{Key, Modifiers};
    if !ui.memory(|m| m.has_focus(id)) {
        return (0, false);
    }
    ui.input_mut(|i| {
        if i.events.iter().any(|e| matches!(e, egui::Event::Ime(_))) {
            return (0, false);
        }
        let direction = if i.consume_key(Modifiers::NONE, Key::ArrowUp) {
            -1
        } else if i.consume_key(Modifiers::NONE, Key::ArrowDown) {
            1
        } else {
            0
        };
        (direction, i.consume_key(Modifiers::NONE, Key::Enter))
    })
}

pub(super) fn search_input(
    ui: &mut Ui,
    id: egui::Id,
    value: &mut String,
    hint: &str,
    end: &str,
    height: f32,
    limit: usize,
) -> egui::Response {
    search_field(ui, id, value, hint, end, height, limit).response
}

pub(super) fn search_field(
    ui: &mut Ui,
    id: egui::Id,
    value: &mut String,
    hint: &str,
    end: &str,
    height: f32,
    limit: usize,
) -> egui::text_edit::TextEditOutput {
    search_editor(ui, id, value, hint, (end, false), height, limit)
}

pub(super) fn connection_search(ui: &mut Ui, value: &mut String, hint: &str) -> egui::Response {
    let id = ui.next_auto_id().with("query");
    let key = super::shortcuts::Action::Connections.label(ui.ctx());
    search_editor(ui, id, value, hint, (&key, true), 30., 128).response
}

fn search_editor(
    ui: &mut Ui,
    id: egui::Id,
    value: &mut String,
    hint: &str,
    (end, nav): (&str, bool),
    height: f32,
    limit: usize,
) -> egui::text_edit::TextEditOutput {
    let width = ui.available_width();
    let (r, _) = ui.allocate_exact_size(vec2(width, height), egui::Sense::hover());
    let leading = if nav {
        TREE_ARROW + 8.
    } else {
        height * 0.5 + 1.
    };
    let text_x = if nav {
        TREE_ARROW + 16. + TREE_GAP
    } else {
        leading + 12.
    };
    let prefix = egui::Rect::from_min_size(r.min, vec2(text_x.min(width), height));
    let icon_hit = ui.interact(prefix, id.with("magnifier"), egui::Sense::click());
    let activate = icon_hit.on_hover_cursor(egui::CursorIcon::Text).clicked();
    let focused = ui.memory(|m| m.has_focus(id));
    let t = motion(ui, id.with("search-ring"), focused);
    let accent = egui::Stroke::new(1.2_f32, theme::colors(ui).primary);
    let painter = ui.painter();
    theme::search_face(ui, r, focused, t);
    action_symbol(
        ui,
        "search",
        egui::Rect::from_center_size(r.left_center() + vec2(leading, 0.), vec2(16., 16.)),
        ui.visuals()
            .weak_text_color()
            .lerp_to_gamma(accent.color, t),
    );
    let can_clear = width >= 78. && !value.is_empty();
    let visibility = motion(ui, id.with("filled"), can_clear);
    let inset = if can_clear { 30. } else { 10. };
    let clear = if can_clear {
        let slot = egui::Rect::from_center_size(
            r.right_center() - vec2(15., 0.),
            vec2(24., height.min(24.)),
        );
        let hit = ui.interact(slot, id.with("clear"), egui::Sense::click());
        hit.widget_info(|| {
            egui::WidgetInfo::labeled(
                egui::WidgetType::Button,
                ui.is_enabled(),
                localize("清除搜索"),
            )
        });
        let c = theme::colors(ui);
        let ink = if hit.hovered() || hit.has_focus() {
            c.ink
        } else {
            c.muted
        };
        let press = motion(ui, id.with("clear-press"), hit.is_pointer_button_down_on());
        let radius = 5.8 + 1.2 * visibility - 0.8 * press;
        painter.circle_filled(
            slot.center(),
            radius,
            ink.gamma_multiply(0.55 + 0.45 * visibility),
        );
        action_symbol(
            ui,
            "dismiss",
            egui::Rect::from_center_size(slot.center(), vec2(12., 12.)),
            c.bg,
        );
        if hit.has_focus() {
            theme::focus(ui, slot, theme::RADIUS);
        }
        hit.on_hover_text(localize("清除搜索"))
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .clicked()
    } else {
        false
    };
    let clear = clear
        || (focused
            && !value.is_empty()
            && !egui::Popup::is_any_open(ui.ctx())
            && ui.input_mut(|i| {
                !i.events.iter().any(|e| matches!(e, egui::Event::Ime(_)))
                    && i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)
            }));
    if clear {
        value.clear();
    }
    let end = if ((width < 178. || can_clear || focused) && nav)
        || width < 135.
        || end.chars().count() as f32 * 8. > width - 75. - inset
    {
        ""
    } else {
        end
    };
    let info = painter.text(
        r.right_center() - vec2(inset, 0.),
        egui::Align2::RIGHT_CENTER,
        end,
        egui::FontId::proportional(11.5),
        ui.visuals().weak_text_color(),
    );
    let inner = egui::Rect::from_min_max(
        egui::pos2(r.left() + text_x - 4., r.top()),
        egui::pos2((info.left() - 4.).max(r.left() + text_x), r.bottom()),
    );
    let mut out = ui
        .scope_builder(
            egui::UiBuilder::new()
                .max_rect(inner)
                .layout(egui::Layout::left_to_right(egui::Align::Center)),
            |ui| {
                TextEdit::singleline(value)
                    .vertical_align(egui::Align::Center)
                    .id(id)
                    .char_limit(limit)
                    .frame(false)
                    .desired_width(inner.width())
                    .hint_text(placeholder(ui, hint))
                    .show(ui)
            },
        )
        .inner;
    if clear {
        out.response.mark_changed();
    }
    if activate || clear {
        out.response.request_focus();
    }
    out
}

pub(super) const ACTION_HEIGHT: f32 = theme::CONTROL;
pub(super) fn hover_color(ui: &Ui) -> Color32 {
    ui.visuals().widgets.hovered.weak_bg_fill
}
pub(super) const MENU_WIDTH: f32 = 191.;
pub(super) const MENU_HEIGHT: f32 = theme::CONTROL;
/// Keep native button layout, focus and accessibility. All lightweight
/// actions share the same press surface, including the tab list and tests.
pub(crate) struct QuietAction {
    inner: Button<'static>,
    tint: Option<Color32>,
}

impl QuietAction {
    pub(crate) fn min_size(mut self, size: egui::Vec2) -> Self {
        self.inner = self.inner.min_size(size);
        self
    }
    pub(crate) fn tint(mut self, color: Color32) -> Self {
        self.tint = Some(color);
        self
    }
}

impl egui::Widget for QuietAction {
    fn ui(self, ui: &mut Ui) -> egui::Response {
        let slot = ui.painter().add(egui::Shape::Noop);
        let hit = ui.add(self.inner);
        if ui.is_rect_visible(hit.rect) {
            let hot = hit.hovered() || (hit.has_focus() && theme::keyboard_focus(ui));
            let t = theme::feedback(ui, &hit, hot);
            let down = hit.is_pointer_button_down_on();
            let rest = self.tint.unwrap_or(Color32::TRANSPARENT);
            let p = theme::colors(ui);
            let fill = if down {
                p.picked
            } else {
                rest.lerp_to_gamma(p.hover, t)
            };
            let press = down && theme::motion_enabled(ui);
            let face = hit.rect.shrink(if press { 0.75 } else { 0. });
            ui.painter().set(
                slot,
                theme::glass::face(ui, face, theme::RADIUS, fill, if press { 0.48 } else { 0. }),
            );
            if hit.has_focus() && theme::keyboard_focus(ui) {
                theme::focus(ui, hit.rect, theme::RADIUS);
            }
        }
        hit
    }
}

pub(crate) fn plain(text: impl Into<egui::WidgetText>) -> QuietAction {
    QuietAction {
        inner: Button::new(text.into())
            .frame(true)
            .frame_when_inactive(false)
            .fill(Color32::TRANSPARENT)
            .stroke(egui::Stroke::NONE),
        tint: None,
    }
}
#[derive(Clone, Copy)]
pub(super) enum Role {
    Create,
    Primary,
    Secondary,
    SubtleIcon(&'static str),
    Danger,
}
pub(crate) fn add_note(ui: &mut Ui) -> egui::Response {
    action(ui, localize("新增"), Role::SubtleIcon("add"))
}
fn action_padding(role: Role) -> f32 {
    match role {
        Role::Create => 46.,
        Role::SubtleIcon(_) => 38.,
        Role::Secondary => 22.,
        _ => 32.,
    }
}

pub(super) fn action_width(ui: &Ui, text: &str, role: Role) -> f32 {
    ui.painter()
        .layout_no_wrap(
            text.into(),
            egui::FontId::proportional(theme::BODY),
            ui.visuals().text_color(),
        )
        .size()
        .x
        + action_padding(role)
}

pub(super) fn action(ui: &mut Ui, text: &str, role: Role) -> egui::Response {
    action_at(ui, text, role, false)
}

/// A text action at the start of a footer shares the label column above it.
/// Let its hit area and focus ring extend into the dialog's existing gutter.
pub(super) fn leading_secondary(ui: &mut Ui, text: &str) -> bool {
    action_at(ui, text, Role::Secondary, true).clicked()
}

fn action_at(ui: &mut Ui, text: &str, role: Role, leading: bool) -> egui::Response {
    let p = theme::colors(ui);
    let fg = match role {
        Role::Primary | Role::Create => p.on_primary,
        Role::Secondary | Role::SubtleIcon(_) => ui.visuals().text_color(),
        Role::Danger => Color32::WHITE,
    };
    let label =
        ui.painter()
            .layout_no_wrap(text.into(), egui::FontId::proportional(theme::BODY), fg);
    let pad = action_padding(role);
    let size = vec2(label.size().x + pad, ACTION_HEIGHT);
    let (rect, hit) = if leading {
        let (id, mut rect) = ui.allocate_space(size - vec2(pad * 0.5, 0.));
        rect.min.x -= pad * 0.5;
        (rect, ui.interact(rect, id, egui::Sense::click()))
    } else {
        ui.allocate_exact_size(size, egui::Sense::click())
    };
    let t = theme::feedback(ui, &hit, hit.hovered() || hit.has_focus());
    let pressed = hit.is_pointer_button_down_on();
    let fill = match role {
        Role::Secondary => hover_color(ui).gamma_multiply(t),
        Role::SubtleIcon(_) => ui
            .visuals()
            .selection
            .bg_fill
            .gamma_multiply(0.75 + 0.25 * t),
        Role::Primary | Role::Create if pressed => p.primary_pressed,
        Role::Primary | Role::Create => p.primary.lerp_to_gamma(p.primary_hover, t),
        Role::Danger if pressed => p.danger_pressed,
        Role::Danger => p.danger.lerp_to_gamma(p.danger_hover, t),
    };
    let amount = if theme::motion_enabled(ui) {
        motion(ui, hit.id.with("down"), pressed)
    } else {
        0.
    };
    let face = rect.shrink(amount);
    let radius = face.height() * 0.5;
    if amount > 0. && theme::glass::enabled(ui.ctx()) {
        let tint = if matches!(role, Role::Secondary | Role::SubtleIcon(_)) {
            p.picked
        } else {
            fill
        };
        let strength = if matches!(role, Role::Secondary | Role::SubtleIcon(_)) {
            0.52
        } else {
            0.11
        };
        theme::glass::thumb(ui, face, radius, tint, amount * strength);
    } else {
        ui.painter().rect_filled(face, radius, fill);
    }
    if hit.has_focus() && theme::keyboard_focus(ui) {
        if matches!(role, Role::Primary | Role::Create | Role::Danger) {
            // The primary button and focus color can be identical.
            ui.painter().rect_stroke(
                rect.shrink(2.),
                radius - 2.,
                egui::Stroke::new(1.5_f32, fg),
                egui::StrokeKind::Inside,
            );
        } else {
            theme::focus(ui, rect, radius);
        }
    }
    let offset = if let Role::Create = role {
        action_symbol(
            ui,
            "add",
            egui::Rect::from_center_size(rect.left_center() + vec2(20., 0.), vec2(16., 16.)),
            fg,
        );
        10.
    } else if let Role::SubtleIcon(icon) = role {
        paint_glyph(
            ui,
            icon,
            egui::Rect::from_center_size(rect.left_center() + vec2(16., 0.), vec2(15., 15.)),
        );
        10.
    } else {
        0.
    };
    ui.painter().galley(
        rect.center() + vec2(offset, 0.) - label.size() * 0.5,
        label,
        fg,
    );
    hit.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, ui.is_enabled(), text));
    hit.on_hover_cursor(egui::CursorIcon::PointingHand)
}
pub(crate) fn primary(ui: &mut Ui, text: &str) -> bool {
    action(ui, text, Role::Primary).clicked()
}
pub(crate) fn secondary(ui: &mut Ui, text: &str) -> bool {
    action(ui, text, Role::Secondary).clicked()
}
pub(crate) fn danger(ui: &mut Ui, text: &str) -> bool {
    action(ui, text, Role::Danger).clicked()
}
/// All rows in a menu share one width. Keep distinguishing suffixes visible
/// when a translation is wider than the default command column.
#[derive(Clone, Copy)]
pub(super) struct MenuWidth(f32);

impl MenuWidth {
    pub(super) fn fit(ui: &mut Ui, labels: &[&str]) -> Self {
        let widest = labels
            .iter()
            .map(|label| {
                ui.painter()
                    .layout_no_wrap(
                        (*label).into(),
                        egui::FontId::proportional(13.5),
                        ui.visuals().text_color(),
                    )
                    .size()
                    .x
            })
            .fold(0., f32::max);
        let width = (widest.ceil() + 48.)
            .max(MENU_WIDTH)
            .min((ui.ctx().content_rect().width() - 24.).max(1.));
        ui.set_width(width);
        Self(width)
    }

    pub(super) fn item(self, ui: &mut Ui, icon: &str, label: &str) -> egui::Response {
        ui.scope(|ui| {
            ui.set_width(self.0);
            styled_row(ui, icon, label, false, MENU_HEIGHT, RowStyle::Menu, "")
        })
        .inner
    }
}

pub(super) fn menu_item(ui: &mut Ui, icon: &str, label: &str) -> egui::Response {
    MenuWidth(MENU_WIDTH).item(ui, icon, label)
}
pub(super) fn option(ui: &mut Ui, text: &str, choice: &mut bool) {
    let width = ui.available_width();
    let label = egui::WidgetText::from(text).into_galley(
        ui,
        Some(egui::TextWrapMode::Wrap),
        (width - 56.).max(1.),
        egui::TextStyle::Body,
    );
    let (row, hit) = ui.allocate_exact_size(
        vec2(width, label.size().y.max(30.)),
        egui::Sense::click_and_drag(),
    );
    let mut hit = hit.on_hover_cursor(egui::CursorIcon::PointingHand);
    let r = egui::Rect::from_center_size(row.right_center() - vec2(25., 0.), vec2(46., 20.));
    // Follow relative motion so grabbing the near edge moves the thumb by
    // exactly the same distance as grabbing its middle. A moderate overshoot
    // snaps to the end stop. Leaving the lane or abandoning the control cancels.
    let pointer = theme::track_pointer(ui, [&hit], r.expand(4.));
    let drag = pointer.filter(|t| r.expand2(vec2(r.width(), 12.)).contains(t.pos));
    let travel = theme::SWITCH_TRAVEL;
    let initial = if *choice { 1. } else { 0. };
    let fraction = |delta: f32| (initial + delta / travel).clamp(0., 1.);
    let position = drag.map(|t| fraction(t.pos.x - t.origin.x));
    let value = if let Some(t) = drag
        && t.released
        && (t.pos.x - t.origin.x).abs() >= travel * 0.5
    {
        t.pos.x > t.origin.x
    } else if hit.clicked() && pointer.is_none_or(|_| drag.is_some()) {
        !*choice
    } else {
        *choice
    };
    if value != *choice {
        *choice = value;
        hit.mark_changed();
    }
    hit.widget_info(|| {
        egui::WidgetInfo::selected(egui::WidgetType::Checkbox, ui.is_enabled(), *choice, text)
    });
    if !ui.is_rect_visible(row) {
        return;
    }
    let animated = theme::motion_enabled(ui);
    let pressed = hit.is_pointer_button_down_on();
    let id = hit.id.with(text);
    let held = if animated {
        motion(ui, id.with("lift"), pressed)
    } else {
        0.
    };
    let moving = drag.is_some_and(|t| !t.released && (t.pos.x - t.origin.x).abs() > 1.);
    let target = if moving {
        position.unwrap_or_default()
    } else if *choice {
        1.
    } else {
        0.
    };
    // Seed the animation at the last drag position, so releasing cannot
    // jump back to the old endpoint before settling.
    let duration = if moving || !animated {
        0.
    } else {
        theme::TRAVEL
    };
    let at = ui
        .ctx()
        .animate_value_with_time(id.with("switch"), target, duration);
    let t = if duration == 0. { target } else { at };
    let lift = if animated {
        held.max(if moving {
            4. * t * (1. - t)
        } else {
            (4. * t * (1. - t)).powi(2)
        })
    } else {
        0.
    };
    let t = if moving { t } else { t * t * (3. - 2. * t) };
    ui.painter().galley(
        row.left_center() - vec2(0., label.size().y * 0.5),
        label,
        ui.visuals().text_color(),
    );
    theme::paint_switch(ui, r, t, lift, moving && animated);
    if hit.has_focus() && theme::keyboard_focus(ui) {
        ui.painter().rect_stroke(
            r.expand(2.),
            12.,
            ui.visuals().selection.stroke,
            egui::StrokeKind::Outside,
        );
    }
}

// Empty and loading states use the remaining pane, never the window or header.
pub(super) fn empty_notice(ui: &Ui, text: &str) {
    centered_notice(ui, text, ui.visuals().weak_text_color());
}
pub(super) fn failure_notice(ui: &Ui, text: &str) {
    centered_notice(ui, text, ui.visuals().error_fg_color);
}
fn centered_notice(ui: &Ui, text: &str, ink: egui::Color32) {
    let area = ui.available_rect_before_wrap().intersect(ui.clip_rect());
    if area.width() < 24. || area.height() < 20. {
        return;
    }
    let message = ui.painter().layout(
        text.into(),
        egui::FontId::proportional(13.),
        ink,
        (area.width() - 24.).max(1.),
    );
    ui.painter_at(area)
        .galley(area.center() - message.size() * 0.5, message, ink);
}
pub(super) fn field(ui: &mut Ui, title: &str, value: &mut String, hint: &str) {
    ui.horizontal(|ui| ui.label(title));
    check::input(ui, value, hint, false);
}
// All tree rows share a disclosure slot. Only actual ancestry moves the icon.
pub(super) const TREE_ARROW: f32 = 16.;
pub(super) const TREE_GAP: f32 = 7.;

// A single-click navigation target can be replaced before the second release
// of a double-click. Only consume repeats at the original pointer position.
// Keyboard activation and quick clicks on a different row remain independent.
pub(super) fn navigation_click(hit: &egui::Response) -> bool {
    if !hit.clicked() {
        return false;
    }
    let Some(pos) = hit.interact_pointer_pos() else {
        return true;
    };
    let key = egui::Id::new("navigation-click");
    let repeated = hit.double_clicked() || hit.triple_clicked();
    let now = hit.ctx.input(|i| i.time);
    hit.ctx.data_mut(|d| {
        if repeated
            && d.get_temp::<(egui::Pos2, f64)>(key)
                .is_some_and(|(point, when)| now - when <= 0.5 && point.distance(pos) <= 6.)
        {
            return false;
        }
        d.insert_temp(key, (pos, now));
        true
    })
}

// Egui counts clicks for the whole pointer. A second click on a different
// row (including a row that scrolled into the same position) must not open it.
pub(super) fn activate_item(hit: &egui::Response, item: impl std::hash::Hash) -> bool {
    if !hit.clicked() {
        return false;
    }
    let Some(pos) = hit.interact_pointer_pos() else {
        return true;
    };
    let key = egui::Id::new("last-item-click");
    let id = hit.id.with(item);
    let now = hit.ctx.input(|i| i.time);
    let double = hit.double_clicked();
    hit.ctx.data_mut(|d| {
        let previous = d.get_temp::<(egui::Id, egui::Pos2, f64)>(key);
        if double
            && previous.is_some_and(|(old, point, when)| {
                old == id && now - when <= 0.5 && pos.distance(point) <= 6.
            })
        {
            d.remove::<(egui::Id, egui::Pos2, f64)>(key);
            true
        } else {
            d.insert_temp(key, (id, pos, now));
            false
        }
    })
}
pub(super) fn picked(ui: &Ui, id: egui::Id) -> bool {
    let key = ui.layer_id().id.with("picked-item");
    ui.data(|d| d.get_temp::<egui::Id>(key) == Some(id))
}
pub(super) fn pick(ui: &Ui, hit: &egui::Response, id: egui::Id) {
    if hit.clicked() {
        let key = ui.layer_id().id.with("picked-item");
        ui.data_mut(|d| d.insert_temp(key, id));
        ui.ctx().request_repaint();
    }
}

#[test]
fn switch_drag_tracks_both_directions_even_on_fast_release() {
    use egui::{Event, PointerButton, RawInput, Rect, pos2};
    for reduced in [true, false] {
        for fast in [false, true] {
            let ctx = egui::Context::default();
            theme::install(&ctx);
            theme::reduce_motion(&ctx, reduced);
            let mut enabled = true;
            let mut render = |events| {
                let _ = ctx.run(
                    RawInput {
                        screen_rect: Some(Rect::from_min_size(pos2(0., 0.), vec2(360., 100.))),
                        events,
                        ..Default::default()
                    },
                    |ctx| {
                        egui::CentralPanel::default().show(ctx, |ui| {
                            option(ui, "Glass", &mut enabled);
                            theme::glass::set_enabled(ctx, enabled);
                        });
                    },
                );
                enabled
            };
            let button = |pos, pressed| Event::PointerButton {
                pos,
                pressed,
                button: PointerButton::Primary,
                modifiers: egui::Modifiers::NONE,
            };
            render(vec![]);
            for (x, end, old, new) in [
                (335., 309., true, false),
                (315., 372., false, true),
                (337., 286., true, false),
                (306., 319., false, true),
                (346., 334., true, false),
                (315., 345., false, true),
                (335., 180., true, true),
                (180., 309., true, true),
            ] {
                let from = pos2(x, 23.);
                let to = pos2(end, 23.);
                assert_eq!(
                    render(vec![Event::PointerMoved(from), button(from, true)]),
                    old
                );
                if !fast {
                    assert_eq!(render(vec![Event::PointerMoved(to)]), old);
                }
                assert_eq!(
                    render(vec![Event::PointerMoved(to), button(to, false)]),
                    new,
                    "{x} to {end}, fast={fast}"
                );
            }
        }
    }
}
