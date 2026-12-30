//! A connection has independent placements in All and in its service group.
use super::*;

pub(super) struct Picker {
    pub(super) id: u64,
    origin: Category,
    selected: Option<(Category, String)>,
    search: String,
    new_name: Option<String>,
    focus: bool,
}

fn scope_label(scope: Category) -> &'static str {
    match scope {
        Category::All => l("全部"),
        Category::Ssh => "SSH",
        Category::Database => l("数据库"),
        Category::Redis => "Redis",
        Category::Messaging => "MQTT",
        Category::Queue => l("消息队列"),
        Category::Docker => "Docker",
    }
}

impl Picker {
    pub(super) fn new(id: u64, origin: Category) -> Self {
        Self {
            id,
            origin,
            selected: None,
            search: String::new(),
            new_name: None,
            focus: false,
        }
    }
    fn groups(&self, p: &Profile) -> [Category; 2] {
        if self.origin == Category::All {
            [Category::All, p.category()]
        } else {
            [p.category(), Category::All]
        }
    }
    fn paths<'a>(&self, book: &'a Book, scope: Category) -> Vec<&'a str> {
        let query = self.search.trim().to_lowercase();
        let mut names: Vec<_> = book
            .directories(scope)
            .iter()
            .map(String::as_str)
            .filter(|path| query.is_empty() || path.to_lowercase().contains(&query))
            .collect();
        names.sort_unstable_by(|a, b| a.split('/').cmp(b.split('/')));
        if query.is_empty() || l("根目录").to_lowercase().contains(&query) {
            names.insert(0, "");
        }
        names
    }
    fn change(&self, book: &Book, p: &Profile) -> Option<(Category, Change)> {
        let (scope, path) = self.selected.as_ref()?;
        if p.id != self.id
            || !self.groups(p).contains(scope)
            || (!self.search.trim().is_empty()
                && !self.paths(book, *scope).contains(&path.as_str()))
        {
            return None;
        }
        let from = book.placement(*scope, p).to_owned();
        let id = self.id;
        if let Some(name) = &self.new_name {
            let leaf = name.trim();
            if leaf.contains('/') {
                return None;
            }
            let to = if path.is_empty() {
                leaf.into()
            } else {
                format!("{path}/{leaf}")
            };
            valid_name(book.directories(*scope), None, &to)
                .then_some((*scope, Change::CreateMove { id, from, to }))
        } else {
            (from != *path).then(|| {
                (
                    *scope,
                    Change::Move {
                        id,
                        from,
                        to: path.clone(),
                    },
                )
            })
        }
    }
    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        book: &Book,
        p: &Profile,
        cancel: &mut bool,
    ) -> Option<(Category, Change)> {
        crate::ui::theme::dialog_heading(ui, l("移动到目录"));
        ui.horizontal(|ui| {
            glyph(ui, &p.driver, 18.);
            ui.add(egui::Label::new(&p.name).truncate());
        });
        if self.selected.is_none() {
            self.selected = Some((self.origin, book.placement(self.origin, p).into()));
        }
        if self.new_name.is_none() {
            search_box(ui, &mut self.search, l("搜索目录"), "", 30.);
        }
        let rows = book.directories(Category::All).len() + book.directories(p.category()).len() + 2;
        let height = (rows as f32 * (MENU_HEIGHT + 2.) + 50.).min(310.);
        let max = (ui.ctx().content_rect().height() - 324.).clamp(95., height);
        egui::ScrollArea::vertical()
            .id_salt(("destinations", p.id))
            .max_height(max)
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.spacing_mut().item_spacing.y = 2.;
                let mut any = false;
                for group in self.groups(p) {
                    let paths = self.paths(book, group);
                    if paths.is_empty() {
                        continue;
                    }
                    if any {
                        ui.separator();
                    }
                    any = true;
                    ui.caption(scope_label(group));
                    for path in paths {
                        let current = path == book.placement(group, p);
                        let selected = self
                            .selected
                            .as_ref()
                            .is_some_and(|(g, n)| *g == group && n == path);
                        let hit = styled_row(
                            ui,
                            "folder",
                            &label(path).replace('/', "  ›  "),
                            selected,
                            MENU_HEIGHT,
                            RowStyle::Label,
                            if current { l("当前位置") } else { "" },
                        );
                        if hit.on_hover_text(label(path)).clicked() {
                            self.selected = Some((group, path.into()));
                        }
                    }
                }
                if !any {
                    ui.weak(l("未找到目录"));
                }
            });
        ui.separator();
        let (scope, parent) = self.selected.as_ref()?;
        let target = format!(
            "{}  ›  {}",
            scope_label(*scope),
            label(parent).replace('/', "  ›  ")
        );
        ui.add(egui::Label::new(egui::RichText::new(&target).small().weak()).truncate());
        let can_create = parent.is_empty() || parent.split('/').count() < 3;
        let mut enter = false;
        if let Some(name) = &mut self.new_name {
            enter = check::folder_name(ui, name, std::mem::take(&mut self.focus));
            if !name.trim().is_empty() && self.change(book, p).is_none() {
                ui.colored_label(theme::colors(ui).failure, l("请换一个目录名称"));
            }
        }
        let change = self.change(book, p);
        let mut submit = false;
        ui.horizontal(|ui| {
            let creating = self.new_name.is_some();
            if creating {
                if secondary(ui, l("返回")) {
                    self.new_name = None;
                }
            } else if ui
                .add_enabled_ui(can_create, |ui| {
                    action(ui, l("新建目录"), Role::SubtleIcon("folder-plus")).clicked()
                })
                .inner
            {
                self.new_name = Some(String::new());
                self.focus = true;
                self.search.clear();
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                submit = ui
                    .add_enabled_ui(change.is_some(), |ui| {
                        primary(
                            ui,
                            l(if creating {
                                "新建并移入"
                            } else {
                                "移动"
                            }),
                        )
                    })
                    .inner;
                *cancel |= secondary(ui, l("取消"));
            });
        });
        if submit || enter { change } else { None }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn move_from_either_scope_finds_all_three_levels() -> Result<(), &'static str> {
        for driver in ["ssh", "mysql", "postgres", "redis", "mqtt"] {
            let mut p = Profile::new(driver);
            p.id = 7;
            let own = p.category();
            for origin in [Category::All, own] {
                let mut book = Book::default();
                book.profiles.push(p.clone());
                *book.directories_mut(Category::All) =
                    vec!["测试/2/3".into(), "测试".into(), "测试/2".into()];
                let mut picker = Picker::new(p.id, origin);
                let groups = picker.groups(&p);
                assert_eq!(groups[0], origin);
                assert!(groups.contains(&Category::All) && groups.contains(&own));
                assert_eq!(picker.paths(&book, own), [""]);
                assert_eq!(
                    picker.paths(&book, Category::All),
                    ["", "测试", "测试/2", "测试/2/3"]
                );
                picker.selected = Some((Category::All, "测试/2/3".into()));
                picker.search = "missing".into();
                assert!(picker.change(&book, &p).is_none());
                picker.search = "2/3".into();
                let (group, mv) = picker.change(&book, &p).ok_or("missing shared folder")?;
                assert!(mv.apply_in(&mut book, group));
                assert_eq!(book.profiles[0].folder, "测试/2/3");
                assert_eq!(book.placement(own, &book.profiles[0]), "");
                picker.search.clear();
                picker.new_name = Some("4".into());
                assert!(picker.change(&book, &book.profiles[0]).is_none());
                picker.selected = Some((own, String::new()));
                let (group, make) = picker
                    .change(&book, &book.profiles[0])
                    .ok_or("missing service root")?;
                assert!(make.apply_in(&mut book, group));
                assert_eq!(book.placement(own, &book.profiles[0]), "4");
                assert!(picker.change(&book, &book.profiles[0]).is_none());
                assert_eq!(book.profiles[0].folder, "测试/2/3");
                picker.new_name = None;
                // The same path can exist in both views without binding them.
                book.directories_mut(Category::All).push("4".into());
                picker.selected = Some((Category::All, "4".into()));
                let (all, move_all) = picker
                    .change(&book, &book.profiles[0])
                    .ok_or("shared name")?;
                assert!(move_all.apply_in(&mut book, all));
                picker.selected = Some((own, String::new()));
                let (_, undo) = picker
                    .change(&book, &book.profiles[0])
                    .ok_or("missing root move")?;
                assert!(undo.apply_in(&mut book, group));
                assert_eq!(book.profiles[0].folder, "4");
                assert_eq!(book.placement(own, &book.profiles[0]), "");
                let stale = Change::CreateMove {
                    id: 7,
                    from: "4".into(),
                    to: "gone".into(),
                };
                assert!(!stale.apply_in(&mut book, own));
                assert_eq!(book.directories(own), &["4"]);
            }
        }
        Ok(())
    }
}
