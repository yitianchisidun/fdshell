//! Shared SFTP menus and single-target confirmation dialogs.
use super::{Profile, localize as l, menu_item, primary, secondary, ssh::mode_text};
use crate::files::{
    Browser, Entry, Node,
    change::{Draft, Editor, Kind, parse_mode},
    picker::Pick,
    send::Queue,
};
use crate::ui::theme::Caption as _;
use eframe::egui::{self, Stroke, StrokeKind, Ui, vec2};
use tokio::runtime::Runtime;
#[cfg(test)]
mod lab;

pub(super) enum Choice {
    None,
    Load(String),
    Resolve(Entry),
    Download(Entry),
    Upload(String, Pick),
    View(Entry, bool),
    Edit(Draft),
}
/// The file rail and footer share the same target, stroke and optical bounds.
#[derive(Clone, Copy)]
pub(super) enum Rail {
    Expand,
    Collapse,
    Upload,
    Copy,
    Transfer,
}
impl Rail {
    pub(super) fn button(self, ui: &mut Ui, label: &str) -> egui::Response {
        let (rect, hit) =
            ui.allocate_exact_size(egui::Vec2::splat(RAIL_SIZE), egui::Sense::click());
        super::theme::surface(ui, rect, &hit, None, false, super::theme::RADIUS);
        self.paint(ui, rect.center(), ui.visuals().text_color());
        hit.widget_info(|| {
            egui::WidgetInfo::labeled(egui::WidgetType::Button, ui.is_enabled(), label)
        });
        hit.on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_text(label)
    }
    pub(super) fn paint(self, ui: &Ui, c: egui::Pos2, color: egui::Color32) {
        let name = match self {
            Self::Expand => "expand",
            Self::Collapse => "collapse",
            Self::Upload => "upload",
            Self::Copy => "copy",
            Self::Transfer => "transfer",
        };
        super::action_symbol(
            ui,
            name,
            egui::Rect::from_center_size(c, vec2(18., 18.)),
            color,
        );
    }
}
pub(super) const TOOL_WIDTH: f32 = super::TOOL_BUTTON.x;
pub(super) const RAIL_SIZE: f32 = 30.;
pub(super) fn tool(ui: &mut Ui, icon: &str, label: &str) -> egui::Response {
    super::icon_button(ui, icon, l(label), super::TOOL_BUTTON)
}
fn upload_options(ui: &mut Ui) -> Option<Pick> {
    for (icon, kind) in [("upload", Pick::Files), ("folder", Pick::Folder)] {
        if menu_item(ui, icon, l(kind.label())).clicked() {
            ui.close();
            return Some(kind);
        }
    }
    None
}
pub(super) fn upload_button(ui: &mut Ui) -> Option<Pick> {
    let hit = Rail::Upload.button(ui, l("上传"));
    egui::Popup::menu(&hit)
        .show(|ui| {
            ui.set_width(super::MENU_WIDTH);
            upload_options(ui)
        })
        .and_then(|r| r.inner)
}

