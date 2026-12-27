//! One draft owns one cancellable test. A field change drops both task and result.
use super::{Profile, egui, localize as l, theme::Caption as _};
use egui::{Ui, vec2};
use tokio::runtime::Runtime;
use zeroize::Zeroizing;

type Outcome = Result<u128, &'static str>;
type Pending = crate::task::Task<(u128, Option<String>)>;
#[derive(Default)]
pub(crate) struct Check {
    pub(super) connection_page: usize,
    pending: Option<Pending>,
    dm_probe: Option<crate::task::Task<bool>>,
    dm_installed: Option<bool>,
    dm_picker: Option<crate::files::picker::Selection>,
    dm_preview: Option<Zeroizing<String>>,
    pub(super) pem: Option<crate::task::Task<Option<Zeroizing<String>>>>,
    preview: Option<Zeroizing<String>>,
    result: Option<Outcome>,
    fingerprint: Option<String>,
    pub(super) port_input: Option<String>,
    pub(crate) access: super::connect::Access,
}
impl Check {
    pub(super) fn reset_form(&mut self) {
        *self = Self {
            access: std::mem::take(&mut self.access),
            ..Self::default()
        };
    }
    pub(super) fn invalidate_input(&mut self) {
        let driver = (self.dm_probe.take(), self.dm_installed.take());
        let picker = self.dm_picker.take();
        self.reset_form();
        self.dm_picker = picker;
        (self.dm_probe, self.dm_installed) = driver;
    }
    // This only detects absence. The adapter verifies the driver hash before use.
    pub(super) fn dm_driver(&mut self, ui: &mut Ui, rt: &Runtime) {
        let jar = crate::catalog::dm::JAR;
        let folder = "fdshell/drivers";
        if self.dm_installed.is_none() && self.dm_probe.is_none() {
            self.dm_probe = Some(crate::task::Task::start(
                rt,
                ui.ctx(),
                "缺少达梦 JDBC 驱动",
                async move {
                    let Some(base) = std::env::var_os("LOCALAPPDATA") else {
                        return Ok(false);
                    };
                    let path = std::path::PathBuf::from(base).join(folder).join(jar);
                    Ok(tokio::fs::metadata(path).await.is_ok_and(|m| m.is_file()))
                },
            ));
        }
        if let Some(result) = self.dm_probe.as_mut().and_then(crate::task::Task::poll) {
            self.dm_installed = Some(result.unwrap_or(false));
            self.dm_probe = None;
        }
        let title = if self.dm_installed == Some(false) {
            egui::RichText::new(l("缺少达梦 JDBC 驱动")).color(ui.visuals().warn_fg_color)
        } else {
            egui::RichText::new(format!("{}  ·  JDBC  ·  Java 17+", l("驱动")))
        };
        crate::ui::theme::disclosure(title).show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.caption(l("安装目录"));
                ui.monospace(r"%LOCALAPPDATA%\fdshell\drivers");
                if super::icon_button(ui, "copy-path", l("复制"), vec2(26., 26.)).clicked() {
                    ui.ctx().copy_text(r"%LOCALAPPDATA%\fdshell\drivers".into());
                }
            });
            ui.monospace(jar);
            ui.caption(l(
                "请安装或校验达梦驱动，运行 scripts/install_dm_driver.ps1。",
            ));
        });
    }
    pub(super) fn dm_tls(&mut self, ui: &mut Ui, p: &mut Profile) {
        use crate::files::picker::{self, Pick};
        use tokio::sync::oneshot::error::TryRecvError;
        if !p.tls {
            self.dm_picker = None;
            self.dm_preview = None;
            p.dm_keystore.clear();
            let _ = p.set_dm_store_pass("");
            ui.colored_label(
                ui.visuals().warn_fg_color,
                l("未启用 TLS，请仅在可信网络使用。"),
            );
            return;
        }
        if let Some(dialog) = &mut self.dm_picker {
            match dialog.try_recv() {
                Err(TryRecvError::Empty) => (),
                result => {
                    self.dm_picker = None;
                    match result {
                        Ok(Some(paths)) => {
                            if let Some(path) = paths.first().and_then(|s| s.to_str()) {
                                p.dm_keystore = path.to_owned();
                            } else {
                                self.result = Some(Err(crate::model::DM_STORE_PATH));
                            }
                        }
                        Ok(None) => (),
                        Err(_) => self.result = Some(Err(picker::FAILED)),
                    }
                }
            }
        }
        ui.add_space(4.);
        ui.columns(2, |c| {
            c[0].label(l("达梦密钥库"))
                .on_hover_text(l("证书 SAN 须匹配主机，密钥库需包含 ca。"));
            c[0].horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 4.;
                let width = (ui.available_width() - 36.).max(64.);
                ui.add_enabled_ui(self.dm_picker.is_none(), |ui| {
                    ui.add_sized(
                        vec2(width, 32.),
                        crate::ui::theme::entry(
                            egui::TextEdit::singleline(&mut p.dm_keystore)
                                .vertical_align(egui::Align::Center)
                                .hint_text(super::placeholder(ui, ".keystore")),
                        ),
                    )
                    .on_hover_text(l("证书 SAN 须匹配主机，密钥库需包含 ca。"));
                    if super::icon_button(ui, "folder", l("选择文件"), vec2(32., 32.)).clicked()
                    {
                        match Pick::DmKeystore.open(ui.ctx().clone()) {
                            Ok(picker) => self.dm_picker = Some(picker),
                            Err(e) => self.result = Some(Err(e)),
                        }
                    }
                });
            });
            let saved = p.has_dm_store_pass();
            if !saved {
                self.dm_preview = None;
                let _ = p.set_dm_store_pass("");
            }
            c[1].label(l("密钥库密码")).on_hover_text(l("在本机保存"));
            c[1].add_enabled_ui(p.dm_store_valid() && self.dm_picker.is_none(), |ui| {
                // Use a separate masked editor. Only a changed password gets
                // sealed; merely revealing a saved secret leaves the draft intact.
                let mut pass = Zeroizing::<String>::default();
                let hint = if saved {
                    "••••••••"
                } else {
                    l("密钥库密码")
                };
                if field(
                    ui,
                    &mut pass,
                    hint,
                    true,
                    false,
                    saved.then_some((Secret::Dm(p), &mut self.dm_preview)),
                )
                .0 && let Err(e) = p.set_dm_store_pass(&pass)
                {
                    self.result = Some(Err(e));
                }
            });
        });
        if !p.dm_keystore.is_empty() && !p.dm_store_valid() {
            ui.colored_label(ui.visuals().warn_fg_color, l(crate::model::DM_STORE_PATH));
        }
    }
    pub(super) fn credential(
        &mut self,
        ui: &mut Ui,
        value: &mut String,
        hint: &str,
        saved: Option<&Profile>,
    ) -> bool {
        if saved.is_none() {
            self.preview = None;
        }
        field(
            ui,
            value,
            hint,
            true,
            false,
            saved.map(|p| (Secret::Login(p), &mut self.preview)),
        )
        .0
    }
    pub(super) fn running(&self) -> bool {
        self.pending.is_some() || self.pem.is_some()
    }
    pub(super) fn picking(&self) -> bool {
        self.pem.is_some() || self.dm_picker.is_some()
    }
    pub(crate) fn poll(&mut self) -> Option<bool> {
        let result = self.pending.as_mut()?.poll()?;
        self.pending = None;
        match result {
            Ok((_, Some(key))) => {
                self.fingerprint = Some(key);
                None
            }
            other => {
                let result = other.map(|(ms, _)| ms);
                self.result = Some(result);
                Some(result.is_ok())
            }
        }
    }
    pub(super) fn success(&self, ui: &mut Ui) {
        if let Some(Ok(ms)) = self.result {
            let label = format!("{} · {ms} ms", l("连接成功"));
            ui.add(
                egui::Label::new(
                    egui::RichText::new(label)
                        .color(super::success(ui))
                        .size(13.),
                )
                .truncate(),
            );
        }
    }
    pub(super) fn has_message(&self) -> bool {
        matches!(self.result, Some(Err(_))) || self.fingerprint.is_some()
    }
    pub(super) fn status(&self, ui: &mut Ui) {
        if let Some(Err(err)) = self.result {
            ui.colored_label(ui.visuals().error_fg_color, l(err));
        }
        if let Some(key) = &self.fingerprint {
            ui.label(l(
                "首次连接，请核对主机指纹。信任后将保存到系统 SSH 已知主机列表。",
            ));
            ui.monospace(key);
        }
    }
    pub(super) fn control(
        &mut self,
        ui: &mut Ui,
        p: &Profile,
        input: &str,
        remember: bool,
        runtime: &Runtime,
    ) {
        let stop = self.running();
        let label = l(if stop {
            "停止测试"
        } else if self.fingerprint.is_some() {
            "信任并测试"
        } else {
            "测试连接"
        });
        let hit = ui.add(
            super::plain(label)
                .min_size(vec2(80., 32.))
                .tint(super::theme::colors(ui).hover),
        );
        let hit =
            if !p.database.is_empty() && matches!(p.driver.as_str(), "postgres" | "mysql" | "dm") {
                hit.on_hover_text(format!(
                    "{} · {}",
                    l(if p.driver == "dm" {
                        "模式名称"
                    } else {
                        "数据库名称"
                    }),
                    p.database
                ))
            } else if p.driver == "postgres" {
                hit.on_hover_text(l("未选库时通过 postgres 测试连接。"))
            } else {
                hit
            };
        if stop {
            super::inline_loading(ui);
        }
        if !hit.clicked()
            || (self.fingerprint.is_some() && (hit.double_clicked() || hit.triple_clicked()))
        {
            return;
        }
        self.result = None;
        if stop {
            self.pending = None;
            return;
        }
        if p.driver == "dm" {
            self.dm_installed = None;
        }
        let mut profile = p.clone();
        if profile.name.trim().is_empty() {
            profile.name = profile.host.clone();
        }
        if let Some(error) = profile.validation_error() {
            self.result = Some(Err(error));
            return;
        }
        if profile.driver == "ssh"
            && !input.is_empty()
            && !crate::askpass::valid_password(input.as_bytes())
        {
            self.result = Some(Err("SSH 密码不能包含换行或空字符，最多 1022 字节。"));
            return;
        }
        let use_saved = remember && input.is_empty() && profile.has_password();
        let secret = Zeroizing::new(input.to_owned());
        let approved = self.fingerprint.take();
        let task = Pending::start(runtime, ui.ctx(), "测试中断，请重试。", async move {
            let start = std::time::Instant::now();
            let password = if use_saved {
                profile.password()?
            } else {
                secret
            };
            let key =
                crate::adapter::test_connection(&profile, &password, approved.as_deref()).await?;
            Ok((start.elapsed().as_millis(), key))
        });
        self.pending = Some(task);
    }
}

