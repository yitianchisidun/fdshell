//! Shared sidebar actions and local preferences. History stores no input or response bodies.
mod appearance;
use super::{Desktop, Language, localize as l, motion, option, primary, search_box};
use crate::model::{Book, MonoFont};
use crate::ui::theme::Caption as _;
use eframe::egui::{self, Align, Context, Frame, Layout, Ui, vec2};

#[derive(Default)]
pub(super) struct Settings {
    pairing: super::pairing::Editor,
    reading: appearance::Draft,
    pub(super) keys: super::shortcuts::Editor,
    query: String,
    pub(super) section: usize,
    language: Language,
    dark: Option<bool>,
    reduce: bool,
    glass_enabled: bool,
    mono_font: MonoFont,
    hide_latency: bool,
    auto_updates: bool,
    ssh_idle_minutes: u64,
}
#[derive(Default)]
pub(crate) struct ShellState {
    pub(super) agents: super::pairing::Manager,
    wallpaper: super::theme::reading::Cache,
    pub(crate) updates: super::updates::Updates,
    pub(crate) restore_bounds: Option<(egui::Pos2, egui::Vec2)>,
    pub(crate) startup: Option<super::theme::Reveal>,
    pub(super) navigation: super::navigation::Index,
    pub(crate) audit: bool,
    pub(crate) tabs: super::tabs::Tabs,
    pub(crate) deleting: Option<u64>,
    pub(super) branches: super::navigation::Branches,
    pub(super) fold_tools: bool,
    pub(super) home_filter: String,
    pub(super) organize: super::folders::Organizer,
    pub(super) settings: Option<Settings>,
    pub(super) remember: bool,
    pub(super) password_cleared: bool,
    pub(crate) manual_login: bool,
    pub(crate) latency: std::collections::HashMap<u64, u128>,
    pub(crate) show_value: bool,
    pub(crate) prefs_save: bool,
    // Latest explicit switch action, including while an older save is in flight.
    pending_glass: Option<bool>,
    pub(crate) operation: &'static str,
    pub(super) history: super::audit::History,
    mono_font: Option<MonoFont>,
    animation: Option<bool>,
}
impl ShellState {
    pub(crate) fn poll_latency(&mut self, id: u64, timing: &mut Option<crate::task::Opening>) {
        if let Some(clock) = timing
            && clock.finished()
        {
            self.record_latency(id, clock.ms());
            *timing = None;
        }
    }

    pub(crate) fn record_latency(&mut self, id: u64, elapsed: Option<u128>) {
        if let Some(ms) = elapsed {
            self.latency.insert(id, ms);
        } else {
            self.latency.remove(&id);
        }
    }
}
impl Desktop {
    pub(super) fn update_allowed(&self) -> bool {
        self.shell
            .settings
            .as_ref()
            .is_some_and(|d| self.shell.updates.permits(&self.install_gate(d)))
    }

