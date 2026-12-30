//! A host-key change is never approved by a reconnect or a default action.
use super::{Profile, Runtime, Ui, egui, l};
use crate::adapter::host::{self, Key, Pin, Review};
use crate::task::Task;
use crate::ui::{inline_loading, primary, secondary, theme};

pub(in crate::ui) struct Panel {
    reading: Option<Task<Review>>,
    review: Option<Review>,
    saving: Option<Task<Box<Pin>>>,
    error: Option<&'static str>,
    proof: String,
    pub(in crate::ui) direct: bool,
}

pub(in crate::ui) fn fingerprint(ui: &mut Ui, key: &Key) {
    ui.label(egui::RichText::new(&key.hash).monospace().size(12.5));
}

impl Panel {
    pub(super) fn new(p: &Profile, rt: &Runtime, ctx: &egui::Context, direct: bool) -> Self {
        let mut draft = p.clone();
        if draft.name.trim().is_empty() {
            draft.name.clone_from(&draft.host);
        }
        Self {
            reading: Some(Task::start(rt, ctx, host::RETRY, host::inspect(draft))),
            review: None,
            saving: None,
            error: None,
            proof: String::new(),
            direct,
        }
    }
    fn body(&mut self, ui: &mut Ui, width: f32, typed: bool, stored: bool, pinned: bool) {
        ui.set_width(width.min(ui.available_width()));
        if let Some(err) = self.error {
            ui.colored_label(ui.visuals().error_fg_color, l(err));
        } else if let Some(review) = &self.review {
            ui.colored_label(
                theme::colors(ui).warn,
                l(if pinned {
                    "当前指纹与此连接绑定的指纹不符。"
                } else {
                    "当前指纹与系统 SSH 记录不符。相同地址的新连接也会检查。"
                }),
            );
            for old in &review.old {
                ui.horizontal_wrapped(|ui| {
                    ui.strong(l("原有记录"));
                    ui.weak(&old.algorithm);
                });
                fingerprint(ui, old);
            }
            ui.add_space(4.);
            ui.horizontal_wrapped(|ui| {
                ui.strong(l("当前服务器"));
                ui.weak(&review.current.algorithm);
            });
            fingerprint(ui, &review.current);
            ui.add_space(6.);
            ui.label(l("确认 VPN 和目标地址。在已信任的 Linux 终端或服务器控制台运行以下命令，对照当前指纹。"));
            if let Some(cmd) = host::check_command(&review.current.algorithm) {
                ui.horizontal(|ui| {
                    let w =
                        (ui.available_width() - theme::CONTROL - ui.spacing().item_spacing.x - 1.)
                            .max(64.);
                    ui.allocate_ui_with_layout(
                        egui::vec2(w, theme::CONTROL),
                        egui::Layout::left_to_right(egui::Align::Center),
                        |ui| {
                            ui.set_width(w);
                            ui.add(
                                egui::Label::new(egui::RichText::new(cmd).monospace().size(12.))
                                    .wrap(),
                            );
                        },
                    );
                    if crate::ui::icon_button(
                        ui,
                        "copy",
                        l("复制命令"),
                        egui::Vec2::splat(theme::CONTROL),
                    )
                    .clicked()
                    {
                        ui.ctx().copy_text(cmd.into());
                        crate::ui::feedback::success(ui.ctx(), "已复制");
                    }
                });
            }
            let mut seen = self.proof == review.current.hash;
            let label = if typed {
                "已核对指纹，允许此主机使用刚输入的密码"
            } else if stored {
                "已核对指纹，允许此主机使用已保存的密码"
            } else {
                "已核对，当前指纹一致"
            };
            if theme::checkbox(ui, &mut seen, l(label)).changed() {
                self.proof = if seen {
                    review.current.hash.clone()
                } else {
                    String::new()
                };
            }
            ui.weak(l("仅保存到此连接，不更改系统记录。"));
            if review.expired() {
                self.error = Some(host::RETRY);
                ui.ctx().request_repaint();
            } else {
                ui.ctx().request_repaint_after(review.remaining());
            }
        } else {
            inline_loading(ui);
        }
    }
    pub(in crate::ui) fn show(
        &mut self,
        ui: &mut Ui,
        p: &mut Profile,
        rt: &Runtime,
        typed: bool,
        stored: bool,
    ) -> bool {
        if let Some(result) = self.reading.as_mut().and_then(Task::poll) {
            self.reading = None;
            match result {
                Ok(review) => self.review = Some(review),
                Err(reason) => self.error = Some(reason),
            }
        }
        if let Some(result) = self.saving.as_mut().and_then(Task::poll) {
            self.saving = None;
            match result {
                Ok(pin) if pin.applies(p) => {
                    p.ssh_pin = Some(pin);
                    return true;
                }
                Ok(_) => self.error = Some(host::STALE),
                Err(reason) => self.error = Some(reason),
            }
        }
        ui.spacing_mut().item_spacing.y = 7.;
        crate::ui::theme::dialog_heading(ui, l("核对主机指纹"));
        ui.label(format!("{}@{}", p.user, p.target()));
        ui.separator();
        let height = (ui.available_height() - 54.).max(80.);
        theme::edge_scroll(ui, 12., |ui, width| {
            egui::ScrollArea::vertical()
                .id_salt("ssh_key_review")
                .max_height(height)
                .show(ui, |ui| {
                    self.body(ui, width, typed, stored, p.ssh_pin.is_some())
                })
        });
        ui.separator();
        let mut close = false;
        ui.allocate_ui_with_layout(
            egui::vec2(ui.available_width(), theme::CONTROL),
            egui::Layout::right_to_left(egui::Align::Center).with_main_wrap(true),
            |ui| {
                if let Some(review) = self.review.as_ref().filter(|_| self.error.is_none()) {
                    let submit = ui
                        .add_enabled_ui(review.accepts(p, &self.proof), |ui| {
                            primary(
                                ui,
                                l(if self.direct {
                                    "信任并连接"
                                } else {
                                    "信任并测试"
                                }),
                            )
                        })
                        .inner;
                    if submit && let Some(review) = self.review.take() {
                        let mut draft = p.clone();
                        if draft.name.trim().is_empty() {
                            draft.name.clone_from(&draft.host);
                        }
                        self.saving = Some(Task::start(
                            rt,
                            ui.ctx(),
                            host::FAILED,
                            host::enroll(draft, review, std::mem::take(&mut self.proof)),
                        ));
                    }
                } else if self.error.is_some() && secondary(ui, l("重试")) {
                    *self = Self::new(p, rt, ui.ctx(), self.direct);
                }
                close = secondary(ui, l("取消"));
            },
        );
        close
    }
}

