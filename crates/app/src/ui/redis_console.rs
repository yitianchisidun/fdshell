//! A console belongs to its own tab. It never borrows a data editor's WATCH connection.
use super::{Desktop, egui, glyph, localize as l, secondary, tabs::Tab};
use crate::keys::console::{COMMANDS, Console};
use egui::{Key, Modifiers, RichText, Ui};

impl Desktop {
    pub(crate) fn leave_console(&mut self) {
        self.queries.active = None;
        if let Some(id) = self.active_console.take()
            && let Some(c) = self.consoles.get_mut(&id)
        {
            c.password = Default::default();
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
                egui::Frame::new()
                    .inner_margin(egui::Margin::symmetric(14, 5))
                    .show(ui, |ui| {
                        ui.horizontal_wrapped(|ui| {
                            glyph(ui, "redis", 16.);
                            ui.add(
                                egui::Label::new(super::bold(
                                    &format!("{} / DB {db}", p.target()),
                                    14.,
                                ))
                                .truncate(),
                            );
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if secondary(ui, l("清空屏幕")) {
                                        c.clear();
                                    }
                                    if c.busy() {
                                        if secondary(ui, l("取消")) {
                                            c.cancel();
                                        }
                                        super::inline_loading(ui);
                                    }
                                },
                            );
                        });
                        if !c.busy()
                            && !c.connected()
                            && ((!p.has_password() && c.temporary.is_none()) || c.error.is_some())
                        {
                            ui.horizontal_wrapped(|ui| {
                                ui.scope(|ui| {
                                    ui.set_width(ui.available_width().min(242.));
                                    super::check::password(
                                        ui,
                                        &mut c.password,
                                        if p.has_password() {
                                            l("留空使用已保存的密码")
                                        } else {
                                            l("密码 · 仅本次使用")
                                        },
                                    );
                                });
                            });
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
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .stick_to_bottom(true)
                    .show(ui, |ui| {
                        egui::Frame::new()
                            .inner_margin(egui::Margin::symmetric(18, 8))
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                replies(ui, c, self.book.mono_font);
                                if c.help {
                                    ui.monospace(
                                        COMMANDS
                                            .iter()
                                            .map(|v| syntax(v.0, v.1))
                                            .collect::<Vec<_>>()
                                            .join("\n"),
                                    );
                                }
                                if let Some(err) = c.error {
                                    ui.colored_label(ui.visuals().error_fg_color, l(err));
                                }
                                if !c.busy() && prompt(ui, c, db) {
                                    c.submit(p, ui.ctx(), &self.runtime);
                                }
                            });
                    });
            });
        });
    }
}
fn replies(ui: &mut Ui, c: &mut Console, mono: crate::model::MonoFont) {
    let (blue, _, _) = super::hash::tones(ui);
    let width = ui.available_width();
    let scale = ui.ctx().pixels_per_point();
    for (i, line) in c.lines.iter_mut().enumerate() {
        if let Some((w, dpi, font, h)) = line.layout
            && (w, dpi, font) == (width, scale, mono)
            && !ui.is_rect_visible(egui::Rect::from_min_size(
                ui.cursor().min,
                egui::vec2(width, h),
            ))
        {
            ui.allocate_space(egui::vec2(width, h));
            continue;
        }
        let hidden = line.hidden;
        let row = ui.push_id(i, |ui| {
            ui.add(
                egui::Label::new(
                    RichText::new(format!("› {}", *line.command))
                        .monospace()
                        .strong()
                        .color(blue),
                )
                .wrap(),
            );
            if line.hidden {
                if secondary(ui, l("显示预览")) {
                    line.hidden = false;
                }
            } else {
                ui.add(egui::Label::new(RichText::new(line.reply.as_str()).monospace()).wrap());
            }
            ui.add_space(6.);
        });
        line.layout =
            (line.hidden == hidden).then_some((width, scale, mono, row.response.rect.height()));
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
fn prompt(ui: &mut Ui, c: &mut Console, db: &str) -> bool {
    let id = ui.id().with("prompt");
    let focused = ui.is_enabled() && ui.memory(|m| m.has_focus(id));
    let mut execute = false;
    if focused {
        let hints = candidates(c);
        let pressed = |key| ui.input_mut(|i| i.consume_key(Modifiers::NONE, key));
        if pressed(Key::Escape) {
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
        } else if let Some(&hint) = c.choice.and_then(|i| hints.get(i))
            && (pressed(Key::Enter) || pressed(Key::Tab))
        {
            accept(c, hint);
        }
    }
    let mut has_focus = false;
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(format!("db{db} ›"))
                .monospace()
                .strong()
                .color(super::hash::tones(ui).1),
        );
        let mut out = crate::ui::theme::entry(
            crate::ui::theme::line_edit(&mut *c.text)
                .id(id)
                .font(egui::TextStyle::Monospace)
                .char_limit(1025)
                .hint_text(super::placeholder(ui, l("输入 Redis 命令，按 Enter 执行")))
                .frame(false)
                .desired_width((ui.available_width() - 86.).max(45.)),
        )
        .show(ui);
        if out.response.changed() {
            c.choice = None;
            c.scratch = Default::default();
            c.dismiss = false;
            c.history = None;
        }
        out.state.clear_undoer();
        if ui.is_enabled() && std::mem::take(&mut c.focus) {
            out.response.request_focus();
            out.state
                .cursor
                .set_char_range(Some(egui::text::CCursorRange::one(
                    egui::text::CCursor::new(c.text.chars().count()),
                )));
        }
        out.state.store(ui.ctx(), id);
        has_focus = out.response.has_focus();
        let enter = focused && out.response.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
        execute = secondary(ui, l("执行")) || enter;
    });
    if !execute && (focused || has_focus || c.menu_open) {
        let choices = candidates(c);
        c.menu_open = false;
        if !choices.is_empty() {
            let menu = ui.horizontal_top(|ui| {
                ui.add_space(38.);
                super::theme::popup(ui).show(ui, |ui| {
                    ui.set_width(ui.available_width().min(310.));
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 1.;
                        for (i, &hint) in choices.iter().enumerate() {
                            if super::styled_row(
                                ui,
                                "redis",
                                &syntax(hint.0, hint.1),
                                c.choice == Some(i),
                                27.,
                                super::RowStyle::Completion,
                                "",
                            )
                            .clicked()
                            {
                                accept(c, hint);
                            }
                        }
                    });
                });
            });
            c.menu_open = ui.is_enabled()
                && (has_focus
                    || menu.response.contains_pointer() && ui.input(|i| i.pointer.primary_down()));
        }
    } else {
        c.menu_open = false;
    }
    execute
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
                                .show(ui, |ui| replies(ui, &mut c, Default::default()));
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
