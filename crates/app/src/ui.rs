//! Desktop composition, session routing and window lifecycle.
use crate::locale::{Language, localize, tr};
use crate::ui::theme::Caption as _;
use crate::{Category, Desktop, Profile, Report, egui};
use egui::{Button, Color32, RichText, TextEdit, Ui, vec2};
mod activity;
pub(crate) mod agent;
mod approval;
mod audit;
mod caret;
mod cells;
pub(crate) mod check;
pub(crate) mod chrome;
mod connect;
mod console;
mod database;
mod expiry;
mod hash;
mod local_time;
pub(crate) mod lock;
pub(crate) mod pager;
mod queries;
mod sql_completion;
mod sql_ddl;
mod sql_grid;
mod sql_results;
mod sql_value;
pub(crate) mod studio;
pub(crate) use expiry::ExpiryDialog;
pub(crate) mod broker;
mod directory;
mod document;
mod file_find;
mod file_mark;
pub(crate) mod layout;
mod monitor;
#[cfg(test)]
pub(crate) mod ops_lab;
pub(crate) mod presentation;
mod redis_console;
mod redis_text;
mod remote;
pub(crate) mod shortcuts;
mod ssh;
pub(crate) mod tabs;
mod tools;
mod transfer;
pub(crate) mod updates;
mod value_format;
mod viewer;
pub(crate) use tools::ShellState;
pub(crate) mod feedback;
pub(crate) mod theme;
pub(crate) use theme::motion;
mod brand;
mod connection_form;
mod controls;
pub(crate) mod engine;
mod folders;
mod icons;
mod navigation;

pub(crate) use controls::*;
pub(crate) use icons::*;
use navigation::{TreeLevel, arrow_clicked, branch, tree_leaf};

