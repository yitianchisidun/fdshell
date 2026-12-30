//! A bounded snapshot. Missing timestamps never borrow another service's clock.
use super::*;
use std::collections::BTreeMap;
const FAILED: &str = "部分容器日志不可用。";
#[derive(Default)]
pub(super) struct View {
    sources: BTreeMap<String, String>,
    minutes: u32,
    filter: String,
    context: bool,
    task: Option<Task<Snapshot>>,
    data: Snapshot,
    shown: Vec<usize>,
}
#[derive(Default)]
struct Snapshot {
    lines: Vec<Line>,
    errors: Vec<String>,
}
struct Line {
    id: String,
    name: String,
    ordinal: usize,
    time: Option<String>,
    text: String,
}
fn split(line: &str) -> (Option<String>, &str) {
    if let Some((stamp, body)) = line.split_once(' ')
        && stamp.len() == 30
        && stamp
            .bytes()
            .zip(b"0000-00-00T00:00:00.000000000Z")
            .all(|(a, &b)| {
                if b == b'0' {
                    a.is_ascii_digit()
                } else {
                    a == b
                }
            })
    {
        (Some(stamp.into()), body)
    } else {
        (None, line)
    }
}
impl Snapshot {
    fn append(&mut self, id: &str, name: &str, content: &str) {
        let start = self.lines.len();
        let mut bytes = 0;
        for (i, line) in content.lines().rev().enumerate() {
            bytes += line.len();
            if bytes > 256 * 1024 || i == 200 {
                self.errors.push(format!("{name} · {}", l("已截断")));
                break;
            }
            let (time, body) = split(line);
            self.lines.push(Line {
                id: id.to_owned(),
                name: name.to_owned(),
                ordinal: i,
                time,
                text: body.to_owned(),
            });
        }
        self.lines[start..].reverse();
    }
    fn copy_lines(&self, shown: &[usize]) -> String {
        let mut result = String::new();
        for row in shown.iter().filter_map(|i| self.lines.get(*i)) {
            if !result.is_empty() {
                result.push('\n');
            }
            result.push_str(row.time.as_deref().unwrap_or("—"));
            result.push_str("  ");
            result.push_str(&row.name);
            result.push_str("   ");
            result.push_str(&row.text);
        }
        result
    }
    fn matching(&self, filter: &str, context: bool) -> Vec<usize> {
        if filter.is_empty() {
            return (0..self.lines.len()).collect();
        }
        let query = filter.to_lowercase();
        let matches = |line: &Line| {
            crate::search::contains(&line.text, &query)
                || crate::search::contains(&line.name, &query)
        };
        if !context {
            return self
                .lines
                .iter()
                .enumerate()
                .filter_map(|(i, line)| matches(line).then_some(i))
                .collect();
        }
        // Neighbours are from the same log stream, even after a timestamp merge.
        let mut around = std::collections::BTreeSet::new();
        for line in self.lines.iter().filter(|l| matches(l)) {
            for n in line.ordinal.saturating_sub(2)..=line.ordinal + 2 {
                around.insert((line.id.as_str(), n));
            }
        }
        self.lines
            .iter()
            .enumerate()
            .filter_map(|(i, line)| {
                around
                    .contains(&(line.id.as_str(), line.ordinal))
                    .then_some(i)
            })
            .collect()
    }
    fn sort(&mut self) {
        self.lines.sort_by(|a, b| match (&a.time, &b.time) {
            (Some(x), Some(y)) => x.cmp(y).then_with(|| a.id.cmp(&b.id)),
            (Some(_), None) => std::cmp::Ordering::Less,
            (None, Some(_)) => std::cmp::Ordering::Greater,
            _ => a.id.cmp(&b.id),
        });
    }
}
async fn load(
    p: Profile,
    sources: BTreeMap<String, String>,
    minutes: u32,
) -> Result<Snapshot, &'static str> {
    let mut data = Snapshot::default();
    let since = (minutes > 0).then(|| {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs() as i64
            - i64::from(minutes) * 60
    });
    let mut sources = sources.into_iter();
    let mut group = tokio::task::JoinSet::new();
    loop {
        while group.len() < 2 {
            let Some((id, name)) = sources.next() else {
                break;
            };
            let p = p.clone();
            group.spawn(async move {
                let mut cmd = Command::new("logs", &id);
                cmd.key = "timeline".to_owned();
                cmd.timestamp = since;
                let result = tokio::time::timeout(std::time::Duration::from_secs(20), async {
                    let rows = run(&p, &p.password()?, &cmd).await?;
                    rows.first().map(decode).ok_or(FAILED)
                })
                .await
                .unwrap_or(Err(FAILED));
                (id, name, result)
            });
        }
        let Some(item) = group.join_next().await else {
            break;
        };
        let (id, name, result) = item.map_err(|_| FAILED)?;
        match result {
            Ok(content) => data.append(&id, &name, &content),
            Err(e) => data.errors.push(format!("{name} · {}", l(e))),
        }
    }
    data.sort();
    Ok(data)
}
impl Workspace {
    pub(super) fn timeline(&mut self, ui: &Ui, p: &Profile, rt: &Runtime) {
        let Some(t) = &mut self.timeline else { return };
        let ctx = ui.ctx();
        let mut jump = None;
        let mut close = false;
        let mut update = false;
        if let Some(result) = t.task.as_mut().and_then(Task::poll) {
            t.task = None;
            match result {
                Ok(data) => t.data = data,
                Err(e) => t.data.errors.push(l(e).into()),
            }
            update = true;
        }
        let dialog = theme::dialog(ctx, ui.id().with("timeline")).show(ctx, |ui| {
            ui.set_width((ctx.content_rect().width() - 66.).clamp(230., 880.));
            ui.set_max_height((ctx.content_rect().height() - 64.).max(140.));
            close = theme::inspection_heading(ui, l("日志时间线"));
            ui.caption(l(
                "最多 6 个容器，每个最近 200 行。时间为 UTC，无时间戳的行按来源单列。",
            ));
            ui.add_enabled_ui(t.task.is_none(), |ui| {
                let columns = (ui.available_width() / 200.).floor().clamp(1., 3.) as usize;
                egui::ScrollArea::vertical()
                    .max_height(84.)
                    .id_salt("sources")
                    .show_rows(ui, 28., self.rows.len().div_ceil(columns), |ui, range| {
                        let width = (ui.available_width() - 8.) / columns as f32
                            - ui.spacing().item_spacing.x;
                        for index in range {
                            ui.horizontal(|ui| {
                                for row in self.rows.iter().skip(index * columns).take(columns) {
                                    ui.allocate_ui(vec2(width, 26.), |ui| {
                                        let on = t.sources.contains_key(&row.key);
                                        if ui
                                            .add_enabled_ui(on || t.sources.len() < 6, |ui| {
                                                theme::compact_option(
                                                    ui,
                                                    on,
                                                    &row.name,
                                                    Some([width, 28.]),
                                                    true,
                                                )
                                                .on_hover_text(&row.name)
                                            })
                                            .inner
                                            .clicked()
                                        {
                                            if on {
                                                t.sources.remove(&row.key);
                                            } else {
                                                t.sources.insert(row.key.clone(), row.name.clone());
                                            }
                                            t.data = Snapshot::default();
                                            t.shown.clear();
                                        }
                                    });
                                }
                            });
                        }
                    });
            });
            theme::wrapped_controls(ui, |ui| {
                ui.label(l("最近分钟数，0 不限"));
                if ui
                    .add_enabled(
                        t.task.is_none(),
                        theme::number(egui::DragValue::new(&mut t.minutes).range(0..=1440)),
                    )
                    .changed()
                {
                    t.data = Snapshot::default();
                    t.shown.clear();
                }
                if t.task.is_some() {
                    ui.spinner();
                    if secondary(ui, l("停止")) {
                        t.task = None;
                    }
                } else if ui
                    .add_enabled_ui(!t.sources.is_empty(), |ui| primary(ui, l("读取日志")))
                    .inner
                {
                    t.task = Some(Task::start(
                        rt,
                        ctx,
                        FAILED,
                        load(p.clone(), t.sources.clone(), t.minutes),
                    ));
                }
                if theme::option(ui, t.context, l("前后各 2 行")).clicked() {
                    t.context = !t.context;
                    update = true;
                }
            });
            theme::control_row(ui, |ui| {
                let w =
                    (ui.available_width() - crate::ui::TOOL_BUTTON.x - ui.spacing().item_spacing.x)
                        .max(1.);
                let changed = ui
                    .allocate_ui(vec2(w, 28.), |ui| {
                        ui.set_width(w);
                        crate::ui::search_box(
                            ui,
                            &mut t.filter,
                            l("搜索日志"),
                            &t.shown.len().to_string(),
                            28.,
                        )
                        .changed()
                    })
                    .inner;
                if changed || update {
                    t.shown = t.data.matching(&t.filter, t.context);
                }
                ui.add_enabled_ui(!t.shown.is_empty(), |ui| {
                    crate::ui::controls::copy_result(ui, l("复制筛选后的日志"), || {
                        t.data.copy_lines(&t.shown)
                    });
                });
            });
            for e in &t.data.errors {
                ui.colored_label(ui.visuals().error_fg_color, e);
            }
            egui::ScrollArea::vertical()
                .id_salt("merged")
                .max_height((ctx.content_rect().height() - 360.).clamp(60., 410.))
                .show_rows(ui, 22., t.shown.len(), |ui, range| {
                    ui.spacing_mut().interact_size.y = 22.;
                    for i in range {
                        let row = &t.data.lines[t.shown[i]];
                        let s = format!(
                            "{}  {}   {}",
                            row.time.as_deref().unwrap_or("—"),
                            row.name,
                            row.text
                        );
                        if ui
                            .add(
                                egui::Label::new(egui::RichText::new(&s).monospace())
                                    .truncate()
                                    .sense(egui::Sense::click()),
                            )
                            .on_hover_text(s)
                            .clicked()
                        {
                            jump = Some(row.id.clone());
                        }
                    }
                });
        });
        if close || theme::cancel_edit(&dialog) || jump.is_some() {
            self.timeline = None;
        }
        if let Some(id) = jump {
            self.select(id);
            self.mode = 1;
            self.next = Some(self.detail());
            ctx.request_repaint();
        }
    }
}
#[test]
fn simultaneous_and_untimed_lines_have_stable_sources() {
    let mut s = Snapshot::default();
    let stamp = "2026-01-01T01:00:00.012345678Z";
    s.append("b", "db", &format!("{stamp} 1\nstack\nline"));
    s.append("a", "api", &format!("{stamp} 2"));
    s.sort();
    assert_eq!(
        s.lines.iter().map(|l| l.text.as_str()).collect::<Vec<_>>(),
        ["2", "1", "stack", "line"]
    );
    assert!(s.lines[2].time.is_none());
    assert_eq!(s.matching("STACK", false), [2]);
    assert_eq!(s.matching("API", true), [0]);
    assert_eq!(s.matching("stack", false), [2]);
    assert_eq!(s.matching("stack", true), [1, 2, 3]);
    assert_eq!(s.matching("api", true), [0]);
    assert_eq!(
        s.copy_lines(&s.matching("stack", true)),
        format!("{stamp}  db   1\n—  db   stack\n—  db   line")
    );
    assert!(s.matching("no-such-id", true).is_empty());
    assert_eq!(s.matching("", true), [0, 1, 2, 3]);
}