    fn install_gate(&self, d: &Settings) -> super::updates::Gate {
        use super::updates::Gate;
        if self.shell.tabs.pending.is_some() || self.draft.is_some() || self.studio.open() {
            return Gate::Blocked(l("请先完成当前对话框中的操作。").into());
        }
        if self.shell.pending_glass.is_some() || self.committing || self.saving.is_some() {
            return Gate::Blocked(l("正在保存，请稍候。").into());
        }
        if self.draft_changed(d) {
            return Gate::Blocked(l("设置尚未保存，请先应用或取消修改。").into());
        }
        if self
            .studio
            .structures
            .values()
            .any(|s| s.writing() || s.dirty())
            || self
                .studio
                .objects
                .editors
                .keys()
                .any(|&k| self.studio.objects.writing(k))
        {
            return Gate::Blocked(l("请先完成数据库结构编辑。").into());
        }
        for p in &self.book.profiles {
            if let Some(reason) = self.save_blocker(p.id) {
                return Gate::Blocked(format!("{} · {}", p.name, l(reason)));
            }
        }
        if self.brokers.values().any(|b| b.protected()) {
            return Gate::Blocked(l("请先处理 MQTT 草稿或正在进行的文件操作。").into());
        }
        if self.consoles.values().any(|c| c.busy()) {
            return Gate::Blocked(l("请等待 Redis 命令完成。").into());
        }
        for &id in self.terminals.keys() {
            if let Some(reason) = self.file_blocker(id) {
                return Gate::Blocked(l(reason).into());
            }
        }
        let clients: Vec<_> = self
            .mcp
            .slots
            .iter()
            .filter(|s| !s.client.is_empty())
            .map(|s| s.client.clone())
            .collect();
        let workspace = self.workspace_session();
        if clients.is_empty() && !workspace {
            Gate::Ready
        } else {
            Gate::Disconnect { clients, workspace }
        }
    }
    fn draft_changed(&self, d: &Settings) -> bool {
        d.reading.value != self.book.reading
            || d.glass_enabled != self.glass_choice()
            || d.keys.recording()
            || d.keys.save() != self.book.shortcuts
            || d.dark != self.book.dark
            || d.language != self.language
            || d.reduce != self.book.reduce_motion
            || d.hide_latency != self.book.hide_latency
            || d.ssh_idle_minutes != self.book.ssh_idle_minutes()
            || d.auto_updates == self.book.disable_updates
            || d.mono_font != self.book.mono_font
    }
    fn glass_choice(&self) -> bool {
        self.shell
            .pending_glass
            .unwrap_or(!self.book.disable_glass.unwrap_or(true))
    }
    fn remember_glass(&mut self, ctx: &Context, enabled: bool) {
        super::theme::glass::set_enabled(ctx, enabled);
        if self.vault.is_some() {
            self.shell.pending_glass = Some(enabled);
            self.flush_glass(ctx);
        }
    }
    pub(super) fn flush_glass(&mut self, ctx: &Context) {
        if self.saving.is_none()
            && let Some(enabled) = self.shell.pending_glass
        {
            if self.book.disable_glass == Some(!enabled) {
                self.shell.pending_glass = None;
            } else {
                // Rebase on the latest saved book. Do not persist the rest
                // of the settings draft when the live switch changes.
                let mut book = self.book.clone();
                book.disable_glass = Some(!enabled);
                self.save_preferences(ctx, book);
            }
        }
    }
    pub(crate) fn glass_save_failed(&mut self, ctx: &Context, error: &'static str) {
        if self.shell.pending_glass.take().is_some() {
            let enabled = self.glass_choice();
            if let Some(d) = &mut self.shell.settings {
                d.glass_enabled = enabled;
            }
            super::theme::glass::set_enabled(ctx, enabled);
            super::feedback::post(ctx, super::feedback::Tone::Failure, error);
            ctx.request_repaint();
        }
    }
    pub(super) fn show_settings(&mut self) {
        self.shell.updates.reset_confirmation();
        self.shell.settings = Some(Settings {
            reading: appearance::Draft::new(self.book.reading.clone()),
            section: if self.shell.updates.progress().is_some() {
                VERSION_SECTION
            } else {
                0
            },
            language: self.language,
            keys: super::shortcuts::Editor::load(&self.book.shortcuts),
            dark: self.book.dark,
            reduce: self.book.reduce_motion,
            glass_enabled: self.glass_choice(),
            mono_font: self.book.mono_font,
            hide_latency: self.book.hide_latency,
            auto_updates: !self.book.disable_updates,
            ssh_idle_minutes: self.book.ssh_idle_minutes(),
            ..Default::default()
        });
    }
    pub(super) fn save_preferences(&mut self, ctx: &Context, book: Book) {
        if self.saving.is_some() || self.vault.is_none() {
            return;
        }
        self.shell.prefs_save = true;
        self.save(ctx, book, self.selected);
    }
    fn switch_theme(&mut self, ctx: &Context) {
        let mut book = self.book.clone();
        book.dark = Some(!ctx.style().visuals.dark_mode);
        self.save_preferences(ctx, book);
    }
    pub(super) fn appearance(&mut self, ctx: &Context) {
        // Keep the draft texture on screen until the preference save resolves.
        // Reverting to the previous path here would discard and decode it again.
        if let Some(d) = self.shell.settings.as_mut() {
            d.reading.receive(&mut self.shell.wallpaper);
            if let Some(picker) = &mut d.reading.palette {
                picker.sync_drag(ctx);
            }
            self.shell.wallpaper.refresh(
                ctx,
                &d.reading.value,
                d.reading.palette.as_ref(),
                d.section == READING_SECTION || !d.query.is_empty(),
            );
        } else if !self.shell.prefs_save {
            self.shell.wallpaper.sync(ctx, &self.book.reading, None);
        }
        if self
            .shell
            .mono_font
            .replace(self.book.mono_font)
            .is_some_and(|old| old != self.book.mono_font)
        {
            let fonts = crate::desktop_fonts();
            crate::apply_mono(ctx, fonts, self.book.mono_font);
        }
        let theme = match self
            .shell
            .settings
            .as_ref()
            .map_or(self.book.dark, |d| d.dark)
        {
            Some(true) => egui::ThemePreference::Dark,
            Some(false) => egui::ThemePreference::Light,
            None => egui::ThemePreference::System,
        };
        if ctx.options(|o| o.theme_preference) != theme {
            ctx.set_theme(theme);
        }
        super::theme::glass::set_enabled(
            ctx,
            self.shell
                .settings
                .as_ref()
                .map_or_else(|| self.glass_choice(), |d| d.glass_enabled),
        );
        if self.shell.animation != Some(self.book.reduce_motion) {
            super::theme::reduce_motion(ctx, self.book.reduce_motion);
            self.shell.animation = Some(self.book.reduce_motion);
        }
    }
    pub(super) fn shortcuts(&mut self, ctx: &Context) {
        if self.draft.is_some()
            || self.committing
            || self.library.open
            || self.shell.tabs.delete.is_some()
            || self.shell.settings.is_some()
            || self.saving.is_some()
            || self.vault.is_none()
        {
            return;
        }
        if super::shortcuts::Action::Settings.take(ctx) {
            self.show_settings();
        } else if super::shortcuts::Action::Theme.take(ctx) {
            self.switch_theme(ctx);
        }
    }
    pub(super) fn bottom_tools(&mut self, ui: &mut Ui) {
        let update = self.shell.updates.announcement().is_some();
        let progress = self.shell.updates.progress();
        let (r, response) =
            ui.allocate_exact_size(vec2(ui.available_width(), 23.), egui::Sense::click());
        super::icon_background(
            ui,
            &response,
            egui::Rect::from_center_size(r.center(), vec2(24., 22.)),
        );
        if response
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .clicked()
        {
            self.shell.fold_tools = !self.shell.fold_tools;
        }
        let t = motion(ui, ui.id().with("tools"), !self.shell.fold_tools);
        let p = ui.painter();
        let c = r.center();
        let line = ui.visuals().widgets.noninteractive.bg_stroke;
        p.hline(r.left()..=c.x - 15., c.y, line);
        p.hline(c.x + 15. ..=r.right(), c.y, line);
        let y = 2. - 4. * t;
        p.add(egui::Shape::line(
            vec![c + vec2(-4., y), c - vec2(0., y), c + vec2(4., y)],
            egui::Stroke::new(1.2_f32, ui.visuals().weak_text_color()),
        ));
        if t < 0.01 {
            if update {
                update_status(ui, c + vec2(39., 0.), progress);
            }
            return;
        }
        ui.scope(|ui| {
            ui.spacing_mut().item_spacing.y = 0.;
            ui.multiply_opacity(t);
            if super::styled_row(
                ui,
                "pulse",
                l("连接与审计"),
                self.shell.audit,
                38.,
                super::RowStyle::TreeLabel,
                "",
            )
            .clicked()
            {
                self.leave_console();
                self.shell.audit = true;
            }
            let mut settings = super::styled_row(
                ui,
                "settings",
                l("应用设置"),
                false,
                38.,
                super::RowStyle::TreeLabel,
                "",
            );
            if let Some(version) = self.shell.updates.announcement() {
                update_status(
                    ui,
                    settings.rect.right_center()
                        - vec2(if progress.is_some() { 30. } else { 18. }, 0.),
                    progress,
                );
                let hint = format!("{}  v{version}", l("可用更新"));
                settings.widget_info(|| {
                    egui::WidgetInfo::labeled(
                        egui::WidgetType::Button,
                        settings.enabled(),
                        format!("{} · {hint}", l("应用设置")),
                    )
                });
                settings = settings.on_hover_text(hint);
            }
            if settings.clicked() {
                self.show_settings();
                if update
                    && settings.interact_pointer_pos().is_none_or(|p| {
                        p.x <= settings.rect.left() + super::controls::TREE_ARROW + 22.
                            || p.x >= settings.rect.right() - 36.
                    })
                    && let Some(d) = &mut self.shell.settings
                {
                    d.section = VERSION_SECTION;
                }
            }
            let label = if ui.visuals().dark_mode {
                "浅色外观"
            } else {
                "深色外观"
            };
            if super::styled_row(
                ui,
                "theme",
                l(label),
                false,
                38.,
                super::RowStyle::TreeLabel,
                "",
            )
            .clicked()
            {
                self.switch_theme(ui.ctx());
            }
        });
    }
    pub(super) fn preferences(&mut self, ctx: &Context) {
        let Some(mut d) = self.shell.settings.take() else {
            return;
        };
        let mut apply = false;
        let mut close = false;
        let response = super::theme::panel_dialog(ctx, "settings").show(ctx, |ui| {
            let w = (ctx.content_rect().width() - 40.).min(880.);
            let h = (ctx.content_rect().height() - 44.).min(704.);
            ui.set_width(w);
            ui.spacing_mut().item_spacing.y = 0.;
            ui.horizontal(|ui| {
                ui.set_height(50.);
                ui.spacing_mut().item_spacing.x = 8.;
                ui.add_space(12.);
                crate::ui::theme::dialog_heading(ui, l("应用设置"));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.add_space(9.);
                    close = super::close_button(ui).clicked();
                });
            });
            ui.separator();
            ui.horizontal_top(|ui| {
                let left = 190.;
                ui.spacing_mut().item_spacing.x = 0.;
                Frame::new()
                    .fill(super::theme::glass::inset(ui))
                    .inner_margin(10)
                    .show(ui, |ui| {
                        ui.vertical(|ui| {
                            ui.set_width(left - 20.);
                            ui.set_height(h - 132.);
                            ui.spacing_mut().item_spacing.y = 1.;
                            if search_box(ui, &mut d.query, l("搜索设置"), "", 36.).has_focus()
                            {
                                d.keys.stop();
                            }
                            ui.add_space(12.);
                            section_menu(
                                ui,
                                &mut d,
                                self.shell.updates.announcement().is_some(),
                                self.shell.updates.progress(),
                            );
                        });
                    });
                Frame::new().inner_margin(1).show(ui, |ui| {
                    ui.vertical(|ui| {
                        ui.set_width(w - left - 2.);
                        ui.set_height(h - 114.);
                        ui.spacing_mut().item_spacing = vec2(8., 5.);
                        super::theme::panel_scroll(
                            ui,
                            ("settings-content", d.section, egui::Id::new(&d.query)),
                            24,
                            |ui| settings_content(ui, &mut d, self),
                        );
                    });
                });
            });
            ui.separator();
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.set_height(50.);
                ui.spacing_mut().item_spacing.x = 8.;
                ui.add_space(10.);
                if d.section == 2 && d.query.trim().is_empty() && !self.draft_changed(&d) {
                    close |= super::secondary(ui, l("关闭"));
                    return;
                }
                apply = ui
                    .add_enabled_ui(
                        self.saving.is_none()
                            && self.vault.is_some()
                            && !d.keys.recording()
                            && (!d.reading.value.use_wallpaper()
                                || (self.book.reading.use_wallpaper()
                                    && d.reading.value.wallpaper == self.book.reading.wallpaper)
                                || self.shell.wallpaper.ready_for(&d.reading.value)),
                        |ui| primary(ui, l("应用")),
                    )
                    .inner;
                if self.shell.updates.progress().is_some()
                    && d.section == VERSION_SECTION
                    && !self.draft_changed(&d)
                {
                    close |= super::secondary(ui, l("后台下载"));
                } else {
                    close |= super::secondary(ui, l("取消"));
                }
                if d.section == READING_SECTION
                    && d.query.trim().is_empty()
                    && super::secondary(ui, l("恢复本页默认"))
                {
                    d.reading = Default::default();
                    d.dark = None;
                    d.glass_enabled = false;
                }
                if d.section == 0
                    && d.query.trim().is_empty()
                    && super::secondary(ui, l("恢复本页默认"))
                {
                    d.language = Language::System;
                    d.reduce = false;
                    d.mono_font = MonoFont::default();
                    d.hide_latency = false;
                    d.ssh_idle_minutes = crate::model::Book::SSH_IDLE_DEFAULT;
                }
            });
        });
        let picking = d.reading.palette.is_some() || d.reading.crop.is_some();
        if picking {
            d.reading.edit(ctx);
        }
        if apply && !picking {
            let mut book = self.book.clone();
            book.reading = d.reading.value;
            book.dark = d.dark;
            book.language = d.language;
            book.shortcuts = d.keys.save();
            book.reduce_motion = d.reduce;
            book.disable_glass = Some(!d.glass_enabled);
            if self.glass_choice() != d.glass_enabled {
                self.shell.pending_glass = Some(d.glass_enabled);
            }
            book.mono_font = d.mono_font;
            book.hide_latency = d.hide_latency;
            book.disable_updates = !d.auto_updates;
            book.set_ssh_idle_minutes(d.ssh_idle_minutes);
            self.save_preferences(ctx, book);
        } else if picking || (!close && !super::theme::cancel_edit(&response)) {
            self.shell.settings = Some(d);
        }
    }
}
const VERSION_SECTION: usize = 3;

