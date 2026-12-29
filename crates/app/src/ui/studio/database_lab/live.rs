//! Render and operate the SQL tree, catalog and secondary tabs without a window.
//! Only disposable fixtures, never a desktop connection book or OS clipboard.
use super::*;
use crate::{adapter, catalog::Link, ui::test_frame::Capture};
use egui::{PointerButton, Pos2};
use manage::objects::{self as db, Change, Kind, Object};
use std::{path::PathBuf, time::Instant};

type Check<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn fixture(driver: &str, port: &str) -> Check<Profile> {
    let mut p = Profile::new(driver);
    p.host = "127.0.0.1".into();
    p.name = driver.into();
    p.port = std::env::var(port)?.parse()?;
    p.id = u64::from(p.port);
    p.protect = false;
    p.database = match driver {
        "mysql" => "analytics".into(),
        "postgres" => "postgres".into(),
        "dm" => "SYSDBA".into(),
        _ => return Err("driver".into()),
    };
    p.tls = driver == "dm" && std::env::var("FDSHELL_DM_UI_PLAIN").as_deref() != Ok("1");
    if driver == "dm" {
        p.user = p.database.clone();
        let file = |name: &str| -> Check<zeroize::Zeroizing<String>> {
            Ok(zeroize::Zeroizing::new(std::fs::read_to_string(
                std::env::var_os(name).ok_or("fixture")?,
            )?))
        };
        if p.tls {
            p.dm_keystore = std::env::var("FDSHELL_DM_KEYSTORE")?;
            p.set_dm_store_pass(&file("FDSHELL_DM_KEYSTORE_PASSWORD_FILE")?)?;
        }
        p.set_password(file("FDSHELL_DM35")?.trim())?;
    } else {
        p.user = "demo".into();
        p.set_password(&std::env::var("LOOP_PASS")?)?;
    }
    assert!(p.valid());
    Ok(p)
}

async fn schema(p: &mut Profile) -> Check<Link> {
    let mut link = adapter::sql_link(p, &p.password()?).await?;
    if let Link::Dm(c) = &mut link {
        let schema = format!("FDS_UI_{:08X}", getrandom::u32().map_err(|_| "rand")?);
        c.exec(&format!("CREATE SCHEMA {schema} AUTHORIZATION SYSDBA"), &[])
            .await?;
        p.database = schema;
    }
    Ok(link)
}
async fn seed(p: &mut Profile) -> Check {
    let mut link = schema(p).await?;
    let schema = if p.driver == "postgres" {
        "public"
    } else {
        &p.database
    };
    let target = Object::new(Kind::View, schema, "visits").qualified(p.driver != "mysql")?;
    let title = if p.driver == "mysql" {
        "title VARCHAR(64) DEFAULT 'Spring' COMMENT 'Season title'"
    } else {
        "title VARCHAR(64) DEFAULT 'Spring'"
    };
    let mut statements = vec![
        format!("CREATE TABLE {target} (id INT PRIMARY KEY, {title})"),
        format!("INSERT INTO {target} VALUES (1,'Autumn'),(2,'Spring')"),
        format!("CREATE INDEX title_idx ON {target} (title)"),
    ];
    if p.driver != "mysql" {
        statements.push(format!(
            "COMMENT ON COLUMN {target}.title IS 'Season title'"
        ));
    }
    for sql in statements {
        match &mut link {
            Link::My(c) => {
                sqlx::query(sqlx::AssertSqlSafe(sql)).execute(c).await?;
            }
            Link::Pg(c) => {
                sqlx::query(sqlx::AssertSqlSafe(sql)).execute(c).await?;
            }
            Link::Dm(c) => {
                c.exec(&sql, &[]).await?;
            }
        }
    }
    for (kind, name) in [
        (Kind::View, "season_view"),
        (Kind::Function, "season_fn"),
        (Kind::Procedure, "season_proc"),
    ] {
        let object = Object::new(kind, schema, name);
        let select = format!("SELECT id,title FROM {target} WHERE id=1");
        let body = if kind == Kind::View {
            &select
        } else {
            kind.template(&p.driver)
        };
        let ddl = object.create_sql(p.driver != "mysql", &Default::default(), body)?;
        db::apply(p, &object, Change::Create, &ddl).await?;
    }
    Ok(())
}