impl Desktop {
    fn key_panel(&mut self, ui: &mut Ui, p: Profile) {
        if self.probe.is_some() {
            progress_line(ui, ui.available_rect_before_wrap());
            hold_content(ui);
        }
        ui.add_space(6.);
        let held = self.held_key(p.id);
        let Some(Report::Key(k)) = &mut self.report else {
            return;
        };
        let p = k.target.clone();
        let elapsed = k.started.elapsed();
        if elapsed >= crate::keys::LEASE {
            k.connection = None;
        } else {
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_secs(1));
        }
        let (copied, back, expiry, database) = hash::heading(ui, &p, k);
        let ready = k.browsing
            && k.edit.is_none()
            && !k.loading()
            && held.is_none()
            && self.expiry_dialog.is_none()
            && self.directory.is_some()
            && !self.committing;
        if let Some(request) =
            directory::db_menu(&database, p.db_index(), directory::DbSite::Detail, ready)
        {
            self.browse_keys(ui.ctx(), p, request);
            return;
        }
        if expiry.clicked() {
            self.expiry_dialog = self
                .expiry_dialog
                .is_none()
                .then(|| ExpiryDialog::current(k.ttl));
        }
        if copied {
            ui.ctx().copy_text(k.key.clone());
        }
        if back {
            self.park_key();
            ui.ctx().request_repaint();
            return;
        }
        let cached = k.browsing
            && k.connection.is_none()
            && !k.loading()
            && k.updated.is_none()
            && k.edit.is_none();
        let refreshable = cached && self.directory.is_some();
        if cached && let Some((id, n)) = held {
            let mut back = false;
            ui.horizontal_wrapped(|ui| {
                ui.caption(localize("请先完成当前键的编辑或读取。"));
                back = secondary(ui, localize("返回当前键"));
            });
            if back {
                self.focus_key(id, n);
                return;
            }
        }
        if !self.book.hide_preview {
            self.shell.show_value = true;
        }
        if let Some(dialog) = &mut self.expiry_dialog {
            let (cancel, change) = dialog.show(ui, &p, k, &expiry);
            if cancel {
                self.expiry_dialog = None;
            } else if let Some(change) = change {
                self.commit_key(ui.ctx(), p, crate::keys::Change::Expiry(change));
                return;
            }
        }
        if let Some(e) = k.error {
            ui.colored_label(ui.visuals().error_fg_color, localize(e));
        }
        if let Some(m) = &k.members {
            if self.shell.show_value {
                if let Some(pos) = redis_text::members(ui, m, &k.kind) {
                    let req = crate::keys::directory::Request::Members(k.key.clone(), pos);
                    self.browse_keys(ui.ctx(), p, req);
                }
            } else if secondary(ui, localize("显示预览")) {
                self.shell.show_value = true;
            }
            return;
        }
        let is_hash = k.hash.is_some();
        let show = if is_hash {
            hash::show
        } else {
            redis_text::show
        };
        match show(ui, &p, k, &mut self.shell.show_value, refreshable) {
            redis_text::Intent::Segment(forward) => {
                self.expiry_dialog = None;
                k.turn_string(&p, forward, &self.runtime, ui.ctx());
            }
            redis_text::Intent::Batch(first) => {
                self.expiry_dialog = None;
                k.navigate(&p, first, &self.runtime, ui.ctx());
            }
            redis_text::Intent::Refresh => {
                let name = k.key.clone();
                self.browse_keys(ui.ctx(), p, crate::keys::directory::Request::Open(name));
            }
            redis_text::Intent::Submit => {
                self.commit_key(
                    ui.ctx(),
                    p,
                    if is_hash {
                        crate::keys::Change::Field
                    } else {
                        crate::keys::Change::Replace
                    },
                );
            }
            redis_text::Intent::Editing => {
                self.expiry_dialog = None;
            }
            redis_text::Intent::Copied | redis_text::Intent::Idle => {}
        }
    }
    fn open_reference(&mut self) {
        let driver = self
            .book
            .profiles
            .iter()
            .find(|p| Some(p.id) == self.active_console.or(self.selected))
            .map_or("", |p| p.driver.as_str());
        self.library.show(driver);
    }
    fn details(&mut self, ui: &mut Ui, p: Profile) {
        if matches!(self.report, Some(Report::Key(_))) {
            ui.push_id(("redis-key", self.key_tabs.active), |ui| {
                self.key_panel(ui, p)
            });
            return;
        }
        if self.probe.is_some() && !self.committing {
            if loading_content(ui, true) {
                self.probe = None;
                self.check.access.cancelled();
            }
            return;
        }
        let z = self.zh;
        ui.horizontal_wrapped(|ui| {
            badge(ui, &p.driver);
            ui.heading(&p.name);
            ui.caption(p.label());
        });
        ui.add_space(6.);
        ui.label(format!("{}   {}   {}", p.target(), p.database, p.folder));
        ui.add_space(10.);
        ui.horizontal_wrapped(|ui| {
            if ui.add(plain(tr(z, "编辑", "Edit"))).clicked() {
                self.connection_action(ui.ctx(), p.id, tabs::Action::Edit);
            }
            if ui.add(plain(tr(z, "复制地址", "Copy address"))).clicked() {
                ui.ctx().copy_text(p.target());
            }
            if ui.add(plain(tr(z, "移除连接", "Remove"))).clicked() {
                self.connection_action(ui.ctx(), p.id, tabs::Action::Delete);
            }
        });
        ui.add_space(14.);
        ui.separator();
        ui.add_space(12.);
        if self.probe.is_some() {
            ui.horizontal(|ui| {
                inline_loading(ui);
                if self.committing {
                    ui.label(localize("正在保存，请等待服务器确认…"));
                    return;
                }
                ui.label(tr(z, "正在检查…", "Checking…"));
                if secondary(ui, tr(z, "取消", "Cancel")) {
                    self.probe = None;
                }
            });
            return;
        }
        self.login_controls(ui, &p);
        ui.add_space(14.);
        match &self.report {
            Some(Report::Tcp(ms)) => {
                ui.label(format!(
                    "TCP   {ms} ms   {}",
                    tr(z, "端口可达，未登录", "Reachable, no login")
                ));
            }
            Some(Report::Key(_) | Report::Directory(_)) => {}
            Some(Report::Pong(ms)) => {
                ui.label(format!("PONG   {ms} ms"));
            }
            Some(Report::Catalog(_) | Report::Databases(_)) => {}
            None => {}
        }
    }
}
impl Desktop {
    fn window_close(&mut self, ctx: &egui::Context) {
        let closing = ctx.input(|i| i.viewport().close_requested());
        // The native backend echoes Close on a later frame. Check the same consent
        // again there, without treating the echo as a second, manual quit.
        if self.shell.updates.prepared() || (closing && self.shell.updates.awaiting_close()) {
            if !self.update_allowed() || self.exit_blocked(ctx) {
                self.shell.updates.cancel_install();
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            } else if !closing {
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
        } else if closing {
            if self.shell.tabs.pending.is_some() || self.exit_blocked(ctx) {
                self.shell.updates.cancel_install();
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            } else if self.any_session() {
                self.shell.updates.cancel_install();
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                self.shell.tabs.pending = Some(tabs::CloseTarget::Window);
            }
        }
    }
    fn exit_blocked(&mut self, ctx: &egui::Context) -> bool {
        if self.databases.values().any(|b| b.saving())
            || self.studio.structures.values().any(|s| s.writing())
            || self.queries.open.values().any(|d| d.insert.is_some())
        {
            return true;
        }
        if self.saving.is_some() || self.committing {
            return true;
        }
        for t in self.terminals.values_mut() {
            if let Some(v) = t.previews.iter_mut().find(|v| v.protected()) {
                v.focus = true;
                self.notice = "请先关闭对应的文件窗口。".into();
                return true;
            }
            if t.editor.busy() {
                self.notice = "正在处理文件，请稍候。".into();
                return true;
            }
            if !t.transfer.available() {
                self.notice = "正在传输，请先取消或等待完成。".into();
                return true;
            }
        }
        if let Some(slot) = self.key_draft(None) {
            if self.queries.closing.is_none() {
                self.key_tabs.closing = Some(slot);
            }
        } else if let Some((&key, _)) = self.queries.open.iter().find(|(_, d)| d.dirty()) {
            self.queries.closing = Some(key);
        } else {
            return false;
        }
        ctx.request_repaint();
        true
    }
}
impl eframe::App for Desktop {
    fn clear_color(&self, visuals: &egui::Visuals) -> [f32; 4] {
        theme::palette(self.book.dark.unwrap_or(visuals.dark_mode))
            .bg
            .to_normalized_gamma_f32()
    }
    fn on_exit(&mut self) {
        self.mcp.shutdown(self.journal.as_ref());
        self.shell.updates.finish();
        if self.vault.is_some() && self.layout.save().is_err() {
            eprintln!("Could not save window layout");
        }
    }
    fn update(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        if let Some(start) = &self.presentation
            && !start.advance(ctx)
        {
            self.presentation = None;
        }
        self.appearance(ctx);
        shortcuts::sync(ctx, &self.book.shortcuts);
        if let Some(d) = &mut self.shell.settings {
            d.keys.capture(ctx);
        }
        if let Some(reveal) = &mut self.shell.startup
            && !reveal.frame(ctx, self.book.reduce_motion)
        {
            self.shell.startup = None;
        }
        if self.lock_screen.is_some() {
            self.unlock_screen(ctx);
            return;
        }
        let editing_before_input = self.draft.is_some();
        self.poll(ctx);
        self.flush_glass(ctx);
        if self.vault.is_some() {
            self.shell
                .updates
                .poll(&self.runtime, ctx, self.book.disable_updates);
        }
        self.poll_terminals(ctx);
        self.window_close(ctx);
        let approval = self.approval();
        let modal_entry = egui::Popup::is_any_open(ctx)
            || (ctx.memory(|m| m.top_modal_layer().is_some()) && !self.library.open)
            || approval.is_some()
            || self.studio.open()
            || self.draft.is_some()
            || self.shell.tabs.pending.is_some()
            || self.check.access.popup()
            || self
                .selected
                .and_then(|id| self.terminals.get(&id))
                .is_some_and(|t| t.editor.draft.is_some() || t.transfer.waiting());
        if !modal_entry {
            self.shortcuts(ctx);
        }
        if !modal_entry
            && self.draft.is_none()
            && self.shell.settings.is_none()
            && self.shell.tabs.delete.is_none()
            && !self.committing
            && self.saving.is_none()
            && self.library.shortcut(ctx)
        {
            if self.library.open {
                self.library.close();
            } else {
                self.open_reference();
            }
        }
        let available = self.vault.is_some()
            && self.saving.is_none()
            && !self.committing
            && self.shell.tabs.pending.is_none();
        let sending = self
            .terminals
            .values()
            .any(|t| matches!(t.transfer, crate::files::send::Transfer::Sending { .. }));
        // Avoid persisting the transient restored size before Windows maximizes.
        if self.layout.maximized
            && ctx.cumulative_frame_nr() > 0
            && ctx.input(|i| {
                i.viewport().maximized == Some(false) && i.viewport().minimized != Some(true)
            })
            && self.shell.startup.is_none()
            && let Some((pos, size)) = self.shell.restore_bounds.take()
        {
            ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(size));
            ctx.send_viewport_cmd(egui::ViewportCommand::OuterPosition(pos));
            self.layout.maximized = false;
        } else if ctx.cumulative_frame_nr() > 0
            && (self.shell.startup.is_none() || self.shell.restore_bounds.is_none())
        {
            self.layout.observe(ctx);
        }
        let global = theme::reading::backdrop(ctx, theme::reading::Layer::Window);
        let mut frame = egui::Frame::side_top_panel(&ctx.style());
        let mut central = egui::Frame::central_panel(&ctx.style());
        let mut side = theme::palette(ctx.style().visuals.dark_mode).side;
        if global {
            frame.fill = Color32::TRANSPARENT;
            side = theme::reading::rail(side, global);
        }
        let nav_limit = (ctx.content_rect().width() * 0.43).clamp(186., 4096.);
        let navigator = egui::SidePanel::left(layout::NAVIGATOR)
            .default_width(self.layout.navigation)
            .width_range(186.0..=nav_limit)
            .frame(
                egui::Frame::side_top_panel(&ctx.style())
                    .inner_margin(egui::Margin {
                        top: 4,
                        ..egui::Margin::same(12)
                    })
                    .fill(side),
            )
            .show(ctx, |ui| {
                if !global {
                    theme::sidebar(ui);
                } else {
                    theme::reading::style_content(ui);
                }
                ui.spacing_mut().item_spacing = vec2(7., 4.);
                theme::pane_body(ui, |ui| {
                    ui.add_enabled_ui(available, |ui| self.sidebar(ui));
                });
            });
        layout::Layout::remember(
            ctx,
            layout::NAVIGATOR,
            &mut self.layout.navigation,
            navigator.response.rect.width(),
            nav_limit,
        );
        let is_ssh = self.active_console.is_none()
            && !self.shell.audit
            && self.selected.is_some_and(|id| {
                self.profile(self.shell.tabs.owner(id))
                    .is_some_and(|p| p.driver == "ssh")
            });
        if self.shell.audit {
            self.shell.tabs.open(tabs::Tab::Audit);
        }
        egui::TopBottomPanel::top("tabs")
            .frame(frame.inner_margin(0))
            .exact_height(44.)
            .show(ctx, |ui| {
                ui.horizontal_centered(|ui| {
                    let reserved = 138. + 24.;
                    let width = (ui.available_width() - reserved).max(0.);
                    ui.allocate_ui_with_layout(
                        vec2(width, 44.),
                        egui::Layout::left_to_right(egui::Align::Center),
                        |ui| {
                            ui.add_enabled_ui(available, |ui| {
                                ui.spacing_mut().item_spacing.x = 4.;
                                self.tabs(ui);
                            });
                        },
                    );
                    chrome::controls(ui, self.saving.is_some() || self.committing);
                });
            });
        if !self.notice.is_empty()
            && self.draft.is_none()
            && self.directory.is_some()
            && self.report.is_none()
            && !self.check.access.popup()
        {
            let mut close = false;
            let dialog = modal(ctx, "redis-directory-error").show(ctx, |ui| {
                ui.set_width(346.);
                ui.label(localize(&self.notice));
                ui.add_space(10.);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    close = primary(ui, localize("知道了"));
                });
            });
            if close || dialog.should_close() {
                self.notice.clear();
            }
        } else if (!self.notice.is_empty() && self.draft.is_none()) || sending && !is_ssh {
            egui::TopBottomPanel::bottom("status")
                .exact_height(35.)
                .show(ctx, |ui| {
                    ui.horizontal_centered(|ui| {
                        ui.add_space(13.);
                        if sending
                            || self.terminals.values().any(|t| {
                                matches!(t.transfer, crate::files::send::Transfer::Finished { .. })
                            })
                        {
                            self.upload_menu(ui);
                            ui.separator();
                        }
                        if self.saving.is_some() {
                            inline_loading(ui);
                        } else if self.draft.is_none() {
                            ui.add(egui::Label::new(localize(&self.notice)).truncate());
                        }
                    });
                });
        }
        if self.shell.settings.is_some() {
            theme::reading::remember_workspace(ctx);
        }
        let paper = global || theme::reading::backdrop(ctx, theme::reading::Layer::Workspace);
        if paper {
            central.fill = Color32::TRANSPARENT;
        }
        egui::CentralPanel::default()
            .frame(central.inner_margin(
                if self.active_console.is_some()
                    || self.queries.active.is_some()
                    || (self.directory.is_some() && self.report.is_none())
                    || is_ssh
                    || self.shell.audit
                    || self.selected.is_some_and(|id| {
                        self.profile(id).is_some_and(|p| {
                            p.driver == "mqtt" || p.queue() || p.driver == "docker"
                        }) || self.databases.contains_key(&id)
                            || self.db_lists.contains_key(&id)
                    })
                {
                    egui::Margin::same(0)
                } else if self.key_tabs.active.is_some() {
                    egui::Margin {
                        left: 16,
                        right: 16,
                        top: 18,
                        bottom: 10,
                    }
                } else {
                    egui::Margin {
                        left: 32,
                        right: 24,
                        top: 26,
                        bottom: 26,
                    }
                },
            ))
            .show(ctx, |ui| {
                if paper {
                    theme::reading::style_content(ui);
                }
                ui.spacing_mut().item_spacing = vec2(10., 6.);
                ui.spacing_mut().interact_size.y = 28.;
                let surface = ui.available_rect_before_wrap();
                if !available {
                    ui.visuals_mut().disabled_alpha = 1.;
                }
                ui.add_enabled_ui(available, |ui| {
                    if self.shell.audit {
                        self.audit_page(ui);
                    } else if let Some(key) = self.queries.active {
                        self.query_page(ui, key);
                    } else if let Some(id) = self.active_console {
                        self.redis_console(ui, id);
                    } else if let Some(p) = self
                        .selected
                        .and_then(|id| self.profile(self.shell.tabs.owner(id)))
                        .cloned()
                    {
                        if p.driver == "ssh" {
                            self.ssh_workspace(ui, p);
                        } else if p.driver == "docker" {
                            ui.push_id(("docker", p.id), |ui| {
                                let workspace = self.engines.entry(p.id).or_default();
                                workspace.show(ui, &p, &self.runtime);
                                if let Some((draft, secret)) = workspace.studio.connect.take() {
                                    self.begin_connection(&draft.driver);
                                    self.draft = Some(draft);
                                    self.draft_secret = secret;
                                }
                            });
                        } else if p.queue() {
                            ui.push_id(("queue", p.id), |ui| {
                                let workspace = self.queues.entry(p.id).or_default();
                                workspace.link.attach(
                                    &mut self.topics,
                                    self.vault.as_ref(),
                                    &p,
                                    ui.ctx(),
                                );
                                workspace.show(ui, &p, &self.runtime)
                            });
                        } else if p.driver == "mqtt" {
                            ui.push_id(("broker", p.id), |ui| {
                                let workspace = self
                                    .brokers
                                    .entry(p.id)
                                    .or_insert_with(broker::Workspace::with_publish_template);
                                workspace.link.attach(
                                    &mut self.topics,
                                    self.vault.as_ref(),
                                    &p,
                                    ui.ctx(),
                                );
                                workspace.show(ui, &p, &self.runtime);
                            });
                        } else if matches!(p.driver.as_str(), "mysql" | "postgres" | "dm")
                            && (self.probe.is_some()
                                || self.db_lists.get(&p.id).is_some_and(|d| d.visible)
                                || !self.databases.contains_key(&p.id))
                        {
                            self.database_index(ui, &p);
                        } else if self.databases.contains_key(&p.id) {
                            self.database_page(ui, &p);
                        } else if p.driver == "redis"
                            && self.report.is_none()
                            && self.probe.is_some()
                            && self.committing
                        {
                            loading_panel(ui, ui.available_rect_before_wrap(), false);
                        } else if self.directory.is_some()
                            && self.report.is_none()
                            && (self.probe.is_none() || p.driver == "redis" && !self.committing)
                        {
                            self.directory_page(ui, p);
                        } else if p.driver == "redis" && self.report.is_none() {
                            if self.probe.is_some() {
                                if loading_content(ui, true) {
                                    self.probe = None;
                                    self.check.access.cancelled();
                                }
                            } else {
                                self.retry_directory(ui, &p);
                            }
                        } else {
                            theme::edge_scroll(
                                ui,
                                if self.key_tabs.active.is_some() {
                                    16.
                                } else {
                                    24.
                                },
                                |ui, width| {
                                    egui::ScrollArea::vertical()
                                        .auto_shrink([false, true])
                                        .show(ui, |ui| {
                                            ui.set_width(width);
                                            self.details(ui, p);
                                        })
                                },
                            );
                        }
                    } else if self.vault.is_some() {
                        let inset = ((ui.available_width() - 990.) * 0.5)
                            .max(if ui.available_width() < 540. { 0. } else { 25. });
                        egui::Frame::new()
                            .inner_margin(egui::Margin::symmetric(inset.min(126.) as i8, 2))
                            .show(ui, |ui| self.home(ui, 24. + inset.min(126.).trunc()));
                    }
                });
                if self.saving.is_some() || self.committing {
                    progress_line(ui, surface);
                }
            });
        for (&id, terminal) in &mut self.terminals {
            terminal.metrics.finish_frame();
            if !terminal.previews.is_empty() {
                let live = terminal.file_identity().cloned();
                if let Some(identity) = live
                    .as_ref()
                    .or_else(|| self.shell.profile(&self.book, self.shell.tabs.owner(id)))
                {
                    viewer::windows(
                        id,
                        ctx,
                        &self.runtime,
                        identity,
                        &terminal.browser,
                        &mut terminal.previews,
                        live.is_some(),
                    );
                }
            }
        }
        chrome::resize(ctx);
        self.connect_dialog(ctx);
        self.query_confirm(ctx);
        self.studio_ui(ctx);
        self.confirm_table_refresh(ctx);
        self.confirm_key_close(ctx);
        self.confirm_delete(ctx);
        self.folder_dialog(ctx);
        self.preferences(ctx);
        if let Some(notes) = self.library.draw(ctx, self.zh, &self.book.notes) {
            let mut book = self.book.clone();
            book.notes = notes;
            self.save_preferences(ctx, book);
        }
        if self.draft.is_some() {
            let response = modal(ctx, "profile").show(ctx, |ui| {
                self.profile_body(ui, available);
            });
            if editing_before_input && self.saving.is_none() && theme::cancel_edit(&response) {
                self.cancel_profile();
            }
        }
        self.confirm_disconnect(ctx);
        if let Some((client, session, p)) = approval {
            self.approval_ui(ctx, client, session, p);
        }
        folders::draw_drag(ctx, &self.book);
        feedback::finish(ctx);
    }
}

#[cfg(test)]
mod interaction_tests;

#[cfg(test)]
mod frame_tests;

#[cfg(test)]
pub(crate) mod test_frame;
