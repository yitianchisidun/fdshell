//! Desktop-only actions. A selected path stays with its draft until explicit submission.
use super::*;
use crate::files::picker::{FAILED, Pick};
use tokio::sync::oneshot::error::TryRecvError;
const MODES: [&str; 7] = [
    "composeCheck",
    "composeList",
    "composeLogs",
    "composeUp",
    "composeStart",
    "composeStop",
    "composeDown",
];
impl Workspace {
    pub(super) fn open_form(&mut self, cmd: Command) {
        self.feedback = "";
        self.error = "";
        self.output.clear();
        self.draft = Some(cmd);
        self.follow = false;
        self.picker = None;
    }
    pub(super) fn poll_file(&mut self) {
        let Some(rx) = &mut self.picker else { return };
        let paths = match rx.try_recv() {
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Closed) => {
                self.error = FAILED;
                None
            }
            Ok(selected) => selected,
        };
        self.picker = None;
        if let Some(paths) = paths
            && let Some(r) = &mut self.draft
        {
            if let Some(s) = paths.first().and_then(|path| path.to_str()) {
                r.local = s.into();
                self.output.clear();
                self.feedback = "";
                self.error = "";
                if r.op.starts_with("compose") {
                    self.compose_file.clone_from(&r.local);
                    r.op = "composeCheck".into();
                }
            } else {
                self.error = FAILED;
            }
        }
    }
    pub(super) fn file_form(&mut self, ui: &mut Ui, name: &str, p: &Profile) {
        let Some(r) = &mut self.draft else { return };
        let compose = r.op.starts_with("compose");
        let destination = if p.tls {
            p.target()
        } else {
            r"\\.\pipe\docker_engine".into()
        };
        ui.add(egui::Label::new(RichText::new(&destination).weak()).truncate());
        if !r.target.is_empty() {
            ui.add(egui::Label::new(RichText::new(name).monospace().strong()).truncate());
        }
        if r.op != "push" {
            let pick = match r.op.as_str() {
                "build" => Pick::BuildDir,
                "cpout" => Pick::SaveAs,
                "exportfs" | "saveimage" => Pick::Export("tar"),
                _ => Pick::DockerFile,
            };
            ui.horizontal(|ui| {
                if ui
                    .add_enabled_ui(self.picker.is_none(), |ui| {
                        action(ui, l(pick.label()), Role::SubtleIcon("folder")).clicked()
                    })
                    .inner
                {
                    match pick.open(ui.ctx().clone()) {
                        Ok(rx) => self.picker = Some(rx),
                        Err(e) => self.error = e,
                    }
                }
                let filename = std::path::Path::new(&r.local)
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or(if compose { "compose.yaml" } else { "" });
                ui.add(egui::Label::new(filename).truncate())
                    .on_hover_text(&r.local);
            });
            if !r.local.is_empty() {
                ui.add(egui::Label::new(RichText::new(&r.local).small().weak()).wrap());
            }
        }
        if compose {
            ui.separator();
            let mut mode = MODES.iter().position(|op| *op == r.op).unwrap_or_default();
            let labels = MODES.map(label);
            theme::segments(ui, &mut mode, &labels[..3]);
            let mut lifecycle = mode.checked_sub(3).unwrap_or(usize::MAX);
            theme::segments(ui, &mut lifecycle, &labels[3..]);
            if lifecycle < 4 {
                mode = 3 + lifecycle;
            }
            if MODES[mode] != r.op {
                r.op = MODES[mode].into();
                self.feedback = "";
                self.error = "";
                self.output.clear();
            }
        }
        let op = r.op.as_str();
        let mut valid = (op == "push" || !r.local.is_empty()) && self.picker.is_none();
        if matches!(op, "saveimage" | "push") && name.contains(", ") {
            ui.horizontal_wrapped(|ui| {
                for tag in name.split(", ") {
                    crate::ui::theme::choice(ui, &mut r.key, tag.to_owned(), tag);
                }
            });
        }
        match op {
            "cpin" | "cpout" => {
                field(ui, l("容器路径"), &mut r.key, "/tmp/demo.txt");
                valid &= r.key.starts_with('/') && r.key.len() > 1;
            }
            "push" => {
                ui.monospace(&r.key);
                valid &= r.key.contains('/');
                if !valid {
                    ui.caption(l("请先添加仓库标签。"));
                }
            }
            "build" => {
                field(ui, l("镜像标签"), &mut r.key, "demo:latest");
                valid &= !r.key.trim().is_empty();
            }
            _ => {}
        }
        let warning = match op {
            "composeDown" => "将移除项目容器和网络。",
            "composeUp" => "仅部署可信项目。请先拉取所需镜像。",
            "cpin" => "容器内的同名文件将被覆盖。",
            "push" => "确认将镜像上传至此仓库。",
            "loadimage" => "同名标签可能指向新镜像。",
            "build" => "仅构建可信目录，构建上下文将发送至引擎。",
            _ if compose => "只打开可信项目，配置可能引用本机文件。",
            _ => "",
        };
        if !warning.is_empty() {
            ui.colored_label(theme::colors(ui).warn, l(warning));
        }
        ui.separator();
        let mut cancel = false;
        ui.horizontal(|ui| {
            cancel = secondary(ui, l("取消"));
            if ui
                .add_enabled_ui(valid, |ui| {
                    if matches!(op, "composeDown" | "composeStop" | "cpin" | "push") {
                        danger(ui, label(op))
                    } else {
                        primary(ui, label(op))
                    }
                })
                .inner
            {
                self.output.clear();
                self.feedback = "";
                self.next = Some(r.clone());
            }
        });
        if !self.output.is_empty() {
            ui.horizontal(|ui| {
                ui.strong(label(op));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if icon_button(ui, "copy", l("复制"), vec2(26., 26.)).clicked() {
                        ui.ctx().copy_text(self.output.clone());
                    }
                });
            });
            code(ui, &self.output);
        }
        if cancel {
            self.draft = None;
            self.picker = None;
            self.output.clear();
            self.error = "";
            self.feedback = "";
        }
    }
}
