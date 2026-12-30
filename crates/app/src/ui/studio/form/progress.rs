//! Active database transfers. The same UI is used across SQL dialects.
use super::*;
use crate::catalog::manage::meter::Status;

fn line(ui: &mut Ui, text: &str) {
    ui.add(egui::Label::new(text).truncate())
        .on_hover_text(text);
}

fn endpoint(ui: &mut Ui, title: &str, text: &str) {
    ui.horizontal(|ui| {
        ui.caption(l(title));
        line(ui, text);
    });
}

fn cancel_button(ui: &mut Ui, enabled: bool) -> bool {
    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
        ui.add_enabled_ui(enabled, |ui| ui::secondary(ui, l("取消")))
            .inner
    })
    .inner
}

pub(super) fn waiting(ui: &mut Ui, working: bool) -> bool {
    ui.add_space(theme::GUTTER);
    ui.label(l(if working { "准备中" } else { "加载中…" }));
    ui::progress_track(ui, None, theme::colors(ui).primary, false);
    if !working {
        ui.add_space(theme::GUTTER);
        return cancel_button(ui, true);
    }
    false
}

pub(super) fn show(
    ui: &mut Ui,
    source: &Profile,
    plan: &Plan,
    status: &Status,
    review: bool,
) -> bool {
    let op = plan.op;
    crate::ui::theme::dialog_heading(ui, l(op.title()));
    let path = |p: &Profile| format!("{}  /  {}", p.name, p.database);
    let file = plan
        .path
        .as_ref()
        .and_then(|p| p.file_name())
        .map(|s| s.to_string_lossy());
    if op == Action::Import {
        if let Some(file) = file.as_ref() {
            endpoint(ui, "来源", file);
        }
        endpoint(ui, "目标", &path(source));
    } else {
        endpoint(ui, "来源", &path(source));
    }
    if let Some(p) = &plan.destination {
        let mut target = path(p);
        if op == Action::Migrate && p.driver == "postgres" {
            target.push_str("  /  ");
            target.push_str(plan.schema.trim());
        }
        endpoint(ui, "目标", &target);
    } else if op == Action::Export
        && let Some(file) = file
    {
        endpoint(ui, "目标", &file);
    }
    ui.separator();
    ui.add_space(theme::GUTTER);
    let done = status.step.saturating_sub(1);
    let total = status.total;
    let (n, count) = status.input.unwrap_or((done as u64, total as u64));
    let fraction = (count > 0).then(|| (n as f64 / count as f64).min(0.9999));
    ui.horizontal(|ui| {
        let phase = if status.phase == op.title() {
            "处理中"
        } else {
            status.phase
        };
        ui.label(ui::bold(l(phase), theme::BODY));
        if let Some(value) = fraction {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.label(format!("{}%", (100. * value) as u32));
            });
        }
    });
    ui::progress_track(
        ui,
        fraction.map(|x| x as f32),
        theme::colors(ui).primary,
        false,
    );
    ui.horizontal_wrapped(|ui| {
        if let Some((bytes, size)) = status.input {
            ui.caption(format!(
                "{}  {} / {}",
                l("读取"),
                ui::ssh::file_size(bytes),
                ui::ssh::file_size(size)
            ));
        } else if total != 0 {
            ui.caption(format!("{}  {done} / {total}", l("步骤")));
        }
        if status.index > 0 {
            ui.caption(format!(
                "·  {}  {} / {}",
                l("表"),
                status.index,
                status.tables
            ));
        }
        if status.rows > 0 {
            ui.caption(format!("·  {}  {} {}", l("已处理"), status.rows, l("行")));
        }
    });
    endpoint(
        ui,
        "当前表",
        if status.table.is_empty() {
            "—"
        } else {
            &status.table
        },
    );
    if ui.is_rect_visible(ui.min_rect()) && !ui.input(|i| i.viewport().minimized == Some(true)) {
        ui.ctx().request_repaint_after(Duration::from_millis(100));
    }
    if op == Action::Export || review {
        ui.add_space(theme::GUTTER);
        return cancel_button(ui, !status.saving);
    }
    false
}

