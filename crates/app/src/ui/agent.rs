//! Settings and audit share the same session → connection → permission hierarchy.
use super::{
    Profile, approval,
    controls::{Role, action, action_width},
    localize as l,
    theme::{self, Caption as _},
};
use crate::mcp::{Entry, Hub, consent::Live, journal::Journal};
use eframe::egui::{self, Align, Layout, Ui, vec2};
use std::{
    collections::VecDeque,
    time::{Duration, SystemTime},
};

fn session_title(ui: &mut Ui, app: &str, client: &str) -> bool {
    let mut disconnect = false;
    let number = client.rsplit_once(" #").map_or("—", |(_, id)| id);
    let title = format!("{} #{}", l("会话"), number);
    let button = l("断开");
    let gap = 8.;
    let width = ui.available_width() - action_width(ui, button, Role::Danger) - gap;
    let title_width = ui
        .painter()
        .layout_no_wrap(
            title.clone(),
            egui::FontId::proportional(theme::CAPTION),
            ui.visuals().text_color(),
        )
        .size()
        .x;
    let narrow = width < title_width + 116.;
    ui.horizontal(|ui| {
        ui.set_height(theme::CONTROL);
        ui.spacing_mut().item_spacing.x = gap;
        let (dot, _) = ui.allocate_exact_size(vec2(8., 8.), egui::Sense::hover());
        ui.painter()
            .circle_filled(dot.center(), 3., super::success(ui));
        let space = if narrow {
            width - 16.
        } else {
            width - title_width - 32.
        };
        ui.allocate_ui_with_layout(
            vec2(space.max(30.), theme::CONTROL),
            Layout::left_to_right(Align::Center),
            |ui| {
                ui.add(egui::Label::new(super::bold(app, 15.)).truncate())
                    .on_hover_text(app);
            },
        );
        if !narrow {
            ui.caption(title.as_str());
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            disconnect = action(ui, button, Role::Danger).clicked();
        });
    });
    if narrow {
        ui.horizontal(|ui| {
            ui.add_space(8.);
            ui.caption(title);
        });
    }
    disconnect
}

fn permission(ui: &mut Ui, target: &Profile, grant: &Live) -> Option<&'static str> {
    let (level, command) = if grant.blocked {
        (l("已阻止"), "恢复申请")
    } else {
        let level = if grant.once {
            l("仅这一次")
        } else if grant.scopes.iter().all(|s| s.read()) {
            l("只读")
        } else {
            l("所有权限")
        };
        (level, "撤销授权")
    };
    let mut clicked = false;
    let width = ui.available_width();
    let button = l(command);
    let action_space = action_width(ui, button, Role::Secondary) + 8.;
    let level_width = 92.;
    let timer_width = 132.;
    let status_space = level_width + timer_width;
    let compact = width < action_space + status_space + 155.;
    let status = |ui: &mut Ui| {
        if compact {
            ui.strong(level);
        } else {
            ui.allocate_ui_with_layout(
                vec2(level_width, theme::CONTROL),
                Layout::left_to_right(Align::Center),
                |ui| {
                    ui.set_min_width(level_width);
                    ui.strong(level);
                },
            );
        }
        if grant.once {
            ui.caption(l("正在读取"));
            ui.ctx().request_repaint_after(Duration::from_secs(1));
        } else if !grant.blocked {
            ui.ctx().request_repaint_after(Duration::from_secs(1));
            let n = grant.left.as_secs();
            ui.caption(l("剩余"));
            ui.monospace(format!("{:02}:{:02}:{:02}", n / 3600, n / 60 % 60, n % 60))
                .on_hover_text(l("授权剩余时间"));
        }
    };
    ui.horizontal(|ui| {
        ui.set_height(theme::CONTROL);
        ui.spacing_mut().item_spacing.x = 8.;
        super::glyph(ui, &target.driver, 17.);
        let text_space = width - action_space - 25. - if compact { 0. } else { status_space };
        let inline = width >= 950. && !grant.blocked;
        let label_width = if inline {
            (text_space * 0.37).min(440.)
        } else {
            text_space
        }
        .max(26.);
        ui.allocate_ui_with_layout(
            vec2(label_width, theme::CONTROL),
            Layout::left_to_right(Align::Center),
            |ui| {
                ui.set_min_width(label_width);
                ui.add(egui::Label::new(&target.name).truncate())
                    .on_hover_text(&target.name);
            },
        );
        if inline {
            let scope = approval::scope_names(target, &grant.scopes);
            let desc_width = (text_space - label_width - 8.).max(26.);
            ui.allocate_ui_with_layout(
                vec2(desc_width, theme::CONTROL),
                Layout::left_to_right(Align::Center),
                |ui| {
                    ui.set_min_width(desc_width);
                    let label = egui::RichText::new(&scope)
                        .size(theme::CAPTION)
                        .color(theme::colors(ui).muted);
                    let hit = ui.add(egui::Label::new(label).truncate());
                    if hit.intrinsic_size.is_some_and(|s| s.x > hit.rect.width()) {
                        hit.on_hover_text(scope);
                    }
                },
            );
        }
        if !compact {
            status(ui);
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            clicked = action(ui, button, Role::Secondary).clicked();
        });
    });
    if (!grant.blocked && width < 950.) || compact {
        egui::Frame::new()
            .inner_margin(egui::Margin {
                left: 25,
                ..Default::default()
            })
            .show(ui, |ui| {
                if compact {
                    ui.horizontal_wrapped(status);
                }
                if !grant.blocked {
                    approval::scope_details(ui, target, &grant.scopes);
                }
            });
    }
    clicked.then_some(command)
}

