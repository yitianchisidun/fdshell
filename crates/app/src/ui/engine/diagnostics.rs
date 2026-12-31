use super::*;
pub(super) fn bucket(s: &str) -> usize {
    match s {
        "running" => 1,
        "paused" => 2,
        "exited" | "created" => 3,
        _ => 4,
    }
}
pub(super) fn status(s: &str) -> &str {
    match s {
        "running" => l("运行中"),
        "paused" => l("已暂停"),
        "exited" => l("已退出"),
        "created" => l("已创建"),
        "dead" => l("异常"),
        "restarting" => l("重启中"),
        "removing" => l("移除中"),
        _ => s,
    }
}
pub(super) fn counts(rows: &[Item]) -> [usize; 5] {
    let mut counts = [rows.len(), 0, 0, 0, 0];
    for r in rows {
        counts[bucket(&r.kind)] += 1;
    }
    counts
}
pub(super) fn overview(ui: &mut Ui, counts: &[usize; 5], current: &mut usize) {
    let pal = theme::colors(ui);
    let labels = [l("全部"), l("运行中"), l("已暂停"), l("未运行"), l("其他")];
    let colors = [pal.heading, pal.success, pal.warn, pal.muted, pal.failure];
    let n = if counts[4] == 0 && *current != 4 {
        4
    } else {
        5
    };
    Frame::NONE
        .inner_margin(Margin::symmetric(10, 6))
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.x = 4.;
            ui.columns(n, |cols| {
                for (i, col) in cols.iter_mut().enumerate() {
                    let (rect, hit) = col.allocate_exact_size(
                        vec2(col.available_width(), 54.),
                        egui::Sense::click(),
                    );
                    let selected = *current == i;
                    let painter = col.painter();
                    theme::tile(col, rect, &hit, selected);
                    painter.text(
                        egui::pos2(rect.center().x, rect.top() + 16.),
                        egui::Align2::CENTER_CENTER,
                        counts[i],
                        egui::FontId::proportional(17.),
                        colors[i],
                    );
                    painter.text(
                        egui::pos2(rect.center().x, rect.top() + 38.),
                        egui::Align2::CENTER_CENTER,
                        labels[i],
                        egui::FontId::proportional(12.),
                        pal.heading,
                    );
                    if selected {
                        painter.hline(
                            rect.shrink(6.).x_range(),
                            rect.bottom() - 1.,
                            egui::Stroke::new(2_f32, pal.indicator),
                        );
                    }
                    hit.widget_info(|| {
                        egui::WidgetInfo::selected(
                            egui::WidgetType::SelectableLabel,
                            col.is_enabled(),
                            selected,
                            labels[i],
                        )
                    });
                    if hit
                        .on_hover_cursor(egui::CursorIcon::PointingHand)
                        .clicked()
                    {
                        *current = i;
                    }
                }
            });
        });
}
#[derive(Default)]
pub(super) struct Logs {
    pub(super) held: bool,
    latest: bool,
    query: String,
    issues: bool,
    context: bool,
    matches: crate::search::Rows<(bool, bool)>,
    lines: Vec<(std::ops::Range<usize>, bool)>,
}
pub(super) fn issue(s: &str) -> bool {
    [
        "error",
        "fatal",
        "panic",
        "warn",
        "exception",
        "failed",
        "错误",
        "警告",
    ]
    .iter()
    .any(|k| s.contains(k))
}
impl Logs {
    pub(super) fn invalidate(&mut self) {
        self.matches = Default::default();
        self.lines.clear();
    }

    fn filter(&mut self, text: &str) -> bool {
        let lines = &mut self.lines;
        let radius = if self.context && (self.issues || !self.query.is_empty()) {
            2
        } else {
            0
        };
        self.matches
            .update(&self.query, (self.issues, self.context), |hits| {
                if lines.is_empty() {
                    let mut offset = 0;
                    for part in text.split_inclusive('\n') {
                        let line = part.lines().next().unwrap_or_default();
                        lines.push((offset..offset + line.len(), issue(&line.to_lowercase())));
                        offset += part.len();
                    }
                }
                let needle = self.query.to_lowercase();
                for (i, (range, highlight)) in lines.iter().enumerate() {
                    if (!self.issues || *highlight)
                        && crate::search::contains(&text[range.clone()], &needle)
                    {
                        crate::search::add_context(hits, i, lines.len(), radius);
                    }
                }
            })
    }

