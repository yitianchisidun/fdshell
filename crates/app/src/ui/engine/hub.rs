//! Anonymous Docker Hub discovery, deliberately separate from the private pull reference.
use super::*;
use serde::Deserialize;
const OFFLINE: &str = "Docker Hub 暂不可用，可直接填写镜像地址。";
#[derive(Default, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Entry {
    name: String,
    description: String,
    digest: String,
    official: bool,
    updated: u64,
    downloads: i64,
    platforms: Vec<String>,
}
#[derive(Default, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Results {
    count: usize,
    entries: Vec<Entry>,
}
#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Reply {
    hub: Option<Results>,
    error: String,
}
async fn fetch(
    op: &str,
    target: String,
    key: String,
    page: usize,
) -> Result<Results, &'static str> {
    let data = serde_json::to_vec(
        &serde_json::json!({"Driver":"hub","Op":op,"Target":target,"Key":key,"Partition":page}),
    )
    .map_err(|_| OFFLINE)?;
    let reply: Reply = crate::queue::exchange_as(zeroize::Zeroizing::new(data))
        .await
        .map_err(|_| OFFLINE)?;
    let mut result = reply.hub.ok_or(match reply.error.as_str() {
        "missing" => "未找到仓库或版本",
        "input" => "请检查仓库名或标签格式",
        "rate" => "Docker Hub 请求过多，请稍后重试",
        _ => OFFLINE,
    })?;
    if op == "search" {
        if key == "official" {
            result.entries.retain(|e| e.official);
        }
        result.entries.sort_by_key(|e| !e.official);
    }
    Ok(result)
}
#[derive(Default)]
struct Page {
    results: Results,
    task: Option<Task<Results>>,
    error: &'static str,
    number: usize,
    target: String,
    key: String,
}
impl Page {
    fn start(
        &mut self,
        ui: &Ui,
        rt: &Runtime,
        op: &'static str,
        target: String,
        key: String,
        number: usize,
    ) {
        self.task = Some(Task::start(
            rt,
            ui.ctx(),
            OFFLINE,
            fetch(op, target.clone(), key.clone(), number),
        ));
        self.target = target;
        self.key = key;
        self.number = number;
        self.results = Results::default();
        self.error = "";
        ui.ctx().request_repaint();
    }
    fn poll(&mut self) {
        if let Some(r) = self.task.as_mut().and_then(Task::poll) {
            self.task = None;
            match r {
                Ok(rows) => self.results = rows,
                Err(e) => self.error = e,
            }
        }
    }
    fn pager(&self, ui: &mut Ui) -> Option<usize> {
        let mut go = None;
        ui.horizontal(|ui| {
            if ui
                .add_enabled_ui(self.number > 1, |ui| page_arrow(ui, true, l("上一页")))
                .inner
            {
                go = Some(self.number - 1);
            }
            ui.caption(format!(
                "{} / {}",
                self.number,
                self.results.count.div_ceil(20).max(self.number)
            ));
            if ui
                .add_enabled_ui(self.number * 20 < self.results.count, |ui| {
                    page_arrow(ui, false, l("下一页"))
                })
                .inner
            {
                go = Some(self.number + 1);
            }
        });
        go
    }
    fn list(&self, ui: &mut Ui, selected: &str, versions: bool, arch: usize) -> Option<usize> {
        if self.task.is_some() {
            loading_panel(ui, ui.available_rect_before_wrap(), false);
            return None;
        }
        if !self.error.is_empty() {
            ui.colored_label(theme::colors(ui).failure, l(self.error));
            return None;
        }
        if self.results.entries.is_empty() {
            ui.caption(if self.number == 0 {
                l("选择仓库查看版本和平台")
            } else {
                l("暂无匹配结果")
            });
            return None;
        }
        let mut pick = None;
        let out = ScrollArea::vertical()
            .id_salt((versions, self.number, &self.target, &self.key))
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 2.;
                let mut any = false;
                for (i, row) in self.results.entries.iter().enumerate() {
                    let platform = [
                        "",
                        "linux/amd64",
                        "linux/arm64",
                        "linux/arm/",
                        "windows/amd64",
                    ][arch];
                    if arch != 0 && !row.platforms.iter().any(|p| p.starts_with(platform)) {
                        continue;
                    }
                    any = true;
                    if row.render(ui, selected == row.name, versions) {
                        pick = Some(i);
                    }
                }
                if !any {
                    ui.caption(l("本页没有匹配的平台"));
                }
            });
        crate::ui::chrome::protect_scroll(ui.ctx(), &out);
        pick
    }
}
impl Entry {
    fn render(&self, ui: &mut Ui, selected: bool, versions: bool) -> bool {
        let c = theme::colors(ui);
        let (r, response) =
            ui.allocate_exact_size(vec2(ui.available_width(), 56.), egui::Sense::click());
        let p = ui.painter();
        theme::surface(ui, r, &response, None, selected, theme::RADIUS);
        let mut x = r.left() + 10.;
        if !versions {
            let id = match self.name.as_str() {
                "mysql" | "redis" | "postgres" | "rabbitmq" => self.name.as_str(),
                "apache/kafka" => "kafka",
                "apache/rocketmq" => "rocketmq",
                "emqx/emqx" | "eclipse-mosquitto" => "mqtt",
                _ => "docker",
            };
            crate::ui::icons::paint_glyph(
                ui,
                id,
                egui::Rect::from_center_size(egui::pos2(x + 10., r.center().y), vec2(19., 19.)),
            );
            x += 30.;
        }
        let right = r.right() - 10.;
        let meta = if versions && self.updated > 0 {
            crate::ui::local_time::format(self.updated, true, false)
                .split_whitespace()
                .next()
                .unwrap_or_default()
                .to_owned()
        } else if self.official {
            l("官方").to_owned()
        } else {
            String::new()
        };
        let label = p.text(
            egui::pos2(right, r.top() + 17.),
            egui::Align2::RIGHT_CENTER,
            meta,
            egui::FontId::proportional(12.),
            if self.official { c.success } else { c.muted },
        );
        let mut clip = r;
        clip.max.x = label.left() - 6.;
        p.with_clip_rect(clip).text(
            egui::pos2(x, r.top() + 17.),
            egui::Align2::LEFT_CENTER,
            &self.name,
            egui::FontId::monospace(14.),
            c.heading,
        );
        let mut sub = self.description.clone();

        if versions {
            sub = self
                .platforms
                .iter()
                .take(2)
                .cloned()
                .collect::<Vec<_>>()
                .join("    ·    ");
            if self.platforms.len() > 2 {
                sub.push_str(&format!("   +{}", self.platforms.len() - 2));
            }
        } else if self.downloads > 0 {
            sub = format!("{} {}   ·   {}", l("拉取次数"), self.downloads, sub);
        }
        p.with_clip_rect(r.shrink(5.)).text(
            egui::pos2(x, r.top() + 39.),
            egui::Align2::LEFT_CENTER,
            sub,
            egui::FontId::proportional(12.),
            c.muted,
        );
        response.widget_info(|| {
            egui::WidgetInfo::selected(
                egui::WidgetType::SelectableLabel,
                ui.is_enabled(),
                selected,
                &self.name,
            )
        });
        if response.has_focus() {
            theme::focus(ui, r, 5.);
        }
        response
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .clicked()
    }
}
/// Keep details out of the scrolling list. Changing tags must not shift the row
/// under a stationary pointer, including when a manifest has many platforms.
fn platform_details(ui: &mut Ui, repo: &str, row: Option<&Entry>) -> egui::Response {
    let anchor = ui
        .add_enabled_ui(row.is_some(), |ui| {
            icon_button(ui, "more-actions", l("平台详情"), TOOL_BUTTON)
        })
        .inner;
    let Some(row) = row else { return anchor };
    let screen = ui.ctx().content_rect();
    let width = (screen.width() - 48.).clamp(208., 352.);
    let room = (screen.bottom() - anchor.rect.bottom()).max(anchor.rect.top() - screen.top());
    egui::Popup::from_toggle_button_response(&anchor)
        .id(anchor.id.with((repo, &row.name)))
        .layout(Layout::top_down(Align::Min))
        .width(width + 24.)
        .gap(5.)
        .frame(theme::popup(ui).inner_margin(12))
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .show(|ui| {
            ui.set_width(width);
            ui.spacing_mut().item_spacing = vec2(6., 6.);
            ui.horizontal(|ui| {
                ui.strong(l("平台详情"));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if close_button(ui).clicked() {
                        ui.close();
                    }
                });
            });
            ScrollArea::vertical()
                .max_height((room - 78.).clamp(80., 318.))
                .show(ui, |ui| {
                    ui.add(
                        egui::Label::new(RichText::new(format!("{repo}:{}", row.name)).monospace())
                            .wrap(),
                    );
                    if !row.digest.is_empty() {
                        ui.horizontal(|ui| {
                            if icon_button(ui, "copy", l("复制"), vec2(26., 26.)).clicked() {
                                ui.ctx().copy_text(row.digest.clone());
                            }
                            ui.add(
                                egui::Label::new(RichText::new(&row.digest).monospace().small())
                                    .wrap()
                                    .selectable(true),
                            );
                        });
                    }
                    if !row.platforms.is_empty() {
                        ui.separator();
                        for platform in &row.platforms {
                            ui.monospace(platform);
                        }
                    } else {
                        ui.caption(l("暂无匹配结果"));
                    }
                });
        });
    anchor
}
pub(super) enum Action {
    Back,
    Pull(Box<Command>),
    Deploy(String),
    Stay,
}
#[derive(Default)]
pub(super) struct Hub {
    group: usize,
    stars: Option<Vec<String>>,
    notice: &'static str,
    auth: bool,
    username: String,
    token: zeroize::Zeroizing<String>,
    arch: usize,
    term: String,
    official: bool,
    filter: String,
    repo: String,
    tag: String,
    digest: String,
    pin: bool,
    image: String,
    repos: Page,
    tags: Page,
}
fn search(ui: &mut Ui, value: &mut String, hint: &str) -> bool {
    ui.horizontal(|ui| {
        let field = ui
            .allocate_ui(
                vec2((ui.available_width() - 80.).max(80.), theme::CONTROL),
                |ui| search_box(ui, value, l(hint), "", theme::CONTROL),
            )
            .inner;
        secondary(ui, l("搜索"))
            || (field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)))
    })
    .inner
}
impl Hub {
    fn choose_repo(&mut self, ui: &Ui, rt: &Runtime, repo: String) {
        library::recent(ui, Some(&repo));
        self.clear_auth();
        self.repo = repo;
        self.filter.clear();
        self.clear_tag();
        self.tags
            .start(ui, rt, "tags", self.repo.clone(), String::new(), 1);
    }
    fn clear_auth(&mut self) {
        self.auth = false;
        self.token = Default::default();
        self.username.clear();
    }
    fn clear_tag(&mut self) {
        if !self.tag.is_empty() {
            self.image.clear();
        }
        self.tag.clear();
        self.digest.clear();
        self.pin = false;
    }
    fn reference(&self) -> String {
        if self.pin && !self.digest.is_empty() {
            format!("{}@{}", self.repo, self.digest)
        } else {
            format!("{}:{}", self.repo, self.tag)
        }
    }
    fn repositories(&mut self, ui: &mut Ui, rt: &Runtime) {
        self.repos.poll();
        ui.horizontal(|ui| {
            ui.strong(l("公共仓库"));
            if theme::checkbox(ui, &mut self.official, l("仅官方")).changed()
                && !self.term.trim().is_empty()
            {
                self.find(ui, rt);
            }
        });
        if search(ui, &mut self.term, "搜索 Docker Hub") {
            self.find(ui, rt);
        }
        ui.separator();
        if self.repos.number == 0 {
            let groups = library::GROUPS;
            let n = groups.len();
            let title = |i: usize| {
                if i == n {
                    l("收藏")
                } else if i > n {
                    l("最近使用")
                } else {
                    l(groups[i].0)
                }
            };
            ui.horizontal(|ui| {
                theme::combo("categories")
                    .width(146.)
                    .selected_text(title(self.group))
                    .show_ui(ui, |ui| {
                        for i in 0..n + 2 {
                            crate::ui::theme::choice(ui, &mut self.group, i, title(i));
                        }
                    });
                for i in [n, n + 1] {
                    if ui.available_width() > 78. {
                        crate::ui::theme::choice(ui, &mut self.group, i, title(i));
                    }
                }
            });
            let values = if self.group == n {
                self.stars.get_or_insert_with(library::favorites).clone()
            } else if self.group > n {
                library::recent(ui, None)
            } else {
                groups[self.group]
                    .1
                    .split_whitespace()
                    .map(str::to_owned)
                    .collect()
            };
            if values.is_empty() {
                ui.caption(l("暂无匹配结果"));
            }
            ScrollArea::vertical()
                .id_salt(("library", self.group))
                .show(ui, |ui| {
                    for name in values {
                        let row = Entry {
                            description: l(library::group(&name)).into(),
                            name,
                            ..Default::default()
                        };
                        if row.render(ui, self.repo == row.name, false) {
                            self.choose_repo(ui, rt, row.name);
                        }
                    }
                });
        } else {
            if let Some(n) = self.repos.pager(ui) {
                self.repos.start(
                    ui,
                    rt,
                    "search",
                    self.repos.target.clone(),
                    self.repos.key.clone(),
                    n,
                );
            }
            if let Some(i) = self.repos.list(ui, &self.repo, false, 0) {
                self.choose_repo(ui, rt, self.repos.results.entries[i].name.clone());
            }
        }
    }
    fn find(&mut self, ui: &Ui, rt: &Runtime) {
        self.clear_tag();
        self.repo.clear();
        self.tags = Page::default();
        if self.term.trim().is_empty() {
            self.repos = Page::default();
            return;
        }
        let key = if self.official { "official" } else { "" };
        self.repos.start(
            ui,
            rt,
            "search",
            self.term.trim().to_ascii_lowercase(),
            key.into(),
            1,
        );
    }
    fn versions(&mut self, ui: &mut Ui, rt: &Runtime, narrow: bool) {
        self.tags.poll();
        ui.horizontal(|ui| {
            if narrow && page_arrow(ui, true, l("返回仓库")) {
                self.clear_tag();
                self.repo.clear();
                self.tags = Page::default();
                return;
            }
            ui.strong(l("版本标签"));
            let row = self
                .tags
                .results
                .entries
                .iter()
                .find(|row| row.name == self.tag);
            platform_details(ui, &self.repo, row);
            if !self.repo.is_empty() {
                let stars = self.stars.get_or_insert_with(library::favorites);
                let starred = stars.contains(&self.repo);
                if crate::ui::theme::option(ui, starred, l("收藏")).clicked() {
                    let mut next = stars.clone();
                    if starred {
                        next.retain(|v| v != &self.repo);
                    } else {
                        next.insert(0, self.repo.clone());
                        next.truncate(300);
                    }
                    if library::save(&next).is_ok() {
                        *stars = next;
                        self.notice = "";
                    } else {
                        self.notice = "无法保存收藏";
                    }
                }
            }
            ui.add(egui::Label::new(egui::RichText::new(&self.repo).monospace()).truncate());
        });
        if self.repo.is_empty() {
            ui.separator();
            ui.caption(l("选择仓库查看版本和平台"));
            return;
        }
        if search(ui, &mut self.filter, "筛选标签，如 alpine") {
            self.clear_tag();
            self.tags.start(
                ui,
                rt,
                "tags",
                self.repo.clone(),
                self.filter.trim().into(),
                1,
            );
        }
        ui.separator();
        let mut next = None;
        ui.horizontal_wrapped(|ui| {
            next = self.tags.pager(ui);
            let choices = [
                l("全部平台"),
                "linux/amd64",
                "linux/arm64",
                "linux/arm/",
                "windows/amd64",
            ];
            theme::combo("platform")
                .width(124.)
                .selected_text(choices[self.arch])
                .show_ui(ui, |ui| {
                    for (i, a) in choices.iter().enumerate() {
                        if crate::ui::theme::choice(ui, &mut self.arch, i, *a).changed() {
                            self.clear_tag();
                        }
                    }
                });
        });
        if let Some(n) = next {
            self.clear_tag();
            self.tags
                .start(ui, rt, "tags", self.repo.clone(), self.tags.key.clone(), n);
        }
        if let Some(i) = self.tags.list(ui, &self.tag, true, self.arch) {
            let row = &self.tags.results.entries[i];
            self.tag = row.name.clone();
            self.digest = row.digest.clone();
            self.pin = false;
            self.clear_auth();
            self.image = self.reference();
        }
    }
    fn footer_layout(ui: &Ui) -> (f32, bool) {
        let labels: f32 = [l("拉取镜像"), l("配置部署")]
            .iter()
            .map(|label| {
                ui.painter()
                    .layout_no_wrap(
                        (*label).into(),
                        egui::FontId::proportional(theme::BODY),
                        theme::colors(ui).ink,
                    )
                    .size()
                    .x
            })
            .sum();
        let copy = 28. + ui.spacing().item_spacing.x;
        let actions = labels + 22. + 32. + ui.spacing().item_spacing.x * 2. + 4.;
        let available = ui.available_width() - copy;
        let stack = available < actions + 156.;
        (
            (available - if stack { 0. } else { actions }).max(48.),
            stack,
        )
    }
    fn footer(&mut self, ui: &mut Ui, protected: bool, busy: bool, error: &str) -> Action {
        let mut action = Action::Stay;
        ui.separator();
        if !self.notice.is_empty() {
            ui.colored_label(theme::colors(ui).failure, l(self.notice));
        }
        if !error.is_empty() {
            ui.colored_label(theme::colors(ui).failure, l(error));
        }
        ui.horizontal_wrapped(|ui| {
            ui.strong(l("镜像地址"));
            if !protected
                && ui
                    .add_enabled_ui(!busy, |ui| {
                        theme::checkbox(ui, &mut self.auth, l("私仓认证"))
                    })
                    .inner
                    .changed()
            {
                self.token = Default::default();
                self.username.clear();
            }

            if !self.digest.is_empty()
                && ui
                    .add_enabled_ui(!busy, |ui| {
                        theme::checkbox(ui, &mut self.pin, l("固定摘要"))
                    })
                    .inner
                    .on_hover_text(l("锁定当前版本，避免标签更新后拉到不同内容。"))
                    .changed()
            {
                self.clear_auth();
                self.image = self.reference();
            }
            if busy {
                ui.caption(l("正在拉取镜像"));
            } else if protected {
                readonly_mark(ui);
            }
        });
        if self.auth {
            ui.add_enabled_ui(!busy, |ui| {
                ui.columns(2, |cols| {
                    cols[0].add_sized(
                        vec2(cols[0].available_width(), theme::CONTROL),
                        crate::ui::theme::entry(
                            TextEdit::singleline(&mut self.username).hint_text(l("用户名")),
                        ),
                    );
                    cols[1].add_sized(
                        vec2(cols[1].available_width(), theme::CONTROL),
                        crate::ui::theme::entry(
                            TextEdit::singleline(&mut *self.token)
                                .password(true)
                                .hint_text(l("访问令牌")),
                        ),
                    );
                })
            });
        }
        let (width, stack) = Self::footer_layout(ui);
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled_ui(!busy, |ui| {
                    ui.add_sized(
                        vec2(width, theme::CONTROL),
                        crate::ui::theme::entry(
                            TextEdit::singleline(&mut self.image)
                                .desired_width(width)
                                .vertical_align(Align::Center)
                                .margin(Margin::symmetric(9, 0))
                                .hint_text("nginx:alpine / registry.example.com/app:1.0"),
                        ),
                    )
                })
                .inner
                .changed()
            {
                self.token = Default::default();
                self.username.clear();
                self.tag.clear();
                self.digest.clear();
                self.pin = false;
            }
            if ui
                .add_enabled_ui(!self.image.trim().is_empty(), |ui| {
                    icon_button(ui, "copy", l("复制"), vec2(28., 28.))
                })
                .inner
                .clicked()
            {
                ui.ctx().copy_text(self.image.clone());
            }
            if stack {
                ui.end_row();
            }
            let target = self.image.trim();
            if ui
                .add_enabled_ui(
                    !protected
                        && !busy
                        && (!self.auth
                            || (!self.token.is_empty()
                                && !self.username.trim().is_empty()
                                && target.contains('/')))
                        && !target.is_empty()
                        && !target.contains(char::is_whitespace),
                    |ui| secondary(ui, l("拉取镜像")),
                )
                .inner
            {
                let mut cmd = Command::new("pull", target);
                if self.auth {
                    cmd.user = self.username.clone();
                    cmd.key = target.split('/').next().unwrap_or_default().into();
                    cmd.payload = self.token.to_string();
                }
                action = Action::Pull(Box::new(cmd));
            }
            if ui
                .add_enabled_ui(
                    !protected
                        && !busy
                        && !self.auth
                        && !target.is_empty()
                        && !target.contains(char::is_whitespace),
                    |ui| primary(ui, l("配置部署")),
                )
                .inner
            {
                action = Action::Deploy(target.into());
            }
        });
        action
    }
    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        rt: &Runtime,
        protected: bool,
        busy: bool,
        error: &str,
    ) -> Action {
        let rect = ui.available_rect_before_wrap();
        let mut action = Action::Stay;
        Frame::NONE
            .inner_margin(Margin::symmetric(14, 10))
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing = vec2(8., 6.);
                ui.spacing_mut().interact_size.y = theme::CONTROL;
                ui.horizontal(|ui| {
                    if ui
                        .add_enabled_ui(!busy, |ui| secondary(ui, l("返回镜像")))
                        .inner
                    {
                        action = Action::Back;
                    }
                    ui.separator();
                    glyph(ui, "docker", 18.);
                    ui.strong("Docker Hub");
                });
                ui.separator();
                let h = (ui.available_height()
                    - if error.is_empty() && self.notice.is_empty() {
                        94.
                    } else {
                        130.
                    }
                    - if self.auth { 40. } else { 0. }
                    - if Self::footer_layout(ui).1 {
                        theme::CONTROL + 6.
                    } else {
                        0.
                    })
                .max(108.);
                let width = ui.available_width();
                ui.add_enabled_ui(!busy, |ui| {
                    ui.allocate_ui(vec2(width, h), |ui| {
                        ui.set_height(h);
                        if width < 730. {
                            if self.repo.is_empty() {
                                self.repositories(ui, rt);
                            } else {
                                self.versions(ui, rt, true);
                            }
                        } else {
                            ui.columns(2, |cols| {
                                self.repositories(&mut cols[0], rt);
                                self.versions(&mut cols[1], rt, false);
                            });
                        }
                    });
                });
                let next = self.footer(ui, protected, busy, error);
                if !matches!(next, Action::Stay) {
                    action = next;
                }
            });
        if busy || self.repos.task.is_some() || self.tags.task.is_some() {
            progress_line(ui, rect);
        }
        action
    }
}
#[cfg(test)]
pub(super) fn preview() -> Hub {
    let mut hub = Hub {
        repo: "nginx".into(),
        tag: "stable-alpine".into(),
        image: "nginx:stable-alpine".into(),
        digest: format!("sha256:{}", "a".repeat(64)),
        ..Default::default()
    };
    hub.tags.number = 1;
    hub.tags.results.count = 60;
    for tag in [
        "latest",
        "stable",
        "stable-alpine",
        "mainline",
        "mainline-alpine",
        "1.29",
        "1.29-alpine",
        "1.28",
        "1.28-alpine",
    ] {
        hub.tags.results.entries.push(Entry {
            name: tag.into(),
            updated: 1798000000000,
            platforms: vec![
                "linux/amd64  23.4 MiB".into(),
                "linux/arm64/v8  23.1 MiB".into(),
            ],
            ..Default::default()
        });
    }
    hub
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn details_click_and_escape_preserve_tag_list_position() {
        let ctx = egui::Context::default();
        ctx.set_fonts(crate::desktop_fonts());
        theme::install(&ctx);
        let row = Entry {
            name: "stable".into(),
            digest: format!("sha256:{}", "a".repeat(64)),
            platforms: vec!["linux/amd64".into(), "linux/arm64".into()],
            ..Default::default()
        };
        let draw = |selected: bool, events| {
            let mut anchor = egui::Rect::NOTHING;
            let mut top = 0.;
            let frame = ctx.run(
                egui::RawInput {
                    events,
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        vec2(358., 480.),
                    )),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        ui.horizontal(|ui| {
                            ui.strong(l("版本标签"));
                            anchor = platform_details(ui, "nginx", selected.then_some(&row)).rect;
                        });
                        top = ui.cursor().top();
                    });
                },
            );
            (anchor, top, frame)
        };
        let (base, y, _) = draw(false, vec![]);
        let (anchor, selected_y, _) = draw(true, vec![]);
        assert_eq!((base, y), (anchor, selected_y));
        let pos = anchor.center();
        for pressed in [true, false] {
            draw(
                true,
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
        let (_, opened_y, frame) = draw(true, vec![]);
        assert_eq!(y, opened_y);
        assert!(frame.shapes.iter().any(
            |s| matches!(&s.shape, egui::Shape::Text(t) if t.galley.text() == "nginx:stable")
        ));
        draw(
            true,
            vec![egui::Event::Key {
                key: egui::Key::Escape,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        assert!(!egui::Popup::is_any_open(&ctx));
    }

    #[test]
    fn pin_and_switch_do_not_reuse_previous_tag() {
        let mut h = preview();
        h.pin = true;
        assert!(h.reference().starts_with("nginx@sha256:"));
        h.clear_tag();
        assert!(h.image.is_empty() && h.digest.is_empty() && !h.pin);
    }
    #[tokio::test]
    #[ignore = "public Docker Hub"]
    async fn docker_hub_lab() -> Result<(), &'static str> {
        let rows = fetch("search", "nginx".into(), "official".into(), 1).await?;
        assert!(
            rows.entries.iter().all(|e| e.official)
                && rows.entries.iter().any(|e| e.name == "nginx")
        );
        let tags = fetch("tags", "nginx".into(), "alpine".into(), 1).await?;
        assert!(
            tags.entries.iter().any(|e| !e.digest.is_empty()
                && !e.platforms.is_empty()
                && e.name.contains("alpine"))
        );
        Ok(())
    }
}
