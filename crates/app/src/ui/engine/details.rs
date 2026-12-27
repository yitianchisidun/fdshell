//! Group frequently used fields. Keep protocol field names discoverable.
use super::*;
use serde_json::Value;

fn title(key: &str) -> &str {
    match key {
        "State" => l("状态"),
        "Config" => l("配置"),
        "Network" => l("网络"),
        "Image" => l("镜像"),
        "Created" | "CreatedAt" => l("创建时间"),
        "StartedAt" => l("启动时间"),
        "FinishedAt" => l("结束时间"),
        "Status" => l("状态"),
        "RestartCount" => l("重启次数"),
        "Platform" => l("平台"),
        "ExitCode" => l("退出码"),
        "WorkingDir" => l("工作目录"),
        "User" => l("用户"),
        "Name" => l("名称"),
        "Driver" => l("驱动"),
        "Containers" => l("容器"),
        "Images" => l("镜像"),
        "Volumes" => l("卷"),
        "ServerVersion" => l("引擎版本"),
        "OperatingSystem" => l("操作系统"),
        "Architecture" => l("架构"),
        "MemTotal" => l("总内存"),
        "LayersSize" => l("镜像层大小"),
        "Mountpoint" => l("挂载路径"),
        _ => key,
    }
}
fn text(v: &Value) -> String {
    if v.is_null() {
        String::new()
    } else if let Some(s) = v.as_str() {
        s.into()
    } else {
        v.to_string()
    }
}
fn pair(ui: &mut Ui, key: &str, value: &str, wide: bool) {
    ui.horizontal_top(|ui| {
        let w = if wide { 168. } else { 112. };
        ui.allocate_ui(vec2(w, 18.), |ui| {
            ui.set_width(w);
            ui.add(egui::Label::new(RichText::new(title(key)).weak()).truncate());
        });
        ui.add(
            egui::Label::new(RichText::new(value).monospace())
                .wrap()
                .selectable(true),
        );
    });
}
fn object(ui: &mut Ui, v: &Value, wide: bool, skip_identity: bool) {
    let Some(fields) = v.as_object() else {
        code(ui, &text(v));
        return;
    };
    for (k, v) in fields {
        if v.is_null()
            || v.is_object()
            || v.is_array()
            || v.as_str() == Some("")
            || (skip_identity && matches!(k.as_str(), "Id" | "Name"))
        {
            continue;
        }
        if matches!(k.as_str(), "MemTotal" | "LayersSize" | "Size")
            && let Some(n) = v.as_f64()
        {
            pair(ui, k, &format!("{:.2} MiB", n / 1048576.), wide);
        } else {
            pair(ui, k, &text(v), wide);
        }
    }
    for (k, v) in fields {
        if v.as_array().is_some_and(|a| !a.is_empty())
            || v.as_object().is_some_and(|a| !a.is_empty())
        {
            crate::ui::theme::disclosure(RichText::new(title(k)).strong())
                .id_salt(k)
                .default_open(matches!(k.as_str(), "Config" | "State"))
                .show(ui, |ui| {
                    if matches!(k.as_str(), "State" | "Config" | "Network") {
                        object(ui, v, wide, false);
                    } else if let Ok(s) = serde_json::to_string_pretty(v) {
                        code(ui, &s);
                    }
                });
        }
    }
}
fn summary(op: &str, v: &Value) -> String {
    match op {
        "events" => format!(
            "{}  {}  {}  {}",
            text(&v["time"]),
            text(&v["type"]),
            text(&v["action"]),
            text(&v["id"]).chars().take(12).collect::<String>()
        ),
        "changes" => format!(
            "{}  {}",
            match v["Kind"].as_i64() {
                Some(1) => "+",
                Some(2) => "−",
                _ => "~",
            },
            text(&v["Path"])
        ),
        "history" => format!(
            "{}  {:.1} MiB  {}",
            text(&v["Created"]),
            v["Size"].as_f64().unwrap_or_default() / 1048576.,
            text(&v["Id"])
                .trim_start_matches("sha256:")
                .chars()
                .take(12)
                .collect::<String>()
        ),
        _ => v
            .as_array()
            .map(|a| a.iter().map(text).collect::<Vec<_>>().join("  "))
            .unwrap_or_else(|| text(v)),
    }
}
pub(super) fn render(ui: &mut Ui, op: &str, s: &str, wide: bool) {
    if op == "logs" {
        code(ui, s);
        return;
    }
    let Ok(value) = serde_json::from_str::<Value>(s) else {
        code(ui, s);
        return;
    };
    if let Some(rows) = value.as_array().or_else(|| value["Processes"].as_array()) {
        if rows.is_empty() {
            ui.caption(l("暂无数据"));
            return;
        }
        if let Some(t) = value.get("Titles") {
            ui.strong(summary(op, t));
        }
        ScrollArea::vertical()
            .id_salt(op)
            .max_height(ui.available_height().max(140.))
            .show_rows(ui, 24., rows.len(), |ui, range| {
                for i in range {
                    let v = &rows[if op == "events" {
                        rows.len() - 1 - i
                    } else {
                        i
                    }];
                    let line = summary(op, v);
                    ui.add(egui::Label::new(RichText::new(&line).monospace()).truncate())
                        .on_hover_text(text(v));
                }
            });
    } else {
        object(ui, &value, wide, op != "info");
    }
}