pub(super) fn file_icon(ui: &Ui, e: &Entry, rect: egui::Rect) {
    let p = ui.painter();
    let pos = |x: f32, y: f32| rect.min + vec2(x, y);
    let muted = ui.visuals().weak_text_color();
    let accent = crate::hints::Tone::Path.ink(ui.visuals().dark_mode);
    let pen = Stroke::new(1.35_f32, muted);
    let line = |x, y, a, b| {
        p.line_segment([pos(x, y), pos(a, b)], pen);
    };
    let executable = e.kind() == Node::Regular && e.mode.is_some_and(|mode| mode & 0o111 != 0);
    let base = |dir| super::file_mark::paint_entry(ui, &e.name, dir, executable, rect);
    match e.kind() {
        Node::Directory | Node::Regular => base(e.directory),
        Node::Link => {
            base(e.link_dir == Some(true));
            let track = |stroke| {
                p.line_segment([pos(0., 15.), pos(6., 9.)], stroke);
                p.line_segment([pos(0., 9.), pos(6., 9.)], stroke);
                p.line_segment([pos(6., 9.), pos(6., 15.)], stroke);
            };
            track(Stroke::new(3.6_f32, ui.visuals().panel_fill));
            track(Stroke::new(1.9_f32, accent));
        }
        Node::Socket => {
            line(5., 1., 5., 5.);
            line(11., 1., 11., 5.);
            p.rect_stroke(
                egui::Rect::from_min_max(pos(2., 5.), pos(14., 12.)),
                3.,
                pen,
                StrokeKind::Inside,
            );
            line(8., 12., 8., 15.);
        }
        Node::Pipe => {
            line(1., 4., 15., 4.);
            line(1., 12., 15., 12.);
            for x in [3., 13.] {
                line(x, 2., x, 14.);
            }
        }
        Node::Block | Node::Character => {
            p.rect_stroke(rect.shrink(1.), 3., pen, StrokeKind::Inside);
            if e.kind() == Node::Block {
                line(2., 9., 14., 9.);
                p.circle_filled(pos(11., 12.), 1., accent);
            } else {
                line(4., 5., 7., 8.);
                line(7., 8., 4., 11.);
                line(9., 11., 12., 11.);
            }
        }
        Node::Unknown => {
            p.rect_stroke(rect.shrink(1.), 3., pen, StrokeKind::Inside);
            p.text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                "?",
                egui::FontId::proportional(12.),
                muted,
            );
        }
    }
}
pub(super) fn menu(
    ui: &mut Ui,
    parent: &str,
    entry: Option<&Entry>,
    access: Option<&Queue>,
    choice: &mut Choice,
) {
    let writable = access.is_some_and(Queue::available);
    let uploadable = access.is_some_and(Queue::can_upload);
    let path = entry.map_or_else(
        || parent.to_string(),
        |e| format!("{}/{}", parent.trim_end_matches('/'), e.name),
    );
    ui.set_width(super::MENU_WIDTH);
    if entry.is_some_and(|e| e.directory) && menu_item(ui, "folder", l("打开目录")).clicked() {
        *choice = Choice::Load(path.clone());
        ui.close();
    }
    if let Some(link) = entry.filter(|e| e.kind() == Node::Link)
        && menu_item(ui, "folder", l("打开链接目标")).clicked()
    {
        *choice = Choice::Resolve(link.clone());
        ui.close();
    }
    if let Some(file) = entry.filter(|e| e.kind() == Node::Regular) {
        let log = crate::files::preview::log::matches(file);
        let edit = access.is_some_and(|q| q.can_edit(&path))
            && crate::files::text::eligible(file)
            && (!log
                || file
                    .size
                    .is_some_and(|n| n <= crate::files::preview::INLINE_BYTES as u64));
        if edit && menu_item(ui, "rename", l("编辑文件")).clicked() {
            *choice = Choice::View(file.clone(), true);
            ui.close();
        }
        if menu_item(
            ui,
            "file",
            l(if log {
                "查看日志"
            } else if edit {
                "只读查看"
            } else {
                "查看文件"
            }),
        )
        .clicked()
        {
            *choice = Choice::View(file.clone(), false);
            ui.close();
        }
    }
    if entry.is_none() && menu_item(ui, "reload", l("刷新")).clicked() {
        *choice = Choice::Load(parent.to_owned());
        ui.close();
    }
    if let Some(e) = entry
        && menu_item(
            ui,
            "copy",
            l(if e.directory {
                "复制目录名"
            } else {
                "复制文件名"
            }),
        )
        .clicked()
    {
        ui.ctx().copy_text(e.name.clone());
        ui.close();
    }
    if menu_item(ui, "copy-path", l("复制路径")).clicked() {
        ui.ctx().copy_text(path.clone());
        ui.close();
    }
    if !writable && uploadable && entry.is_none_or(|e| e.kind() == Node::Directory) {
        ui.separator();
        if let Some(kind) = upload_options(ui) {
            *choice = Choice::Upload(path.clone(), kind);
        }
    }
    if !writable || entry.is_some_and(|e| !matches!(e.kind(), Node::Directory | Node::Regular)) {
        return;
    }
    ui.separator();
    // The blank area and toolbar act on the current directory. A row acts on
    // that item only; never offer a create action that silently uses its parent.
    if let Some(file) = entry {
        if menu_item(
            ui,
            "download",
            l(if file.directory {
                "下载目录…"
            } else {
                "下载文件…"
            }),
        )
        .clicked()
        {
            *choice = Choice::Download(file.clone());
            ui.close();
        }
        if file.directory
            && let Some(kind) = upload_options(ui)
        {
            *choice = Choice::Upload(path, kind);
        }
        ui.separator();
        for (icon, kind) in [("rename", Kind::Rename), ("permissions", Kind::Permissions)] {
            if menu_item(ui, icon, l(kind.label())).clicked() {
                *choice = Choice::Edit(Draft::new(parent, kind, entry));
                ui.close();
            }
        }
        ui.separator();
        if menu_item(ui, "trash", l("删除")).clicked() {
            *choice = Choice::Edit(Draft::new(parent, Kind::Remove, entry));
            ui.close();
        }
    } else {
        for (icon, kind) in [("folder-plus", Kind::Folder), ("file", Kind::File)] {
            if menu_item(ui, icon, l(kind.label())).clicked() {
                *choice = Choice::Edit(Draft::new(parent, kind, None));
                ui.close();
            }
        }
        ui.separator();
        if let Some(kind) = upload_options(ui) {
            *choice = Choice::Upload(parent.into(), kind);
        }
    }
}