// Paint above the icon without adding a row, a second focus stop or a timer.
fn update_mark(ui: &Ui, center: egui::Pos2) {
    use crate::egui::emath::GuiRounding;
    let p = ui.painter();
    let center = center.round_to_pixels(p.pixels_per_point());
    let danger = super::theme::palette(false).danger;
    p.circle_filled(center, 9., danger);
    p.text(
        center,
        egui::Align2::CENTER_CENTER,
        "1",
        egui::FontId::proportional(13.),
        egui::Color32::WHITE,
    );
}

fn update_status(ui: &Ui, center: egui::Pos2, progress: Option<u8>) {
    let Some(percent) = progress else {
        return update_mark(ui, center);
    };
    let r = egui::Rect::from_center_size(center, vec2(46., 24.));
    if !ui.is_rect_visible(r) {
        return;
    }
    let ink = super::theme::colors(ui).primary;
    let p = ui.painter();
    p.rect_filled(r, 12., ink.gamma_multiply(0.10));
    p.text(
        center,
        egui::Align2::CENTER_CENTER,
        if percent == 100 {
            l("校验中").to_owned()
        } else {
            format!("{percent}%")
        },
        egui::FontId::proportional(12.),
        ink,
    );
    if ui.input(|i| i.viewport().minimized != Some(true)) {
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_millis(400));
    }
}

