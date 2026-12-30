//! Compatibility gate for existing FDS2 libraries. No MCP, profiles or audit access before unlock.
use super::{Desktop, check, egui, localize as l, theme::Caption as _};
use crate::{model::Book, storage::Vault};
use std::sync::Arc;
use tokio::sync::oneshot;
use zeroize::Zeroizing;

type ResultBook = Result<(Vault, Book), &'static str>;
#[derive(Default)]
pub(crate) struct Prompt {
    focused: bool,
    password: Zeroizing<String>,
    error: Option<&'static str>,
    pending: Option<oneshot::Receiver<ResultBook>>,
}
impl Desktop {
    pub(super) fn unlock_screen(&mut self, ctx: &egui::Context) {
        let Some(mut form) = self.lock_screen.take() else {
            return;
        };
        if let Some(result) = form.pending.as_mut() {
            match result.try_recv() {
                Ok(Ok((vault, book))) => {
                    self.journal =
                        crate::mcp::journal::Journal::open(vault.audit_path(), ctx.clone());
                    self.vault = Some(Arc::new(vault));
                    self.set_language(book.language);
                    self.replace_book(book);
                    self.notice.clear();
                    ctx.request_repaint();
                    return;
                }
                Err(oneshot::error::TryRecvError::Empty) => {}
                failed => {
                    form.error = Some(if let Ok(Err(e)) = failed {
                        e
                    } else {
                        "保存任务中断，请重试。"
                    });
                    form.pending = None;
                    form.focused = false;
                }
            }
        }
        let mut submit = false;
        let mut cancel = false;
        egui::CentralPanel::default().show(ctx, |ui| {
            let (drag, hit) = ui.allocate_exact_size(
                egui::vec2(ui.available_width(), 34.),
                egui::Sense::click_and_drag(),
            );
            if hit.drag_started() {
                ctx.send_viewport_cmd(egui::ViewportCommand::StartDrag);
            }
            super::brand::identity(ui, drag.left_center() + egui::vec2(12., 0.), 24., true);
        });
        super::modal(ctx, "master_key").show(ctx, |ui| {
            ui.set_width((ctx.content_rect().width() - 68.).clamp(205., 372.));
            ui.spacing_mut().item_spacing.y = 10.;
            crate::ui::theme::dialog_heading(ui, l("输入主密码解锁"));
            if form.pending.is_some() {
                ui.horizontal(|ui| {
                    super::inline_loading(ui);
                    ui.caption(l("处理中"));
                });
                return;
            }
            let (changed, enter) =
                check::master(ui, &mut form.password, l("主密码"), !form.focused);
            form.focused = true;
            if changed {
                form.error = None;
            }
            submit = enter;
            if let Some(e) = form.error {
                ui.colored_label(ui.visuals().error_fg_color, l(e));
            }
            ui.separator();
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                submit |= super::primary(ui, l("解锁"));
                cancel = super::secondary(ui, l("退出应用"));
            });
        });
        if cancel {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        } else if submit && form.pending.is_none() {
            if form.password.is_empty() {
                form.error = Some("输入主密码解锁");
            } else {
                let (tx, rx) = oneshot::channel();
                let password = std::mem::take(&mut form.password);
                form.pending = Some(rx);
                let repaint = ctx.clone();
                self.runtime.spawn_blocking(move || {
                    let outcome = Vault::local(Some(&password));
                    drop(password);
                    let _ = tx.send(outcome);
                    repaint.request_repaint();
                });
            }
            ctx.request_repaint();
        }
        self.lock_screen = Some(form);
    }
}
