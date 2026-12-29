//! Bounded per-selection samples, taken only on successful stats responses.
use super::*;
use serde_json::Value;
use std::collections::{BTreeMap, VecDeque};
const LIMIT: usize = 90;
const MIB: f64 = 1048576.;
#[derive(Default)]
pub(super) struct Series {
    history: VecDeque<Sample>,
    interfaces: Counters,
}
struct Sample {
    at: u64,
    values: [Option<f64>; 4],
    limit: Option<f64>,
    pids: Option<u64>,
}
type Counters = BTreeMap<String, [Option<u64>; 2]>;
fn delta(current: &Counters, previous: &Counters, field: usize) -> Option<u64> {
    if current.is_empty() || current.len() != previous.len() {
        return None;
    }
    // Growth on another interface can hide a reset in the aggregate.
    current.iter().try_fold(0u64, |sum, (name, now)| {
        let old = previous.get(name)?;
        sum.checked_add(now[field]?.checked_sub(old[field]?)?)
    })
}
fn amount(n: Option<f64>, kind: usize) -> String {
    let Some(v) = n else { return "—".into() };
    match kind {
        0 => format!("{v:.2} %"),
        1 => format!("{v:.1} MiB"),
        _ if v >= MIB => format!("{:.1} MiB/s", v / MIB),
        _ if v >= 1024. => format!("{:.1} KiB/s", v / 1024.),
        _ => format!("{v:.0} B/s"),
    }
}
impl Series {
    pub(super) fn record(&mut self, text: &str, at: u64) {
        let Ok(v) = serde_json::from_str::<Value>(text) else {
            return;
        };
        let mem = &v["memory_stats"];
        let net = v["networks"]
            .as_object()
            .into_iter()
            .flatten()
            .map(|(name, counters)| {
                (
                    name.clone(),
                    ["rx_bytes", "tx_bytes"].map(|field| counters[field].as_u64()),
                )
            })
            .collect();
        let cpu = v["CPU"]
            .as_str()
            .and_then(|s| s.trim_end_matches('%').trim().parse::<f64>().ok())
            .filter(|n| n.is_finite() && *n >= 0.);
        let mut values = [cpu, mem["usage"].as_f64().map(|n| n / MIB), None, None];
        if self
            .history
            .back()
            .is_some_and(|prev| at <= prev.at || at - prev.at > 30000)
        {
            self.history.clear();
        }
        if let Some(prev) = self.history.back() {
            let dt = (at - prev.at) as f64 / 1000.;
            for i in 0..2 {
                values[2 + i] = delta(&net, &self.interfaces, i).map(|bytes| bytes as f64 / dt);
            }
        }
        if self.history.len() == LIMIT {
            self.history.pop_front();
        }
        self.interfaces = net;
        self.history.push_back(Sample {
            at,
            values,
            limit: mem["limit"].as_f64().filter(|n| *n > 0.).map(|n| n / MIB),
            pids: v["pids_stats"]["current"].as_u64(),
        });
    }
    pub(super) fn show(&self, ui: &mut Ui) {
        let Some(last) = self.history.back() else {
            ui.caption(l("暂无数据"));
            return;
        };
        let pal = theme::colors(ui);
        let colors = [pal.blue, pal.success, pal.sky, pal.gold];
        let labels = ["CPU", l("内存"), l("网络接收"), l("网络发送")];
        ui.horizontal_wrapped(|ui| {
            ui.strong(local_time::format(last.at, false, false));
            if let Some(n) = last.pids {
                ui.caption(format!("PIDs  {n}"));
            }
            if let Some(limit) = last.limit {
                ui.caption(format!("{}  {}", l("内存上限"), amount(Some(limit), 1)));
            }
        });
        for row in 0..2 {
            ui.columns(2, |cols| {
                for (col, ui) in cols.iter_mut().enumerate() {
                    let i = row * 2 + col;
                    let color = colors[i];
                    Frame::NONE
                        .fill(crate::ui::rail_color(ui))
                        .corner_radius(theme::RADIUS)
                        .inner_margin(10)
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.label(RichText::new(labels[i]).color(pal.muted).small());
                            ui.label(
                                RichText::new(amount(last.values[i], i))
                                    .strong()
                                    .size(17.)
                                    .color(color),
                            );
                            let (rect, hit) = ui.allocate_exact_size(
                                vec2(ui.available_width(), 66.),
                                egui::Sense::hover(),
                            );
                            let painter = ui.painter();
                            for y in [rect.top(), rect.center().y, rect.bottom()] {
                                painter.hline(
                                    rect.x_range(),
                                    y,
                                    egui::Stroke::new(1_f32, pal.line),
                                );
                            }
                            let mut top = self
                                .history
                                .iter()
                                .filter_map(|p| p.values[i])
                                .fold(1., f64::max);
                            if i == 0 {
                                top = top.max(100.);
                            }
                            if i == 1 {
                                top = top.max(last.limit.unwrap_or_default());
                            }
                            let span = (last.at - self.history[0].at).max(30000) as f32;
                            let x = |p: &Sample| {
                                rect.right() - (last.at - p.at) as f32 / span * rect.width()
                            };
                            let mut prev = None;
                            for p in &self.history {
                                let point = p.values[i].map(|v| {
                                    egui::pos2(
                                        x(p),
                                        rect.bottom() - rect.height() * (v / top) as f32,
                                    )
                                });
                                if let (Some(a), Some(b)) = (prev, point) {
                                    painter.line_segment([a, b], egui::Stroke::new(1.8_f32, color));
                                }
                                prev = point;
                            }
                            if let Some(pt) = prev {
                                painter.circle_filled(pt, 3., color);
                            }
                            if let Some(pos) = hit.hover_pos()
                                && let Some(p) = self.history.iter().min_by(|a, b| {
                                    (x(a) - pos.x).abs().total_cmp(&(x(b) - pos.x).abs())
                                })
                            {
                                painter.vline(
                                    x(p),
                                    rect.y_range(),
                                    egui::Stroke::new(1_f32, pal.muted),
                                );
                                hit.on_hover_text(format!(
                                    "{}   {}",
                                    local_time::format(p.at, false, false),
                                    amount(p.values[i], i)
                                ));
                            }
                        });
                }
            });
        }
        ui.horizontal(|ui| {
            ui.caption(local_time::format(self.history[0].at, false, false));
            if self.history.len() == 1 {
                ui.caption(l("等待下一次采样"));
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.caption(local_time::format(last.at, false, false));
            });
        });
    }
}
pub(super) fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}
#[test]
fn a_second_interface_cannot_mask_resets_or_replacements() {
    let mut series = Series::default();
    let record = |series: &mut Series, at, first, second, name: &str| {
        let data = serde_json::json!({"networks": {
            "eth0": {"rx_bytes": first, "tx_bytes": at},
            (name): {"rx_bytes": second, "tx_bytes": at}
        }});
        series.record(&data.to_string(), at);
    };
    record(&mut series, 1000, 100, 100, "eth1");
    record(&mut series, 2000, 1, 300, "eth1");
    assert_eq!(series.history[1].values[2..], [None, Some(2000.)]);
    record(&mut series, 3000, 3, 304, "eth1");
    assert_eq!(series.history[2].values[2..], [Some(6.), Some(2000.)]);
    record(&mut series, 4000, 5, 308, "eth2");
    assert_eq!(series.history[3].values[2..], [None, None]);
}
#[test]
fn bounded_metrics_preserve_gaps_and_counter_resets() {
    let mut series = Series::default();
    let data = r#"{"CPU":"120.00 %","memory_stats":{"usage":1048576},"networks":{"eth0":{"rx_bytes":10,"tx_bytes":20}}}"#;
    series.record(data, 1);
    assert_eq!(series.history[0].values, [Some(120.), Some(1.), None, None]);
    series.record(&data.replace(":10,", ":16,"), 2001);
    assert_eq!(series.history[1].values[2], Some(3.));
    series.record(data, 4001);
    assert_eq!(series.history[2].values[2], None);
    for n in 5..110 {
        series.record(data, n * 1000);
    }
    assert_eq!(series.history.len(), LIMIT);
    series.record("{}", 200000);
    assert_eq!(series.history.len(), 1);
    assert_eq!(series.history[0].values, [None; 4]);
}

