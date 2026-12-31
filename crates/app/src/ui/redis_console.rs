//! A console belongs to its own tab. It never borrows a data editor's WATCH connection.
use super::{Desktop, egui, glyph, localize as l, secondary, tabs::Tab, theme};
use crate::hints::Tone;
use crate::keys::console::{COMMANDS, Console};
use egui::{Key, Modifiers, RichText, Ui};

impl Desktop {
    pub(crate) fn leave_console(&mut self) {
        self.shell.tabs.active_local = None;
        self.queries.active = None;
        if let Some(id) = self.active_console.take()
            && let Some(c) = self.consoles.get_mut(&id)
        {
            c.password = Default::default();
            c.password_open = false;
            c.choice = None;
            c.menu_open = false;
        }
    }
    pub(crate) fn close_console(&mut self, id: u64) {
        if self.active_console == Some(id) {
            self.active_console = None;
        }
        self.consoles.remove(&id);
        self.shell.tabs.close(Tab::Redis(id));
    }
    pub(super) fn open_console(&mut self, id: u64) {
        self.leave_console();
        let Some(p) = self
            .book
            .profiles
            .iter()
            .find(|p| p.id == id && p.driver == "redis")
        else {
            return;
        };
        let db = match &self.report {
            Some(crate::Report::Key(k)) if k.target.id == id => k.target.db_index(),
            _ => self
                .directory
                .as_ref()
                .filter(|d| d.target.id == id && !d.overview)
                .map_or(p.db_index(), |d| d.target.db_index()),
        };
        let c = self.consoles.entry(id).or_default();
        if c.db != db && !c.busy() {
            c.cancel();
            c.lines.clear();
            c.history = None;
            c.db = db;
        }
        if !c.connected()
            && !c.busy()
            && c.temporary.is_none()
            && let Some(page) = self
                .directory
                .as_ref()
                .filter(|page| page.target.redis_scope(p))
        {
            c.temporary = page.temporary.clone();
        }
        c.title = format!("{} · {}", l("控制台"), p.name);
        c.focus = true;
        c.menu_open = false;
        self.notice.clear();
        self.shell.audit = false;
        self.shell.tabs.open(Tab::Redis(id));
        self.active_console = Some(id);
    }
    pub(crate) fn poll_consoles(&mut self, ctx: &egui::Context) {
        for c in self.consoles.values_mut() {
            let _ = c.poll(ctx, self.book.hide_preview);
        }
    }
    pub(super) fn redis_console(&mut self, ui: &mut Ui, id: u64) {
        let Some(p) = self
            .book
            .profiles
            .iter()
            .find(|p| p.id == id && p.driver == "redis")
        else {
            return;
        };
        let Some(c) = self.consoles.get_mut(&id) else {
            return;
        };
        let mut target = p.clone();
        target.database = c.db.to_string();
        let p = &target;
        let db = p.database.as_str();
        let ready = self.draft.is_none()
            && self.shell.settings.is_none()
            && self.shell.tabs.delete.is_none()
            && !self.library.open;
        ui.push_id(("redis-console", id), |ui| {
            ui.set_width(ui.available_width());
            ui.add_enabled_ui(ready, |ui| {
                let mut run = false;
                egui::Frame::new()
                    .inner_margin(egui::Margin::symmetric(10, 3))
                    .show(ui, |ui| {
                        ui.allocate_ui_with_layout(
                            egui::vec2(ui.available_width(), 30.),
                            egui::Layout::left_to_right(egui::Align::Center),
                            |ui| {
                                glyph(ui, "redis", 16.);
                                let space = (ui.available_width() - 119.).max(24.);
                                ui.allocate_ui_with_layout(
                                    egui::vec2(space, 30.),
                                    *ui.layout(),
                                    |ui| {
                                        ui.add(
                                            egui::Label::new(super::bold(
                                                &format!("{} / DB {db}", p.target()),
                                                14.,
                                            ))
                                            .truncate(),
                                        );
                                    },
                                );
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        if super::redis_text::tool(ui, "clear", l("清空屏幕")) {
                                            clear_display(c);
                                        }
                                        if c.busy() {
                                            if secondary(ui, l("取消")) {
                                                c.cancel();
                                            }
                                            super::inline_loading(ui);
                                        } else {
                                            if !c.connected()
                                                && super::redis_text::tool(
                                                    ui,
                                                    "key",
                                                    l("密码 · 仅本次使用"),
                                                )
                                            {
                                                c.password_open = !c.password_open;
                                                if !c.password_open {
                                                    c.password = Default::default();
                                                }
                                                c.focus = true;
                                            }
                                            if !c.text.trim().is_empty() {
                                                run = super::redis_text::tool(
                                                    ui,
                                                    "mqtt-play",
                                                    l("执行"),
                                                );
                                            }
                                        }
                                    },
                                );
                            },
                        );
                        if c.password_open {
                            let hint = if p.has_password() {
                                l("留空使用已保存的密码")
                            } else {
                                l("密码 · 仅本次使用")
                            };
                            let focus = ui.is_enabled() && std::mem::take(&mut c.focus);
                            let submitted = ui
                                .scope(|ui| {
                                    ui.set_width(ui.available_width().min(310.));
                                    super::check::master(ui, &mut c.password, hint, focus).1
                                })
                                .inner;
                            if submitted {
                                c.focus = true;
                            }
                        }
                    });
                if c.busy() {
                    super::progress_line(ui, ui.available_rect_before_wrap());
                }
                let y = ui.cursor().top() - ui.spacing().item_spacing.y;
                ui.painter().hline(
                    ui.max_rect().x_range(),
                    y,
                    ui.visuals().widgets.noninteractive.bg_stroke,
                );
                let area = ui.available_rect_before_wrap();
                let blank = ui.interact(area, ui.id().with("surface"), egui::Sense::click());
                if blank.clicked() && !c.busy() {
                    c.focus = true;
                    c.dismiss = true;
                }
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .stick_to_bottom(true)
                    .show(ui, |ui| {
                        egui::Frame::new()
                            .inner_margin(egui::Margin::symmetric(12, 6))
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                let mut bands = Bands::new(ui, area);
                                replies(ui, c, self.book.mono_font, &mut bands);
                                if c.help {
                                    let help = COMMANDS
                                        .iter()
                                        .map(|v| syntax(v.0, v.1))
                                        .collect::<Vec<_>>()
                                        .join("\n");
                                    bands.label(ui, console_line(help), false);
                                }
                                if let Some(err) = c.error {
                                    bands.label(
                                        ui,
                                        console_line(l(err)).color(theme::colors(ui).failure),
                                        false,
                                    );
                                }
                                if let Some(command) = c.pending_command() {
                                    bands.label(
                                        ui,
                                        console_line(format!("redis[{db}] › {command}"))
                                            .color(theme::colors(ui).muted),
                                        true,
                                    );
                                    bands.fill(ui.cursor().top());
                                } else {
                                    bands.prompt(ui.cursor().top(), bands.step);
                                    bands.fill(ui.cursor().top() + bands.step);
                                    let enter = prompt(ui, c, db);
                                    if enter || run {
                                        c.submit(p, ui.ctx(), &self.runtime);
                                    }
                                }
                            });
                    });
            });
        });
    }
}
const ROW: f32 = 19.;
fn console_line(text: impl Into<String>) -> RichText {
    RichText::new(text)
        .monospace()
        .size(13.)
        .line_height(Some(ROW))
}
// Measure wrapped text only once. Stripes follow the actual galley, so a
// fractional display scale or a long reply cannot shift subsequent rows.
struct Bands {
    painter: egui::Painter,
    area: egui::Rect,
    colors: [egui::Color32; 2],
    ink: egui::Color32,
    odd: bool,
    step: f32,
}
impl Bands {
    fn new(ui: &mut Ui, area: egui::Rect) -> Self {
        let scale = ui.ctx().pixels_per_point();
        let step = (ROW * scale).round() / scale;
        ui.spacing_mut().item_spacing.y = 0.;
        ui.spacing_mut().interact_size.y = step;
        Self {
            painter: ui.painter_at(area),
            area,
            colors: theme::reading::stripes(ui, theme::reading::workspace_paper(ui)),
            ink: Tone::Host.ink(ui.visuals().dark_mode),
            odd: false,
            step,
        }
    }
    fn enabled(&self) -> bool {
        self.colors != [egui::Color32::TRANSPARENT; 2]
    }
    fn prompt(&mut self, y: f32, height: f32) {
        theme::reading::prompt_band(
            &self.painter,
            self.area,
            y,
            height,
            self.ink,
            self.enabled(),
        );
        self.odd = !self.odd;
    }
    fn stripe(&mut self, y: f32, height: f32) {
        let shade = self.colors[usize::from(self.odd)];
        self.odd = !self.odd;
        let clip = self.painter.clip_rect();
        if shade != egui::Color32::TRANSPARENT && y < clip.bottom() && y + height > clip.top() {
            let rect = egui::Rect::from_min_size(
                egui::pos2(self.area.left() + 5., y),
                egui::vec2((self.area.width() - 7.).max(1.), height),
            );
            self.painter.rect_filled(rect, 0., shade);
        }
    }
    fn label(&mut self, ui: &mut Ui, text: impl Into<egui::WidgetText>, command: bool) {
        let g = text.into().into_galley(
            ui,
            Some(egui::TextWrapMode::Wrap),
            ui.available_width(),
            egui::TextStyle::Body,
        );
        let y = ui.cursor().top();
        if command {
            self.prompt(y, g.size().y);
        } else {
            let mut start = 0.;
            for row in &g.rows {
                if row.ends_with_newline {
                    let end = row.rect().bottom();
                    self.stripe(y + start, end - start);
                    start = end;
                }
            }
            self.stripe(y + start, g.size().y - start);
        }
        ui.add(egui::Label::new(g).selectable(true));
    }
    fn fill(&mut self, y: f32) {
        if self.enabled() {
            let n = ((self.painter.clip_rect().bottom() - y) / self.step).ceil() as usize;
            for i in 0..n {
                self.stripe(y + i as f32 * self.step, self.step);
            }
        }
    }
}
fn replies(ui: &mut Ui, c: &mut Console, mono: crate::model::MonoFont, bands: &mut Bands) {
    let dark = ui.visuals().dark_mode;
    let width = ui.available_width();
    let scale = ui.ctx().pixels_per_point();
    for (i, line) in c.lines.iter_mut().enumerate() {
        if let Some((w, dpi, font, h, flip)) = line.layout
            && (w, dpi, font) == (width, scale, mono)
            && !ui.is_rect_visible(egui::Rect::from_min_size(
                ui.cursor().min,
                egui::vec2(width, h),
            ))
        {
            bands.odd ^= flip;
            ui.allocate_space(egui::vec2(width, h));
            continue;
        }
        let before = bands.odd;
        let hidden = line.hidden;
        let row = ui.push_id(i, |ui| {
            let mut job = egui::text::LayoutJob::default();
            let mut append = |text: &str, tone: Tone| {
                job.append(
                    text,
                    0.,
                    egui::TextFormat {
                        font_id: egui::FontId::monospace(13.),
                        line_height: Some(ROW),
                        color: tone.shell(dark),
                        ..Default::default()
                    },
                );
            };
            append(&format!("redis[{}] › ", c.db), Tone::Host);
            let end = line.command.find(' ').unwrap_or(line.command.len());
            append(&line.command[..end], Tone::Command);
            append(&line.command[end..], Tone::Plain);
            bands.label(ui, job, true);
            if line.hidden {
                bands.stripe(ui.cursor().top(), bands.step);
                if ui.link(console_line(l("显示预览"))).clicked() {
                    line.hidden = false;
                }
            } else {
                bands.label(ui, console_line(line.reply.as_str()), false);
            }
        });
        line.layout = (line.hidden == hidden).then_some((
            width,
            scale,
            mono,
            row.response.rect.height(),
            before != bands.odd,
        ));
    }
}
fn syntax(verb: &str, n: usize) -> String {
    let suffix = match n {
        0 => "",
        1 => " <key>",
        2 => " <key> <field>",
        _ => " <key> <start> <end>",
    };
    format!("{verb}{suffix}")
}
fn candidates(c: &Console) -> Vec<(&'static str, usize)> {
    if c.dismiss || c.text.is_empty() || c.text.contains(' ') || c.history.is_some() {
        return vec![];
    }
    let prefix = c.text.to_ascii_uppercase();
    COMMANDS
        .iter()
        .filter(|v| v.0.starts_with(&prefix))
        .take(6)
        .map(|v| (v.0, v.1))
        .collect()
}
fn cycle(current: Option<usize>, n: usize, down: bool) -> Option<usize> {
    if n == 0 {
        return None;
    }
    Some(if down {
        current.map_or(0, |i| (i + 1) % n)
    } else {
        (current.unwrap_or(0) + n - 1) % n
    })
}
fn accept(c: &mut Console, (verb, n): (&str, usize)) {
    *c.text = if n == 0 {
        verb.into()
    } else {
        format!("{verb} ")
    };
    c.choice = None;
    c.dismiss = true;
    c.focus = true;
}
fn history(c: &mut Console, down: bool) {
    let len = c.lines.len();
    if len == 0 {
        return;
    }
    if c.history.is_none() {
        if down {
            return;
        }
        c.scratch = c.text.clone();
    }
    let i = c.history.unwrap_or(len);
    let next = if down {
        (i + 1).min(len)
    } else {
        i.saturating_sub(1)
    };
    c.history = (next < len).then_some(next);
    c.text = c
        .lines
        .get(next)
        .map_or_else(|| std::mem::take(&mut c.scratch), |v| v.command.clone());
    c.focus = true;
}
fn clear_display(c: &mut Console) {
    let draft = std::mem::take(&mut c.text);
    c.clear();
    c.text = draft;
    c.dismiss = true;
}
fn prompt(ui: &mut Ui, c: &mut Console, db: &str) -> bool {
    let id = ui.id().with("prompt");
    let focused = ui.is_enabled() && ui.memory(|m| m.has_focus(id));
    if focused {
        let hints = candidates(c);
        let pressed = |key| ui.input_mut(|i| i.consume_key(Modifiers::NONE, key));
        if ui.input_mut(|i| i.consume_key(Modifiers::CTRL, Key::L)) {
            clear_display(c);
        } else if pressed(Key::Escape) {
            c.dismiss = true;
            c.choice = None;
        } else if pressed(Key::ArrowDown) {
            if hints.is_empty() {
                history(c, true);
            } else {
                c.choice = cycle(c.choice, hints.len(), true);
            }
        } else if pressed(Key::ArrowUp) {
            if hints.is_empty() {
                history(c, false);
            } else {
                c.choice = cycle(c.choice, hints.len(), false);
            }
        } else if let Some(&hint) = hints.get(c.choice.unwrap_or(0))
            && (pressed(Key::Tab) || c.choice.is_some() && pressed(Key::Enter))
        {
            accept(c, hint);
        }
    }
    let (input, enter) = ui
        .horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 7.;
            let ink = Tone::Host.shell(ui.visuals().dark_mode);
            ui.label(console_line(format!("redis[{db}] ›")).strong().color(ink));
            let mut edit = theme::embedded_edit(&mut *c.text)
                .id(id)
                .font(egui::FontId::monospace(13.))
                .char_limit(1025)
                .desired_width(ui.available_width().max(1.));
            if c.lines.is_empty() && !c.help && c.error.is_none() {
                edit = edit.hint_text(super::placeholder(ui, l("只读控制台 · 输入 HELP 查看命令")));
            }
            let mut out = edit.show(ui);
            if out.response.changed() {
                c.choice = None;
                c.scratch = Default::default();
                c.dismiss = false;
                c.history = None;
            }
            out.state.clear_undoer();
            if ui.is_enabled() && std::mem::take(&mut c.focus) {
                out.response.request_focus();
                out.response.scroll_to_me(None);
                out.state
                    .cursor
                    .set_char_range(Some(egui::text::CCursorRange::one(
                        egui::text::CCursor::new(c.text.chars().count()),
                    )));
            }
            out.state.store(ui.ctx(), id);
            let enter = focused
                && out.response.lost_focus()
                && ui.input(|i| {
                    i.key_pressed(Key::Enter)
                        && !i.events.iter().any(|e| matches!(e, egui::Event::Ime(_)))
                });
            if out.response.changed() || out.response.gained_focus() {
                out.response.scroll_to_me(None);
            }
            (out.response, enter)
        })
        .inner;
    let menu_id = id.with("commands");
    let show = ui.is_enabled()
        && !enter
        && ui.is_rect_visible(input.rect)
        && (input.has_focus()
            || c.menu_open
            || super::controls::choosing_completion(ui, &input, menu_id));
    c.menu_open = false;
    if show {
        let choices = candidates(c);
        if !choices.is_empty() {
            let bounds = ui.clip_rect().intersect(ui.ctx().content_rect());
            let width = 310_f32.min((bounds.width() - 20.).max(1.));
            let left = input
                .rect
                .left()
                .min(bounds.right() - width - 10.)
                .max(bounds.left());
            let height = 18. + 30. * choices.len() as f32;
            let top = if input.rect.bottom() + height > bounds.bottom() {
                (input.rect.top() - height).max(bounds.top())
            } else {
                input.rect.bottom() + 2.
            };
            let menu = egui::Area::new(menu_id)
                .order(egui::Order::Foreground)
                .movable(false)
                .fixed_pos(egui::pos2(left, top))
                .show(ui.ctx(), |ui| {
                    theme::popup(ui).show(ui, |ui| {
                        ui.set_width(width);
                        ui.spacing_mut().item_spacing.y = 2.;
                        for (i, &hint) in choices.iter().enumerate() {
                            let row = ui
                                .push_id(hint.0, |ui| {
                                    super::styled_row(
                                        ui,
                                        "redis",
                                        &syntax(hint.0, hint.1),
                                        c.choice == Some(i),
                                        28.,
                                        super::RowStyle::Completion,
                                        "",
                                    )
                                })
                                .inner;
                            if row.clicked() {
                                accept(c, hint);
                                input.request_focus();
                            }
                        }
                    })
                });
            c.menu_open =
                menu.response.contains_pointer() && ui.input(|i| i.pointer.primary_down());
        }
    }
    enter
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn click_completes_and_returns_to_redis_prompt() -> crate::ui::ops_lab::TestResult {
        use crate::ui::ops_lab::{click, frame, scene};
        let ctx = scene();
        let mut c = Console::default();
        *c.text = "GE".into();
        c.focus = true;
        let mut paint = |ui: &mut Ui| {
            assert!(!prompt(ui, &mut c, "0"));
        };
        frame(&ctx, vec![], &mut paint);
        click(&ctx, "GET <key>", &mut paint)?;
        frame(&ctx, vec![], &mut paint);
        frame(&ctx, vec![egui::Event::Text("demo".into())], &mut paint);
        assert_eq!(c.text.as_str(), "GET demo");
        Ok(())
    }
    #[test]
    fn measured_history_keeps_content_height_and_last_reply_through_resize() {
        let mut c = Console::default();
        for i in 0..100 {
            c.lines.push_back(crate::keys::console::Line {
                command: zeroize::Zeroizing::new(format!("GET item:{i}")),
                reply: zeroize::Zeroizing::new(format!(
                    "{}last-{i}",
                    "abcdefgh ijklmnop ".repeat(i % 13)
                )),
                hidden: false,
                layout: None,
            });
        }
        let ctx = egui::Context::default();
        let mut wide = 0.;
        for width in [690., 324., 690.] {
            let mut height = 0.;
            for pass in 0..3 {
                let out = ctx.run(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(width, 320.),
                        )),
                        ..Default::default()
                    },
                    |ctx| {
                        egui::CentralPanel::default().show(ctx, |ui| {
                            let scroll = egui::ScrollArea::vertical()
                                .max_height(225.)
                                .stick_to_bottom(true)
                                .show(ui, |ui| {
                                    let mut bands = Bands::new(ui, ui.clip_rect());
                                    replies(ui, &mut c, Default::default(), &mut bands)
                                });
                            if pass == 0 {
                                height = scroll.content_size.y;
                            } else {
                                assert!((height - scroll.content_size.y).abs() < 1.);
                            }
                        });
                    },
                );
                if pass == 2 {
                    assert!(out.shapes.iter().any(|s|matches!(&s.shape,egui::Shape::Text(t) if t.galley.text().ends_with("last-99"))));
                }
            }
            if width == 690. {
                if wide != 0. {
                    assert_eq!(height, wide);
                }
                wide = height;
            } else {
                assert!(height > wide, "{height} <= {wide}");
            }
        }
    }

    #[test]
    fn bands_track_wrapping_and_fractional_scales() -> crate::ui::ops_lab::TestResult {
        for scale in [1., 1.25, 1.5, 1.75, 2.] {
            let ctx = egui::Context::default();
            let mut input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(240., 1800.),
                )),
                ..Default::default()
            };
            input
                .viewports
                .entry(egui::ViewportId::ROOT)
                .or_default()
                .native_pixels_per_point = Some(scale);
            let output = ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    assert_eq!(ui.ctx().pixels_per_point(), scale);
                    let mut bands = Bands::new(ui, ui.clip_rect());
                    bands.colors = [egui::Color32::YELLOW, egui::Color32::GREEN];
                    for _ in 0..25 {
                        bands.label(ui, console_line("redis[3] › GET demo"), true);
                        bands.label(ui, console_line("one\ntwo"), false);
                    }
                    assert!(bands.odd);
                    let start = ui.cursor().top();
                    bands.label(ui, console_line("long ".repeat(20)), false);
                    assert!(
                        ui.cursor().top() - start > bands.step * 2.,
                        "scale {scale}, width {}, height {}",
                        ui.available_width(),
                        ui.cursor().top() - start
                    );
                    assert!(!bands.odd);
                });
            });
            // Compare painted bands to the actual text. Layout may round each
            // widget on the GUI grid in addition to rounding each font row.
            let mut backgrounds = output.shapes.iter().filter_map(|s| match &s.shape {
                egui::Shape::Rect(r)
                    if [egui::Color32::YELLOW, egui::Color32::GREEN].contains(&r.fill) =>
                {
                    Some(r.rect)
                }
                _ => None,
            });
            let mut count = 0;
            for s in &output.shapes {
                if let egui::Shape::Text(t) = &s.shape
                    && t.galley.text() == "one\ntwo"
                {
                    for row in &t.galley.rows {
                        let rect = backgrounds.next().ok_or("missing result stripe")?;
                        let drift = rect.top() - t.pos.y - row.rect().top();
                        assert!(drift.abs() * scale < 1., "scale {scale} drift {drift}");
                        count += 1;
                    }
                }
            }
            assert_eq!(count, 50);
            assert!(backgrounds.next().ok_or("missing wrapped stripe")?.height() > 2. * ROW);
            assert!(backgrounds.next().is_none());
        }
        Ok(())
    }

    #[test]
    fn browsing_history_restores_unsubmitted_input() {
        let mut c = Console::default();
        c.lines.push_back(crate::keys::console::Line {
            command: zeroize::Zeroizing::new("GET item".into()),
            reply: Default::default(),
            hidden: false,
            layout: None,
        });
        *c.text = "GET draft".into();
        history(&mut c, false);
        assert_eq!(c.text.as_str(), "GET item");
        history(&mut c, true);
        assert_eq!(c.text.as_str(), "GET draft");
        assert!(c.scratch.is_empty());
    }
    #[test]
    fn no_default_and_wrap_at_both_ends() {
        let mut c = Console::default();
        *c.text = "hg".into();
        let v = candidates(&c);
        assert_eq!(v[0].0, "HGET");
        assert_eq!(c.choice, None);
        assert_eq!(cycle(None, 2, false), Some(1));
        assert_eq!(cycle(Some(0), 2, false), Some(1));
        assert_eq!(cycle(Some(1), 2, true), Some(0));
        assert_eq!(cycle(None, 0, true), None);
        accept(&mut c, v[0]);
        assert_eq!(c.text.as_str(), "HGET ");
        assert!(candidates(&c).is_empty());
    }
}
