//! One draft owns one cancellable test. A field change drops both task and result.
use super::{Profile, egui, localize as l};
use crate::catalog::directory::{Cursor, Page};
use egui::{Ui, vec2};
use tokio::runtime::Runtime;
use zeroize::Zeroizing;

mod destination;
pub(super) mod identity;
#[cfg(test)]
mod scope_tests;
mod ssh;
type Outcome = Result<u128, &'static str>;
type Pending = crate::task::Task<(u128, Option<String>)>;
#[derive(Default)]
pub(crate) struct Check {
    pub(super) identity: Option<Box<identity::Panel>>,
    pub(super) destination: destination::Destination,
    pub(super) connection_page: usize,
    pub(super) confirm_full: bool,
    pending: Option<Pending>,
    directory: Option<crate::task::Task<Page>>,
    pub(super) scope_page: Option<Page>,
    warm: Option<crate::catalog::dm::Warm>,
    file_picker: Option<crate::files::picker::Selection>,
    dm_preview: Option<Zeroizing<String>>,
    pub(super) pem: Option<crate::task::Task<Option<Zeroizing<String>>>>,
    preview: Option<Zeroizing<String>>,
    result: Option<Outcome>,
    fingerprint: Option<String>,
    pub(super) port_input: Option<String>,
    pub(crate) access: super::connect::Access,
}
impl Check {
    // Consume only a completed strict SSH probe. Cancel returns to the
    // unchanged form and never starts another negotiation by itself.
    pub(super) fn review_change(&mut self, p: &Profile, rt: &Runtime, ctx: &egui::Context) {
        if p.driver == "ssh" && matches!(self.result, Some(Err(crate::adapter::HOST_CHANGED))) {
            self.begin_identity(p, rt, ctx, false);
        }
    }

    pub(super) fn begin_identity(
        &mut self,
        p: &Profile,
        rt: &Runtime,
        ctx: &egui::Context,
        direct: bool,
    ) {
        self.invalidate_input();
        self.identity = Some(Box::new(identity::Panel::new(p, rt, ctx, direct)));
    }

    pub(super) fn reset_form(&mut self) {
        *self = Self {
            access: std::mem::take(&mut self.access),
            ..Self::default()
        };
    }
    pub(super) fn invalidate_input(&mut self) {
        let picker = self.file_picker.take();
        let destination = std::mem::take(&mut self.destination);
        self.reset_form();
        self.destination = destination;
        self.file_picker = picker;
    }
    pub(super) fn dm_tls(&mut self, ui: &mut Ui, p: &mut Profile) {
        use super::theme::Caption as _;
        if !p.tls {
            self.file_picker = None;
            self.dm_preview = None;
            p.dm_keystore.clear();
            let _ = p.set_dm_store_pass("");
            if !p.mcp_access {
                ui.colored_label(
                    ui.visuals().warn_fg_color,
                    l("未启用 TLS，请仅在可信网络使用。"),
                );
            }
            return;
        }
        let selected = self.poll_file(&mut p.dm_keystore, crate::model::DM_STORE_PATH);
        ui.add_space(4.);
        if ui.available_width() < 396. {
            self.dm_store_file(ui, p);
            self.dm_store_password(ui, p, selected);
        } else {
            ui.columns(2, |columns| {
                self.dm_store_file(&mut columns[0], p);
                self.dm_store_password(&mut columns[1], p, selected);
            });
        }
        if p.dm_keystore.is_empty() {
            ui.caption(l("选择 .keystore 文件后，输入密钥库密码。"));
        } else if !p.dm_store_valid() {
            ui.colored_label(
                super::theme::colors(ui).warn,
                l(crate::model::DM_STORE_PATH),
            );
        } else {
            ui.caption(l("证书 SAN 须匹配主机，密钥库需包含 ca。"));
        }
    }

    fn dm_store_file(&mut self, ui: &mut Ui, p: &mut Profile) {
        use crate::files::picker::Pick;
        ui.horizontal(|ui| {
            ui.label(l("达梦密钥库"))
                .on_hover_text(l("证书 SAN 须匹配主机，密钥库需包含 ca。"));
        });
        self.file_field(ui, &mut p.dm_keystore, Pick::DmKeystore, ".keystore");
    }