pub(super) fn sessions(
    ui: &mut Ui,
    hub: &mut Hub,
    profiles: &[Profile],
    journal: Option<&Journal>,
) {
    let mut events = VecDeque::new();
    let pairs = hub.access.pairings().list();
    let paired = !pairs.is_empty();
    if paired {
        ui.strong(l("配对授权"));
        ui.caption(l("即使客户端离线，撤销也会对使用此配置的所有会话生效。"));
        for saved in pairs {
            let grant = &saved.grant;
            let Some(target) = profiles.iter().find(|p| p.id == grant.target) else {
                continue;
            };
            ui.push_id(("paired", grant.id), |ui| {
                if let Some(name) = &saved.agent {
                    ui.strong(name);
                }
                ui.caption(format!(
                    "{} · {} {}",
                    saved.owner.split(" #").next().unwrap_or("MCP"),
                    l("配对编号"),
                    saved.label
                ));
                if let Some(action) = permission(ui, target, grant)
                    && hub.access.pairings().change(grant.id, grant.blocked)
                {
                    events.push_back(Entry {
                        detail: None,
                        client: saved.owner.clone(),
                        target: Some(target.id),
                        service: target.label(),
                        action,
                        command: None,
                        at: SystemTime::now(),
                        ok: true,
                    });
                    ui.ctx().request_repaint();
                }
            });
            ui.separator();
        }
    }
    let mut ordered: Vec<_> = hub
        .slots
        .iter_mut()
        .filter(|s| !s.client.is_empty())
        .collect();
    ordered.sort_unstable_by(|a, b| {
        a.application
            .cmp(&b.application)
            .then_with(|| a.client.cmp(&b.client))
    });
    if ordered.is_empty() && !paired {
        ui.weak(l("当前没有在线的 MCP 客户端"));
    }
    for slot in ordered {
        ui.push_id(egui::Id::new(&slot.client), |ui| {
            ui.spacing_mut().item_spacing = vec2(8., 4.);
            ui.add_space(5.);
            let Some((client, session)) =
                slot.session().filter(|(client, _)| *client == slot.client)
            else {
                ui.ctx().request_repaint_after(Duration::from_millis(50));
                return;
            };
            let title = session
                .agent_name()
                .map(|name| format!("{name} · {}", slot.application));
            if session_title(
                ui,
                title.as_deref().unwrap_or(&slot.application),
                &slot.client,
            ) {
                slot.disconnect();
                ui.ctx().request_repaint();
                return;
            }
            egui::Frame::new()
                .inner_margin(egui::Margin {
                    left: 16,
                    bottom: 7,
                    ..Default::default()
                })
                .show(ui, |ui| {
                    let grants = session.live();
                    if let Some(label) = session.label() {
                        ui.caption(format!("{} {label}", l("配对编号")));
                    }
                    if grants.is_empty() && session.label().is_none() {
                        ui.caption(l("未授权"));
                    }
                    for grant in grants.into_iter().filter(|g| !g.paired) {
                        let Some(target) = profiles.iter().find(|p| p.id == grant.target) else {
                            continue;
                        };
                        if let Some(action) = ui
                            .push_id(grant.id, |ui| permission(ui, target, &grant))
                            .inner
                            && session.revoke(grant.target, grant.id, grant.blocked)
                        {
                            events.push_back(Entry {
                                detail: None,
                                client: client.clone(),
                                target: Some(grant.target),
                                service: target.label(),
                                action,
                                command: None,
                                at: SystemTime::now(),
                                ok: true,
                            });
                            ui.ctx().request_repaint();
                        }
                    }
                });
            ui.separator();
        });
    }
    if !events.is_empty() && !journal.is_some_and(|db| db.submit(events)) {
        hub.pause();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        mcp::consent::{Scope, Session},
        ui::{
            ops_lab::{click, scene},
            test_frame::Capture,
        },
    };
    use tokio::runtime::Runtime;
    type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

    fn populate(
        rt: &Runtime,
        ctx: &egui::Context,
        hub: &mut Hub,
    ) -> Result<(Vec<Profile>, Session, Session)> {
        let first = hub.slots[0].attach_fixture("Codex", 116985286491011);
        let second = hub.slots[1].attach_fixture("Codex", 116985286491012);
        let mut profiles = vec![];
        for (id, driver, name) in [
            (1, "postgres", "数据分析 · 测试环境"),
            (2, "redis", "缓存服务 · 本地开发"),
            (
                3,
                "ssh",
                "SSH · Operations / development / reporting / web / test",
            ),
        ] {
            let mut p = Profile::new(driver);
            p.name = name.into();
            p.id = id;
            p.mcp_access = true;
            p.protect = id == 1;
            p.tls = id == 2;
            let session = if id == 3 { &second } else { &first };
            let mut task = Box::pin(session.authorize(&p, 1, Scope::Snapshot, ctx));
            rt.block_on(async {
                tokio::select! { biased; _ = &mut task => panic!("missing prompt"), _=tokio::task::yield_now()=>{} }
            });
            let prompt = session.pending().ok_or("no prompt")?;
            assert!(session.decide(&prompt, Some((prompt.choices.clone(), 60))));
            rt.block_on(task)?;
            profiles.push(p);
        }
        Ok((profiles, first, second))
    }

    #[test]
    fn offline_pair_needs_no_live_client_to_revoke() -> Result<()> {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let ctx = scene();
        let mut hub = Hub::default();
        let mut p = Profile::new("postgres");
        p.id = 42;
        p.name = "Lab".into();
        p.mcp_access = true;
        p.protect = true;
        let pairs = hub.access.pairings().clone();
        let s = pairs.fixture("Claude #89");
        let mut req = Box::pin(s.authorize(&p, 1, Scope::Query, &ctx));
        rt.block_on(async {
            tokio::select!{ biased; _=&mut req=>panic!("missing prompt"), _=tokio::task::yield_now()=>{} }
        });
        assert!(s.remember_read(&s.pending().ok_or("prompt")?, 15));
        rt.block_on(req)?;
        drop(s);
        let profiles = [p];
        let dir = std::env::temp_dir().join(format!("fdshell-offline-{}", std::process::id()));
        std::fs::create_dir(&dir)?;
        let db = Journal::open(dir.join("audit.db"), ctx.clone()).ok_or("journal")?;
        let mut draw = |ui: &mut Ui| sessions(ui, &mut hub, &profiles, Some(&db));
        click(&ctx, l("撤销授权"), &mut draw)?;
        assert!(pairs.list().first().is_some_and(|p| p.grant.blocked));
        click(&ctx, l("恢复申请"), &mut draw)?;
        assert!(!pairs.has_entries() && !hub.paused);
        let (rows, total) = db
            .page(None, "", None, String::new())
            .recv_timeout(Duration::from_secs(5))?
            .ok_or("page")?;
        assert_eq!(total, 2);
        assert!(
            rows.iter()
                .all(|(_, r)| r.target == Some(42) && r.client == "Claude #89")
        );
        drop(db);
        for _ in 0..50 {
            if std::fs::remove_dir_all(&dir).is_ok() {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        Ok(())
    }

    #[test]
    fn same_app_sessions_keep_their_actions_and_audit_separate() -> Result<()> {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let ctx = scene();
        let mut hub = Hub::default();
        let (profiles, first, second) = populate(&rt, &ctx, &mut hub)?;
        let dir = std::env::temp_dir().join(format!("fdshell-live-{}", std::process::id()));
        std::fs::create_dir(&dir)?;
        let db = Journal::open(dir.join("audit.db"), ctx.clone()).ok_or("journal")?;
        for label in ["撤销授权", "恢复申请", "断开"] {
            click(&ctx, l(label), |ui| {
                sessions(ui, &mut hub, &profiles, Some(&db))
            })?;
            assert_eq!(first.live().len(), 2);
            assert!(first.live().iter().all(|g| !g.blocked));
            if label == "撤销授权" {
                assert!(second.live()[0].blocked);
            } else {
                assert!(second.live().is_empty());
            }
        }
        assert!(!hub.slots[0].client.is_empty() && hub.slots[1].client.is_empty());
        let (rows, total) = db
            .page(None, "", None, String::new())
            .recv_timeout(Duration::from_secs(5))?
            .ok_or("page")?;
        assert_eq!(total, 2);
        assert!(
            rows.iter()
                .all(|(_, r)| r.target == Some(3) && r.client == "Codex #116985286491012")
        );
        drop(db);
        for _ in 0..50 {
            if std::fs::remove_dir_all(&dir).is_ok() {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        Ok(())
    }
    #[test]
    #[ignore = "GPU capture of narrow and wide session lists"]
    fn online_client_capture() -> Result<()> {
        let root = std::path::PathBuf::from(std::env::var("FDSHELL_GLASS_PATH")?);
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        for (name, theme_id, width, ppp) in [
            ("wide", egui::Theme::Light, 1580., 1.),
            ("compact", egui::Theme::Dark, 360., 1.5),
            ("medium", egui::Theme::Light, 550., 1.25),
            ("offline", egui::Theme::Light, 510., 1.25),
        ] {
            let ctx = scene();
            ctx.set_theme(theme_id);
            theme::glass::set_enabled(&ctx, true);
            let mut hub = Hub::default();
            let (profiles, _, _) = populate(&rt, &ctx, &mut hub)?;
            if name == "offline" {
                hub = Hub::default();
                let session = hub.access.pairings().fixture("WorkBuddy #12");
                let mut req = Box::pin(session.authorize(&profiles[0], 1, Scope::Query, &ctx));
                rt.block_on(async {
                    tokio::select!{ biased; _=&mut req=>panic!("missing prompt"), _=tokio::task::yield_now()=>{} }
                });
                assert!(session.remember_read(&session.pending().ok_or("no prompt")?, 15));
                rt.block_on(req)?;
                assert!(hub.access.pairings().has_entries());
            }
            let mut cap = Capture::new(&rt, &ctx)?;
            let path = root.join(format!("online-{name}.png"));
            for i in 0..4 {
                let mut input = egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        vec2(width, if width < 400. { 490. } else { 375. }),
                    )),
                    ..Default::default()
                };
                input
                    .viewports
                    .entry(egui::ViewportId::ROOT)
                    .or_default()
                    .native_pixels_per_point = Some(ppp);
                let out = ctx.run(input, |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        ui.set_width(ui.available_width());
                        sessions(ui, &mut hub, &profiles, None);
                    });
                });
                cap.push(&ctx, &out, (i == 3).then_some(path.as_path()))?;
            }
        }
        Ok(())
    }
}