#[test]
fn transfer_progress_layout() -> Result<(), Box<dyn std::error::Error>> {
    use crate::locale::Language;
    use crate::ui::{ops_lab::scene, test_frame::Capture};
    use std::path::PathBuf;
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let ctx = scene();
    let path = std::env::var_os("FDSHELL_TRANSFER_CAP").map(PathBuf::from);
    let mut cap = path.as_ref().map(|_| Capture::new(&rt, &ctx)).transpose()?;
    let mut profile = Profile::new("mysql");
    profile.name = "Local MySQL".into();
    profile.database = "warehouse".into();
    let mut clock = 0.;
    for (mode, lang, w, op) in [
        (
            egui::Theme::Light,
            Language::Simplified,
            578.,
            Action::Export,
        ),
        (
            egui::Theme::Light,
            Language::Simplified,
            720.,
            Action::Migrate,
        ),
        (egui::Theme::Dark, Language::English, 245., Action::Migrate),
        (
            egui::Theme::Dark,
            Language::Traditional,
            382.,
            Action::SyncData,
        ),
        (egui::Theme::Light, Language::Japanese, 368., Action::Export),
        (
            egui::Theme::Light,
            Language::Simplified,
            576.,
            Action::Import,
        ),
    ] {
        lang.activate();
        ctx.set_theme(mode);
        let mut plan = Plan::new(op, None);
        if op.sync() {
            let mut target = Profile::new("postgres");
            target.name = "PostgreSQL".into();
            target.database = "analytics".into();
            plan.destination = Some(target);
        } else {
            plan.path = Some("backup.sql".into());
        }
        let mut state = plan.meter.snapshot().unwrap_or_default();
        state.phase = match op {
            Action::Export => "导出表数据",
            Action::Import => "导入数据",
            Action::Migrate => "迁移表数据",
            _ => "同步表数据",
        };
        state.table = if w < 300. {
            "warehouse.monthly_stock_adjustment_change_log_records"
        } else {
            "warehouse.orders"
        }
        .into();
        let (step, total, index, percent) = match op {
            Action::Migrate => (60, 80, 20, "73%"),
            Action::SyncData => (60, 81, 20, "72%"),
            Action::Import => (0, 0, 0, "65%"),
            _ => (100, 121, 20, "81%"),
        };
        state.step = step;
        state.total = total;
        state.rows = 48125;
        state.tables = 40;
        state.index = index;
        if op == Action::Import {
            state.input = Some((65 << 20, 100 << 20));
        }
        for scale in [1., 1.25, 1.5, 1.75, 2.] {
            for frame in 0..3 {
                clock += 0.5;
                let mut input = egui::RawInput {
                    time: Some(clock),
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        vec2(w + 100., 410.),
                    )),
                    ..Default::default()
                };
                input
                    .viewports
                    .entry(egui::ViewportId::ROOT)
                    .or_default()
                    .native_pixels_per_point = Some(scale);
                let out = ctx.run(input, |ctx| {
                    egui::CentralPanel::default().show(ctx, |_| {});
                    ui::modal(ctx, "database-operation").show(ctx, |ui| {
                        ui.set_width(w);
                        ui.spacing_mut().item_spacing = vec2(8., 8.);
                        assert!(!show(ui, &profile, &plan, &state, false));
                        assert!(ui.min_rect().width() <= w + 1.);
                    });
                });
                if frame == 2 {
                    let visible = |s: &str| {
                        out.shapes.iter().any(|shape|matches!(&shape.shape,egui::Shape::Text(t) if t.galley.text()==s))
                    };
                    assert!(visible(percent));
                    assert_eq!(visible(l("取消")), op == Action::Export);
                }
                if let (Some(cap), Some(root)) = (&mut cap, &path) {
                    let image =
                        (frame == 2).then(|| root.join(format!("progress-{w}-{scale}.png")));
                    cap.push(&ctx, &out, image.as_deref())?;
                }
            }
        }
    }
    Language::System.activate();
    Ok(())
}