    fn poll_file(&mut self, path: &mut String, invalid: &'static str) -> bool {
        use tokio::sync::oneshot::error::TryRecvError;
        let Some(dialog) = &mut self.file_picker else {
            return false;
        };
        let result = dialog.try_recv();
        if matches!(result, Err(TryRecvError::Empty)) {
            return false;
        }
        self.file_picker = None;
        match result {
            Ok(Some(paths)) => {
                if let Some(value) = paths.first().and_then(|s| s.to_str()) {
                    path.clear();
                    path.push_str(value);
                    return true;
                }
                self.result = Some(Err(invalid));
            }
            Ok(None) => {}
            Err(_) => self.result = Some(Err(crate::files::picker::FAILED)),
        }
        false
    }

    fn file_field(
        &mut self,
        ui: &mut Ui,
        path: &mut String,
        kind: crate::files::picker::Pick,
        hint: &str,
    ) {
        ui.add_enabled_ui(self.file_picker.is_none(), |ui| {
            let (outer, inner, button) = field_rects(ui, true);
            let id = ui.next_auto_id().with(kind.label());
            let picker = ui.interact(button, id.with("browse"), egui::Sense::click());
            super::theme::field_face(
                ui,
                outer,
                picker.has_focus() || ui.memory(|m| m.has_focus(id)),
            );
            ui.scope_builder(
                egui::UiBuilder::new()
                    .max_rect(inner)
                    .layout(egui::Layout::left_to_right(egui::Align::Center)),
                |ui| {
                    ui.add(field_editor(ui, path, id, inner, hint).char_limit(32767));
                },
            );
            if super::paint_icon_button(ui, picker, "folder", l("选择文件")).clicked() {
                match kind.open(ui.ctx().clone()) {
                    Ok(picker) => self.file_picker = Some(picker),
                    Err(e) => self.result = Some(Err(e)),
                }
            }
        });
    }