#[tokio::test]
#[ignore = "Only for the local disposable Docker fixture"]
async fn docker_metrics_lab() -> Result<(), Box<dyn std::error::Error>> {
    let _fixture = crate::docker::LAB.lock().await;
    let path = std::path::PathBuf::from(std::env::var_os("LOCALAPPDATA").ok_or("root")?)
        .join("fdshell-test-services/docker/client.pem");
    let secret = zeroize::Zeroizing::new(std::fs::read_to_string(path)?);
    let mut p = Profile::new("docker");
    p.host = "127.0.0.1".into();
    p.port = 22376;
    p.name = "lab".into();
    let list = run(&p, &secret, &Command::new("containers", "")).await?;
    let row = list
        .iter()
        .find(|r| r.name == "lab-hello" && r.kind == "running")
        .ok_or("missing")?;
    assert_eq!(diagnostics::bucket(&row.kind), 1);
    let raw = |r: Vec<Item>| r.first().map(decode).unwrap_or_default();
    let mut series = Series::default();
    for _ in 0..2 {
        let stats = raw(run(&p, &secret, &Command::new("stats", &row.key)).await?);
        series.record(&stats, now());
    }
    assert_eq!(series.history.len(), 2);
    let values = series.history[1].values;
    eprintln!("CPU, MiB, RX, TX {values:?}");
    assert!(values[1].is_some_and(|v| v > 0.));
    let logs = raw(run(&p, &secret, &Command::new("logs", &row.key)).await?);
    assert!(logs.contains("hello") && !diagnostics::issue("hello"));
    p.protect = false;
    for preset in ["uname -a", "ls -la /", "id", "ps"] {
        let mut cmd = Command::new("exec", &row.key);
        cmd.payload = diagnostics::argv(preset).ok_or("args")?;
        let message = raw(run(&p, &secret, &cmd).await?);
        eprintln!(
            "{preset} {:?}",
            message
                .lines()
                .next()
                .map(|s| s.chars().take(36).collect::<String>())
        );
        assert!(message.starts_with("exit 0\n"));
    }
    Ok(())
}
