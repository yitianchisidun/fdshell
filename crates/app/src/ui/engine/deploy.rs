//! One editor for Hub, local images and trusted Compose documents.
use super::*;
use crate::files::picker::{Pick, Selection};
use review::{Plan, metadata, request};
use serde_json::Value;
use spec::*;
use zeroize::Zeroizing;
mod apps;
mod editor;
mod review;
mod spec;

#[cfg(test)]
impl Studio {
    pub(super) fn exercise(
        &mut self,
        ctx: &egui::Context,
        p: &Profile,
        rt: &Runtime,
    ) -> crate::ui::ops_lab::TestResult {
        use crate::ui::ops_lab::{click, frame};
        assert!(self.active && !self.apps && self.section == 0);
        assert_eq!(self.draft.spec.image, "lab/busybox:latest");
        for (section, caption) in [(1, l("网络与存储")), (2, l("高级")), (3, "Compose YAML")]
        {
            click(ctx, caption, |ui| self.show(ui, p, rt))?;
            assert_eq!(self.section, section);
        }
        let raw = &mut self.draft.raw;
        assert!(raw.contains("lab/busybox:latest"));
        raw.push_str(
            "    cpus: 0.5\n    mem_limit: \"128m\"\n    environment: {EXAMPLE: \"price$$1\"}\n",
        );
        self.draft.manual = true;
        self.dirty = true;
        click(ctx, l("高级"), |ui| self.show(ui, p, rt))?;
        let started = std::time::Instant::now();
        while self.task.is_some() {
            frame(ctx, vec![], |ui| self.show(ui, p, rt));
            if started.elapsed().as_secs() > 30 {
                return Err("Compose response timed out".into());
            }
            std::thread::sleep(std::time::Duration::from_millis(25));
        }
        assert!(self.error.is_empty(), "{}", self.error);
        assert_eq!(self.section, 2);
        assert!(!self.draft.manual);
        assert_eq!(self.draft.spec.cpu, "0.5");
        assert_eq!(self.draft.spec.ram, "128");
        assert_eq!(&*self.draft.spec.env, "EXAMPLE=price$1\n");
        Ok(())
    }
}