    fn dm_store_password(&mut self, ui: &mut Ui, p: &mut Profile, selected: bool) {
        let saved = p.has_dm_store_pass();
        if !saved {
            self.dm_preview = None;
            let _ = p.set_dm_store_pass("");
        }
        ui.horizontal(|ui| ui.label(l("密钥库密码")).on_hover_text(l("在本机保存")));
        let enabled = p.dm_store_valid() && self.file_picker.is_none();
        ui.add_enabled_ui(enabled, |ui| {
            // Never bind a secret until the user has supplied a local keystore.
            let mut pass = Zeroizing::<String>::default();
            let hint = if saved || self.destination.store_hint() {
                "••••••••"
            } else {
                l("密码")
            };
            if field(
                ui,
                &mut pass,
                hint,
                true,
                selected && enabled && !saved,
                saved.then_some((Secret::Dm(p), &mut self.dm_preview)),
            )
            .0 && let Err(e) = p.set_dm_store_pass(&pass)
            {
                self.result = Some(Err(e));
            }
        })
        .response
        .on_disabled_hover_text(l(crate::model::DM_STORE_PATH));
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
        self.pending.is_some() || self.pem.is_some() || self.directory.is_some()
    }
    pub(super) fn picking(&self) -> bool {
        self.pem.is_some() || self.file_picker.is_some()
    }
    pub(crate) fn poll(&mut self) -> Option<bool> {
        if let Some(result) = self.directory.as_mut().and_then(crate::task::Task::poll) {
            self.directory = None;
            match result {
                Ok(page) => self.scope_page = Some(page),
                Err(err) => self.result = Some(Err(err)),
            }
        }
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
    // Only an explicit list or page command can start a network request. Opening
    // the menu and typing a scope are local, including with a saved password.
    pub(super) fn sql_scope(
        &mut self,
        ui: &mut Ui,
        p: &mut Profile,
        cached: Option<&Page>,
        allowed: bool,
    ) -> Option<Cursor> {
        use super::theme::{self, Caption as _};
        let dm = p.driver == "dm";
        let page = self.scope_page.as_ref().or(cached);
        let all = all_sql_targets(dm);
        let fetch = l(if dm {
            "获取模式列表"
        } else {
            "获取库列表"
        });
        let loading = self.directory.is_some();
        let mut request = None;
        ui.add_space(4.);
        ui.label(l(if dm {
            "MCP 模式（可选）"
        } else {
            "MCP 数据库（可选）"
        }));
        let (rect, inner, button) = field_rects(ui, true);
        let id = ui.id().with("mcp-workspace");
        let popup = id.with("popup");
        let open = egui::Popup::is_id_open(ui.ctx(), popup);
        let hit = ui
            .interact(button, id.with("show"), egui::Sense::click())
            .on_hover_cursor(egui::CursorIcon::PointingHand);
        theme::picker_face(ui, rect, &hit, open);
        let edit = ui
            .scope_builder(
                egui::UiBuilder::new()
                    .max_rect(inner)
                    .layout(egui::Layout::left_to_right(egui::Align::Center)),
                |ui| {
                    field_editor(ui, &mut p.database, id, inner, all)
                        .char_limit(256)
                        .show(ui)
                        .response
                },
            )
            .inner;
        if edit.has_focus() && ui.input(|i| i.key_pressed(egui::Key::ArrowDown)) {
            egui::Popup::open_id(ui.ctx(), popup);
        }
        let frame = theme::popup(ui).inner_margin(6);
        let width = rect.width() - frame.total_margin().sum().x;
        let viewport = ui.ctx().content_rect();
        let room = (rect.top() - viewport.top()).max(viewport.bottom() - rect.bottom());
        let height = (room - 116.).clamp(60., 210.);
        egui::Popup::from_toggle_button_response(&hit)
            .anchor(rect)
            .id(popup)
            .width(width)
            .gap(4.)
            .frame(frame)
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
            .show(|ui| {
                ui.set_width(width);
                ui.spacing_mut().item_spacing.y = 2.;
                let option = |ui: &mut Ui, selected: bool, name: &str| {
                    ui.with_layout(egui::Layout::top_down_justified(egui::Align::Min), |ui| {
                        theme::compact_option(ui, selected, name, None, true)
                    })
                    .inner
                };
                if option(ui, p.database.is_empty(), all).clicked() {
                    p.database.clear();
                    ui.close();
                }
                if let Some(page) = page {
                    ui.separator();
                    if page.rows.is_empty() {
                        ui.caption(l("没有可用目标，可手动填写。"));
                    }
                    let row = |ui: &mut Ui, name: &str| {
                        if option(ui, p.database == name, name)
                            .on_hover_text(name)
                            .clicked()
                        {
                            p.database = name.to_owned();
                            ui.close();
                        }
                    };
                    let mut row = row;
                    if page.rows.len() <= 5 && page.rows.len() as f32 * 35. <= height {
                        for (name, _, _) in &page.rows {
                            row(ui, name);
                        }
                    } else {
                        egui::ScrollArea::vertical()
                            .id_salt(("db-scope", page.index))
                            .max_height(height)
                            .auto_shrink([false, true])
                            .show_rows(ui, 32., page.rows.len(), |ui, range| {
                                for (name, _, _) in &page.rows[range] {
                                    row(ui, name);
                                }
                            });
                    }
                }
                ui.separator();
                theme::control_row(ui, |ui| {
                    ui.add_space(8.);
                    if loading {
                        super::inline_loading(ui);
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.link(l("取消")).clicked() {
                                self.directory = None;
                            }
                        });
                    } else {
                        ui.add_enabled_ui(allowed && self.pending.is_none(), |ui| {
                            let refresh = if page.is_some() { l("刷新") } else { fetch };
                            if ui.link(refresh).clicked() {
                                request = Some(Cursor::default());
                            }
                            if let Some(page) = page
                                && (page.index != 0 || page.more)
                            {
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        if super::database::turn(ui, false, page.more) {
                                            request = page.step(false);
                                        }
                                        ui.caption((page.index + 1).to_string());
                                        if super::database::turn(ui, true, page.index > 0) {
                                            request = page.step(true);
                                        }
                                    },
                                );
                            }
                        });
                    }
                });
            });
        hit.on_hover_text(fetch);
        ui.add_space(4.);
        ui.scope(|ui| {
            if egui::Popup::is_id_open(ui.ctx(), popup) {
                ui.set_invisible();
            }
            ui.caption(l(if dm {
                "留空允许访问全部有权限的模式，填写后仅限该模式。"
            } else {
                "留空允许访问全部有权限的数据库，填写后仅限该库。"
            }));
        });
        request
    }

    pub(super) fn load_scope(
        &mut self,
        ctx: &egui::Context,
        runtime: &Runtime,
        p: &Profile,
        input: &str,
        remember: bool,
        cursor: Cursor,
    ) {
        if self.running()
            || !p.mcp_access
            || !matches!(p.driver.as_str(), "mysql" | "postgres" | "dm")
        {
            return;
        }
        let mut profile = p.clone();
        if profile.name.trim().is_empty() {
            profile.name = profile.host.clone();
        }
        profile.database.clear();
        if let Some(error) = profile.validation_error() {
            self.result = Some(Err(error));
            return;
        }
        self.result = None;
        let saved = remember && input.is_empty() && profile.has_password();
        let secret = Zeroizing::new(input.to_owned());
        self.directory = Some(crate::task::Task::start(
            runtime,
            ctx,
            "测试中断，请重试。",
            async move {
                let password = if saved { profile.password()? } else { secret };
                let crate::adapter::Report::Databases(mut page) =
                    crate::adapter::list_databases(&profile, &password, cursor).await?
                else {
                    return Err("无法获取库列表。请检查权限或手动填写库名。");
                };
                // The chooser never takes ownership of a login or open session.
                page.login = None;
                page.handoff = None;
                Ok(page)
            },
        ));
    }

    pub(crate) fn elapsed_ms(&self) -> Option<u128> {
        self.result?.ok()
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
        let label = l(if self.directory.is_some() {
            "停止获取"
        } else if stop {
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
        if !stop && p.driver == "dm" && (hit.hovered() || hit.has_focus()) && !hit.clicked() {
            self.warm
                .get_or_insert_with(|| crate::catalog::dm::Warm::start(runtime));
        } else if !hit.clicked() {
            self.warm = None;
        }
        if !hit.clicked()
            || (self.fingerprint.is_some() && (hit.double_clicked() || hit.triple_clicked()))
        {
            return;
        }
        self.result = None;
        if stop {
            self.directory = None;
            self.pending = None;
            return;
        }
        self.start_test(p, input, remember, runtime, ui.ctx());
    }

    pub(super) fn start_test(
        &mut self,
        p: &Profile,
        input: &str,
        remember: bool,
        runtime: &Runtime,
        ctx: &egui::Context,
    ) {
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
        let warm = self.warm.take();
        let task = Pending::start(runtime, ctx, "测试中断，请重试。", async move {
            let start = std::time::Instant::now();
            let password = if use_saved {
                profile.password()?
            } else {
                secret
            };
            let key =
                crate::adapter::test_connection(&profile, &password, approved.as_deref(), warm)
                    .await?;
            Ok((start.elapsed().as_millis(), key))
        });
        self.pending = Some(task);
    }
}

pub(super) fn all_sql_targets(dm: bool) -> &'static str {
    l(if dm {
        "全部可访问的模式"
    } else {
        "全部可访问的数据库"
    })
}