fn section_menu(ui: &mut Ui, d: &mut Settings, update: bool, progress: Option<u8>) {
    let slide = super::theme::Slide::new(ui, ui.id().with("settings-sections"));
    let order = [0, READING_SECTION, 1, 2, VERSION_SECTION];
    let rows = order.map(|idx| {
        let name = SECTIONS[idx];
        let selected = d.query.is_empty() && SECTIONS.get(d.section) == Some(&name);
        super::styled_row(ui, "", l(name), selected, 34., super::RowStyle::Section, "")
    });
    let selected = d
        .query
        .is_empty()
        .then(|| order.iter().position(|i| *i == d.section))
        .flatten();
    if let Some(i) = slide.sections(ui, &rows, selected) {
        d.keys.stop();
        d.section = order[i];
        d.query.clear();
    }
    if update {
        update_status(
            ui,
            rows[4].rect.right_center() - vec2(if progress.is_some() { 30. } else { 18. }, 0.),
            progress,
        );
    }
}

const READING_SECTION: usize = 4;
const SECTIONS: [&str; 5] = ["通用", "快捷键", "MCP 与 Agent", "版本信息", "外观"];
fn settings_content(ui: &mut Ui, d: &mut Settings, app: &mut Desktop) {
    ui.spacing_mut().interact_size.y = super::theme::CONTROL;
    let query = d.query.trim().to_lowercase();
    let matches = |label: &str| crate::search::contains(l(label), &query);
    let mut found = false;
    if (d.section == 0 || !query.is_empty())
        && [
            "通用",
            "语言",
            "等宽字体",
            "启用动画",
            "显示连接延迟",
            "SSH 空闲断开",
        ]
        .into_iter()
        .any(matches)
    {
        ui.heading(l("通用"));
        ui.add_space(5.);
        found = true;
        if matches("通用") || matches("语言") {
            setting(ui, "语言", |ui| {
                crate::ui::theme::combo("language")
                    .width(128_f32.min(ui.available_width()))
                    .selected_text(d.language.label())
                    .show_ui(ui, |ui| {
                        for v in Language::ALL {
                            crate::ui::theme::choice(ui, &mut d.language, v, v.label());
                        }
                    });
            });
        }
        if matches("通用") || matches("启用动画") {
            let mut enabled = !d.reduce;
            option(ui, l("启用动画"), &mut enabled);
            ui.separator();
            d.reduce = !enabled;
        }
        if matches("通用") || matches("等宽字体") {
            setting(ui, "等宽字体", |ui| {
                let available = |f: &MonoFont| crate::mono_available(*f);
                let choices = MonoFont::ALL
                    .into_iter()
                    .filter(available)
                    .collect::<Vec<_>>();
                if !choices.contains(&d.mono_font) {
                    d.mono_font = MonoFont::default();
                }
                crate::ui::theme::combo("mono_font")
                    .width(128_f32.min(ui.available_width()))
                    .selected_text(d.mono_font.name())
                    .show_ui(ui, |ui| {
                        for v in choices {
                            crate::ui::theme::choice(ui, &mut d.mono_font, v, v.name());
                        }
                    });
            });
        }
        if matches("通用") || matches("SSH 空闲断开") {
            setting(ui, "SSH 空闲断开", |ui| {
                let name = |v: u64| {
                    if v == 0 {
                        l("从不").to_string()
                    } else {
                        format!("{} {}", v, l("分钟"))
                    }
                };
                crate::ui::theme::combo("ssh-idle")
                    .width(128_f32.min(ui.available_width()))
                    .selected_text(name(d.ssh_idle_minutes))
                    .show_ui(ui, |ui| {
                        for v in [0, 15, 30, 60, 120] {
                            crate::ui::theme::choice(ui, &mut d.ssh_idle_minutes, v, name(v));
                        }
                    });
            });
        }
        if matches("通用") || matches("显示连接延迟") {
            let mut enabled = !d.hide_latency;
            option(ui, l("显示连接延迟"), &mut enabled);
            ui.caption(l(
                "显示最近连接就绪或测试耗时，含登录和首次读取，不额外发送 Ping。",
            ));
            ui.separator();
            d.hide_latency = !enabled;
        }
    }
    if (d.section == 2 || !query.is_empty())
        && (matches(SECTIONS[2])
            || matches("stdio")
            || matches("只读授权")
            || matches("配对编号")
            || crate::mcp::PairedClient::ALL
                .into_iter()
                .any(|c| matches(c.title()))
            || app.shell.agents.matches(&query))
    {
        found = true;
        app.mcp_controls(ui, &mut d.pairing);
    }
    if (d.section == VERSION_SECTION || !query.is_empty())
        && (matches(SECTIONS[VERSION_SECTION])
            || matches("自动检查更新")
            || matches("GitHub")
            || matches("fdshell"))
    {
        found = true;
        let gate = if app.shell.updates.ready() {
            app.install_gate(d)
        } else {
            super::updates::Gate::Ready
        };
        app.shell
            .updates
            .show(ui, &app.runtime, &mut d.auto_updates, gate);
    } else {
        app.shell.updates.reset_confirmation();
    }
    if (d.section == READING_SECTION || !query.is_empty())
        && [
            "外观",
            "条纹颜色",
            "液态玻璃",
            "跟随系统",
            "浅色",
            "深色",
            "单数行",
            "双数行",
            "裁切",
            "增强文字对比度",
            "交替行条纹",
            "壁纸",
            "仅工作区",
            "整个应用",
            "背景图片",
            "选择壁纸",
            "更换壁纸",
            "缩放",
            "恢复默认",
            "不透明度",
            "模糊",
            "增强文字对比度",
            "SSH",
            "Docker",
        ]
        .into_iter()
        .any(matches)
    {
        found = true;
        let before = d.glass_enabled;
        d.reading
            .show(ui, &app.shell.wallpaper, &mut d.dark, &mut d.glass_enabled);
        if before != d.glass_enabled {
            app.remember_glass(ui.ctx(), d.glass_enabled);
        }
    }
    if d.section == 1 || !query.is_empty() {
        found |= d.keys.show(ui, &query);
    }
    if !found {
        ui.caption(l("无匹配项"));
    }
}
pub(super) fn group(ui: &mut Ui, add: impl FnOnce(&mut Ui)) {
    let c = super::theme::colors(ui);
    egui::Frame::new()
        .fill(c.bg)
        .stroke(egui::Stroke::new(1_f32, c.line))
        .corner_radius(14.)
        .inner_margin(egui::Margin::symmetric(14, 7))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 4.;
            add(ui);
        });
}
fn setting(ui: &mut Ui, title: &str, draw: impl FnOnce(&mut Ui)) {
    ui.horizontal(|ui| {
        ui.set_height(30.);
        ui.label(l(title));
        ui.with_layout(Layout::right_to_left(Align::Center), draw);
    });
    ui.separator();
}