#[cfg(test)]
#[test]
#[ignore = "requires graphics adapter and FDSHELL_GLASS_PATH"]
fn host_identity_capture() -> Result<(), Box<dyn std::error::Error>> {
    let root = std::path::PathBuf::from(std::env::var("FDSHELL_GLASS_PATH")?);
    std::fs::create_dir_all(&root)?;
    let rt = Runtime::new()?;
    for (name, dark, w, h) in [
        ("review", false, 522., 434.),
        ("narrow", true, 358., 438.),
        ("verified", true, 516., 420.),
    ] {
        let ctx = egui::Context::default();
        crate::apply_mono(&ctx, crate::desktop_fonts(), Default::default());
        theme::install(&ctx);
        ctx.set_theme(if dark {
            egui::Theme::Dark
        } else {
            egui::Theme::Light
        });
        let mut cap = crate::ui::test_frame::Capture::new(&rt, &ctx)?;
        let mut p = Profile::new("ssh");
        p.host = "192.0.2.1".into();
        p.user = "operator".into();
        if name == "verified" {
            p.set_password("fake-credential")?;
        }
        let review = Review::fixture(&p);
        let proof = if name == "verified" {
            review.current.hash.clone()
        } else {
            String::new()
        };
        let mut panel = Panel {
            reading: None,
            review: Some(review),
            saving: None,
            error: None,
            proof,
            direct: true,
        };
        for pass in 0..2 {
            let raw = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(w, h),
                )),
                ..Default::default()
            };
            let out = ctx.run(raw, |ctx| {
                egui::CentralPanel::default()
                    .frame(egui::Frame::central_panel(&ctx.style()).inner_margin(18))
                    .show(ctx, |ui| {
                        assert!(!panel.show(ui, &mut p, &rt, false, name == "verified"));
                        assert!(ui.min_rect().right() <= w);
                        assert!(ui.min_rect().bottom() <= h);
                    });
            });
            let path = root.join(format!("{name}.png"));
            cap.push(&ctx, &out, (pass == 1).then_some(path.as_path()))?;
        }
    }
    Ok(())
}

#[test]
fn host_identity_requires_consent_and_supports_cancel() -> Result<(), Box<dyn std::error::Error>> {
    use crate::ui::ops_lab::{click, scene};
    let rt = Runtime::new()?;
    let ctx = scene();
    theme::reduce_motion(&ctx, true);
    let mut p = Profile::new("ssh");
    p.host = "192.0.2.1".into();
    p.user = "operator".into();
    p.set_password("test-credential")?;
    let mut panel = Panel {
        reading: None,
        review: Some(Review::fixture(&p)),
        saving: None,
        error: None,
        proof: String::new(),
        direct: true,
    };
    let mut close = false;
    let mut hit = |label: &str, panel: &mut Panel| {
        click(&ctx, l(label), |ui| {
            ui.set_width(504.);
            close |= panel.show(ui, &mut p, &rt, false, true);
        })
    };
    hit("信任并连接", &mut panel)?;
    assert!(panel.saving.is_none() && panel.proof.is_empty());
    hit("已核对指纹，允许此主机使用已保存的密码", &mut panel)?;
    assert!(!panel.proof.is_empty() && panel.saving.is_none());
    hit("取消", &mut panel)?;
    assert!(close && p.ssh_pin.is_none() && p.has_password());
    Ok(())
}