pub(super) fn password(ui: &mut Ui, value: &mut String, hint: &str) -> bool {
    input(ui, value, hint, true)
}
pub(super) fn input(ui: &mut Ui, value: &mut String, hint: &str, masked: bool) -> bool {
    field(ui, value, hint, masked, false, None).0
}
pub(super) fn name_input(ui: &mut Ui, value: &mut String, hint: &str, focus: bool) -> bool {
    field(ui, value, hint, false, focus, None).1
}
pub(super) fn folder_name(ui: &mut Ui, value: &mut String, focus: bool) -> bool {
    name_input(ui, value, l("目录名称"), focus)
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
// File and password inputs share the same trailing icon slot and text baseline.
fn field_editor<'a>(
    ui: &Ui,
    buffer: &'a mut dyn egui::TextBuffer,
    id: egui::Id,
    inner: egui::Rect,
    hint: &str,
) -> egui::TextEdit<'a> {
    super::theme::embedded_edit(buffer)
        .id(id)
        .desired_width(inner.width())
        .hint_text(super::placeholder(ui, hint))
}
fn field_rects(ui: &mut Ui, icon: bool) -> (egui::Rect, egui::Rect, egui::Rect) {
    let (outer, _) = ui.allocate_exact_size(vec2(ui.available_width(), 32.), egui::Sense::hover());
    let button = egui::Rect::from_center_size(outer.right_center() - vec2(16., 0.), vec2(28., 28.));
    let mut inner = outer.shrink2(vec2(9., 1.));
    if icon {
        inner.max.x = button.left() - 3.;
    }
    (outer, inner, button)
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
    let (outer, inner, rect) = field_rects(ui, masked);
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
    // TextEdit can remove IME events when focus changes. Inspect the original
    // frame so candidate confirmation neither submits nor blurs this field.
    let ime = focus
        && ui.input(|i| {
            i.raw
                .events
                .iter()
                .any(|e| matches!(e, egui::Event::Ime(_)))
        });
    super::theme::field_face(ui, outer, focus);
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
                let mut input = field_editor(ui, buffer, id, inner, hint)
                    .password(masked)
                    .char_limit(if masked { 4096 } else { 253 });
                if ime {
                    input = input.return_key(None);
                }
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
    let submitted = focus && !eye_focused && !ime && ui.input(|i| i.key_pressed(egui::Key::Enter));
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
mod dm_layout;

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