#[derive(Default, Clone)]
struct Draft {
    spec: Spec,
    project: String,
    raw: Zeroizing<String>,
    manual: bool,
    policy: usize,
}
impl Draft {
    fn doc(&self) -> Result<Zeroizing<String>, &'static str> {
        if self.manual {
            if self.raw.trim().is_empty() || self.raw.len() > 256 << 10 {
                return Err(INVALID);
            }
            Ok(self.raw.clone())
        } else {
            self.spec.document().map(Zeroizing::new)
        }
    }
}
enum Reply {
    Plan(Plan),
    Ready(Vec<Item>),
    Apps(Vec<Item>),
    Source(String),
    Saved,
    Model(Value, usize),
}
#[derive(Default)]
pub(in crate::ui) struct Studio {
    pub active: bool,
    apps: bool,
    draft: Draft,
    section: usize,
    url: String,
    rows: Vec<Item>,
    plan: Option<Plan>,
    task: Option<Task<Reply>>,
    error: &'static str,
    phase: &'static str,
    choice: Option<(Selection, bool)>,
    message: &'static str,
    history: std::collections::BTreeMap<String, Vec<Draft>>,
    pending: Option<(String, String, Vec<String>)>,
    dirty: bool,
    discard: bool,
    pub connect: Option<(Profile, Zeroizing<String>)>,
    pub inspect: Option<String>,
    search: String,
    previous: Option<(Zeroizing<String>, bool)>,
    forwarded: std::collections::BTreeMap<String, String>,
}
impl Studio {
    pub fn live(&self) -> bool {
        self.active && (self.task.is_some() || self.choice.is_some() || self.dirty)
    }
    pub fn create(&mut self, image: &str) {
        let spec = Spec::new(image);
        let project = spec.name.clone();
        *self = Self {
            active: true,
            history: std::mem::take(&mut self.history),
            draft: Draft {
                spec,
                project,
                ..Default::default()
            },
            ..Default::default()
        };
    }
    fn start(
        &mut self,
        ui: &Ui,
        rt: &Runtime,
        phase: &'static str,
        work: impl Future<Output = Result<Reply, &'static str>> + Send + 'static,
    ) {
        if self.task.is_some() {
            return;
        }
        self.phase = phase;
        self.error = "";
        self.message = "";
        self.task = Some(Task::start(rt, ui.ctx(), "请求超时", work));
        ui.ctx().request_repaint();
    }
    fn poll(&mut self, ui: &Ui, rt: &Runtime) {
        use tokio::sync::oneshot::error::TryRecvError;
        if let Some((rx, save)) = &mut self.choice {
            let save = *save;
            let res = rx.try_recv();
            if !matches!(res, Err(TryRecvError::Empty)) {
                self.choice = None;
                if let Ok(Some(paths)) = res
                    && let Some(path) = paths.into_iter().next()
                {
                    let doc = self.draft.raw.clone();
                    self.start(ui, rt, "文件", async move {
                        tokio::task::spawn_blocking(move || {
                            use std::io::Write;
                            let err = "无法读取文件或目标已存在";
                            if save {
                                let (out, mut file) =
                                    crate::output::Output::create(&path).map_err(|_| err)?;
                                file.write_all(doc.as_bytes()).map_err(|_| err)?;
                                drop(file);
                                out.publish(&path).map_err(|_| err)?;
                                return Ok(Reply::Saved);
                            }
                            let meta = std::fs::metadata(&path).map_err(|_| err)?;
                            if !meta.is_file() || meta.len() > 256 << 10 {
                                return Err(err);
                            }
                            std::fs::read_to_string(path)
                                .map(Reply::Source)
                                .map_err(|_| err)
                        })
                        .await
                        .map_err(|_| "无法读取文件或目标已存在")?
                    });
                }
            }
        }
        let Some(result) = self.task.as_mut().and_then(Task::poll) else {
            return;
        };
        self.task = None;
        self.phase = "";
        match result {
            Err(e) => {
                self.error = e;
                self.plan = None;
            }
            Ok(Reply::Plan(plan)) => {
                self.plan = Some(plan);
            }
            Ok(Reply::Apps(rows)) => {
                self.rows = rows;
            }
            Ok(Reply::Ready(rows)) => {
                self.message = "部署完成";
                self.dirty = false;
                let key = self.draft.project.clone();
                let list = self.history.entry(key.clone()).or_default();
                list.insert(0, self.draft.clone());
                list.truncate(2);
                self.forwarded.remove(&key);
                self.previous = None;
                self.apps = true;
                self.search.clear();
                self.rows = rows;
                self.plan = None;
            }
            Ok(Reply::Source(data)) => {
                self.previous = Some((
                    std::mem::replace(&mut self.draft.raw, Zeroizing::new(data)),
                    self.draft.manual,
                ));
                self.draft.manual = true;
                self.dirty = true;
                self.section = 3;
            }
            Ok(Reply::Saved) => self.message = "已保存",
            Ok(Reply::Model(v, section)) => match self.draft.spec.import(&v) {
                Ok(form) => {
                    self.draft.spec = form;
                    self.draft.manual = false;
                    self.section = section;
                    self.dirty = true;
                }
                Err(e) => self.error = e,
            },
        }
    }
    fn submit(&mut self, ui: &Ui, rt: &Runtime, p: &Profile, apply: bool) {
        if p.protect {
            return;
        }
        let Ok(doc) = self.draft.doc() else {
            self.error = self.draft.doc().err().unwrap_or(INVALID);
            return;
        };
        let p = p.clone();
        let project = self.draft.project.clone();
        let policy = self.draft.policy;
        if apply {
            let Some(plan) = self.plan.take() else {
                return;
            };
            self.start(ui, rt, "部署并等待服务", async move {
                let again = review::check(&p, &project, &doc).await?;
                if plan != again {
                    return Err("目标已变化，请重新检查");
                }
                request(&p, "composeApply", &project, &doc, policy).await?;
                let rows = request(&p, "apps", "", "", 0).await?;
                review::status(&rows, &project, &plan)?;
                Ok(Reply::Ready(rows))
            });
        } else {
            self.start(ui, rt, "检查配置", async move {
                review::check(&p, &project, &doc).await.map(Reply::Plan)
            });
        }
    }
    pub fn show(&mut self, ui: &mut Ui, p: &Profile, rt: &Runtime) {
        self.poll(ui, rt);
        let busy = self.task.is_some() || self.choice.is_some();
        let rect = ui.available_rect_before_wrap();
        Frame::NONE
            .inner_margin(Margin::symmetric(14, 10))
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing = vec2(8., 7.);
                ui.spacing_mut().interact_size.y = theme::CONTROL;
                ui.add_enabled_ui(!busy, |ui| {
                    let compact = ui.available_width() < 568.;
                    ui.horizontal_wrapped(|ui| {
                        if page_arrow(ui, true, l("返回")) {
                            if self.dirty && !self.apps {
                                self.discard = true;
                            } else {
                                self.active = false;
                            }
                        }
                        ui.separator();
                        glyph(ui, "docker", 19.);
                        ui.strong(if self.apps {
                            l("应用")
                        } else {
                            l("配置部署")
                        });
                        if self.discard {
                            return;
                        }
                        let reserve = if compact {
                            0.
                        } else if self.plan.is_some() {
                            338.
                        } else {
                            222.
                        };
                        let width = (ui.available_width() - reserve).clamp(0., 240.);
                        if width > 32. && !p.name.is_empty() {
                            ui.add_sized(
                                vec2(width, theme::CONTROL),
                                egui::Label::new(RichText::new(&p.name).weak()).truncate(),
                            );
                        }
                        if compact {
                            ui.end_row();
                        }
                        ui.allocate_ui_with_layout(
                            vec2(ui.available_width(), theme::CONTROL),
                            egui::Layout::right_to_left(Align::Center).with_main_wrap(true),
                            |ui| {
                                if self.apps {
                                    if icon_button(ui, "reload", l("刷新"), vec2(28., 28.))
                                        .clicked()
                                    {
                                        self.open_apps(ui, p, rt);
                                    }
                                    if !p.protect && secondary(ui, l("新建部署")) {
                                        self.create("");
                                    }
                                } else if self.plan.is_some() {
                                    if !p.protect && primary(ui, l("确认部署")) {
                                        self.submit(ui, rt, p, true);
                                    }
                                    if secondary(ui, l("返回修改")) {
                                        self.plan = None;
                                    }
                                } else if !p.protect && primary(ui, l("检查配置")) {
                                    self.submit(ui, rt, p, false);
                                }
                            },
                        );
                    });
                    ui.separator();
                    if self.discard {
                        ui.horizontal_wrapped(|ui| {
                            ui.label(l("放弃未保存的配置？"));
                            if secondary(ui, l("取消")) {
                                self.discard = false;
                            }
                            if danger(ui, l("放弃")) {
                                self.active = false;
                            }
                        });
                        return;
                    }
                    if !self.phase.is_empty() {
                        ui.caption(l(self.phase));
                    }
                    if !self.error.is_empty() {
                        ui.colored_label(theme::colors(ui).failure, l(self.error));
                    }
                    if !self.message.is_empty() {
                        ui.colored_label(theme::colors(ui).success, l(self.message));
                    }
                    let key = (self.apps, self.section, self.plan.is_some());
                    theme::panel_scroll(ui, key, 0, |ui| {
                        if self.apps {
                            self.app_list(ui, p, rt);
                        } else if let Some(plan) = &self.plan {
                            ui.horizontal_wrapped(|ui| {
                                ui.strong(&self.draft.project);
                                ui.label("→");
                                ui.monospace(p.docker_endpoint());
                                ui.caption(&plan.engine);
                            });
                            ui.label(l(
                                ["缺失时拉取", "仅本地镜像", "始终拉取"][self.draft.policy]
                            ));
                            if !plan.existing.is_empty() {
                                ui.colored_label(
                                    theme::colors(ui).warn,
                                    l("同名应用已存在，变更可能重建容器。"),
                                );
                            }
                            if plan.public {
                                ui.colored_label(
                                    theme::colors(ui).failure,
                                    l("包含非回环端口，请核对网络暴露范围。"),
                                );
                            }
                            for (name, image, ports) in &plan.services {
                                ui.separator();
                                ui.horizontal_wrapped(|ui| {
                                    glyph(ui, "docker", 18.);
                                    ui.strong(name);
                                    ui.monospace(image);
                                });
                                if !ports.is_empty() {
                                    ui.monospace(ports);
                                }
                            }
                            for volume in &plan.data {
                                ui.horizontal_wrapped(|ui| {
                                    ui.caption(l("卷"));
                                    ui.monospace(volume);
                                });
                            }
                        } else {
                            self.edit(ui, p, rt);
                        }
                    });
                });
            });
        if busy {
            progress_line(ui, rect);
        }
        if !self.active {
            self.draft = Draft::default();
            self.previous = None;
            self.discard = false;
            self.dirty = false;
            self.plan = None;
            ui.ctx().request_repaint();
        }
    }
}