#[test]
fn section_drag_previews_and_only_commits_inside() {
    use egui::{Event, PointerButton, RawInput, Rect, pos2};
    for reduced in [false, true] {
        let ctx = Context::default();
        crate::apply_mono(&ctx, crate::desktop_fonts(), Default::default());
        super::theme::install(&ctx);
        super::theme::reduce_motion(&ctx, reduced);
        assert!(!super::theme::glass::enabled(&ctx));
        let mut draft = Settings::default();
        let mut render = |events| {
            let _ = ctx.run(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(pos2(0., 0.), vec2(190., 190.))),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        ui.spacing_mut().item_spacing.y = 1.;
                        section_menu(ui, &mut draft, true, None);
                    });
                },
            );
            draft.section
        };
        let button = |pos, pressed| Event::PointerButton {
            pos,
            pressed,
            button: PointerButton::Primary,
            modifiers: egui::Modifiers::NONE,
        };
        render(vec![]);
        for (y, dest, old, new) in [
            (23., 95., 0, 1),
            (95., 125., 1, 2),
            (125., 95., 2, 1),
            (95., 159., 1, 3),
            (159., 189., 3, 3),
            (159., 59., 3, 4),
            (23., 23., 4, 0),
        ] {
            let start = pos2(63., y);
            let end = pos2(63., dest);
            assert_eq!(
                render(vec![Event::PointerMoved(start), button(start, true)]),
                old
            );
            assert_eq!(render(vec![Event::PointerMoved(end)]), old);
            assert_eq!(render(vec![button(end, false)]), new);
        }
    }
}