    pub(super) fn resume(&mut self) {
        self.held = false;
        self.latest = true;
    }
    pub(super) fn show(&mut self, ui: &mut Ui, text: &str, follow: bool) {
        let input = search_box(ui, &mut self.query, l("搜索日志"), "", 28.);
        if ui.is_enabled()
            && !egui::Popup::is_any_open(ui.ctx())
            && ui.memory(|m| m.top_modal_layer().is_none())
            && crate::ui::shortcuts::Action::Find.take(ui.ctx())
        {
            input.request_focus();
        }
        // Keep the context switch in its slot. Inserting an extra row on the
        // first character moved both the copy button and the logs below it.
        theme::wrapped_controls(ui, |ui| {
            let mut searching = input.changed();
            searching |= theme::checkbox(ui, &mut self.issues, l("仅警告和错误")).changed();
            searching |= ui
                .add_enabled_ui(self.issues || !self.query.is_empty(), |ui| {
                    theme::checkbox(ui, &mut self.context, l("包含前后各 2 行")).changed()
                })
                .inner;
            // A tail snapshot can change every row without moving the scrollbar.
            if follow && searching {
                self.held = true;
            }
            self.filter(text);
            let rows = self.matches.indices();
            ui.caption(format!("{} / {}", rows.len(), self.lines.len()));
            ui.add_enabled_ui(!rows.is_empty(), |ui| {
                crate::ui::controls::copy_result(ui, l("复制筛选结果"), || {
                    rows.iter()
                        .map(|&i| &text[self.lines[i].0.clone()])
                        .collect::<Vec<_>>()
                        .join("\n")
                });
            });
        });
        let pal = theme::colors(ui);
        let rows = self.matches.indices();
        if rows.is_empty() {
            ui.caption(l("暂无数据"));
            return;
        }
        let latest = std::mem::take(&mut self.latest);
        let view = ScrollArea::vertical()
            .id_salt("docker-log")
            .auto_shrink([false, true])
            .stick_to_bottom(!self.held && (follow || self.query.is_empty()))
            .show(ui, |ui| {
                for &i in rows {
                    let n = i + 1;
                    let (range, highlight) = &self.lines[i];
                    let s = &text[range.clone()];
                    ui.horizontal_top(|ui| {
                        ui.allocate_ui(vec2(31., 16.), |ui| {
                            ui.set_width(31.);
                            ui.caption(n.to_string());
                        });
                        ui.add(
                            egui::Label::new(RichText::new(s).monospace().color(if *highlight {
                                pal.warn
                            } else {
                                pal.ink
                            }))
                            .wrap()
                            .selectable(true),
                        );
                    });
                }
                if latest {
                    ui.scroll_to_cursor_animation(
                        Some(Align::BOTTOM),
                        egui::style::ScrollAnimation::none(),
                    );
                }
            });
        if follow
            && !latest
            && view.content_size.y - view.inner_rect.height() - view.state.offset.y > 1.
        {
            self.held = true;
        }
    }
}
// Parse argv only. No implicit shell, variable expansion, pipes or redirects.
pub(super) fn argv(text: &str) -> Option<String> {
    let text = text.trim();
    let args = if text.starts_with('[') {
        serde_json::from_str::<Vec<String>>(text).ok()?
    } else {
        let mut a = vec![];
        let mut word = String::new();
        let mut quoted = None;
        let mut started = false;
        let mut chars = text.chars().peekable();
        while let Some(c) = chars.next() {
            if quoted == Some(c) {
                quoted = None;
            } else if c == '\\'
                && quoted != Some('\'')
                && chars.peek().is_some_and(|n| {
                    *n == '"'
                        || *n == '\\'
                        || (quoted.is_none() && (*n == '\'' || n.is_whitespace()))
                })
            {
                word.push(chars.next()?);
                started = true;
            } else if quoted.is_none() && matches!(c, '\'' | '"') {
                quoted = Some(c);
                started = true;
            } else if quoted.is_none() && c.is_whitespace() {
                if started {
                    a.push(std::mem::take(&mut word));
                    started = false;
                }
            } else {
                word.push(c);
                started = true;
            }
        }
        if quoted.is_some() {
            return None;
        }
        if started {
            a.push(word);
        }
        a
    };
    if args.first()?.is_empty() || args.iter().any(|s| s.contains('\0')) {
        return None;
    }
    serde_json::to_string(&args)
        .ok()
        .filter(|s| s.len() <= 8192)
}
#[test]
fn typing_in_log_filter_keeps_context_controls_and_log_origin_stable() -> Result<(), &'static str> {
    let ctx = crate::ui::ops_lab::scene();
    let mut logs = Logs::default();
    let mut y = None;
    for frame in 0..5 {
        let events = match frame {
            1 => vec![egui::Event::Key {
                key: egui::Key::F,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::COMMAND,
            }],
            3 => vec![egui::Event::Text("err".into())],
            _ => vec![],
        };
        let out = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    vec2(500., 300.),
                )),
                events,
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    logs.show(ui, "ERROR first\nINFO second", true);
                });
            },
        );
        let top = out
            .shapes
            .iter()
            .find_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.text() == "ERROR first" => Some(t.pos.y),
                _ => None,
            })
            .ok_or("first line")?;
        assert_eq!(*y.get_or_insert(top), top);
    }
    assert_eq!(logs.query, "err");
    assert!(logs.held);
    assert_eq!(logs.matches.indices(), [0]);
    Ok(())
}

