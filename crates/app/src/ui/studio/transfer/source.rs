//! Stage source changes until the user accepts them. Cancelling keeps the current selection.
use super::*;

const ENGINES: [&str; 3] = ["mysql", "postgres", "dm"];

pub(super) struct Source {
    engine: usize,
    selected: Option<Profile>,
    lookup: Option<Task<Vec<String>>>,
    names: Vec<String>,
    filter: String,
    error: Option<&'static str>,
}

impl Source {
    fn new(p: &Profile) -> Self {
        Self {
            engine: ENGINES
                .iter()
                .position(|&d| d == p.driver)
                .unwrap_or_default(),
            selected: Some(p.clone()),
            lookup: None,
            names: vec![],
            filter: String::new(),
            error: None,
        }
    }
    fn reset(&mut self) {
        self.selected = None;
        self.names.clear();
        self.filter.clear();
        self.lookup = None;
        self.error = None;
    }
    fn load(&mut self, app: &Desktop, ctx: &Context, p: Profile) {
        self.reset();
        self.selected = Some(p.clone());
        let p = app.sql_session(&p);
        self.lookup = Some(Task::start(
            &app.runtime,
            ctx,
            manage::UNKNOWN,
            async move {
                tokio::time::timeout(
                    crate::catalog::metadata_timeout(&p, 12),
                    crate::catalog::directory::matching_names(p, String::new()),
                )
                .await
                .map_err(|_| crate::catalog::TIMEOUT)?
            },
        ));
    }
    fn show(&mut self, ui: &mut Ui, app: &Desktop) {
        let prev = self.engine;
        ui.horizontal(|ui| section(ui, "sql", l("源类型")));
        theme::segments(ui, &mut self.engine, &["MySQL", "PostgreSQL", "DM8"]);
        if self.engine != prev {
            self.reset();
        }
        ui.spacing_mut().interact_size.y = ROW;
        let mut picked = None;
        theme::combo("migration-source")
            .width(ui.available_width())
            .truncate()
            .selected_text(
                self.selected
                    .as_ref()
                    .map_or(l("选择源连接"), |p| p.name.as_str()),
            )
            .show_ui(ui, |ui| {
                for p in app
                    .book
                    .profiles
                    .iter()
                    .filter(|p| p.driver == ENGINES[self.engine])
                {
                    let selected = self.selected.as_ref().is_some_and(|s| s.id == p.id);
                    if crate::ui::theme::option(
                        ui,
                        selected,
                        format!("{}   ·   {}", p.name, p.target()),
                    )
                    .clicked()
                    {
                        picked = Some(p.clone());
                    }
                }
            });
        if let Some(p) = picked {
            self.load(app, ui.ctx(), p);
        }
        if let Some(reply) = self.lookup.as_mut().and_then(Task::poll) {
            self.lookup = None;
            match reply {
                Ok(names) => self.names = names,
                Err(e) => self.error = Some(e),
            }
        }
        ui.caption(l("源数据库"));
        let pending = self.lookup.is_some();
        ui.add_enabled_ui(!pending && self.selected.is_some(), |ui| {
            theme::combo("migration-source-db")
                .width(ui.available_width())
                .truncate()
                .selected_text(
                    self.selected
                        .as_ref()
                        .map(|p| p.database.as_str())
                        .filter(|s| !s.is_empty())
                        .unwrap_or(l("选择数据库")),
                )
                .show_ui(ui, |ui| {
                    let Some(p) = self.selected.as_mut() else {
                        return;
                    };
                    ui::search_box(ui, &mut self.filter, l("搜索或输入库名"), "", ROW);
                    let term = self.filter.trim();
                    if !term.is_empty()
                        && !self.names.iter().any(|s| s == term)
                        && crate::ui::theme::option(ui, false, format!("{}  {term}", l("使用此库")))
                            .clicked()
                    {
                        p.database = term.into();
                    }
                    let q = term.to_lowercase();
                    for name in self
                        .names
                        .iter()
                        .filter(|s| q.is_empty() || s.to_lowercase().contains(&q))
                    {
                        crate::ui::theme::choice(ui, &mut p.database, name.clone(), name);
                    }
                });
        });
        if pending {
            ui::progress_line(ui, ui.available_rect_before_wrap());
        }
        if let Some(msg) = self.error {
            ui.colored_label(theme::colors(ui).failure, l(msg));
        }
    }
}

