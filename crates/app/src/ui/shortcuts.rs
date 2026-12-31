//! One registry drives the settings recorder, dispatch and visible hints.
use super::{localize as l, secondary};
use crate::egui::{self, Context, Event, Key, Modifiers, Ui};
use std::collections::BTreeMap;
type Saved = BTreeMap<String, String>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Action {
    Library,
    Connections,
    Settings,
    Theme,
    Find,
    Next,
    Previous,
    Save,
    Execute,
    Complete,
    Monitor,
    Refresh,
    Replace,
}
use Action::*;
const ACTIONS: [Action; 13] = [
    Library,
    Connections,
    Settings,
    Theme,
    Find,
    Next,
    Previous,
    Save,
    Execute,
    Complete,
    Monitor,
    Refresh,
    Replace,
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Binding {
    DoubleShift,
    Off,
    Chord { ctrl: bool, shift: bool, key: Key },
}

impl Binding {
    fn chord(ctrl: bool, shift: bool, key: Key) -> Self {
        Self::Chord { ctrl, shift, key }
    }
    fn label(self) -> String {
        match self {
            Self::Off => String::new(),
            Self::DoubleShift => "Shift Shift".into(),
            Self::Chord { ctrl, shift, key } => format!(
                "{}{}{}",
                if ctrl { "Ctrl+" } else { "" },
                if shift { "Shift+" } else { "" },
                if key == Key::Comma { "," } else { key.name() }
            ),
        }
    }
    fn from_event(key: Key, m: Modifiers) -> Option<Self> {
        let ctrl = m.ctrl || m.command;
        let function = matches!(
            key,
            Key::F1
                | Key::F2
                | Key::F3
                | Key::F4
                | Key::F5
                | Key::F6
                | Key::F7
                | Key::F8
                | Key::F9
                | Key::F10
                | Key::F11
                | Key::F12
        );
        let letter = key.name().len() == 1 && key.name().as_bytes()[0].is_ascii_alphanumeric();
        if Self::reserved(key, m)
            || m.alt
            || m.mac_cmd
            || (!ctrl && !function)
            || !(function
                || letter
                || matches!(
                    key,
                    Key::Space | Key::Enter | Key::Comma | Key::Period | Key::Slash
                ))
        {
            return None;
        }
        Some(Self::chord(ctrl, m.shift, key))
    }
    fn reserved(key: Key, m: Modifiers) -> bool {
        (key == Key::F10 && m.shift)
            || ((m.ctrl || m.command)
                && (matches!(
                    key,
                    Key::C | Key::V | Key::X | Key::Z | Key::Y | Key::A | Key::L | Key::F4
                ) || (!m.shift && matches!(key, Key::W | Key::R))))
    }
    fn parse(value: &str) -> Option<Self> {
        if value.is_empty() {
            return Some(Self::Off);
        }
        let key = value.strip_prefix("Ctrl+").unwrap_or(value);
        let ctrl = key != value;
        let text = key.strip_prefix("Shift+").unwrap_or(key);
        let key = if text == "," {
            Key::Comma
        } else {
            Key::from_name(text)?
        };
        let binding = Self::from_event(
            key,
            Modifiers {
                ctrl,
                shift: value.contains("Shift+"),
                ..Default::default()
            },
        )?;
        (binding.label() == value).then_some(binding)
    }
    fn take(self, ctx: &Context, allow_repeat: bool) -> bool {
        let Self::Chord { ctrl, shift, key } = self else {
            return false;
        };
        ctx.input_mut(|i| {
            let mut fired = false;
            i.events.retain(|event| {
                if let Event::Key {
                    key: k,
                    modifiers: m,
                    pressed: true,
                    repeat,
                    ..
                } = event
                    && *k == key
                    && (m.ctrl || m.command) == ctrl
                    && m.shift == shift
                    && !m.alt
                    && !m.mac_cmd
                {
                    fired |= allow_repeat || !*repeat;
                    return false;
                }
                true
            });
            fired
        })
    }
}
impl Action {
    fn info(self) -> (&'static str, &'static str, Binding) {
        let ctrl = |key| Binding::chord(true, false, key);
        let both = |key| Binding::chord(true, true, key);
        match self {
            Library => ("library", "速查库", Binding::DoubleShift),
            Connections => ("connections", "搜索连接和对象", ctrl(Key::K)),
            Settings => ("settings", "打开设置", ctrl(Key::Comma)),
            Theme => ("theme", "切换主题", both(Key::D)),
            Find => ("find", "查找", ctrl(Key::F)),
            Next => ("next", "下一个", Binding::chord(false, false, Key::F3)),
            Previous => ("previous", "上一个", Binding::chord(false, true, Key::F3)),
            Save => ("save", "保存", ctrl(Key::S)),
            Execute => ("execute", "执行查询", ctrl(Key::Enter)),
            Complete => ("complete", "SQL 补全", ctrl(Key::Space)),
            Refresh => ("refresh", "刷新", Binding::chord(false, false, Key::F5)),
            Replace => ("replace", "替换", ctrl(Key::H)),
            Monitor => ("monitor", "SSH 监控", both(Key::M)),
        }
    }
    fn key(self, ctx: &Context) -> Binding {
        ctx.data(|d| d.get_temp::<Binding>(self.id()))
            .unwrap_or_else(|| self.info().2)
    }
    fn id(self) -> egui::Id {
        egui::Id::new(("desk-shortcut", self as u8))
    }
    pub(crate) fn take(self, ctx: &Context) -> bool {
        self.key(ctx).take(ctx, matches!(self, Next | Previous))
    }
    pub(crate) fn label(self, ctx: &Context) -> String {
        self.key(ctx).label()
    }
    pub(crate) fn hint(self, ctx: &Context, label: &str) -> String {
        let key = self.label(ctx);
        if key.is_empty() {
            label.to_owned()
        } else {
            format!("{label} · {key}")
        }
    }
    pub(crate) fn double_shift(self, ctx: &Context) -> bool {
        self.key(ctx) == Binding::DoubleShift
    }
}

pub(super) fn sync(ctx: &Context, saved: &Saved) {
    let id = egui::Id::new("desktop.bindings");
    if ctx
        .data(|d| d.get_temp::<std::sync::Arc<Saved>>(id))
        .is_some_and(|m| m.as_ref() == saved)
    {
        return;
    }
    let editor = Editor::load(saved);
    ctx.data_mut(|d| {
        d.insert_temp(id, std::sync::Arc::new(saved.clone()));
        for a in ACTIONS {
            d.insert_temp(a.id(), editor.get(a));
        }
    });
}

pub(super) struct Editor {
    bindings: [Binding; ACTIONS.len()],
    listening: Option<Action>,
    message: String,
}
impl Default for Editor {
    fn default() -> Self {
        Self {
            bindings: ACTIONS.map(|a| a.info().2),
            listening: None,
            message: String::new(),
        }
    }
}
impl Editor {
    pub(super) fn load(saved: &Saved) -> Self {
        let mut result = Self::default();
        for a in ACTIONS {
            if let Some(b) = saved.get(a.info().0).and_then(|s| Binding::parse(s)) {
                result.bindings[a as usize] = b;
            }
        }
        if ACTIONS
            .iter()
            .any(|&a| result.conflict(a, result.get(a)).is_some())
        {
            return Self::default();
        }
        result
    }
    fn get(&self, a: Action) -> Binding {
        self.bindings[a as usize]
    }
    fn conflict(&self, a: Action, value: Binding) -> Option<Action> {
        ACTIONS
            .into_iter()
            .find(|&b| value != Binding::Off && b != a && self.get(b) == value)
    }
    pub(super) fn save(&self) -> Saved {
        ACTIONS
            .into_iter()
            .filter(|&a| self.get(a) != a.info().2)
            .map(|a| (a.info().0.into(), self.get(a).label()))
            .collect()
    }
    fn set(&mut self, a: Action, b: Binding) {
        if let Some(other) = self.conflict(a, b) {
            self.message = format!("{} · {}", l("快捷键已占用"), l(other.info().1));
            self.listening = Some(a);
        } else {
            self.bindings[a as usize] = b;
            self.stop();
        }
    }
    pub(super) fn stop(&mut self) {
        self.listening = None;
        self.message.clear();
    }
    pub(super) fn recording(&self) -> bool {
        self.listening.is_some()
    }
    pub(super) fn capture(&mut self, ctx: &Context) {
        let Some(target) = self.listening else { return };
        if !ctx.input(|i| i.focused) {
            self.stop();
            return;
        }
        let mut reserved = false;
        let input = ctx.input_mut(|i| {
            let mut event = None;
            i.events.retain(|e| match e {
                Event::Key {
                    pressed: true,
                    key,
                    modifiers,
                    repeat,
                    ..
                } => {
                    if !repeat && event.is_none() {
                        event = Some((*key, *modifiers));
                    }
                    false
                }
                // The Windows backend translates clipboard shortcuts before
                // emitting a key event. Never inspect or retain the payload.
                Event::Paste(_) | Event::Cut | Event::Copy => {
                    reserved = true;
                    false
                }
                Event::Text(_) => false,
                _ => true,
            });
            event
        });
        let Some((key, m)) = input else {
            if reserved {
                self.message = l("此快捷键已保留，请换一个组合键").into();
            }
            return;
        };
        if key == Key::Escape {
            self.stop()
        } else if key == Key::Backspace && m == Modifiers::NONE {
            self.set(target, Binding::Off)
        } else if Binding::reserved(key, m) {
            self.message = l("此快捷键已保留，请换一个组合键").into();
        } else if let Some(b) = Binding::from_event(key, m) {
            self.set(target, b)
        } else {
            self.message = l("请使用 Ctrl 组合键或 F1–F12").into();
        }
    }
    pub(super) fn show(&mut self, ui: &mut Ui, query: &str) -> bool {
        let matches = |s: &str| crate::search::contains(l(s), query);
        let mut found = false;
        for a in ACTIONS {
            let (_, label, initial) = a.info();
            let b = self.get(a);
            let shortcut = b.label();
            if !(matches("快捷键") || matches(label) || crate::search::contains(&shortcut, query))
            {
                continue;
            }
            if !found {
                found = true;
                ui.horizontal(|ui| {
                    ui.heading(l("快捷键"));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if secondary(ui, l("恢复本页默认")) {
                            *self = Self::default();
                        }
                    });
                });
                ui.add_space(6.);
            }
            let listening = self.listening == Some(a);
            ui.push_id(a.id(), |ui| {
                ui.horizontal(|ui| {
                    ui.set_height(34.);
                    let row = ui.available_rect_before_wrap();
                    let name = ui.add(egui::Label::new(l(label)).selectable(false));
                    let field = ui
                        .with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui
                                .add_enabled_ui(b != initial, |ui| {
                                    super::icon_button(
                                        ui,
                                        "cell-undo",
                                        l("恢复默认"),
                                        super::TOOL_BUTTON,
                                    )
                                    .clicked()
                                })
                                .inner
                            {
                                self.set(a, initial);
                            }
                            let text = if listening {
                                let m = ui.input(|i| i.modifiers);
                                match (m.ctrl || m.command, m.shift) {
                                    (true, true) => "Ctrl+Shift+…",
                                    (true, false) => "Ctrl+…",
                                    (false, true) => "Shift+…",
                                    _ => l("请按快捷键"),
                                }
                            } else if b == Binding::Off {
                                l("未设置")
                            } else {
                                &shortcut
                            };
                            super::theme::key_recorder(ui, text, listening).labelled_by(name.id)
                        })
                        .inner;
                    // Keep one keyboard focus stop and exclude the separate reset button.
                    let title = ui.interact(
                        row.with_max_x(field.rect.left()),
                        field.id.with("title"),
                        egui::Sense::click() - egui::Sense::focusable_noninteractive(),
                    );
                    let hit = field
                        .union(title)
                        .on_hover_cursor(egui::CursorIcon::PointingHand);
                    if hit.clicked() {
                        self.message.clear();
                        self.listening = Some(a);
                        hit.request_focus();
                        ui.ctx().request_repaint();
                    } else if listening && hit.clicked_elsewhere() {
                        self.stop();
                    }
                });
                if self.listening == Some(a) {
                    let hint = if self.message.is_empty() {
                        ui.small(l("Ctrl 组合键或 F1–F12 · Esc 取消 · Backspace 清除"))
                    } else {
                        ui.colored_label(ui.visuals().error_fg_color, &self.message)
                    };
                    if !listening {
                        hint.scroll_to_me(None);
                    }
                }
                ui.separator();
            });
        }
        found
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fire(key: Key, modifiers: Modifiers) -> Event {
        Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        }
    }
    #[test]
    fn recorded_shortcuts_roundtrip_and_conflicts_keep_the_previous_binding() {
        let ctx = Context::default();
        let mut editor = Editor::default();
        for action in ACTIONS {
            let binding = editor.get(action);
            if binding != Binding::DoubleShift {
                assert_eq!(Some(binding), Binding::parse(&binding.label()));
            }
        }
        let release = |key| Event::Key {
            key,
            physical_key: None,
            pressed: false,
            repeat: false,
            modifiers: Modifiers::NONE,
        };
        let record = |ed: &mut Editor, key, modifiers| {
            ed.listening = Some(Theme);
            let _ = ctx.run(
                egui::RawInput {
                    events: vec![fire(key, modifiers), release(key)],
                    ..Default::default()
                },
                |ctx| {
                    ed.capture(ctx);
                    assert!(!Find.take(ctx));
                },
            );
        };
        record(&mut editor, Key::F, Modifiers::CTRL);
        assert!(editor.recording() && !editor.message.is_empty());
        assert!(editor.save().is_empty());
        record(&mut editor, Key::Escape, Modifiers::NONE);
        assert!(!editor.recording());
        record(&mut editor, Key::F8, Modifiers::NONE);
        let saved = editor.save();
        sync(&ctx, &saved);
        assert_eq!(Theme.label(&ctx), "F8");
        assert_eq!(Editor::load(&saved).save(), saved);
        let _ = ctx.run(
            egui::RawInput {
                events: vec![
                    fire(Key::D, Modifiers::CTRL | Modifiers::SHIFT),
                    fire(Key::F8, Modifiers::SHIFT),
                    release(Key::F8),
                    fire(Key::F8, Modifiers::NONE),
                ],
                ..Default::default()
            },
            |ctx| {
                assert!(Theme.take(ctx));
                assert!(!Theme.take(ctx));
                assert_eq!(ctx.input(|i| i.events.len()), 3);
            },
        );
        record(&mut editor, Key::Backspace, Modifiers::NONE);
        assert_eq!(editor.get(Theme), Binding::Off);
        assert_eq!(Editor::load(&editor.save()).get(Theme), Binding::Off);
        sync(&ctx, &Saved::new());
        assert_eq!(Theme.label(&ctx), "Ctrl+Shift+D");
    }
    #[test]
    fn action_bindings_do_not_repeat_writes_or_leak_modifiers() {
        let ctx = Context::default();
        let mut editor = Editor::default();
        editor.set(Save, Binding::chord(false, false, Key::F7));
        let saved = editor.save();
        sync(&ctx, &saved);
        for pressed in [true, false] {
            let _ = ctx.run(
                egui::RawInput {
                    events: vec![
                        fire(Key::F7, Modifiers::NONE),
                        fire(Key::F3, Modifiers::NONE),
                    ],
                    ..Default::default()
                },
                |ctx| {
                    assert_eq!(Save.take(ctx), pressed);
                    assert!(Next.take(ctx));
                    assert!(!Previous.take(ctx));
                },
            );
        }
        assert_eq!(Save.label(&ctx), "F7");
        assert!(Binding::parse("Ctrl+Alt+F").is_none());
        assert!(Binding::parse("Ctrl+Shift+").is_none());
    }
    #[test]
    fn applied_keys_survive_vault_reopen_without_persisting_the_next_draft()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::{storage::Vault, ui::Desktop};
        use std::time::{Duration, Instant};
        let root = std::env::temp_dir().join(format!("fdshell-keys-{}", std::process::id()));
        std::fs::create_dir(&root)?;
        {
            use crate::ui::ops_lab::{click, frame, scene};
            let (vault, mut book) = Vault::test_store(root.clone())?;
            book.disable_updates = true;
            let ctx = scene();
            crate::ui::theme::reduce_motion(&ctx, true);
            let rt = tokio::runtime::Builder::new_current_thread().build()?;
            let mut app = Desktop::from_book(rt, &ctx, None, book, String::new());
            app.vault = Some(std::sync::Arc::new(vault));
            app.show_settings();
            app.shell
                .settings
                .as_mut()
                .ok_or("settings")?
                .keys
                .set(Refresh, Binding::Off);
            let mut draw = |ui: &mut Ui| {
                if let Some(d) = &mut app.shell.settings {
                    d.keys.capture(ui.ctx());
                }
                app.preferences(ui.ctx());
            };
            click(&ctx, l("快捷键"), &mut draw)?;
            // A second click on the same row should still leave it ready to record.
            click(&ctx, l("搜索连接和对象"), &mut draw)?;
            click(&ctx, l("请按快捷键"), &mut draw)?;
            for event in [Event::Copy, Event::Cut, Event::Paste("private".into())] {
                let out = frame(&ctx, vec![event], &mut draw);
                assert!(
                    out.shapes
                        .iter()
                        .any(|s| matches!(&s.shape, egui::Shape::Text(t)
                    if t.galley.text() == l("此快捷键已保留，请换一个组合键")))
                );
            }
            frame(&ctx, vec![fire(Key::F8, Modifiers::NONE)], &mut draw);
            click(&ctx, l("应用"), &mut draw)?;
            assert!(app.shell.settings.is_none() && app.saving.is_some());
            let start = Instant::now();
            while app.saving.is_some() && start.elapsed() < Duration::from_secs(5) {
                app.poll(&ctx);
                std::thread::sleep(Duration::from_millis(2));
            }
            assert!(app.saving.is_none());
            sync(&ctx, &app.book.shortcuts);
            assert_eq!(Connections.label(&ctx), "F8");
            app.show_settings();
            app.shell
                .settings
                .as_mut()
                .ok_or("settings")?
                .keys
                .set(Connections, Binding::Off);
            app.shell.settings = None;
        }
        {
            let (_vault, book) = Vault::test_store(root.clone())?;
            assert!(book.disable_updates);
            let ctx = Context::default();
            sync(&ctx, &book.shortcuts);
            assert_eq!(Connections.label(&ctx), "F8");
            assert_eq!(Refresh.label(&ctx), "");
            let _ = ctx.run(
                egui::RawInput {
                    events: vec![
                        fire(Key::K, Modifiers::CTRL),
                        fire(Key::F5, Modifiers::NONE),
                        fire(Key::F8, Modifiers::NONE),
                    ],
                    ..Default::default()
                },
                |ctx| {
                    assert!(Connections.take(ctx));
                    assert!(!Refresh.take(ctx));
                    assert_eq!(ctx.input(|i| i.events.len()), 2);
                },
            );
        }
        std::fs::remove_dir_all(root)?;
        Ok(())
    }
    #[test]
    fn text_editing_ime_and_platform_shortcuts_remain_reserved() {
        for (k, m) in [
            (Key::C, Modifiers::CTRL),
            (Key::F4, Modifiers::ALT),
            (Key::F10, Modifiers::SHIFT),
            (Key::Q, Modifiers::NONE),
            (Key::J, Modifiers::CTRL | Modifiers::ALT),
        ] {
            assert!(Binding::from_event(k, m).is_none());
        }
    }
}
