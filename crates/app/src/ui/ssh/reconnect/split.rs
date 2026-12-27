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
        render(&mut s, vec![Event::PointerMoved(pos2(790., y))]);
        render(&mut s, vec![event(790., true)]);
        for x in [800., 900., 1050.] {
            render(&mut s, vec![Event::PointerMoved(pos2(x, y))]);
        }
        render(&mut s, vec![event(1050., false)]);
        assert_eq!(s.desktop.layout.files, crate::ui::theme::FILES_MIN);
        let terminal = render(&mut s, vec![Event::PointerMoved(pos2(980., y))]);
        assert_eq!(terminal.platform_output.cursor_icon, egui::CursorIcon::Text);
    }
    Ok(())
}
