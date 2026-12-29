//! Match a 1240 × 760 desktop with navigation before the terminal.
use super::*;

fn render(s: &mut Session, events: Vec<Event>) -> egui::FullOutput {
    let raw = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            vec2(1240., 760.),
        )),
        events,
        ..Default::default()
    };
    s.ctx.run(raw, |ctx| {
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE)
            .show(ctx, |ui| {
                let bounds = egui::Rect::from_min_max(pos2(282., 44.), pos2(1240., 760.));
                let mut work = ui.new_child(egui::UiBuilder::new().max_rect(bounds));
                work.set_clip_rect(bounds);
                work.spacing_mut().item_spacing = vec2(10., 6.);
                work.add_enabled_ui(true, |ui| s.desktop.ssh_workspace(ui, s.profile.clone()));
            });
    })
}

fn open() -> std::io::Result<Session> {
    let mut s = Session::closed(false)?;
    s.desktop
        .terminals
        .get_mut(&11)
        .ok_or_else(|| std::io::Error::other("terminal"))?
        .simulate_interactive(s.profile.clone());
    for _ in 0..3 {
        render(&mut s, vec![]);
    }
    Ok(s)
}

#[test]
fn startup_tab_switch_and_minimize_keep_the_last_usable_grid() -> crate::ui::ops_lab::TestResult {
    let mut s = Session::closed(false)?;
    s.desktop.connect_terminal(&s.ctx, s.profile.clone());
    assert!(s.status() == Status::Connecting);
    let mut grid = s.desktop.terminals[&11].watch_grid();
    let frame = |s: &mut Session, size: egui::Vec2, minimized: bool| {
        let mut raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
            ..Default::default()
        };
        if let Some(v) = raw.viewports.get_mut(&egui::ViewportId::ROOT) {
            v.minimized = Some(minimized);
        }
        let _ = s.ctx.run(raw, |ctx| {
            egui::CentralPanel::default()
                .show(ctx, |ui| s.desktop.ssh_workspace(ui, s.profile.clone()));
        });
    };
    frame(&mut s, vec2(48., 680.), false);
    assert_eq!(*grid.borrow(), (24, 80));
    frame(&mut s, vec2(1100., 680.), false);
    assert!(grid.has_changed()?);
    s.desktop
        .terminals
        .get_mut(&11)
        .ok_or("terminal")?
        .simulate_interactive(s.profile.clone());
    frame(&mut s, vec2(1100., 680.), false);
    let live = *grid.borrow_and_update();
    frame(&mut s, vec2(48., 680.), false);
    frame(&mut s, vec2(1000., 500.), true);
    assert!(!grid.has_changed()?);
    s.desktop.terminals[&11].set_visible(false);
    frame(&mut s, vec2(980., 620.), false);
    assert!(!grid.has_changed()?);
    s.desktop.terminals[&11].set_visible(true);
    frame(&mut s, vec2(980., 620.), false);
    let restored = *grid.borrow_and_update();
    assert!(restored.0 < live.0 && restored.1 < live.1 && restored.1 > 20);
    s.desktop
        .terminals
        .get_mut(&11)
        .ok_or("terminal")?
        .zoom
        .step(19.);
    frame(&mut s, vec2(620., 620.), false);
    let zoomed = *grid.borrow_and_update();
    assert!(zoomed.1 >= 8 && zoomed.1 < restored.1);
    Ok(())
}

#[test]
fn splitter_accepts_batched_pointer_events() -> std::io::Result<()> {
    for (x, y, end, release) in [
        (952., 381., 774., false),
        (953., 440., 827., false),
        (954., 276., 920., true),
    ] {
        let mut s = open()?;
        let button = |x, pressed| Event::PointerButton {
            pos: pos2(x, y),
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        render(&mut s, vec![Event::PointerMoved(pos2(511., 225.))]);
        let mut batch = vec![
            Event::PointerMoved(pos2(x, y)),
            button(x, true),
            Event::PointerMoved(pos2(x - 12., y)),
        ];
        if release {
            batch.extend([Event::PointerMoved(pos2(end, y)), button(end, false)]);
        }
        render(&mut s, batch);
        if !release {
            render(&mut s, vec![Event::PointerMoved(pos2(end, y))]);
            render(&mut s, vec![button(end, false)]);
        }
        render(&mut s, vec![]);
        let terminal = &s.desktop.terminals[&11];
        eprintln!(
            "batch x={x} width={} selection={:?}",
            s.desktop.layout.files, terminal.view.selection
        );
        assert_eq!(s.desktop.layout.files, (1240. - end).min(450.));
        assert!(terminal.view.selection.is_none());
        assert!(!terminal.view.tools);
    }
    Ok(())
}

#[test]
fn drag_file_splitter_from_both_sides() -> std::io::Result<()> {
    for x in [950., 952., 953.] {
        let mut s = open()?;
        let y = 350.;
        let event = |x, pressed| Event::PointerButton {
            pos: pos2(x, y),
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        let mut widths = vec![];
        let grid = s.desktop.terminals[&11].watch_grid();
        let before = grid.borrow().1;
        let start = s.desktop.layout.files;
        let hover = render(&mut s, vec![Event::PointerMoved(pos2(x, y))])
            .platform_output
            .cursor_icon;
        render(&mut s, vec![event(x, true)]);
        for delta in [10., 60., 120., 185., 200.] {
            render(&mut s, vec![Event::PointerMoved(pos2(x - delta, y))]);
            widths.push(s.desktop.layout.files);
        }
        render(&mut s, vec![event(x - 200., false)]);
        render(&mut s, vec![]);
        eprintln!(
            "split x={x} cursor={hover:?} start={start} widths={widths:?} end={}",
            s.desktop.layout.files
        );
        assert_eq!(start, 288.);
        assert_eq!(hover, egui::CursorIcon::ResizeHorizontal);
        assert_eq!(s.desktop.layout.files, 450.);
        let narrow = grid.borrow().1;
        assert!(narrow < before && narrow > 20);
        render(&mut s, vec![Event::PointerMoved(pos2(790., y))]);
        render(&mut s, vec![event(790., true)]);
        for x in [800., 900., 1050.] {
            render(&mut s, vec![Event::PointerMoved(pos2(x, y))]);
        }
        render(&mut s, vec![event(1050., false)]);
        assert_eq!(s.desktop.layout.files, crate::ui::theme::FILES_MIN);
        assert!(grid.borrow().1 > narrow);
        let terminal = render(&mut s, vec![Event::PointerMoved(pos2(980., y))]);
        assert_eq!(terminal.platform_output.cursor_icon, egui::CursorIcon::Text);
    }
    Ok(())
}