impl Dialog {
    fn change_source(&mut self, p: Profile) {
        self.p = p;
        self.plan = Plan::new(Action::Migrate, None);
        self.confirm.clear();
        self.error = None;
        self.tables.clear();
        self.choices = None;
        self.transfer = Options::default();
    }
    pub(in crate::ui::studio) fn migration_source(
        &mut self,
        ui: &mut Ui,
        app: &Desktop,
        busy: bool,
    ) -> bool {
        if self.plan.op != Action::Migrate {
            return false;
        }
        if self.transfer.source.is_none() {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui
                    .add_enabled_ui(!busy, |ui| ui::secondary(ui, l("切换来源")))
                    .inner
                {
                    let mut source = Source::new(&self.p);
                    source.load(app, ui.ctx(), self.p.clone());
                    self.transfer.source = Some(source);
                }
            });
        }
        self.transfer.source.is_some()
    }
    pub(in crate::ui::studio) fn source_form(&mut self, ui: &mut Ui, app: &Desktop) {
        let Some(source) = &mut self.transfer.source else {
            return;
        };
        ui.separator();
        egui::ScrollArea::vertical()
            .id_salt("migration-source")
            .max_height((ui.ctx().content_rect().height() - 205.).max(90.))
            .show(ui, |ui| source.show(ui, app));
        ui.separator();
        let ok = source.lookup.is_none()
            && source
                .selected
                .as_ref()
                .is_some_and(|p| !p.database.trim().is_empty() && p.valid());
        let (apply, cancel) = ui
            .with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                (
                    ui.add_enabled_ui(ok, |ui| ui::primary(ui, l("下一步")))
                        .inner,
                    ui::secondary(ui, l("取消")),
                )
            })
            .inner;
        if apply && let Some(p) = source.selected.take() {
            self.change_source(p);
            self.load_tables(app, ui.ctx());
        } else if cancel {
            self.transfer.source = None;
        }
    }
}

#[test]
fn changing_engine_detaches_pending_source_and_resets_review()
-> Result<(), Box<dyn std::error::Error>> {
    let ctx = egui::Context::default();
    let runtime = tokio::runtime::Builder::new_current_thread().build()?;
    let app = Desktop::from_book(runtime, &ctx, None, Default::default(), String::new());
    let mut p = Profile::new("mysql");
    p.name = "fixture".into();
    p.user = "reader".into();
    p.host = "127.0.0.1".into();
    p.database = "source".into();
    let mut source = Source::new(&p);
    source.names.push("old".into());
    source.lookup = Some(Task::start(
        &app.runtime,
        &ctx,
        manage::UNKNOWN,
        std::future::pending(),
    ));
    let draw = |s: &mut Source, events| {
        ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    vec2(358., 470.),
                )),
                events,
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| s.show(ui, &app));
            },
        )
    };
    let frame = draw(&mut source, vec![]);
    let pos = frame
        .shapes
        .iter()
        .find_map(|s| match &s.shape {
            egui::Shape::Text(t) if t.galley.text() == "DM8" => Some(t.pos + t.galley.size() * 0.5),
            _ => None,
        })
        .ok_or("engine")?;
    for pressed in [true, false] {
        draw(
            &mut source,
            vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: Default::default(),
                },
            ],
        );
    }
    assert_eq!(source.engine, 2);
    assert!(source.names.is_empty() && source.lookup.is_none() && source.selected.is_none());
    let mut dialog = Dialog {
        p: p.clone(),
        plan: Plan::new(Action::Migrate, None),
        confirm: "target".into(),
        error: Some("old"),
        picker: None,
        work: None,
        settings: None,
        choices: None,
        transfer: Options {
            source: Some(source),
            confirm: "target".into(),
            chosen: BTreeSet::from([0]),
            target_step: true,
            ..Default::default()
        },
        tables: vec![Table {
            schema: "old".into(),
            name: "demo".into(),
            comment: String::new(),
            base: true,
        }],
    };
    assert!(dialog.transfer.cancel_source());
    assert!(!dialog.transfer.cancel_source());
    assert_eq!(dialog.transfer.chosen, BTreeSet::from([0]));
    assert_eq!(dialog.transfer.confirm, "target");
    assert_eq!(dialog.tables[0].name, "demo");
    dialog.plan.destination = Some(p);
    dialog.transfer.review = Some(Task::start(
        &app.runtime,
        &ctx,
        manage::UNKNOWN,
        std::future::pending(),
    ));
    let mut dm = Profile::new("dm");
    dm.database = "OWNER".into();
    dialog.change_source(dm);
    assert_eq!(dialog.p.database, "OWNER");
    assert!(dialog.plan.destination.is_none() && dialog.plan.mapping.is_none());
    assert!(dialog.tables.is_empty() && dialog.transfer.chosen.is_empty());
    assert!(!dialog.transfer.target_step && dialog.transfer.source.is_none());
    assert!(dialog.transfer.confirm.is_empty() && dialog.confirm.is_empty());
    assert!(dialog.transfer.review.is_none() && dialog.error.is_none());
    Ok(())
}
