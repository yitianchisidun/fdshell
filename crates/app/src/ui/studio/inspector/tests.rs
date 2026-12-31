use super::*;
use crate::ui::{ops_lab::frame, test_frame::Capture};
use egui::{Event, PointerButton, Pos2, Rect, pos2};
type Result<T = ()> = std::result::Result<T, Box<dyn std::error::Error>>;

struct Grid {
    app: Desktop,
    ctx: Context,
    id: u64,
    capture: Option<Capture>,
    visible: bool,
    request: bool,
    result: bool,
}

impl Grid {
    fn paint(&mut self, events: Vec<Event>, shot: &str) -> Result<egui::FullOutput> {
        let out = frame(&self.ctx, events, |ui| {
            let id = egui::Id::new("lab-grid");
            if self.visible {
                let pass = ui.ctx().cumulative_pass_nr();
                ui.data_mut(|m| m.insert_temp(id, pass));
                let anchor = Rect::from_min_size(pos2(180., 110.), vec2(170., 30.));
                ui.painter().text(
                    anchor.center(),
                    egui::Align2::CENTER_CENTER,
                    "req_param",
                    egui::FontId::monospace(14.),
                    ui.visuals().text_color(),
                );
                if std::mem::take(&mut self.request) {
                    if self.result {
                        inspect_result(ui, &Preview::fixture(), 0, 1, Some((id, anchor)));
                    } else {
                        inspect(
                            ui,
                            self.id,
                            0,
                            1,
                            "req_param",
                            "varchar",
                            Some((id, anchor)),
                        );
                    }
                }
            }
            self.app.inspect_ui(ui.ctx());
        });
        if let Some(cap) = &mut self.capture {
            let path = std::env::var_os("FDSHELL_INSPECTOR_SHOTS")
                .map(std::path::PathBuf::from)
                .filter(|_| !shot.is_empty())
                .map(|dir| dir.join(format!("{shot}.png")));
            cap.push(&self.ctx, &out, path.as_deref())?;
        }
        Ok(out)
    }
    fn open(&mut self) -> Result {
        self.visible = true;
        self.request = true;
        for _ in 0..120 {
            self.paint(vec![], "")?;
            if self
                .app
                .studio
                .detail
                .as_ref()
                .is_some_and(|d| d.loading.is_none())
            {
                self.paint(vec![], "")?;
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(3));
        }
        Err("popover unavailable".into())
    }
    fn click(&mut self, pos: Pos2) -> Result {
        self.paint(vec![Event::PointerMoved(pos)], "")?;
        for pressed in [true, false] {
            self.paint(
                vec![Event::PointerButton {
                    pos,
                    pressed,
                    button: PointerButton::Primary,
                    modifiers: Default::default(),
                }],
                "",
            )?;
        }
        self.paint(vec![], "")?;
        Ok(())
    }
    fn button(&mut self, label: &str) -> Result {
        let pos = self
            .paint(vec![], "")?
            .shapes
            .iter()
            .rev()
            .find_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.text() == label => {
                    Some(t.pos + t.galley.size() * 0.5)
                }
                _ => None,
            })
            .ok_or_else(|| format!("control missing: {label}"))?;
        self.click(pos)
    }
}

fn sample(null: bool) -> Result<Grid> {
    let ctx = crate::ui::ops_lab::scene();
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()?;
    let mut app = Desktop::from_book(rt, &ctx, None, Default::default(), String::new());
    let capture = if std::env::var_os("FDSHELL_INSPECTOR_SHOTS").is_some() {
        Some(Capture::new(&app.runtime, &ctx)?)
    } else {
        None
    };
    let mut p = Profile::new("postgres");
    p.id = 87;
    p.protect = false;
    app.selected = Some(p.id);
    let mut b = Browser::from_page(
        crate::catalog::List {
            tables: vec![],
            stats: vec![],
            index: 0,
            more: false,
        },
        None,
        &p,
        0,
    );
    let mut v = Preview::fixture();
    v.columns[1] = ("req_param".into(), "varchar".into());
    v.nulls[0][1] = null;
    v.rows[0][1] = if null {
        "NULL".into()
    } else {
        r#"{"key":"demo","items":[1,2]}"#.into()
    };
    b.display_fixture(v);
    app.databases.insert(p.id, Box::new(b));
    Ok(Grid {
        app,
        ctx,
        id: p.id,
        capture,
        visible: true,
        request: false,
        result: false,
    })
}

#[test]
fn null_can_be_edited_from_the_blank_field_without_unchecking_it() -> Result {
    let mut g = sample(true)?;
    g.open()?;
    let out = g.paint(vec![], "null")?;
    let d = g.app.studio.detail.as_ref().ok_or("editor")?;
    assert!(d.null && d.text.is_empty() && !d.dirty && d.editable);
    assert!(d.nullable);
    let tab = out
        .shapes
        .iter()
        .find_map(|s| match &s.shape {
            egui::Shape::Text(t) if t.galley.text() == "JSON" => Some(t.pos),
            _ => None,
        })
        .ok_or("field format")?;
    // The entire visible field, not only its first line, accepts a click.
    g.click(tab + vec2(0., 108.))?;
    let d = g.app.studio.detail.as_ref().ok_or("focused")?;
    assert!(d.null && !d.dirty);
    g.paint(vec![Event::Text("NULL".into())], "")?;
    g.paint(vec![], "literal")?;
    let d = g.app.studio.detail.as_ref().ok_or("typed")?;
    assert!(!d.null && d.dirty && d.typed);
    assert_eq!(d.text, "NULL");
    assert!(!g.app.databases[&g.id].dirty());
    g.button(l("应用"))?;
    let e = g.app.databases[&g.id].editor.as_ref().ok_or("draft")?;
    assert_eq!(e.pending_cell(0, 1), Some(Some("NULL")));
    Ok(())
}

#[test]
fn formatted_value_closes_and_manual_notes_stay_with_their_table() -> Result {
    let mut g = sample(false)?;
    g.open()?;
    g.button("JSON")?;
    g.button(l("格式化"))?;
    let d = g.app.studio.detail.as_ref().ok_or("formatted")?;
    assert!(d.text.contains('\n') && d.dirty && !d.typed && d.editable);
    g.paint(vec![], "format")?;
    g.click(pos2(1000., 600.))?;
    assert!(g.app.studio.detail.is_none());
    assert!(g.app.databases[&g.id].scratch.cells.is_empty());
    g.paint(vec![], "outside")?;
    g.open()?;
    let d = g.app.studio.detail.as_mut().ok_or("editor")?;
    d.text = "manual".into();
    d.typed = true;
    d.dirty = true;
    g.visible = false;
    g.paint(vec![], "switched")?;
    assert!(g.app.studio.detail.is_none());
    assert!(!g.app.databases[&g.id].dirty());
    g.open()?;
    assert_eq!(g.app.studio.detail.as_ref().ok_or("reopen")?.text, "manual");
    g.paint(vec![], "restored")?;
    g.button(l("取消"))?;
    assert!(g.app.studio.detail.is_none());
    assert!(g.app.databases[&g.id].scratch.cells.is_empty());
    g.result = true;
    g.open()?;
    g.visible = false;
    g.paint(vec![], "")?;
    assert!(g.app.studio.detail.is_none());
    Ok(())
}
