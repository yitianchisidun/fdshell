//! Exercise the same row/blank-area menus without launching native pickers.
use super::*;
use crate::ui::ops_lab::{TestResult, click, frame, scene};

#[test]
fn hover_shows_full_file_name_once() {
    let mut entry = Entry::fixture(1);
    entry.name = "service-production-settings.toml".into();
    for width in [260., 580.] {
        let ctx = scene();
        ctx.style_mut(|s| s.interaction.tooltip_delay = 0.);
        let full_names = |tick: usize| {
            let raw = egui::RawInput {
                time: Some(tick as f64),
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(width, 160.),
                )),
                events: if tick == 0 {
                    vec![]
                } else {
                    vec![egui::Event::PointerMoved(egui::pos2(40., 20.))]
                },
                ..Default::default()
            };
            let out = ctx.run(raw, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    crate::ui::ssh::file_row(ui, &entry, true, false);
                });
            });
            out.shapes
                .iter()
                .filter(|s| {
                    matches!(&s.shape, egui::Shape::Text(t)
                    if t.galley.text() == entry.name && !t.galley.elided)
                })
                .count()
        };
        assert_eq!(full_names(0), usize::from(width > 300.));
        for tick in 1..4 {
            full_names(tick);
        }
        assert_eq!(full_names(4), 1);
    }
}

#[test]
fn sftp_menu_scopes_actions_to_target_and_busy_state() -> TestResult {
    let ctx = scene();
    let file = Entry::fixture(1);
    let folder = Entry::fixture(6);
    for theme in [egui::Theme::Light, egui::Theme::Dark] {
        ctx.set_theme(theme);
        let choose =
            |entry: Option<&Entry>, label: &str| -> Result<Choice, Box<dyn std::error::Error>> {
                let mut choice = Choice::None;
                click(&ctx, l(label), |ui| {
                    menu(ui, "/srv", entry, true, &mut choice)
                })?;
                Ok(choice)
            };
        assert!(
            matches!(choose(Some(&file),"编辑文件")?,Choice::View(e,true) if e.name==file.name)
        );
        assert!(
            matches!(choose(Some(&file),"只读查看")?,Choice::View(e,false) if e.name==file.name)
        );
        assert!(
            matches!(choose(Some(&file),"下载文件…")?,Choice::Download(e) if e.name==file.name)
        );
        for (label, kind) in [
            ("重命名", Kind::Rename),
            ("修改权限", Kind::Permissions),
            ("删除", Kind::Remove),
        ] {
            let Choice::Edit(d) = choose(Some(&file), label)? else {
                return Err(label.into());
            };
            assert!(d.kind == kind && !d.review && d.path()? == format!("/srv/{}", file.name));
        }
        for kind in [Kind::Folder, Kind::File] {
            assert!(
                matches!(choose(None,kind.label())?,Choice::Edit(d) if d.parent=="/srv" && d.kind==kind && d.original.is_none())
            );
        }
        assert!(
            matches!(choose(Some(&folder),"打开目录")?,Choice::Load(path) if path==format!("/srv/{}",folder.name))
        );
        assert!(
            matches!(choose(Some(&folder),"上传文件夹")?,Choice::Upload(path, Pick::Folder) if path==format!("/srv/{}",folder.name))
        );
        let mut choice = Choice::None;
        let mut busy = |ui: &mut Ui| menu(ui, "/srv", Some(&file), false, &mut choice);
        let out = frame(&ctx, vec![], &mut busy);
        for hidden in ["编辑文件", "删除", "重命名", "修改权限"] {
            assert!(
                !out.shapes
                    .iter()
                    .any(|s| matches!(&s.shape,egui::Shape::Text(t) if t.galley.text()==l(hidden)))
            );
        }
        click(&ctx, l("查看文件"), &mut busy)?;
        assert!(matches!(choice, Choice::View(_, false)));
    }
    Ok(())
}