pub(super) fn password(ui: &mut Ui, value: &mut String, hint: &str) -> bool {
    input(ui, value, hint, true)
}
pub(super) fn input(ui: &mut Ui, value: &mut String, hint: &str, masked: bool) -> bool {
    field(ui, value, hint, masked, false, None).0
}
pub(super) fn folder_name(ui: &mut Ui, value: &mut String, focus: bool) -> bool {
    field(ui, value, l("目录名称"), false, focus, None).1
}
pub(super) fn master(ui: &mut Ui, value: &mut String, hint: &str, request: bool) -> (bool, bool) {
    field(ui, value, hint, true, request, None)
}
pub(super) fn login(ui: &mut Ui, value: &mut String, focus: bool) -> bool {
    field(ui, value, l("密码"), true, focus, None).1
}
enum Secret<'a> {
    Login(&'a Profile),
    Dm(&'a Profile),
}
fn field(
    ui: &mut Ui,
    value: &mut String,
    hint: &str,
    masked: bool,
    request: bool,
    mut saved: Option<(Secret<'_>, &mut Option<Zeroizing<String>>)>,
) -> (bool, bool) {
    // Keep the editor in password mode even while displaying the transient preview.
    let width = ui.available_width();
    let (outer, _) = ui.allocate_exact_size(vec2(width, 32.), egui::Sense::hover());
    let rect = egui::Rect::from_center_size(outer.right_center() - vec2(16., 0.), vec2(28., 28.));
    // Scope visibility to this field and expire it if its tab or dialog disappears.
    let eye_id = ui.next_auto_id().with("reveal");
    let key = eye_id.with("visible");
    let frame = ui.ctx().cumulative_frame_nr();
    let was_visible = masked
        && ui.data(|d| {
            d.get_temp::<u64>(key)
                .is_some_and(|f| frame.saturating_sub(f) <= 1)
        });
    let enabled =
        masked && ui.is_enabled() && (was_visible || !value.is_empty() || saved.is_some());
    let eye = ui.interact(
        rect,
        eye_id,
        if enabled {
            egui::Sense::click()
        } else {
            egui::Sense::hover()
        },
    );
    let id = ui.next_auto_id().with(("text-input", masked));
    if request {
        ui.memory_mut(|m| m.request_focus(id));
    }
    let eye_focused = eye.has_focus();
    let focus = ui.memory(|m| m.has_focus(id)) || eye_focused;
    super::theme::field_face(ui, outer, focus);
    let mut inner = outer.shrink2(vec2(9., 1.));
    if masked {
        inner.max.x = rect.left() - 3.;
    }
    // Load into a short-lived masked editor on focus, never into a login attempt.
    // Only an actual edit promotes this buffer to the connection draft.
    let pressed = ui.input(|i| {
        i.pointer.any_pressed() && i.pointer.interact_pos().is_some_and(|p| inner.contains(p))
    });
    let editing =
        ui.is_enabled() && ui.input(|i| i.focused) && (pressed || ui.memory(|m| m.has_focus(id)));
    let clicked = eye.clicked();
    let hide = ui.input(|i| {
        !i.focused
            || i.key_pressed(egui::Key::Escape)
            || i.key_pressed(egui::Key::Tab)
            || (i.pointer.any_pressed()
                && !i.pointer.interact_pos().is_some_and(|p| outer.contains(p)))
    });
    let mut visible = enabled && !hide && (was_visible != clicked);
    let mut using_saved = false;
    let mut buffer = &mut *value;
    if (editing || visible)
        && !hide
        && buffer.is_empty()
        && let Some((profile, cache)) = saved.as_mut()
    {
        if cache.is_none() {
            **cache = match profile {
                Secret::Login(p) => p.password(),
                Secret::Dm(p) => p.dm_store_pass(),
            }
            .ok();
            if cache.is_none() && visible {
                visible = false;
                super::feedback::post(
                    ui.ctx(),
                    super::feedback::Tone::Failure,
                    "无法读取已保存的密码，请重新输入。",
                );
            }
        }
        if let Some(text) = cache.as_mut() {
            buffer = text;
            using_saved = true;
        }
    }
    let changed = ui
        .scope_builder(
            egui::UiBuilder::new()
                .max_rect(inner)
                .layout(egui::Layout::left_to_right(egui::Align::Center)),
            |ui| {
                // Use the real text layout for hit testing, selection and scrolling.
                // Password mode still prevents copying through TextEdit.
                let mut reveal = |ui: &Ui, text: &dyn egui::TextBuffer, _: f32| {
                    let font = egui::TextStyle::Body.resolve(ui.style());
                    ui.fonts_mut(|fonts| {
                        fonts.layout_job(egui::text::LayoutJob::simple_singleline(
                            text.as_str().to_owned(),
                            font,
                            ui.visuals().text_color(),
                        ))
                    })
                };
                let mut input = egui::TextEdit::singleline(buffer)
                    .id(id)
                    .password(masked)
                    .char_limit(if masked { 4096 } else { 253 })
                    .frame(false)
                    .margin(0)
                    .desired_width(inner.width())
                    .hint_text(super::placeholder(ui, hint));
                if visible {
                    input = input.layouter(&mut reveal);
                }
                let mut edit = input.show(ui);
                // TextEdit stores plaintext snapshots in shared state even in password mode.
                if masked {
                    edit.state.clear_undoer();
                }
                edit.response.changed()
            },
        )
        .inner;
    if changed
        && using_saved
        && let Some((_, cache)) = saved.as_mut()
        && let Some(mut text) = cache.take()
    {
        *value = std::mem::take(&mut *text);
    }
    let submitted = focus
        && !eye_focused
        && ui.input(|i| {
            i.key_pressed(egui::Key::Enter)
                && !i.events.iter().any(|ev| matches!(ev, egui::Event::Ime(_)))
        });
    if !masked {
        return (changed, submitted);
    }
    if let Some((_, cache)) = saved
        && (!editing && !visible || hide || (clicked && !visible))
    {
        *cache = None;
    }
    ui.data_mut(|d| {
        if visible {
            d.insert_temp(key, frame)
        } else {
            d.remove::<u64>(key)
        }
    });
    if enabled {
        super::icon_background(ui, &eye, rect);
    }
    let c = rect.center();
    let ink = ui
        .visuals()
        .weak_text_color()
        .gamma_multiply(if enabled { 1. } else { 0.5 });
    super::action_symbol(
        ui,
        if visible { "view-off" } else { "view" },
        egui::Rect::from_center_size(c, vec2(18., 18.)),
        ink,
    );
    let label = l(if visible {
        "隐藏密码"
    } else {
        "显示密码"
    });
    eye.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, enabled, label));
    if enabled {
        eye.on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_text(label);
    }
    (changed, submitted)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;
    use std::time::Duration;

    #[test]
    fn dm_key_password_editor_never_reuses_the_login() -> Result<(), &'static str> {
        let ctx = egui::Context::default();
        let mut p = Profile::new("dm");
        p.host = "localhost".into();
        p.user = "demo".into();
        p.dm_keystore = r"C:\dm\.keystore".into();
        p.set_password("login-canary")?;
        let mut check = Check::default();
        let mut frame = |p: &mut Profile, events| {
            ctx.run(
                egui::RawInput {
                    events,
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        vec2(520., 220.),
                    )),
                    ..Default::default()
                },
                |ctx| {
                    let before = p.clone();
                    egui::CentralPanel::default().show(ctx, |ui| check.dm_tls(ui, p));
                    if before != *p {
                        check.invalidate_input();
                    }
                },
            )
        };
        frame(&mut p, vec![]);
        let pos = egui::pos2(310., 46.);
        for pressed in [true, false] {
            frame(
                &mut p,
                vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
            );
        }
        for text in "key-canary".chars() {
            let out = frame(&mut p, vec![egui::Event::Text(text.to_string())]);
            assert!(!out.shapes.iter().any(|s| {
                matches!(&s.shape, egui::Shape::Text(t) if t.galley.text().contains("canary"))
            }));
        }
        assert_eq!(p.dm_store_pass()?.as_str(), "key-canary");
        assert_eq!(p.password()?.as_str(), "login-canary");
        p.dm_keystore = r"C:\other\.keystore".into();
        frame(&mut p, vec![]);
        assert!(p.dm_store_pass().is_err());
        p.dm_keystore = r"C:\dm\.keystore".into();
        assert!(p.dm_store_pass().is_err());
        p.set_dm_store_pass("test")?;
        p.tls = false;
        frame(&mut p, vec![]);
        assert!(p.dm_keystore.is_empty() && !p.has_dm_store_pass());
        Ok(())
    }

    #[test]
    fn saved_password_eye_is_a_toggle_and_never_populates_the_draft() -> Result<(), &'static str> {
        let ctx = egui::Context::default();
        let mut profile = Profile::new("ssh");
        profile.host = "localhost".to_string();
        profile.user = "test".to_string();
        profile.set_password("synthetic")?;
        let mut check = Check::default();
        let mut value = String::new();
        let mut pos = egui::Pos2::ZERO;
        for step in 0..9 {
            let events = if matches!(step, 1 | 2 | 4 | 5 | 6 | 7) {
                vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed: matches!(step, 1 | 4 | 6),
                        modifiers: egui::Modifiers::NONE,
                    },
                ]
            } else {
                vec![]
            };
            let _ = ctx.run(
                egui::RawInput {
                    events,
                    focused: step != 8,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        pos = ui.available_rect_before_wrap().right_top() + vec2(-16., 16.);
                        check.credential(ui, &mut value, "", Some(&profile));
                    });
                },
            );
            assert!(value.is_empty());
            assert_eq!(
                check.preview.is_some(),
                matches!(step, 2..=4 | 7),
                "step {step}"
            );
        }
        Ok(())
    }
    #[test]
    fn revealed_password_remains_editable_until_explicit_hide_or_blur() -> Result<(), &'static str>
    {
        use egui::{Event, Key, Modifiers};
        for saved in [false, true] {
            let ctx = egui::Context::default();
            let mut profile = Profile::new("redis");
            profile.host = "localhost".into();
            profile.set_password("abcde")?;
            let mut draft = if saved { String::new() } else { "abcde".into() };
            let mut check = Check::default();
            let mut eye = egui::Pos2::ZERO;
            let inside = egui::pos2(40., 24.);
            let key = |key, modifiers| Event::Key {
                key,
                modifiers,
                physical_key: None,
                pressed: true,
                repeat: false,
            };
            let pointer = |pos, pressed| {
                vec![
                    Event::PointerMoved(pos),
                    Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: Modifiers::NONE,
                    },
                ]
            };
            for step in 0..13 {
                let events = match step {
                    1 | 9 => pointer(eye, true),
                    2 | 10 => pointer(eye, false),
                    3 => pointer(inside, true),
                    4 => pointer(inside, false),
                    5 => vec![
                        key(Key::End, Modifiers::NONE),
                        key(Key::ArrowLeft, Modifiers::NONE),
                        Event::Text("!".into()),
                    ],
                    6 => vec![key(Key::A, Modifiers::COMMAND), Event::Copy],
                    7 => vec![Event::Text("next".into())],
                    8 => vec![key(Key::Escape, Modifiers::NONE)],
                    11 => pointer(egui::pos2(40., 100.), true),
                    _ => vec![],
                };
                let out = ctx.run(
                    egui::RawInput {
                        events,
                        focused: true,
                        ..Default::default()
                    },
                    |ctx| {
                        egui::CentralPanel::default().show(ctx, |ui| {
                            eye = ui.available_rect_before_wrap().right_top() + vec2(-16., 16.);
                            check.credential(ui, &mut draft, "", saved.then_some(&profile));
                        });
                    },
                );
                let expected = if step < 5 {
                    "abcde"
                } else if step < 7 {
                    "abcd!e"
                } else {
                    "next"
                };
                assert_eq!(
                    out.shapes.iter().any(
                        |s| matches!(&s.shape,egui::Shape::Text(t) if t.galley.text()==expected)
                    ),
                    matches!(step, 2..=7 | 10),
                    "step {step}, saved={saved}"
                );
                assert!(
                    !out.platform_output
                        .commands
                        .iter()
                        .any(|c| matches!(c, egui::OutputCommand::CopyText(_)))
                );
                assert_eq!(draft, if saved && step < 5 { "" } else { expected });
            }
            assert_eq!(profile.password()?.as_str(), "abcde");
        }
        Ok(())
    }
    #[test]
    fn saved_password_accepts_cursor_edits_and_select_all() -> Result<(), &'static str> {
        use egui::{Event, Key, Modifiers};
        let ctx = egui::Context::default();
        let mut p = Profile::new("redis");
        p.host = "localhost".into();
        p.set_password("abcde")?;
        let mut check = Check::default();
        let mut draft = String::new();
        let key = |key, modifiers| Event::Key {
            key,
            modifiers,
            physical_key: None,
            pressed: true,
            repeat: false,
        };
        let pos = egui::pos2(40., 24.);
        let click = |pressed| Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        for (events, expected) in [
            (vec![], ""),
            (vec![Event::PointerMoved(pos), click(true)], ""),
            (vec![click(false)], ""),
            (
                vec![
                    key(Key::End, Modifiers::NONE),
                    key(Key::ArrowLeft, Modifiers::NONE),
                    Event::Text("!".into()),
                ],
                "abcd!e",
            ),
            (
                vec![key(Key::A, Modifiers::COMMAND), Event::Text("next".into())],
                "next",
            ),
        ] {
            let _ = ctx.run(
                egui::RawInput {
                    events,
                    focused: true,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        check.credential(ui, &mut draft, "", Some(&p));
                    });
                },
            );
            assert_eq!(draft, expected);
        }
        assert_eq!(p.password()?.as_str(), "abcde");
        Ok(())
    }
    #[test]
    fn password_history_cannot_follow_a_reused_login_field() {
        let ctx = egui::Context::default();
        let mut value = String::new();
        for step in 0..5 {
            let events = match step {
                1 => vec![egui::Event::Text("first".into())],
                2 => vec![egui::Event::Text("-profile".into())],
                3 => {
                    assert_eq!(value, "first-profile");
                    value.clear();
                    vec![]
                }
                4 => vec![egui::Event::Key {
                    key: egui::Key::Z,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::COMMAND,
                }],
                _ => vec![],
            };
            let _ = ctx.run(
                egui::RawInput {
                    time: Some(f64::from(step)),
                    events,
                    focused: true,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        login(ui, &mut value, step == 0);
                    });
                },
            );
        }
        assert!(value.is_empty());
    }
    #[test]
    fn password_entry_returns_without_relocking_the_ui() {
        // Bound the wait even if the UI thread deadlocks on a future regression.
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let ctx = egui::Context::default();
            let mut secret = String::new();
            let mut field = egui::Rect::NOTHING;
            let mut frame = |events: Vec<egui::Event>| {
                let raw = egui::RawInput {
                    events,
                    focused: true,
                    ..Default::default()
                };
                let output = ctx.run(raw, |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        ui.set_width(300.);
                        field = ui
                            .scope(|ui| {
                                password(ui, &mut secret, "");
                            })
                            .response
                            .rect;
                    });
                });
                assert!(
                    !output
                        .platform_output
                        .commands
                        .iter()
                        .any(|c| matches!(c, egui::OutputCommand::CopyText(_)))
                );
                (field, secret.len())
            };
            let (bounds, _) = frame(vec![]);
            let pos = bounds.center();
            let click = |pressed| egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            };
            frame(vec![egui::Event::PointerMoved(pos), click(true)]);
            frame(vec![click(false)]);
            frame(vec![egui::Event::Text("x".into())]);
            frame(vec![egui::Event::Paste("test".into())]);
            let (_, len) = frame(vec![egui::Event::Copy]);
            let _ = tx.send(len);
        });
        assert_eq!(rx.recv_timeout(Duration::from_secs(4)), Ok(5));
    }
}
