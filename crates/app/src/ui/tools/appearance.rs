//! A reversible settings draft. No remote paths, uploads or saved image bytes.
use crate::{
    egui::{self, Context, FontId, Ui, vec2},
    files::picker::{Pick, Selection},
    locale::localize as l,
    model::Reading,
    ui::{
        option, secondary,
        theme::{
            self, Caption as _,
            color_well::{self, Picker},
            reading,
        },
    },
};
use tokio::sync::oneshot::error::TryRecvError;
#[derive(Default)]
pub(super) struct Draft {
    pub value: Reading,
    pub palette: Option<Picker>,
    pub crop: Option<Reading>,
    pick: Option<Selection>,
    error: Option<&'static str>,
}
impl Draft {
    pub fn new(value: Reading) -> Self {
        Self {
            value,
            ..Default::default()
        }
    }
    pub fn receive(&mut self, cache: &mut reading::Cache) {
        let Some(rx) = &mut self.pick else { return };
        match rx.try_recv() {
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Closed) => self.error = Some(crate::files::picker::FAILED),
            Ok(Some(paths)) => {
                if let Some(path) = paths.into_iter().next() {
                    self.value.wallpaper = Some(path);
                    self.value.focal = [5000; 2];
                    self.value.zoom = 0;
                    self.value.layout = 0;
                    cache.invalidate();
                }
            }
            Ok(None) => {}
        }
        self.pick = None;
    }
    pub fn edit(&mut self, ctx: &Context) {
        if let Some(crop) = &mut self.crop {
            let mut apply = false;
            let mut close = false;
            let response =
                theme::dialog(ctx, egui::Id::new("crop-terminal-image")).show(ctx, |ui| {
                    let available = ctx.content_rect().size();
                    let target = if crop.app_wallpaper {
                        ctx.content_rect()
                    } else {
                        ctx.available_rect()
                    };
                    let size = reading::crop_size(target.size(), available);
                    ui.set_width(size.x.max(310.).min((available.x - 64.).max(1.)));
                    ui.spacing_mut().item_spacing.y = 8.;
                    ui.heading(l("裁切壁纸"));
                    ui.caption(l("拖动图片调整位置，滚轮或滑块缩放。"));
                    ui.vertical_centered(|ui| reading::crop_editor(ui, crop, size));
                    color_well::zoom(ui, &mut crop.zoom);
                    theme::control_row(ui, |ui| {
                        if crate::ui::controls::leading_secondary(ui, l("还原")) {
                            crop.zoom = 0;
                            crop.focal = [5000; 2];
                        }
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            apply = crate::ui::primary(ui, l("完成"));
                            close = secondary(ui, l("取消"));
                        });
                    });
                });
            if apply {
                self.value.layout = 0;
                self.value.focal = crop.focal;
                self.value.zoom = crop.zoom;
            }
            if close || apply || response.should_close() {
                self.crop = None;
                ctx.request_repaint();
            }
        }
        if let Some(picker) = &mut self.palette
            && let Some(accept) = picker.show(ctx)
        {
            if accept {
                if picker.odd {
                    self.value.odd_color = Some(picker.color);
                } else {
                    self.value.color = Some(picker.color);
                }
                self.value.swatches = Some(picker.swatches);
            }
            self.palette = None;
            ctx.request_repaint();
        }
    }

    pub fn show(
        &mut self,
        ui: &mut Ui,
        cache: &reading::Cache,
        dark: &mut Option<bool>,
        glass: &mut bool,
    ) {
        ui.horizontal(|ui| {
            ui.set_min_height(34.);
            ui.heading(l("外观"));
            let mut selected = match dark {
                Some(false) => 0,
                Some(true) => 1,
                None => 2,
            };
            let width = ui.available_width().min(290.);
            let space = ui.available_width() - width;
            ui.add_space(space.max(0.));
            ui.allocate_ui_with_layout(
                vec2(width, 34.),
                egui::Layout::top_down(egui::Align::Min),
                |ui| {
                    theme::segments(ui, &mut selected, &[l("浅色"), l("深色"), l("跟随系统")]);
                },
            );
            *dark = [Some(false), Some(true), None][selected];
        });
        ui.add_space(3.);
        preview(ui);
        let prefs = &mut self.value;
        ui.add_space(3.);
        group(ui, |ui| {
            option(ui, l("液态玻璃"), glass);
            ui.separator();
            let mut stripes = !prefs.hide_stripes;
            option(ui, l("交替行条纹"), &mut stripes);
            prefs.hide_stripes = !stripes;
            if stripes {
                for odd in [true, false] {
                    ui.separator();
                    ui.push_id(odd, |ui| {
                        let (color, tint) = if odd {
                            (&mut prefs.odd_color, &mut prefs.odd_tint)
                        } else {
                            (&mut prefs.color, &mut prefs.tint)
                        };
                        ui.horizontal(|ui| {
                            ui.label(if odd { l("单数行") } else { l("双数行") });
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    let is_editing =
                                        self.palette.as_ref().is_some_and(|p| p.odd == odd);
                                    let chosen = self
                                        .palette
                                        .as_ref()
                                        .filter(|p| p.odd == odd)
                                        .map(|p| p.color)
                                        .or(*color);
                                    let swatch = chosen.map_or_else(
                                        || {
                                            if odd {
                                                theme::colors(ui).bg
                                            } else {
                                                theme::default_stripe(ui)
                                            }
                                        },
                                        theme::srgb,
                                    );
                                    let trigger = ui.horizontal(|ui| {
                                        let label = chosen.map_or_else(
                                            || l("跟随外观").to_string(),
                                            color_well::hex,
                                        );
                                        color_well::well(ui, swatch, l("选择颜色"), is_editing)
                                            | secondary(ui, &label)
                                    });
                                    if trigger.inner {
                                        let fallback =
                                            if odd { [32, 33, 37] } else { [0, 122, 255] };
                                        self.palette = Some(Picker::new(
                                            color.unwrap_or(fallback),
                                            odd,
                                            prefs.swatches,
                                            Some(trigger.response.rect),
                                        ));
                                    }
                                    if color.is_some() && secondary(ui, l("恢复默认")) {
                                        *color = None;
                                        *tint = Reading::default().tint;
                                    }
                                },
                            );
                        });
                        if color.is_some() {
                            color_well::slider(ui, l("不透明度"), tint);
                        }
                    });
                }
            }
        });
        ui.caption(l("条纹也用于远程文件、日志和对比视图。"));
        ui.add_space(3.);
        group(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(l("壁纸"));
                let mut scope = usize::from(prefs.app_wallpaper);
                let width = ui.available_width().min(270.);
                ui.add_space((ui.available_width() - width).max(0.));
                ui.allocate_ui_with_layout(
                    vec2(width, 34.),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| {
                        theme::segments(ui, &mut scope, &[l("仅工作区"), l("整个应用")]);
                    },
                );
                prefs.app_wallpaper = scope == 1;
            });
            ui.separator();
            ui.horizontal(|ui| {
                ui.label(l("背景图片"));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let chosen = prefs.wallpaper.is_some();
                    let label = if chosen {
                        l("更换壁纸")
                    } else {
                        l("选择壁纸")
                    };
                    if ui
                        .add_enabled_ui(self.pick.is_none(), |ui| secondary(ui, label))
                        .inner
                    {
                        self.error = None;
                        match Pick::Wallpaper.open(ui.ctx().clone()) {
                            Ok(rx) => self.pick = Some(rx),
                            Err(e) => self.error = Some(e),
                        }
                    }
                    if chosen && secondary(ui, l("移除")) {
                        prefs.wallpaper = None;
                        self.error = None;
                    }
                    if prefs.wallpaper.is_some()
                        && !cache.loading()
                        && !cache.failed()
                        && secondary(ui, l("裁切"))
                    {
                        self.crop = Some(prefs.clone());
                    }
                });
            });
            if let Some(path) = &prefs.wallpaper {
                if cache.loading() {
                    ui.caption(l("正在载入壁纸…"));
                } else if cache.failed() {
                    ui.colored_label(
                        theme::colors(ui).failure,
                        l("无法读取壁纸，请重新选择本地图片。"),
                    );
                } else if let Some(name) = path.file_name() {
                    ui.add(
                        egui::Label::new(
                            egui::RichText::new(name.to_string_lossy())
                                .size(theme::CAPTION)
                                .color(theme::colors(ui).muted),
                        )
                        .truncate(),
                    );
                }
                ui.separator();
                color_well::slider(ui, l("不透明度"), &mut prefs.opacity);
                let mut layout = prefs.layout.min(2) as usize;
                theme::segments(ui, &mut layout, &[l("填充"), l("适应"), l("拉伸")]);
                prefs.layout = layout as u8;
                option(ui, l("模糊"), &mut prefs.blur);
            } else {
                ui.caption(l("本地 PNG、JPEG 或 BMP，最大 32 MiB。"));
            }
            if prefs.wallpaper.is_some()
                || (!prefs.hide_stripes && (prefs.color.is_some() || prefs.odd_color.is_some()))
            {
                ui.separator();
                option(ui, l("增强文字对比度"), &mut prefs.protect);
            }
        });
        if let Some(e) = self.error {
            ui.colored_label(theme::colors(ui).failure, l(e));
        }
    }
}
fn group(ui: &mut Ui, add: impl FnOnce(&mut Ui)) {
    let c = theme::colors(ui);
    egui::Frame::new()
        .fill(c.bg)
        .stroke(egui::Stroke::new(1_f32, c.line))
        .corner_radius(14.)
        .inner_margin(egui::Margin::symmetric(14, 7))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 3.;
            add(ui);
        });
}
fn preview(ui: &mut Ui) {
    let (area, _) = ui.allocate_exact_size(vec2(ui.available_width(), 104.), egui::Sense::hover());
    let p = ui.painter_at(area);
    let c = theme::colors(ui);
    p.rect_filled(area, 12., c.bg);
    let paper = reading::paint(ui, area, 12);
    let shades = reading::stripes(ui, paper);
    for (i, line) in [
        "$ pwd",
        "/workspace/project",
        "$ git status --short",
        " M  src/main.rs",
    ]
    .iter()
    .enumerate()
    {
        let r = egui::Rect::from_min_size(
            area.min + vec2(6., 8. + 22. * i as f32),
            vec2(area.width() - 12., 22.),
        );
        if shades[i % 2] != egui::Color32::TRANSPARENT {
            p.rect_filled(r, 3., shades[i % 2]);
        }
        p.text(
            r.left_center() + vec2(8., 0.),
            egui::Align2::LEFT_CENTER,
            line,
            FontId::monospace(14.),
            if i % 2 == 0 { c.primary } else { c.ink },
        );
    }
    p.rect_stroke(
        area,
        12.,
        egui::Stroke::new(1_f32, c.line),
        egui::StrokeKind::Inside,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::{Desktop, ops_lab::scene, test_frame::Capture};
    use std::{path::PathBuf, time::Duration};

    #[test]
    fn crop_footer_aligns_with_zoom_label() -> crate::ui::ops_lab::TestResult {
        for scale in [1., 1.25, 1.5, 1.75, 2.] {
            let ctx = scene();
            let mut draft = Draft {
                crop: Some(Reading::default()),
                ..Default::default()
            };
            let mut render = || {
                let mut input = egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        vec2(990., 722.),
                    )),
                    ..Default::default()
                };
                input
                    .viewports
                    .entry(egui::ViewportId::ROOT)
                    .or_default()
                    .native_pixels_per_point = Some(scale);
                ctx.run(input, |ctx| draft.edit(ctx))
            };
            render();
            render();
            let out = render();
            let x = |label| {
                out.shapes
                    .iter()
                    .find_map(|s| match &s.shape {
                        egui::Shape::Text(t) if t.galley.text() == l(label) => Some(t.pos.x),
                        _ => None,
                    })
                    .ok_or("missing crop label")
            };
            let left = x("裁切壁纸")?;
            for s in ["缩放", "还原"] {
                let label = x(s)?;
                assert!(
                    (label - left).abs() * scale <= 1.,
                    "{scale} {s} {label} vs {left}"
                );
            }
        }
        Ok(())
    }

    #[test]
    fn reading_edit_apply_cancel_reset() -> Result<(), Box<dyn std::error::Error>> {
        use crate::ui::ops_lab::click;
        let root =
            std::env::temp_dir().join(format!("fdshell-visual-pref-test-{}", std::process::id()));
        let (vault, book) = crate::storage::Vault::test_store(root.clone())?;
        let ctx = scene();
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()?;
        let mut app = Desktop::from_book(
            rt,
            &ctx,
            Some(std::sync::Arc::new(vault)),
            book,
            String::new(),
        );
        app.book.reduce_motion = true;
        let hit = |app: &mut Desktop, name: &str| {
            click(&ctx, l(name), |ui| {
                app.appearance(ui.ctx());
                app.preferences(ui.ctx());
            })
        };
        app.show_settings();
        hit(&mut app, "外观")?;
        hit(&mut app, "跟随外观")?;
        assert!(
            app.shell
                .settings
                .as_ref()
                .is_some_and(|d| d.reading.palette.is_some())
        );
        hit(&mut app, "还原")?;
        assert!(app.shell.settings.as_ref().is_some_and(|d| {
            d.reading
                .palette
                .as_ref()
                .is_some_and(|p| p.color == [36, 116, 217])
        }));
        hit(&mut app, "完成")?;
        hit(&mut app, "恢复默认")?;
        assert!(
            app.shell
                .settings
                .as_ref()
                .is_some_and(|d| d.reading.value.color.is_none())
        );
        hit(&mut app, "跟随外观")?;
        hit(&mut app, "完成")?;
        hit(&mut app, "跟随外观")?;
        assert!(
            app.shell.settings.as_ref().is_some_and(|d| d
                .reading
                .palette
                .as_ref()
                .is_some_and(|p| p.odd))
        );
        hit(&mut app, "完成")?;
        hit(&mut app, "应用")?;
        for _ in 0..500 {
            app.poll(&ctx);
            if app.saving.is_none() {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(app.book.reading.color, Some([0, 122, 255]));
        app.show_settings();
        hit(&mut app, "外观")?;
        hit(&mut app, "恢复本页默认")?;
        hit(&mut app, "取消")?;
        assert_eq!(app.book.reading.color, Some([0, 122, 255]));
        drop(app);
        let (vault, reopened) = crate::storage::Vault::test_store(root.clone())?;
        assert_eq!(reopened.reading.color, Some([0, 122, 255]));
        assert_eq!(reopened.reading.odd_color, Some([32, 33, 37]));
        drop(vault);
        std::fs::remove_dir_all(root)?;
        Ok(())
    }

    #[test]
    #[ignore = "isolated GPU capture directory"]
    fn reading_settings_capture() -> Result<(), Box<dyn std::error::Error>> {
        let dir = PathBuf::from(std::env::var("FDSHELL_READING_SHOTS")?);
        let sample = dir.join("test-pattern.png");
        image::RgbImage::from_fn(960, 360, |x, y| {
            let ridge = (x as f32 / 130.).sin() * 62.;
            let d = y as f32 + ridge;
            image::Rgb(if d > 220. {
                [12, 59, 107]
            } else if d > 150. {
                [38, 126, 191]
            } else if d > 54. {
                [96, 205, 218]
            } else {
                [246, 177, 133]
            })
        })
        .save(&sample)?;
        let sample = std::env::var_os("FDSHELL_READING_SAMPLE")
            .map(PathBuf::from)
            .unwrap_or(sample);
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let ctx = scene();
        let mut cap = Capture::new(&rt, &ctx)?;
        let (vault, book) = crate::storage::Vault::test_store(dir.join("store"))?;
        let mut app = Desktop::from_book(rt, &ctx, None, book, String::new());
        app.vault = Some(std::sync::Arc::new(vault));
        for (case, dark, glass, page, scale, lang) in [
            (
                "default",
                false,
                false,
                None,
                1.,
                crate::locale::Language::Simplified,
            ),
            (
                "settings-dark",
                true,
                false,
                None,
                1.,
                crate::locale::Language::Simplified,
            ),
            (
                "crop-dark",
                true,
                true,
                Some(2),
                1.,
                crate::locale::Language::Simplified,
            ),
            (
                "wall",
                false,
                true,
                None,
                1.,
                crate::locale::Language::Simplified,
            ),
            (
                "night",
                true,
                true,
                None,
                1.25,
                crate::locale::Language::Simplified,
            ),
            (
                "picker-light",
                false,
                true,
                Some(0),
                1.,
                crate::locale::Language::Simplified,
            ),
            (
                "picker-dark",
                true,
                true,
                Some(1),
                1.,
                crate::locale::Language::Simplified,
            ),
            (
                "crop",
                false,
                true,
                Some(2),
                1.,
                crate::locale::Language::Simplified,
            ),
            (
                "small",
                true,
                false,
                Some(2),
                1.5,
                crate::locale::Language::English,
            ),
            (
                "motion",
                true,
                true,
                Some(1),
                1.25,
                crate::locale::Language::Simplified,
            ),
            (
                "picker-175",
                true,
                true,
                Some(1),
                1.75,
                crate::locale::Language::Simplified,
            ),
            (
                "picker-200",
                true,
                true,
                Some(1),
                2.,
                crate::locale::Language::Simplified,
            ),
        ] {
            lang.activate();
            app.book.dark = Some(dark);
            app.book.disable_glass = Some(!glass);
            app.book.reduce_motion = case != "motion";
            app.show_settings();
            let d = app.shell.settings.as_mut().ok_or("settings")?;
            d.section = super::super::READING_SECTION;
            if !matches!(case, "default" | "settings-dark") {
                d.reading.value = Reading {
                    color: Some([0, 122, 255]),
                    tint: 14,
                    wallpaper: Some(sample.clone()),
                    opacity: 74,
                    ..Default::default()
                };
            }
            if case == "wall" {
                d.reading.value.app_wallpaper = true;
            }
            if case == "night" {
                d.reading.value.odd_color = Some([53, 176, 117]);
                d.reading.value.odd_tint = 9;
            }
            if let Some(i) = page {
                if case.starts_with("crop") {
                    d.reading.crop = Some(d.reading.value.clone());
                } else {
                    d.reading.palette = Some(Picker::new(
                        if i == 0 { [36, 116, 217] } else { [32, 33, 37] },
                        false,
                        None,
                        Some(egui::Rect::from_min_size(
                            egui::pos2(if case == "small" { 560. } else { 750. }, 360.),
                            vec2(92., 34.),
                        )),
                    ));
                }
            }
            let mut settled = 0;
            for _ in 0..100 {
                let wh = if case == "small" {
                    vec2(740., 545.)
                } else {
                    vec2(990., 722.)
                };
                let mut input = egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, wh)),
                    ..Default::default()
                };
                input
                    .viewports
                    .entry(egui::ViewportId::ROOT)
                    .or_default()
                    .native_pixels_per_point = Some(scale);
                if case == "motion" {
                    input.time = Some(50. + settled as f64 * 0.045);
                    let pos = egui::pos2(562., 317.);
                    input.events = match settled {
                        1 => vec![egui::Event::PointerMoved(pos)],
                        2 => vec![egui::Event::PointerButton {
                            pos,
                            button: egui::PointerButton::Primary,
                            pressed: true,
                            modifiers: Default::default(),
                        }],
                        5 => vec![egui::Event::PointerMoved(pos + vec2(35., 24.))],
                        _ => vec![],
                    };
                }
                let out = ctx.run(input, |ctx| {
                    app.appearance(ctx);
                    egui::CentralPanel::default().show(ctx, |ui| {
                        ui.label("fdshell");
                    });
                    app.preferences(ctx);
                });
                if !app.shell.wallpaper.loading() {
                    settled += 1;
                }
                let file = (settled == 6).then(|| dir.join(format!("{case}.png")));
                cap.push(&ctx, &out, file.as_deref())?;
                if file.is_some() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(15));
            }
            assert_eq!(settled, 6);
            assert!(!app.shell.wallpaper.failed());
        }
        crate::locale::Language::Simplified.activate();
        app.shell.settings = None;
        app.book.disable_updates = true;
        // Keep every control enabled, using only this test's isolated store.
        for (i, (driver, name)) in [
            ("ssh", "开发机"),
            ("postgres", "订单数据库"),
            ("redis", "会话缓存"),
            ("mqtt", "设备消息"),
            ("kafka", "事件队列"),
            ("docker", "本地容器"),
        ]
        .into_iter()
        .enumerate()
        {
            let mut profile = crate::model::Profile::new(driver);
            profile.id = i as u64 + 1;
            profile.name = name.into();
            profile.host = format!("demo-{}.example.org", i + 1);
            app.book.profiles.push(profile);
        }
        let mut text = crate::files::text::Draft::new(
            "name: preview\n\nservices:\n  web:\n    image: nginx:stable\n    restart: unless-stopped\n    ports:\n      - \"127.0.0.1:8080:80\"\n    environment:\n      APP_NAME: \"本地预览\"\n    volumes:\n      - ./site:/usr/share/nginx/html:ro\n",
        )?;
        let mut frame = eframe::Frame::_new_kittest();
        for (name, dark, global, file) in [
            ("plain", false, false, false),
            ("plain-dark", true, false, false),
            ("content", false, false, false),
            ("content-dark", true, false, false),
            ("workspace", false, true, false),
            ("workspace-dark", true, true, false),
            ("workspace-file", false, true, true),
            ("file-baseline", false, false, true),
            ("workspace-plain", false, false, true),
        ] {
            app.book.dark = Some(dark);
            app.book.reading = Reading {
                app_wallpaper: global,
                wallpaper: (!name.starts_with("plain") && name != "file-baseline")
                    .then(|| sample.clone()),
                opacity: 95,
                ..Default::default()
            };
            let mut ready = 0;
            for _ in 0..140 {
                let input = egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        vec2(942., 520.),
                    )),
                    ..Default::default()
                };
                let out = ctx.run(input, |ctx| {
                    if file {
                        app.appearance(ctx);
                        crate::ui::chrome::file_window(
                            ctx,
                            "demo · /config/compose.yaml",
                            false,
                            None,
                            |ui| {
                                crate::ui::viewer::editor(
                                    ui,
                                    egui::Id::new("demo-yaml"),
                                    &mut text,
                                    "yaml",
                                );
                            },
                        );
                    } else {
                        eframe::App::update(&mut app, ctx, &mut frame);
                    }
                });
                if !app.shell.wallpaper.loading() {
                    ready += 1;
                }
                let path = (ready == 7).then(|| dir.join(format!("{name}.png")));
                cap.push(&ctx, &out, path.as_deref())?;
                if path.is_some() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(12));
            }
            assert_eq!(ready, 7);
        }
        // Compare the same cells, including the editor's alternating bands.
        // A disabled navigation tree used to look like an overlay in captures.
        let shot = |name: &str| -> Result<_, image::ImageError> {
            Ok(image::open(dir.join(format!("{name}.png")))?.to_rgb8())
        };
        let delta = |a: &image::RgbImage, b: &image::RgbImage, region: [u32; 4]| {
            let [left, top, right, bottom] = region;
            let mut changed = 0;
            for y in top..bottom {
                for x in left..right {
                    let pa = a.get_pixel(x, y).0;
                    let pb = b.get_pixel(x, y).0;
                    changed += usize::from(pa.iter().zip(pb).any(|(x, y)| x.abs_diff(y) > 2));
                }
            }
            changed
        };
        for suffix in ["", "-dark"] {
            let plain = shot(&format!("plain{suffix}"))?;
            let content = shot(&format!("content{suffix}"))?;
            let all = shot(&format!("workspace{suffix}"))?;
            for bounds in [[0, 0, 280, 520], [283, 0, 942, 43]] {
                assert_eq!(delta(&plain, &content, bounds), 0, "{suffix} {bounds:?}");
                assert!(delta(&plain, &all, bounds) > 400);
            }
            for im in [&content, &all] {
                assert!(delta(&plain, im, [300, 460, 920, 500]) > 10000);
                for [x, y, w, h] in [
                    [29, 123, 112, 189],
                    [27, 401, 110, 106],
                    [335, 74, 105, 34],
                    [367, 190, 108, 255],
                ] {
                    let strong = |img: &image::RgbImage| {
                        let region = image::imageops::crop_imm(img, x, y, w, h);
                        region
                            .to_image()
                            .pixels()
                            .filter(|p| {
                                if suffix.is_empty() {
                                    p.0[1] < 100
                                } else {
                                    p.0[1] > 155
                                }
                            })
                            .count()
                    };
                    let count = strong(&plain);
                    assert!(
                        count > 50 && strong(im) * 10 >= count * 9,
                        "{suffix} ({x}, {y}) foreground"
                    );
                }
            }
        }
        let file = shot("workspace-plain")?;
        assert_eq!(delta(&file, &shot("file-baseline")?, [0, 40, 942, 520]), 0);
        assert!(delta(&file, &shot("workspace-file")?, [580, 40, 900, 520]) > 100000);
        // Exercise the actual module views without opening any network connections.
        let mut mqtt = crate::ui::broker::Workspace::with_publish_template();
        let mut profile = app.book.profiles[3].clone();
        profile.protect = false;
        app.open_console(3);
        let console = app.consoles.get_mut(&3).ok_or("demo console")?;
        for (command, reply) in [
            ("PING", "PONG"),
            ("DBSIZE", "128"),
            ("TYPE orders:latest", "string"),
            ("GET orders:latest", "order-0248"),
            ("TTL orders:latest", "3600"),
        ] {
            console.lines.push_back(crate::keys::console::Line {
                command: zeroize::Zeroizing::new(command.into()),
                reply: zeroize::Zeroizing::new(reply.into()),
                hidden: false,
                layout: None,
            });
        }
        for name in [
            "mysql", "postgres", "dm", "redis", "mqtt", "kafka", "rabbitmq", "rocketmq", "docker",
        ] {
            let mut target = crate::model::Profile::new(name);
            target.id = 2;
            target.database = "orders".into();
            if matches!(name, "mysql" | "postgres" | "dm") {
                let page = crate::catalog::List {
                    tables: ["orders", "products", "customers"]
                        .map(|t| crate::catalog::Table {
                            schema: if name == "postgres" {
                                "public"
                            } else {
                                "orders"
                            }
                            .into(),
                            name: t.into(),
                            base: true,
                            comment: String::new(),
                        })
                        .to_vec(),
                    stats: vec![
                        crate::catalog::Estimate {
                            rows: Some(1200),
                            bytes: Some(262144),
                            fields: Some(8),
                            primary: Some("id".into())
                        };
                        3
                    ],
                    index: 0,
                    more: false,
                };
                app.databases.insert(
                    2,
                    Box::new(crate::catalog::Browser::from_page(page, None, &target, 1)),
                );
            }
            for (suffix, dark) in [("", false), ("-dark", true)] {
                app.book.dark = Some(dark);
                let mut base = None;
                for (tag, opacity) in [("-base", 0), ("", 100)] {
                    app.book.reading = Reading {
                        wallpaper: Some(sample.clone()),
                        opacity,
                        ..Default::default()
                    };
                    let file = format!("panel-{name}{suffix}{tag}");
                    for frame in 0..4 {
                        let raw = egui::RawInput {
                            screen_rect: Some(egui::Rect::from_min_size(
                                egui::Pos2::ZERO,
                                vec2(1050., 588.),
                            )),
                            ..Default::default()
                        };
                        let out = ctx.run(raw, |ctx| {
                            app.appearance(ctx);
                            let mut panel =
                                egui::Frame::central_panel(&ctx.style()).inner_margin(0);
                            if reading::backdrop(ctx, reading::Layer::Workspace) {
                                panel.fill = egui::Color32::TRANSPARENT;
                            }
                            egui::CentralPanel::default().frame(panel).show(ctx, |ui| {
                                ui.push_id(name, |ui| match name {
                                    "mysql" | "postgres" | "dm" => app.database_page(ui, &target),
                                    "redis" => app.redis_console(ui, 3),
                                    "mqtt" => mqtt.show(ui, &profile, &app.runtime),
                                    "docker" => crate::ui::engine::preview(ui, &app.runtime),
                                    _ => crate::ui::broker::queues::preview(ui, name, &app.runtime),
                                });
                            });
                        });
                        let path = (frame == 3).then(|| dir.join(format!("{file}.png")));
                        cap.push(&ctx, &out, path.as_deref())?;
                    }
                    let image = shot(&file)?;
                    if let Some(ref plain) = base {
                        assert!(
                            delta(plain, &image, [0, 0, 1050, 588]) > 10000,
                            "hidden wallpaper in {file}"
                        );
                    } else {
                        base = Some(image);
                    }
                }
            }
        }
        let mut term = crate::terminal::Terminal::connect(
            &app.runtime,
            ctx.clone(),
            crate::model::Profile::new("ssh"),
            Default::default(),
        );
        {
            let mut parser = term.screen.lock().map_err(|_| "parser")?;
            parser.set_size(18u16.try_into()?, 88u16.try_into()?);
            parser.process(b"\x1b[2J\x1b[HWelcome to Ubuntu 24.04 LTS\r\n\r\n  * Documentation: https://help.ubuntu.com\r\n  * Support:       https://ubuntu.com/pro\r\n\r\nuser@demo:~$ git status --short\r\n M  src/main.rs\r\n M  src/lib.rs\r\nuser@demo:~$ cargo test\r\n\x1b[32m    Finished\x1b[0m test profile\r\n\x1b[32m    Passed\x1b[0m 12 tests\r\nuser@demo:~$ ");
        }
        app.shell.settings = None;
        let checker = dir.join("high-contrast.png");
        image::RgbImage::from_fn(920, 480, |x, y| {
            image::Rgb([if (x / 108 + y / 40) % 2 == 0 { 0 } else { 255 }; 3])
        })
        .save(&checker)?;
        for (name, dark, hide, blur) in [
            ("default-dark", true, false, false),
            ("default-light", false, false, false),
            ("off-dark", true, true, false),
            ("checker-light", false, false, false),
            ("checker-dark", true, false, false),
            ("terminal", false, false, false),
            ("terminal-dark", true, false, true),
            ("off", false, true, false),
        ] {
            app.book.dark = Some(dark);
            app.book.reading = Reading {
                color: Some([0, 122, 255]),
                tint: 12,
                wallpaper: (!hide).then(|| sample.clone()),
                opacity: 60,
                blur,
                hide_stripes: hide,
                ..Default::default()
            };
            if name.starts_with("default-") {
                app.book.reading = Reading::default();
            }
            if name.starts_with("checker-") {
                app.book.reading.wallpaper = Some(checker.clone());
                app.book.reading.odd_color = Some([255; 3]);
                app.book.reading.color = Some([0; 3]);
                app.book.reading.odd_tint = 100;
                app.book.reading.tint = 100;
                app.book.reading.opacity = 100;
            }
            let mut settled = 0;
            for _ in 0..160 {
                let input = egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        vec2(754., 350.),
                    )),
                    ..Default::default()
                };
                let out = ctx.run(input, |ctx| {
                    app.appearance(ctx);
                    egui::CentralPanel::default().show(ctx, |ui| {
                        let size = ui.available_size();
                        reading::paint(ui, ui.clip_rect(), 0);
                        crate::ui::ssh::paint(ui, &mut term, 101, false, size);
                    });
                });
                if !app.shell.wallpaper.loading() {
                    settled += 1;
                }
                let file = (settled == 3).then(|| dir.join(format!("{name}.png")));
                cap.push(&ctx, &out, file.as_deref())?;
                if file.is_some() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(16));
            }
            assert_eq!(settled, 3);
            assert!(!app.shell.wallpaper.failed());
        }
        crate::locale::Language::System.activate();
        Ok(())
    }
}