#[test]
fn live_glass_survives_close_reopen_and_overlapping_saves() -> Result<(), Box<dyn std::error::Error>>
{
    use crate::storage::Vault;
    use std::time::{Duration, Instant};

    let root = std::env::temp_dir().join(format!("fdshell-optics-{}", std::process::id()));
    std::fs::create_dir(&root)?;
    let open = || -> Result<_, Box<dyn std::error::Error>> {
        let (vault, book) = Vault::test_store(root.clone())?;
        let ctx = Context::default();
        let rt = tokio::runtime::Builder::new_current_thread().build()?;
        let mut app = Desktop::from_book(rt, &ctx, None, book, String::new());
        app.vault = Some(std::sync::Arc::new(vault));
        Ok((ctx, app))
    };
    for enabled in [true, false] {
        let (ctx, mut app) = open()?;
        app.appearance(&ctx);
        assert_ne!(super::theme::glass::enabled(&ctx), enabled);
        app.show_settings();
        if let Some(d) = &mut app.shell.settings {
            d.hide_latency = true;
        }
        if !enabled {
            // Queue the new choice behind another pending preference write.
            let mut saved = app.book.clone();
            saved.dark = Some(true);
            app.save_preferences(&ctx, saved);
        }
        app.remember_glass(&ctx, enabled);
        app.remember_glass(&ctx, !enabled);
        app.remember_glass(&ctx, enabled);
        app.shell.settings = None;
        app.appearance(&ctx);
        assert_eq!(super::theme::glass::enabled(&ctx), enabled);
        let start = Instant::now();
        while app.saving.is_some() && start.elapsed() < Duration::from_secs(5) {
            app.poll(&ctx);
            app.flush_glass(&ctx);
            app.appearance(&ctx);
            assert_eq!(super::theme::glass::enabled(&ctx), enabled);
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(app.saving.is_none() && app.shell.pending_glass.is_none());
        assert!(!app.book.hide_latency);
        assert_eq!(app.book.disable_glass, Some(!enabled));
    }
    let (ctx, mut app) = open()?;
    app.appearance(&ctx);
    assert!(!super::theme::glass::enabled(&ctx));
    assert_eq!(app.book.disable_glass, Some(true));
    assert_eq!(app.book.dark, Some(true));
    drop(app);
    std::fs::remove_file(root.join("connections.fds"))?;
    std::fs::remove_file(root.join("writer.lock"))?;
    std::fs::remove_dir(root)?;
    Ok(())
}

#[test]
fn online_client_needs_consent_but_does_not_lock_install() -> Result<(), Box<dyn std::error::Error>>
{
    use super::updates::Gate;
    let ctx = Context::default();
    let rt = tokio::runtime::Builder::new_current_thread().build()?;
    let mut app = Desktop::from_book(rt, &ctx, None, Book::default(), String::new());
    app.show_settings();
    let mut d = app.shell.settings.take().ok_or("settings")?;
    assert!(matches!(app.install_gate(&d), Gate::Ready));
    app.mcp.slots[0].attach_fixture("Codex", 42);
    assert!(
        matches!(app.install_gate(&d),Gate::Disconnect{clients,workspace:false} if clients==["Codex #42"])
    );
    d.auto_updates = !d.auto_updates;
    assert!(matches!(app.install_gate(&d), Gate::Blocked(_)));
    d.auto_updates = !d.auto_updates;
    app.draft = Some(super::Profile::new("postgres"));
    assert!(matches!(app.install_gate(&d), Gate::Blocked(_)));
    app.draft = None;
    app.mcp.slots[0].disconnect();
    assert!(matches!(app.install_gate(&d), Gate::Ready));
    Ok(())
}