pub(super) fn target(ui: &mut Ui, p: &Profile, path: &str) {
    let limit = (ui.ctx().content_rect().height() * 0.25).clamp(64., 134.);
    egui::ScrollArea::vertical()
        .id_salt(("file-target", p.id, path))
        .max_height(limit)
        .show(ui, |ui| {
            ui.add(
                egui::Label::new(
                    egui::RichText::new(format!("{}@{}", p.user, p.target()))
                        .weak()
                        .small(),
                )
                .wrap(),
            );
            ui.add(egui::Label::new(egui::RichText::new(path).monospace()).wrap());
        });
}
fn permissions(ui: &mut Ui, d: &mut Draft) {
    let parsed = parse_mode(&d.input);
    let mut mode = parsed.unwrap_or(0);
    let w = ui.available_width();
    let gutter = (w * 0.24).min(98.);
    let cell = ((w - gutter) / 3. - ui.spacing().item_spacing.x).max(45.);
    for (row, role) in ["所有者", "用户组", "其他人"].iter().enumerate() {
        ui.horizontal(|ui| {
            ui.allocate_ui_with_layout(
                vec2(gutter, 33.),
                egui::Layout::left_to_right(egui::Align::Center),
                |ui| {
                    ui.set_min_width(gutter);
                    ui.add(egui::Label::new(l(role)).truncate());
                },
            );
            for (i, name) in ["读", "写", "执行"].iter().enumerate() {
                let bit = 0o400 >> (row * 3 + i);
                let mut active = mode & bit != 0;
                if ui
                    .add_enabled_ui(parsed.is_ok(), |ui| {
                        ui.allocate_ui_with_layout(
                            vec2(cell, 33.),
                            egui::Layout::left_to_right(egui::Align::Center),
                            |ui| {
                                ui.set_min_width(cell);
                                ui.spacing_mut().icon_spacing = 6.;
                                ui.push_id((row, i), |ui| {
                                    crate::ui::theme::checkbox(ui, &mut active, l(name))
                                })
                                .inner
                            },
                        )
                        .inner
                    })
                    .inner
                    .changed()
                {
                    mode ^= bit;
                    d.input = format!("{mode:03o}");
                }
            }
        });
        ui.separator();
    }
    ui.horizontal(|ui| {
        ui.label(l("八进制权限"));
        let input = ui
            .add(crate::ui::theme::entry(
                crate::ui::theme::line_edit(&mut d.input)
                    .desired_width(48.)
                    .margin(egui::Margin::symmetric(8, 8))
                    .font(egui::TextStyle::Monospace),
            ))
            .on_hover_text(l("八进制权限"));
        if std::mem::take(&mut d.focus) {
            input.request_focus();
        }
        if let Ok(value) = parse_mode(&d.input) {
            let prefix = if d.original.as_ref().is_some_and(|e| e.directory) {
                "d"
            } else {
                "-"
            };
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.monospace(format!("{prefix}{}", mode_text(value)));
            });
        }
    });
    ui.caption(l("仅修改当前项，不递归。"));
}
fn contents(ui: &mut Ui, d: &mut Draft, files: &Browser) -> bool {
    let mut enter = false;
    match d.kind {
        Kind::Permissions => permissions(ui, d),
        Kind::Remove => {
            ui.colored_label(
                ui.visuals().error_fg_color,
                l("将删除远端文件或空目录，操作无法撤销。"),
            );
        }
        _ => {
            ui.label(l("名称"));
            let r = ui.add_sized(
                [ui.available_width(), 32.],
                crate::ui::theme::entry(
                    crate::ui::theme::line_edit(&mut d.input).margin(egui::Margin::symmetric(8, 6)),
                ),
            );
            if std::mem::take(&mut d.focus) {
                r.request_focus();
            }
            enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        }
    }
    let conflict = matches!(d.kind, Kind::File | Kind::Folder | Kind::Rename)
        && files.entries.iter().any(|e| e.name == d.input);
    let invalid = d
        .validate()
        .err()
        .or_else(|| conflict.then_some("名称无效或已存在"));
    if let Some(error) = invalid
        && (!d.input.is_empty() || d.kind == Kind::Permissions || d.kind == Kind::Remove)
        && error != "权限未变更"
        && !d
            .original
            .as_ref()
            .is_some_and(|e| d.kind == Kind::Rename && d.input == e.name)
    {
        ui.colored_label(ui.visuals().error_fg_color, l(error));
    }
    if d.kind == Kind::Permissions && d.risky() && invalid.is_none() {
        ui.colored_label(
            ui.visuals().warn_fg_color,
            l("此权限可能扩大写入范围或导致无法访问。"),
        );
    }
    invalid.is_none() && enter
}
pub(super) fn dialog(
    ctx: &egui::Context,
    p: &Profile,
    editor: &mut Editor,
    files: &Browser,
    rt: &Runtime,
) {
    let Some(d) = editor.draft.as_mut() else {
        return;
    };
    let mut submit = false;
    let mut cancel = false;
    let result = super::modal(ctx, "remote_change").show(ctx, |ui| {
        let width = if l("读").chars().count() > 1 {
            452_f32
        } else {
            368_f32
        };
        ui.set_width(width.min((ctx.content_rect().width() - 48.).max(250.)));
        ui.spacing_mut().item_spacing = vec2(9., 8.);
        crate::ui::theme::dialog_heading(ui, l(d.kind.label()));
        let path = d.path().unwrap_or_else(|_| d.parent.clone());
        target(ui, p, &path);
        ui.separator();
        if d.review {
            ui.colored_label(
                ui.visuals().warn_fg_color,
                l("此权限可能扩大写入范围或导致无法访问。"),
            );
            if let Ok(v) = parse_mode(&d.input) {
                ui.monospace(format!("{}   {}", d.input, mode_text(v)));
            }
        } else {
            submit = contents(ui, d, files);
        }
        ui.add_space(3.);
        let valid = d.validate().is_ok()
            && (!matches!(d.kind, Kind::File | Kind::Folder | Kind::Rename)
                || !files.entries.iter().any(|e| e.name == d.input));
        ui.allocate_ui_with_layout(
            vec2(ui.available_width(), 32.),
            egui::Layout::right_to_left(egui::Align::Center),
            |ui| {
                submit |= ui
                    .add_enabled_ui(valid, |ui| {
                        if d.kind == Kind::Remove {
                            super::danger(ui, l("确认删除"))
                        } else if d.review {
                            super::danger(ui, l("确认修改"))
                        } else {
                            primary(
                                ui,
                                l(if d.kind == Kind::Permissions {
                                    "修改权限"
                                } else {
                                    "保存"
                                }),
                            )
                        }
                    })
                    .inner;
                cancel = secondary(ui, l("取消"));
            },
        );
    });
    if cancel || crate::ui::theme::cancel_edit(&result) {
        editor.draft = None;
    } else if submit {
        if d.risky() && !d.review && d.kind != Kind::Remove {
            d.review = true;
        } else {
            d.review = true;
            editor.submit(rt, ctx.clone(), p.clone(), &files.path);
        }
    }
}

#[test]
fn long_remote_target_leaves_room_for_actions() {
    let ctx = egui::Context::default();
    let p = Profile::new("ssh");
    let path = "/目录".repeat(400);
    for width in [280., 430., 670.] {
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(width, 340.),
                )),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let start = ui.cursor().top();
                    target(ui, &p, &path);
                    assert!(ui.cursor().top() - start <= 105.);
                });
            },
        );
    }
}