#[cfg(test)]
#[tokio::test]
#[ignore = "Needs loopback-only Docker mTLS lab with lab-hello"]
async fn timeline_isolates_an_unavailable_source() -> Result<(), Box<dyn std::error::Error>> {
    let _guard = crate::docker::LAB.lock().await;
    let mut p = Profile::new("docker");
    p.name = "Timeline fixture".into();
    p.host = "127.0.0.1".into();
    p.port = std::env::var("FDSHELL_TIMELINE_PORT")?.parse()?;
    p.protect = true;
    let secret = zeroize::Zeroizing::new(std::fs::read_to_string(
        std::path::PathBuf::from(std::env::var_os("LOCALAPPDATA").ok_or("lab")?)
            .join("fdshell-test-services/docker/client.pem"),
    )?);
    p.set_password(&secret)?;
    let rows = run(&p, &secret, &Command::new("containers", "")).await?;
    let hello = rows
        .iter()
        .find(|r| r.name == "lab-hello")
        .ok_or("missing fixture")?;
    let sources = BTreeMap::from([
        (hello.key.clone(), hello.name.clone()),
        ("0".repeat(64), "missing".into()),
    ]);
    let snapshot = load(p, sources, 0).await?;
    assert_eq!(snapshot.errors.len(), 1);
    assert!(snapshot.errors[0].starts_with("missing"));
    assert!(!snapshot.lines.is_empty() && snapshot.lines.len() <= 200);
    assert!(
        snapshot
            .lines
            .iter()
            .all(|line| line.id == hello.key && line.time.is_some())
    );
    assert!(!snapshot.matching("hello", true).is_empty());
    Ok(())
}
