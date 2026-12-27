//! Shared live sessions view for settings and audit.
use super::localize as l;
use eframe::egui::{self, Ui};
pub(super) fn sessions(ui: &mut Ui, hub: &mut crate::mcp::Hub) {
    let mut groups = std::collections::BTreeMap::<String, Vec<usize>>::new();
    for (i, slot) in hub
        .slots
        .iter()
        .enumerate()
        .filter(|(_, s)| !s.client.is_empty())
    {
        groups.entry(slot.application.clone()).or_default().push(i);
    }
    if groups.is_empty() {
        ui.weak(l("当前没有在线的 MCP 客户端"));
    }
    for (app, slots) in groups {
        ui.add_space(6.);
        ui.horizontal(|ui| {
            ui.strong(app);
            ui.weak(slots.len().to_string());
        });
        for i in slots {
            let slot = &mut hub.slots[i];
            ui.push_id(i, |ui| {
                ui.horizontal(|ui| {
                    ui.add_space(8.);
                    ui.colored_label(super::success(ui), "●");
                    ui.monospace(format!(
                        "{} #{}",
                        l("会话"),
                        slot.client.split(" #").nth(1).unwrap_or("—")
                    ));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if super::danger(ui, l("断开")) {
                            slot.disconnect();
                            ui.ctx().request_repaint();
                        }
                    });
                });
            });
        }
        ui.separator();
    }
}