const SIDE: f32 = 278.;
struct Lab {
    ctx: Context,
    app: Desktop,
    p: Profile,
    image: Capture,
    root: PathBuf,
    ticks: u32,
    labels: Vec<(String, Pos2)>,
    steps: Vec<serde_json::Value>,
    copies: Vec<String>,
}
impl Lab {
    fn new(rt: tokio::runtime::Runtime, p: Profile, root: PathBuf) -> Check<Self> {
        let ctx = Context::default();
        crate::apply_mono(&ctx, crate::desktop_fonts(), Default::default());
        theme::install(&ctx);
        ctx.set_theme(if p.driver == "postgres" {
            egui::Theme::Dark
        } else {
            egui::Theme::Light
        });
        let image = Capture::new(&rt, &ctx)?;
        let Report::Catalog(b) =
            rt.block_on(adapter::run(&p, &p.password()?, false, String::new()))?
        else {
            return Err("catalog".into());
        };
        let mut app = Desktop::from_book(rt, &ctx, None, Default::default(), String::new());
        app.zh = true;
        app.selected = Some(p.id);
        app.book.hide_schema = true;
        app.book.profiles.push(p.clone());
        app.databases.insert(p.id, b);
        Ok(Self {
            ctx,
            app,
            p,
            image,
            root,
            ticks: 0,
            labels: vec![],
            steps: vec![],
            copies: vec![],
        })
    }
    fn frame(&mut self, events: Vec<egui::Event>, shot: Option<&str>) -> Check {
        self.ticks += 1;
        let app = &mut self.app;
        let p = &self.p;
        let out = self.ctx.run(
            egui::RawInput {
                time: Some(f64::from(self.ticks) * 0.08),
                screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, vec2(1216., 720.))),
                events,
                ..Default::default()
            },
            |ctx| {
                egui::SidePanel::left("objects")
                    .exact_width(SIDE)
                    .resizable(false)
                    .show(ctx, |ui| {
                        if let Some(b) = app.databases.get_mut(&p.id) {
                            b.poll(ctx);
                            database::tree(
                                ui,
                                p,
                                b,
                                crate::ui::TreeLevel::ROOT,
                                (true, true),
                                Default::default(),
                                &mut None,
                            );
                        }
                    });
                egui::CentralPanel::default().show(ctx, |ui| {
                    if let Some(k) = app.queries.active {
                        app.query_page(ui, k);
                    } else {
                        app.database_page(ui, p);
                    }
                });
                app.poll_queries(ctx);
                app.studio_ui(ctx);
            },
        );
        let path = shot.map(|s| self.root.join(format!("{s}.png")));
        self.image.push(&self.ctx, &out, path.as_deref())?;
        self.labels = out
            .shapes
            .iter()
            .filter_map(|s| {
                if let egui::Shape::Text(t) = &s.shape {
                    let pos = t.pos + t.galley.size() * 0.5;
                    if s.clip_rect.contains(pos) {
                        return Some((t.galley.text().to_owned(), pos));
                    }
                }
                None
            })
            .collect();
        for command in out.platform_output.commands {
            if let egui::OutputCommand::CopyText(text) = command {
                self.copies.push(text);
            }
        }
        Ok(())
    }
    fn enter_page(&mut self) -> Check {
        self.frame(
            vec![egui::Event::Key {
                key: egui::Key::Enter,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Default::default(),
            }],
            None,
        )
    }
    fn wait(&mut self, label: &str, right: bool) -> Check {
        let start = Instant::now();
        for _ in 0..3 {
            self.frame(vec![], None)?;
        }
        while !self.labels.iter().any(|(s, pos)| {
            s.to_lowercase().contains(&label.to_lowercase()) && (!right || pos.x > SIDE)
        }) {
            if start.elapsed() > Duration::from_secs(23) {
                self.frame(vec![], Some("failed"))?;
                return Err(format!(
                    "missing {label}, visible {:?}",
                    self.labels
                        .iter()
                        .take(35)
                        .map(|x| x.0.chars().take(32).collect::<String>())
                        .collect::<Vec<_>>()
                )
                .into());
            }
            std::thread::sleep(Duration::from_millis(25));
            self.frame(vec![], None)?;
        }
        Ok(())
    }
    fn click(&mut self, label: &str, button: PointerButton, pane: i8) -> Check {
        for _ in 0..3 {
            self.frame(vec![], None)?;
        }
        let Some(pos) = self.labels.iter().rev().find_map(|(text, pos)| {
            let matches =
                text.trim_end() == label.trim_end() || text.starts_with(&format!("{label}("));
            (matches
                && match pane {
                    -1 => pos.x < SIDE,
                    1 => pos.x > SIDE,
                    // The result grid can also contain the current database name.
                    2 => pos.x > SIDE && pos.y < 45.,
                    _ => true,
                })
            .then_some(*pos)
        }) else {
            self.frame(vec![], Some("failed"))?;
            return Err(format!(
                "no click target {label}, {:?}",
                self.labels
                    .iter()
                    .take(25)
                    .map(|x| x.0.chars().take(25).collect::<String>())
                    .collect::<Vec<_>>()
            )
            .into());
        };
        self.frame(vec![egui::Event::PointerMoved(pos)], None)?;
        for pressed in [true, false] {
            self.frame(
                vec![egui::Event::PointerButton {
                    pos,
                    button,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                }],
                None,
            )?;
        }
        eprintln!("{} {button:?} {label}", self.p.driver);
        self.steps.push(serde_json::json!({"frame":self.ticks,"button":format!("{button:?}"),"label":label,"x":pos.x,"y":pos.y}));
        Ok(())
    }
    fn snap(&mut self, name: &str) -> Check {
        for _ in 0..3 {
            self.frame(vec![], None)?;
        }
        self.frame(vec![], Some(name))
    }
    fn menu(&mut self, name: &str, item: &str, pane: i8) -> Check {
        self.click(name, Secondary, pane)?;
        self.click(l(item), Primary, 0)
    }
    fn copied(&mut self, label: &str, name: &str, pane: i8) -> Check {
        self.copies.clear();
        self.menu(label, "复制名称", pane)?;
        assert_eq!(self.copies, [name]);
        Ok(())
    }
    fn copied_ddl(&mut self, name: &str, action: &str, kind: &str) -> Check {
        self.copies.clear();
        self.menu(name, action, -1)?;
        self.until("DDL clipboard", |s| !s.copies.is_empty())?;
        let ddl = &self.copies[0];
        assert!(ddl.contains(name) && ddl.to_ascii_uppercase().contains(kind));
        Ok(())
    }

    fn until(&mut self, step: &str, done: impl Fn(&Self) -> bool) -> Check {
        let start = Instant::now();
        while !done(self) {
            self.frame(vec![], None)?;
            if let Some(msg) = crate::ui::feedback::failure(&self.ctx) {
                self.snap("failed")?;
                return Err(format!("{step}: {msg}").into());
            }
            if start.elapsed() > Duration::from_secs(32)
                || self
                    .app
                    .studio
                    .dialog
                    .as_ref()
                    .is_some_and(|d| d.error.is_some())
            {
                self.snap("failed")?;
                return Err(format!(
                    "{step} failed: {:?}",
                    self.app.studio.dialog.as_ref().and_then(|d| d.error)
                )
                .into());
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        Ok(())
    }

    fn choose_table(&mut self, op: Action) -> Check {
        self.menu("visits", op.title(), -1)?;
        self.wait(l("全选"), false)?;
        let d = self.app.studio.dialog.as_ref().ok_or("selection")?;
        assert_eq!(d.plan.op, op);
        assert_eq!(d.transfer.chosen.len(), 1);
        let idx = *d.transfer.chosen.first().ok_or("source row")?;
        assert_eq!(d.tables[idx].name, "visits");
        self.click(l("清空"), Primary, 0)?;
        assert!(
            self.app
                .studio
                .dialog
                .as_ref()
                .ok_or("clear")?
                .transfer
                .chosen
                .is_empty()
        );
        self.click(l("全选"), Primary, 0)?;
        assert_eq!(
            self.app
                .studio
                .dialog
                .as_ref()
                .ok_or("all")?
                .transfer
                .chosen
                .len(),
            1
        );
        Ok(())
    }

    fn export(&mut self) -> Check {
        self.choose_table(Action::Export)?;
        assert!(
            self.app
                .studio
                .dialog
                .as_ref()
                .ok_or("export default")?
                .plan
                .native_ddl
        );
        self.snap("export-native")?;
        self.click(l("应用回导"), Primary, 0)?;
        assert!(
            !self
                .app
                .studio
                .dialog
                .as_ref()
                .ok_or("importable")?
                .plan
                .native_ddl
        );
        self.click(l("原生 SQL"), Primary, 0)?;
        for mode in ["仅结构", "结构和数据", "仅数据", "JSONL"] {
            self.click(l(mode), Primary, 0)?;
        }
        let path = self
            .root
            .join(format!("visits-{}.jsonl", std::process::id()));
        let d = self.app.studio.dialog.as_mut().ok_or("export")?;
        assert!(d.plan.json && d.plan.mode == 1);
        self.snap("export")?;
        // Emulate only the picker response; never open an OS dialog.
        self.app.studio.dialog.as_mut().ok_or("picker")?.plan.path = Some(path.clone());
        self.click(l(Action::Export.title()), Primary, 0)?;
        self.until("export", |s| s.app.studio.dialog.is_none())?;
        let rows = std::fs::read_to_string(&path)?;
        std::fs::remove_file(path)?;
        let entries = rows
            .lines()
            .map(serde_json::from_str::<serde_json::Value>)
            .collect::<Result<Vec<_>, _>>()?;
        assert_eq!(entries.len(), 2);
        assert!(rows.contains("Autumn") && rows.contains("Spring"));
        Ok(())
    }

    fn transfers(&mut self) -> Check {
        if self.p.driver != "dm" {
            for (op, name) in [
                (Action::SyncSchema, "schema-sync"),
                (Action::SyncData, "data-sync"),
            ] {
                self.choose_table(op)?;
                self.snap(name)?;
                self.click(l("取消"), Primary, 0)?;
                assert!(!self.app.studio.open());
            }
        }
        self.choose_table(Action::Migrate)?;
        self.click(l("仅结构"), Primary, 0)?;
        self.click(l("结构和数据"), Primary, 0)?;
        let Some(target) = std::env::var_os("FDSHELL_SQL_UI_TARGET") else {
            self.snap("migration")?;
            self.click(l("取消"), Primary, 0)?;
            assert!(!self.app.studio.open());
            return Ok(());
        };
        let mut dst = fixture(
            target.to_str().ok_or("target driver")?,
            "FDSHELL_SQL_UI_TARGET_PORT",
        )?;
        assert_ne!(dst.driver, self.p.driver);
        assert_ne!(dst.port, self.p.port);
        if dst.driver == "dm" {
            self.app.runtime.block_on(schema(&mut dst))?;
        }
        let mut link = self
            .app
            .runtime
            .block_on(adapter::sql_link(&dst, &dst.password()?))?;
        let check = self.app.runtime.block_on(link.list(0, None, false, ""))?;
        assert!(check.tables.is_empty(), "expected blank destination");
        drop(link);
        self.app.book.profiles.push(dst.clone());
        self.app.shell.invalidate_navigation();
        let engine = match dst.driver.as_str() {
            "mysql" => "MySQL",
            "postgres" => "PostgreSQL",
            _ => "DM8",
        };
        self.click(engine, Primary, 0)?;
        self.click(l("选择目标连接"), Primary, 0)?;
        let label = format!("{}   ·   {}  ", dst.name, dst.target());
        self.click(&label, Primary, 0)?;
        self.until("destination list", |s| {
            s.app
                .studio
                .dialog
                .as_ref()
                .is_some_and(|d| d.plan.destination.is_some() && !d.transfer.looking_up())
        })?;
        self.click(l("选择数据库"), Primary, 0)?;
        self.click(&dst.database, Primary, 0)?;
        self.snap("migration")?;
        let picked = self
            .app
            .studio
            .dialog
            .as_ref()
            .and_then(|d| d.plan.destination.as_ref())
            .ok_or("destination")?;
        assert!(picked.same_target(&dst));
        self.click(l("预检"), Primary, 0)?;
        self.until("preflight", |s| {
            s.app
                .studio
                .dialog
                .as_ref()
                .is_some_and(|d| d.plan.mapping.is_some())
        })?;
        self.snap("review")?;
        self.click(l("输入目标库名确认"), Primary, 0)?;
        self.frame(vec![egui::Event::Text(dst.database.clone())], None)?;
        assert_eq!(
            self.app
                .studio
                .dialog
                .as_ref()
                .ok_or("approval")?
                .transfer
                .confirm,
            dst.database
        );
        self.click(l(Action::Migrate.title()), Primary, 0)?;
        self.until("migration", |s| s.app.studio.dialog.is_none())?;
        let mut link = self
            .app
            .runtime
            .block_on(adapter::sql_link(&dst, &dst.password()?))?;
        let page = self.app.runtime.block_on(link.list(0, None, false, ""))?;
        assert_eq!(page.tables.len(), 1);
        let table = &page.tables[0];
        assert_eq!(table.name, "visits");
        let object = Object::new(Kind::View, &table.schema, &table.name);
        let sql = format!(
            "SELECT * FROM {} ORDER BY 1",
            object.qualified(dst.driver != "mysql")?
        );
        use sqlx::Row as _;
        let values = self.app.runtime.block_on(async {
            match &mut link {
                Link::My(c) => Ok::<_, Box<dyn std::error::Error>>(
                    sqlx::query(sqlx::AssertSqlSafe(sql))
                        .fetch_all(c)
                        .await?
                        .into_iter()
                        .map(|r| r.try_get::<String, _>(1))
                        .collect::<Result<Vec<_>, _>>()?,
                ),
                Link::Pg(c) => Ok(sqlx::query(sqlx::AssertSqlSafe(sql))
                    .fetch_all(c)
                    .await?
                    .into_iter()
                    .map(|r| r.try_get::<String, _>(1))
                    .collect::<Result<Vec<_>, _>>()?),
                Link::Dm(c) => Ok(c
                    .rows(&sql, &[])
                    .await?
                    .into_iter()
                    .filter_map(|r| r[1].clone())
                    .collect()),
            }
        })?;
        assert_eq!(values, ["Autumn", "Spring"]);
        eprintln!("verified {} to {} 2 rows", self.p.driver, dst.driver);
        Ok(())
    }
    fn interactions(&mut self) -> Check {
        let name = self.p.database.clone();
        self.copied(&name, &name, -1)?;
        if self.p.driver == "postgres" {
            self.copied("public", "public", -1)?;
            self.click("public", Primary, -1)?;
        }
        self.wait("visits", true)?;
        self.until("visits in tree", |s| {
            s.labels
                .iter()
                .any(|(label, pos)| label == "visits" && pos.x < SIDE)
        })?;
        self.copied("visits", "visits", -1)?;
        self.copied("visits", "visits", 1)?;
        self.click("visits", Secondary, 1)?;
        self.snap("catalog-menu")?;
        for absent in ["新增行", "编辑表结构", "清空表数据", "删除表", "导入数据"]
        {
            assert!(!self.labels.iter().any(|(s, _)| s == l(absent)));
        }
        self.click(l("复制名称"), Primary, 0)?;
        self.click("visits", Primary, 1)?;
        let opened = Instant::now();
        self.wait("Autumn", true)?;
        eprintln!("open-table-ms {}", opened.elapsed().as_millis());
        self.snap("table")?;
        let view = self.app.databases[&self.p.id]
            .preview
            .as_ref()
            .ok_or("preview")?;
        assert_eq!(view.rows.len(), 2);
        assert_eq!(view.pk, [0]);
        let title = view.info[1].as_ref().ok_or("missing column info")?;
        assert!(matches!(title.key, Some(crate::catalog::KeyKind::Index)));
        assert_eq!(title.comment, "Season title");
        assert!(title.declaration.contains("64"));
        assert!(
            title
                .default
                .as_deref()
                .is_some_and(|s| s.contains("Spring"))
        );
        self.copied_ddl("visits", "复制表结构 SQL", "CREATE TABLE")?;
        assert!(self.copies[0].contains("Season title"));
        self.export()?;
        self.menu("visits", "查看表结构", -1)?;
        self.wait("title", true)?;
        self.snap("fields")?;
        self.click("索引", Primary, 1)?;
        self.wait("title_idx", true)?;
        self.snap("index")?;
        self.click("外键", Primary, 1)?;
        self.wait("暂无外键", true)?;
        self.click("触发器", Primary, 1)?;
        self.wait("暂无可见触发器", true)?;
        self.click("高级", Primary, 1)?;
        self.wait("CREATE TABLE", true)?;
        self.snap("ddl")?;
        self.click(l("视图"), Primary, -1)?;
        self.copied("season_view", "season_view", -1)?;
        self.click("season_view", Primary, -1)?;
        self.wait("Autumn", true)?;
        self.snap("view")?;
        let key = self.app.queries.active.ok_or("view")?;
        let result = self.app.queries.open[&key]
            .result
            .as_ref()
            .ok_or("view results")?;
        assert_eq!(result.rows.len(), 1);
        let header = result.columns[1].0.clone();
        assert!(header.eq_ignore_ascii_case("title"));
        self.copies.clear();
        self.menu(&header, "复制字段名", 1)?;
        assert_eq!(self.copies, [header]);
        self.copied_ddl("season_view", "复制 SQL", "VIEW")?;
        self.click(l("定义"), Primary, 1)?;
        self.wait("season_view", true)?;
        self.snap("view-definition")?;
        self.click(l("存储过程 / 函数"), Primary, -1)?;
        self.wait("season_fn", false)?;
        for (label, kind) in [("season_fn", "FUNCTION"), ("season_proc", "PROCEDURE")] {
            self.copied(label, label, -1)?;
            self.copied_ddl(label, "复制 SQL", kind)?;
            self.click(label, Primary, -1)?;
            self.wait(kind, true)?;
            self.snap(label)?;
        }
        self.transfers()?;
        let driver = &self.p.driver;
        eprintln!(
            "{driver} {} clicks, {} frames",
            self.steps.len(),
            self.ticks
        );
        std::fs::write(
            self.root.join("clicks.json"),
            serde_json::to_vec_pretty(&self.steps)?,
        )?;
        Ok(())
    }
}
#[test]
#[ignore = "requires a fresh disposable SQL server and FDSHELL_SQL_UI_DIR"]
fn live_catalog_workflow() -> Check {
    let driver = std::env::var("FDSHELL_SQL_FIXTURE")?;
    let mut p = if std::env::var("FDSHELL_SQL_UI_LOOPBACK").as_deref() == Ok("1") {
        crate::catalog::loopback_profile(&driver)?
    } else {
        fixture(&driver, "LOOP_PORT")?
    };
    let root =
        PathBuf::from(std::env::var_os("FDSHELL_SQL_UI_DIR").ok_or("output")?).join(&p.driver);
    std::fs::create_dir_all(&root)?;
    let rt = tokio::runtime::Runtime::new()?;
    rt.block_on(seed(&mut p))?;
    rt.block_on(crate::catalog::verify_paging(&p))?;
    let mut lab = Lab::new(rt, p, root)?;
    let b = &lab.app.databases[&lab.p.id];
    assert!(b.page.tables.iter().any(|t| t.name == "visits" && t.base));
    assert!(
        b.page
            .tables
            .iter()
            .any(|t| t.name == "season_view" && !t.base)
    );
    let name = lab.p.database.clone();
    if lab.p.driver != "mysql" {
        for (label, shot) in [
            ("新建表空间", "create-space"),
            ("重命名表空间", "rename-space"),
            ("新建模式", "new-schema"),
        ] {
            lab.menu(&name, label, -1)?;
            lab.snap(shot)?;
            lab.click(l("取消"), Primary, 0)?;
        }
    }
    if lab.p.driver == "postgres" {
        lab.menu("public", "重命名模式", -1)?;
        lab.snap("rename-schema")?;
        lab.click(l("取消"), Primary, 0)?;
    }
    let mut profile = lab.p.clone();
    profile.protect = true;
    let root = lab.root.clone();
    drop(lab);
    Lab::new(tokio::runtime::Runtime::new()?, profile, root)?.interactions()
}

#[test]
#[ignore = "requires isolated page_sample ids 1..=9000 (MySQL), 1..=300000 (PostgreSQL) or disposable DM8"]
fn live_seek() -> Check {
    let mut p = fixture(&std::env::var("FDSHELL_SQL_FIXTURE")?, "LOOP_PORT")?;
    let pages = match p.driver.as_str() {
        "postgres" => 1000,
        "mysql" => 30,
        "dm" => {
            tokio::runtime::Runtime::new()?.block_on(async {
                seed(&mut p).await?;
                let Link::Dm(mut c) = adapter::sql_link(&p, &p.password()?).await? else {return Err("fixture".into());};
                let t=Object::new(Kind::View,&p.database,"page_sample").qualified(true)?;
                c.exec(&format!("CREATE TABLE {t} (id INT PRIMARY KEY, title VARCHAR(64))"),&[]).await?;
                c.exec(&format!("INSERT INTO {t} SELECT LEVEL, 'value-' || CAST(LEVEL AS VARCHAR(10)) FROM DUAL CONNECT BY LEVEL <= 9000"),&[]).await?;
                Ok::<(),Box<dyn std::error::Error>>(())
            })?;
            30
        }
        _ => return Err("unsupported fixture".into()),
    };
    let root =
        PathBuf::from(std::env::var_os("FDSHELL_SQL_UI_DIR").ok_or("output")?).join(&p.driver);
    std::fs::create_dir_all(&root)?;
    p.protect = true;
    let mut lab = Lab::new(tokio::runtime::Runtime::new()?, p, root)?;
    lab.wait("page_sample", true)?;
    lab.click("page_sample", Secondary, 1)?;
    lab.click(l("打开"), Primary, 0)?;
    lab.wait("value-1", true)?;
    lab.snap("first")?;
    lab.wait(&format!("/ {pages}"), true)?;
    lab.snap("count")?;
    let mut page = 1;
    for dest in [pages, pages / 2, 1] {
        lab.click(&page.to_string(), Primary, 1)?;
        lab.frame(vec![egui::Event::Text(dest.to_string())], None)?;
        if page == 1 {
            lab.snap("jump")?;
        }
        let start = Instant::now();
        lab.enter_page()?;
        // "value-1" is also a substring of rows on page 500.
        let target = format!("value-{}", (dest - 1) * 300 + 1);
        while !lab
            .labels
            .iter()
            .any(|(s, pos)| s == &target && pos.x > SIDE)
        {
            if start.elapsed() > Duration::from_secs(15) {
                return Err("page timeout".into());
            }
            std::thread::sleep(Duration::from_millis(5));
            lab.frame(vec![], None)?;
        }
        let v = lab.app.databases[&lab.p.id]
            .preview
            .as_ref()
            .ok_or("preview")?;
        assert_eq!(v.index, dest - 1);
        assert_eq!(v.rows[0][0], ((dest - 1) * 300 + 1).to_string());
        assert_eq!(v.rows.len(), 300);
        assert_eq!(v.more, dest < pages);
        eprintln!(
            "{} page {} including UI frames {:?}",
            lab.p.driver,
            dest,
            start.elapsed()
        );
        lab.snap(&format!("page-{dest}"))?;
        page = dest;
    }
    Ok(())
}

#[test]
#[ignore = "requires 205 zseekNNN tables in a disposable seeded database, with 205 additional visible databases for MySQL"]
fn live_list_seek() -> Check {
    let mut p = fixture(&std::env::var("FDSHELL_SQL_FIXTURE")?, "LOOP_PORT")?;
    let rt = tokio::runtime::Runtime::new()?;
    let root =
        PathBuf::from(std::env::var_os("FDSHELL_SQL_UI_DIR").ok_or("output")?).join(&p.driver);
    std::fs::create_dir_all(&root)?;
    p.protect = true;
    if p.driver == "mysql" {
        rt.block_on(async {
            use crate::catalog::directory::Cursor;
            let get = |cursor: Cursor| async {
                cursor
                    .fetch(adapter::sql_link(&p, &p.password()?).await?)
                    .await
            };
            let second = get(Cursor::jump(1)).await?;
            assert!(!second.more && second.index == 1);
            let first = get(second.step(true).ok_or("previous")?).await?;
            assert!(first.more && first.index == 0);
            assert_eq!(
                get(first.step(false).ok_or("next")?).await?.rows,
                second.rows
            );
            let empty = get(Cursor::jump(3)).await?;
            assert!(empty.rows.is_empty() && empty.index == 3 && !empty.more);
            assert_eq!(get(empty.step(true).ok_or("back")?).await?.index, 2);
            Check::Ok(())
        })?;
    }
    let mut lab = Lab::new(rt, p, root)?;
    lab.wait("/ ≥2", true)?;
    lab.click("1", Primary, 1)?;
    lab.frame(vec![egui::Event::Text("3".into())], None)?;
    lab.enter_page()?;
    lab.wait("/ 3", true)?;
    assert_eq!(
        lab.app.databases[&lab.p.id]
            .page
            .tables
            .last()
            .ok_or("last")?
            .name,
        "zseek205"
    );
    lab.snap("list-last")?;
    lab.click("3", Primary, 1)?;
    lab.frame(vec![egui::Event::Text("1".into())], None)?;
    lab.enter_page()?;
    lab.wait("visits", true)?;
    assert_eq!(lab.app.databases[&lab.p.id].page.index, 0);
    lab.snap("list-first")?;
    Ok(())
}

#[test]
#[ignore = "isolated PostgreSQL page_heavy fixture with 100000003 rows and gapped primary key"]
fn live_heavy_ui_seek() -> Check {
    let mut p = fixture("postgres", "LOOP_PORT")?;
    p.protect = true;
    let root = PathBuf::from(std::env::var_os("FDSHELL_SQL_UI_DIR").ok_or("output")?).join("heavy");
    std::fs::create_dir_all(&root)?;
    let mut lab = Lab::new(tokio::runtime::Runtime::new()?, p, root)?;
    lab.wait("page_heavy", true)?;
    lab.click("page_heavy", Secondary, 1)?;
    lab.click(l("打开"), Primary, 0)?;
    lab.wait("1–300", true)?;
    let start = Instant::now();
    lab.snap("initial")?;
    // The counter uses a different read-only connection. Move to page two
    // while it runs, then exercise a sparse seek and a partial last page.
    for (src, dest) in [(1, 2), (2, 166667), (166667, 333334), (333334, 1)] {
        lab.click(&src.to_string(), Primary, 1)?;
        lab.frame(vec![egui::Event::Text(dest.to_string())], None)?;
        let before = Instant::now();
        lab.enter_page()?;
        loop {
            lab.frame(vec![], None)?;
            if let Some(page) = &lab.app.databases[&lab.p.id].preview
                && page.index == dest - 1
            {
                assert_eq!(page.rows[0][0], ((dest - 1) * 600 + 3).to_string());
                assert_eq!(page.rows.len(), if dest == 333334 { 103 } else { 300 });
                break;
            }
            if before.elapsed() > Duration::from_secs(25) {
                return Err("heavy timeout".into());
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        eprintln!("UI page {dest} {:?}", before.elapsed());
        lab.snap(&format!("page-{dest}"))?;
        if dest == 2 {
            lab.wait("/ 333334", true)?;
            eprintln!("UI exact count after {:?}", start.elapsed());
        }
    }
    Ok(())
}

/// Switch with the editor picker, execute a diagnostic after each selection,
/// and verify the database returned by the server, not just the picker text.
#[test]
#[ignore = "requires disposable fd35 loopback servers and FDSHELL_SQL_UI_DIR"]
fn live_editor_switches() -> Check {
    let driver = std::env::var("FDSHELL_SQL_FIXTURE")?;
    let root = PathBuf::from(std::env::var_os("FDSHELL_SQL_UI_DIR").ok_or("output")?).join(&driver);
    std::fs::create_dir_all(&root)?;
    let mut p = crate::catalog::loopback_profile(&driver)?;
    p.protect = true;
    let rt = tokio::runtime::Runtime::new()?;
    let mut scope = p.clone();
    scope.database.clear();
    let Report::Databases(page) =
        rt.block_on(adapter::run(&scope, &p.password()?, false, String::new()))?
    else {
        return Err("directory".into());
    };
    let mut lab = Lab::new(rt, p.clone(), root)?;
    lab.app.db_lists.insert(p.id, page);
    lab.app.new_query(p.id, None, true);
    let key = lab.app.queries.active.ok_or("query")?;
    let (sql, targets): (&str, &[&str]) = match driver.as_str() {
        "mysql" => (
            "SELECT DATABASE() AS db",
            &["information_schema", &p.database],
        ),
        "postgres" => (
            "SELECT current_database() AS db",
            &["postgres", &p.database],
        ),
        "dm" => (
            "SELECT SF_GET_SCHEMA_NAME_BY_ID(CURRENT_SCHID()) AS db FROM DUAL",
            &["CTISYS", "SYS", "CTISYS", &p.database],
        ),
        _ => return Err("driver".into()),
    };
    lab.app.queries.open.get_mut(&key).ok_or("editor")?.doc.text = sql.into();
    let mut expected = p.clone();
    for (i, &target) in targets.iter().enumerate() {
        lab.click(&expected.database, Primary, 2)?;
        if i == 0 {
            lab.snap("switch-picker")?;
        }
        let start = Instant::now();
        lab.click(target, Primary, 1)?;
        target.clone_into(&mut expected.database);
        lab.until("switch", |s| {
            s.app.queries.open[&key].doc.matches(&expected)
        })?;
        assert!(lab.app.queries.open[&key].result.is_none());
        lab.click(&format!("▶  {}", l("执行全部")), Primary, 1)?;
        lab.until("diagnostic", |s| s.app.queries.open[&key].result.is_some())?;
        let data = lab.app.queries.open[&key].result.as_ref().ok_or("result")?;
        assert_eq!(data.rows.len(), 1);
        assert_eq!(data.rows[0][0], target);
        eprintln!(
            "{driver} switch + diagnostic {target} elapsed={:?}",
            start.elapsed()
        );
        lab.snap(&format!("switch-result-{i}"))?;
    }
    Ok(())
}
