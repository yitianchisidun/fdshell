use super::*;
use crate::catalog::{List, directory::Page};

#[test]
fn temporary_login_is_scoped_to_desktop_connection() -> Result<(), &'static str> {
    for driver in ["postgres", "mysql", "dm"] {
        let mut p = Profile::new(driver);
        p.id = 7;
        p.host = "127.0.0.1".into();
        p.user = "synthetic".into();
        let mut login = p.clone();
        login.set_password("fixture")?;
        let page = Page {
            handoff: None,
            login: Some(Box::new(login)),
            rows: vec![],
            index: 0,
            more: false,
            filter: String::new(),
            visible: true,
        };
        p.database = "one".into();
        let mut tree = Browser::from_page(
            List {
                tables: vec![],
                stats: vec![],
                index: 0,
                more: false,
            },
            None,
            &p,
            0,
        );
        tree.resume_login(&session_target(&p, None, Some(&page)));
        assert!(!tree.target().has_password() && tree.target().same_target(&p));
        assert_eq!(tree.authenticated().password()?.as_str(), "fixture");
        p.database = "two".into();
        let scoped = session_target(&p, Some(&tree), None);
        assert_eq!(scoped.password()?.as_str(), "fixture");
        assert_eq!(scoped.database, "two");
        for change in 0..6 {
            let mut other = p.clone();
            match change {
                0 => other.id += 1,
                1 => other.host = "localhost".into(),
                2 => other.port += 1,
                3 => other.user.push('2'),
                4 => other.tls = !other.tls,
                _ => other.driver = "redis".into(),
            }
            assert!(!session_target(&other, Some(&tree), Some(&page)).has_password());
        }
    }
    Ok(())
}

#[test]
#[ignore = "isolated PostgreSQL fixture on 127.0.0.1:25432"]
fn postgres_directory_and_inactive_tree_reuse_temporary_login() -> Result<(), &'static str> {
    use std::time::{Duration, Instant};
    let ctx = egui::Context::default();
    let rt = tokio::runtime::Runtime::new().map_err(|_| "runtime")?;
    let mut p = crate::catalog::loopback_profile("postgres")?;
    let pass = p.password()?;
    p.set_password("")?;
    p.database.clear();
    let crate::adapter::Report::Databases(dir) = rt.block_on(crate::adapter::list_databases(
        &p,
        &pass,
        Default::default(),
    ))?
    else {
        return Err("directory");
    };
    let mut app = Desktop::from_book(rt, &ctx, None, Default::default(), String::new());
    app.selected = Some(p.id);
    app.book.profiles.push(p.clone());
    app.db_lists.insert(p.id, dir);
    for db in ["fd35", "postgres", "fd35"] {
        p.database = db.into();
        let key = (p.id, db.to_owned());
        if !app.studio.trees.contains_key(&key) {
            let mut job = load(&mut app, &ctx, p.clone());
            let start = Instant::now();
            let tree = loop {
                if let Some(result) = job.poll() {
                    break result?;
                }
                if start.elapsed() > Duration::from_secs(20) {
                    return Err("tree timeout");
                }
                std::thread::sleep(Duration::from_millis(5));
            };
            app.studio.trees.insert(key.clone(), tree);
        }
        app.studio_event(
            &ctx,
            Event {
                key,
                table: None,
                intent: Intent::Activate(false),
            },
        );
        let b = app.databases.get(&p.id).ok_or("database not active")?;
        assert!(b.target().same_target(&p));
        assert!(b.authenticated().password()?.as_str() == pass.as_str());
        assert!(!app.profile(p.id).ok_or("profile")?.has_password());
    }
    Ok(())
}