#[test]
fn log_context_merges_overlapping_windows_without_changing_line_numbers() {
    let text = "error\n1\n2\n3\n4\n5\nWARN\n7\n错误";
    let mut logs = Logs {
        issues: true,
        context: true,
        ..Default::default()
    };
    assert!(logs.filter(text));
    assert_eq!(logs.matches.indices(), [0, 1, 2, 4, 5, 6, 7, 8]);
    logs.query = "WARN".into();
    assert!(logs.filter(text));
    assert_eq!(logs.matches.indices(), [4, 5, 6, 7, 8]);
    assert!(!logs.filter(text));
    logs.context = false;
    assert!(logs.filter(text));
    assert_eq!(logs.matches.indices(), [6]);
}
#[test]
fn log_index_preserves_line_numbers_and_invalidates_on_refresh() {
    let mut w = Workspace::default();
    w.record_detail("logs", "AB\r\n\nWARN\r\n错误".into());
    assert!(w.logs.filter(&w.content));
    assert_eq!(w.logs.matches.indices(), [0, 1, 2, 3]);
    for (i, line) in w.content.lines().enumerate() {
        assert_eq!(&w.content[w.logs.lines[i].0.clone()], line);
    }
    w.logs.issues = true;
    assert!(w.logs.filter(&w.content));
    assert_eq!(w.logs.matches.indices(), [2, 3]);
    w.logs.query = "wArn".into();
    assert!(w.logs.filter(&w.content));
    assert_eq!(w.logs.matches.indices(), [2]);
    assert!(!w.logs.filter(&w.content));
    w.record_detail("logs", "AB\r\n\nINFO\r\n错误".into());
    assert!(w.logs.filter(&w.content));
    assert!(w.logs.matches.indices().is_empty());
}
#[test]
fn resource_filters_skip_stable_frames_and_reset_on_same_size_refresh() {
    let item = |name: &str, kind: &str| Item {
        name: name.into(),
        kind: kind.into(),
        info: "DB / ready".into(),
        key: "F012".into(),
        ..Default::default()
    };
    let mut w = Workspace::default();
    w.replace_rows(vec![item("API", "running"), item("服务Ö", "exited")]);
    assert!(w.filter_rows());
    assert_eq!(w.matches.indices(), [0, 1]);
    for query in ["dB", "F012", "服务ö", "EXITED"] {
        w.search = query.into();
        assert!(w.filter_rows());
        assert!(w.matches.indices().contains(&1));
    }
    w.state_filter = 3;
    assert!(w.filter_rows());
    assert_eq!(w.matches.indices(), [1]);
    for _ in 0..1000 {
        assert!(!w.filter_rows());
    }
    w.counts = Some(counts(&w.rows));
    assert_eq!(w.counts, Some([2, 1, 0, 1, 0]));
    w.replace_rows(vec![item("worker", "exited"), item("db", "paused")]);
    assert!(w.counts.is_none());
    assert_eq!(counts(&w.rows), [2, 0, 1, 1, 0]);
    assert!(w.filter_rows());
    assert_eq!(w.matches.indices(), [0]);
    w.state_filter = 1;
    assert!(w.filter_rows());
    assert!(w.matches.indices().is_empty());
}
#[test]
fn exec_uses_argv_without_implicit_shell() {
    assert_eq!(
        argv(r#"echo "two words" '' $HOME"#).as_deref(),
        Some(r#"["echo","two words","","$HOME"]"#)
    );
    assert_eq!(
        argv(r#"["busybox","df","-h"]"#).as_deref(),
        Some(r#"["busybox","df","-h"]"#)
    );
    assert!(argv("echo 'open").is_none() && argv("[]").is_none() && argv("  ").is_none());
}

// A rotating tail can have the same length on every poll.
#[test]
fn reading_history_freezes_the_snapshot_and_rejects_late_replies() {
    let ctx = crate::ui::ops_lab::scene();
    let mut w = Workspace {
        follow: true,
        ..Default::default()
    };
    let numbered = |start| {
        (start..start + 200)
            .map(|i| format!("event {i:04}\n"))
            .collect::<String>()
    };
    w.record_detail("logs", numbered(1));
    let show = |w: &mut Workspace, events| {
        crate::ui::ops_lab::frame(&ctx, events, |ui| w.logs.show(ui, &w.content, w.follow));
    };
    for _ in 0..4 {
        show(&mut w, vec![]);
    }
    assert!(!w.logs.held);
    show(
        &mut w,
        vec![
            egui::Event::PointerMoved(egui::pos2(160., 210.)),
            egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: vec2(0., 260.),
                modifiers: egui::Modifiers::NONE,
            },
        ],
    );
    for _ in 0..20 {
        show(&mut w, vec![]);
    }
    assert!(w.logs.held);
    for i in 2..=4 {
        w.record_detail("logs", numbered(i));
        assert_eq!(w.content, numbered(1));
    }
    w.logs.resume();
    w.record_detail("logs", numbered(5));
    for _ in 0..6 {
        show(&mut w, vec![]);
    }
    assert!(!w.logs.held);
    assert_eq!(w.content, numbered(5));
    w.select("other".into());
    assert!(!w.logs.held && w.content.is_empty());
}
