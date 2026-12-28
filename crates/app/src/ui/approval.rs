//! Per-attachment desktop consent. Widget state is keyed by a local request id.
use super::{Desktop, Profile, Ui, egui, localize as l, theme::Caption as _};
use crate::mcp::{
    Entry,
    consent::{MINUTES, Prompt, Scope, Session},
};
use std::time::{Duration, SystemTime};

#[derive(Clone)]
struct Choice {
    mode: usize,
    minutes: u64,
    custom: Vec<Scope>,
    confirm: bool,
}
impl Choice {
    fn new(p: &Prompt) -> Self {
        Self {
            mode: 0,
            minutes: 60,
            custom: vec![p.need],
            confirm: false,
        }
    }
    fn selected(&self, p: &Prompt) -> Vec<Scope> {
        match self.mode {
            1 => self.custom.clone(),
            2 => p.choices.clone(),
            _ => p.choices.iter().copied().filter(|s| s.read()).collect(),
        }
    }
}
fn operation_name(target: &Profile, scope: Scope) -> &'static str {
    l(match (scope, target.driver.as_str()) {
        (Scope::Snapshot, "ssh") => "已加载的 CPU 核数和内存容量",
        (Scope::Snapshot, "redis") => "当前 DB 编号和已加载的键数量",
        (Scope::Snapshot, _) => "已加载的表数量",
        (Scope::Inspect, "mysql" | "postgres" | "dm") => "列出库或模式、读取服务器时间",
        (Scope::Inspect, "redis") => "测试连接、读取键总数",
        (Scope::Inspect, "mqtt") => "测试 MQTT 连接",
        _ => scope.label(),
    })
}

fn read_only_reason(p: &Profile) -> &'static str {
    l(match p.driver.as_str() {
        "ssh" => "此连接的 MCP 权限上限为只读。",
        _ if p.protect => "只读保护已开启，不能授予写入权限。",
        _ if p.mcp_read_only => "此连接的 MCP 权限上限为只读。",
        _ if !p.tls => "未启用 TLS，仅可读取本机已加载的信息。",
        "dm" if p.database.trim().is_empty() => "未选择模式，仅可查看元数据。",
        "mysql" | "postgres" if p.database.trim().is_empty() => "未选择数据库，仅可查看元数据。",
        _ => "当前连接只提供读取操作。",
    })
}

pub(super) fn level(p: &Profile) -> &'static str {
    let options = crate::mcp::consent::options(p);
    l(if !p.mcp_access {
        "不开放"
    } else if options.iter().any(|s| !s.read()) {
        "所有权限"
    } else if options.is_empty() {
        "不可用"
    } else {
        "只读"
    })
}

fn scope_names(target: &Profile, items: &[Scope]) -> String {
    items
        .iter()
        .map(|&s| operation_name(target, s))
        .collect::<Vec<_>>()
        .join(" · ")
}
pub(super) fn ceiling(p: &Profile) -> &'static str {
    l(match (p.driver.as_str(), p.tls, p.mcp_protected()) {
        ("ssh", _, true) => "预设诊断",
        ("ssh", _, false) => "允许执行命令",
        ("mysql" | "postgres" | "dm", false, _) => "已加载的库或模式名和表数量",
        ("redis", false, _) => "当前 DB 编号和已加载的键数量",
        (_, false, _) => "需要 TLS",
        ("mysql" | "postgres" | "dm", true, _) if p.database.trim().is_empty() => "元数据",
        (_, _, true) => "只读",
        ("kafka" | "rocketmq" | "rabbitmq", _, false) => "消息队列",
        ("docker", _, false) => "Docker",
        ("mqtt", _, false) => "订阅与发布",
        ("redis", _, false) => "条件修改已有字符串",
        _ => "条件更新单个字段",
    })
}

#[test]
fn dm_access_ceiling_follows_tls_and_selected_schema() {
    let mut p = Profile::new("dm");
    p.mcp_access = true;
    assert_eq!(ceiling(&p), l("元数据"));
    p.database = "FDS_LAB".into();
    assert_eq!(ceiling(&p), l("只读"));
    p.protect = false;
    assert_eq!(ceiling(&p), l("条件更新单个字段"));
    p.tls = false;
    assert_eq!(ceiling(&p), l("已加载的库或模式名和表数量"));
}
#[test]
fn all_desktop_prompts_require_a_scoped_choice() -> Result<(), Box<dyn std::error::Error>> {
    use super::ops_lab::{click, scene};
    let ctx = scene();
    super::theme::reduce_motion(&ctx, true);
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let mut desktop = Desktop::from_book(
        tokio::runtime::Runtime::new()?,
        &ctx,
        None,
        Default::default(),
        String::new(),
    );
    for driver in [
        "mysql", "postgres", "dm", "redis", "mqtt", "kafka", "rabbitmq", "rocketmq", "docker",
        "ssh",
    ] {
        let mut p = Profile::new(driver);
        p.id = 42;
        p.host = "127.0.0.1".into();
        p.name = format!("lab-{driver}");
        p.mcp_access = true;
        p.tls = true;
        p.protect = false;
        if matches!(driver, "mysql" | "postgres" | "dm") {
            p.database = String::new();
            assert_eq!(ceiling(&p), l("元数据"));
            p.database = "lab".into();
        }
        desktop.book.profiles = vec![p.clone()];
        let options = crate::mcp::consent::options(&p);
        assert!(!options.is_empty(), "{driver}");
        for (i, need) in options.into_iter().enumerate() {
            let session = Session::default();
            let mut task = Box::pin(session.authorize(&p, 1, need, &ctx));
            rt.block_on(async {
                tokio::select! {
                    biased;
                    _ = &mut task => panic!("missing approval for {driver}"),
                    _ = tokio::task::yield_now() => {}
                }
            });
            let prompt = session.pending().ok_or("no prompt")?;
            let mut paint = |ui: &mut Ui| {
                desktop.approval_ui(ui.ctx(), "Lab".into(), session.clone(), prompt.clone())
            };
            let reject = need == Scope::Shell;
            if !reject {
                click(&ctx, l("自定义"), &mut paint)?;
                click(&ctx, l("15 分钟"), &mut paint)?;
            }
            click(&ctx, l(if reject { "拒绝" } else { "允许" }), &mut paint)?;
            assert!(session.pending().is_none(), "{driver} {i} {need:?}");
            let result = rt.block_on(task);
            if reject {
                assert!(result.is_err());
            } else {
                let (permit, first) = result?;
                assert!(first && permit.valid());
                let grant = session.live().pop().ok_or("missing grant")?;
                assert_eq!(grant.scopes, vec![need]);
                assert!(grant.left.as_secs() <= 900);
                assert!(session.revoke(p.id, prompt.id, false));
                assert!(!permit.valid());
            }
        }
    }
    Ok(())
}

fn settings(ui: &mut Ui, p: &Prompt, target: &Profile, c: &mut Choice) {
    let labels = [l("只读"), l("自定义"), l("所有权限")];
    let count = if p.choices.iter().any(|s| !s.read()) {
        3
    } else {
        2
    };
    let old = c.mode;
    if c.mode >= count {
        c.mode = 0;
    }
    super::theme::limited_segments(ui, &mut c.mode, &labels, count);
    if count < labels.len() {
        ui.caption(read_only_reason(target));
    }
    if old != c.mode {
        c.confirm = false;
    }
    if c.mode == 1 {
        let columns = if ui.available_width() < 365. { 1 } else { 2 };
        egui::Grid::new("scopes")
            .max_col_width(if columns == 1 {
                ui.available_width()
            } else {
                (ui.available_width() - 14.) / 2.
            })
            .num_columns(columns)
            .spacing([14., 5.])
            .show(ui, |ui| {
                for (i, &s) in p.choices.iter().filter(|s| **s != Scope::Shell).enumerate() {
                    let mut checked = c.custom.contains(&s);
                    if super::theme::checkbox(ui, &mut checked, operation_name(target, s)).changed()
                    {
                        if checked {
                            c.custom.push(s)
                        } else {
                            c.custom.retain(|item| *item != s)
                        }
                    }
                    if (i + 1).is_multiple_of(columns) {
                        ui.end_row();
                    }
                }
            });
    } else {
        let selected = c.selected(p);
        if selected.contains(&Scope::Shell) {
            ui.caption(format!(
                "{} · {}",
                operation_name(target, Scope::Snapshot),
                l("任意 Shell 命令")
            ));
        } else {
            ui.caption(scope_names(target, &selected));
        }
    }
    ui.add_space(4.);
    ui.separator();
    ui.caption(l("有效期"));
    duration(ui, c);
}

fn duration(ui: &mut Ui, choice: &mut Choice) {
    let mut index = MINUTES
        .iter()
        .position(|&m| m == choice.minutes)
        .unwrap_or(0);
    let labels = [l("15 分钟"), l("1 小时"), l("4 小时"), l("8 小时")];
    super::theme::segments(ui, &mut index, &labels);
    if choice.minutes != MINUTES[index] {
        choice.minutes = MINUTES[index];
        // An arbitrary-command approval belongs to this exact duration.
        choice.confirm = false;
    }
}
impl Desktop {
    pub(super) fn approval(&self) -> Option<(String, Session, Prompt)> {
        self.mcp
            .slots
            .iter()
            .filter_map(|slot| {
                let (client, s) = slot.session()?;
                let p = s.pending()?;
                Some((client, s, p))
            })
            .min_by_key(|(_, _, p)| p.id)
    }
    pub(super) fn approval_ui(
        &self,
        ctx: &egui::Context,
        client: String,
        session: Session,
        p: Prompt,
    ) {
        let Some(target) = self.profile(p.target).filter(|t| t.mcp_access) else {
            return;
        };
        let key = egui::Id::new(("agent-approval", p.id));
        let mut choice = ctx
            .data_mut(|d| d.get_temp::<Choice>(key))
            .unwrap_or_else(|| {
                ctx.send_viewport_cmd(egui::ViewportCommand::RequestUserAttention(
                    egui::UserAttentionType::Informational,
                ));
                Choice::new(&p)
            });
        // Never let a pending arbitrary command be included by a custom selection.
        choice.custom.retain(|s| *s != Scope::Shell);
        let mut reject = false;
        let mut accept = false;
        ctx.request_repaint_after(Duration::from_secs(1));
        let dialog = super::theme::dialog(ctx, key).show(ctx, |ui| {
            ui.set_width((ctx.content_rect().width() - 54.).clamp(250., 456.));
            ui.spacing_mut().item_spacing.y = 7.;
            ui.heading(l("允许本次访问？"));
            ui.caption(format!("{}  ·  {}", client, l("本机会话 · 来源未验证")));
            ui.separator();
            egui::ScrollArea::vertical()
                .max_height((ctx.content_rect().height() - 202.).max(110.))
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.strong(&target.name);
                        if let Some(env) = target.environment {
                            ui.caption(env.label());
                        }
                        ui.caption(target.label());
                        ui.caption(format!("{} · {}", l("可申请"), level(target)));
                    });
                    let db = if target.driver == "redis" {
                        format!("DB {}", target.db_index())
                    } else {
                        target.database.clone()
                    };
                    let mut endpoint = target.target();
                    if !target.user.is_empty() {
                        endpoint = format!("{}@{endpoint}", target.user);
                    }
                    if !db.is_empty() {
                        endpoint.push_str("  ·  ");
                        endpoint.push_str(&db);
                    }
                    ui.caption(endpoint);
                    ui.horizontal_wrapped(|ui| {
                        ui.caption(l("请求操作"));
                        ui.strong(operation_name(target, p.need));
                    });
                    ui.add_space(5.);
                    settings(ui, &p, target, &mut choice);
                    let selected = choice.selected(&p);
                    if !selected.contains(&p.need) {
                        ui.colored_label(ui.visuals().warn_fg_color, l("所选权限不包含本次操作"));
                    }
                    if selected.contains(&Scope::Shell) {
                        super::theme::checkbox(
                            ui,
                            &mut choice.confirm,
                            l("确认允许该账号执行任意命令"),
                        );
                    } else if selected.iter().any(|s| !s.read()) {
                        ui.colored_label(
                            ui.visuals().warn_fg_color,
                            l("有效期内可重复执行所选写入"),
                        );
                    }
                });
            ui.add_space(4.);
            let list = choice.selected(&p);
            let ok = list.contains(&p.need) && (!list.contains(&Scope::Shell) || choice.confirm);
            ui.allocate_ui_with_layout(
                egui::vec2(ui.available_width(), super::theme::CONTROL),
                egui::Layout::right_to_left(egui::Align::Center),
                |ui| {
                    accept = ui
                        .add_enabled_ui(ok, |ui| super::primary(ui, l("允许")))
                        .inner;
                    reject = super::secondary(ui, l("拒绝"));
                    ui.caption(format!("{} s", p.seconds()));
                },
            );
        });
        if reject || dialog.should_close() {
            session.decide(&p, None);
        } else if accept {
            session.decide(&p, Some((choice.selected(&p), choice.minutes)));
        } else {
            ctx.data_mut(|d| d.insert_temp(key, choice));
            return;
        }
        ctx.data_mut(|d| d.remove::<Choice>(key));
        ctx.request_repaint();
    }
}
pub(super) fn live_access(
    ui: &mut Ui,
    hub: &mut crate::mcp::Hub,
    profiles: &[Profile],
    journal: Option<&crate::mcp::journal::Journal>,
) {
    let mut events = std::collections::VecDeque::new();
    for slot in &hub.slots {
        let Some((client, session)) = slot.session() else {
            continue;
        };
        for grant in session.live() {
            let Some(target) = profiles.iter().find(|p| p.id == grant.target) else {
                continue;
            };
            ui.push_id(grant.id, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.strong(&target.name);
                    if grant.blocked {
                        ui.weak(l("已阻止"));
                    } else {
                        ui.ctx().request_repaint_after(Duration::from_secs(1));
                        let n = grant.left.as_secs();
                        ui.monospace(format!("{:02}:{:02}:{:02}", n / 3600, n / 60 % 60, n % 60));
                    }
                    let action = if grant.blocked {
                        "恢复申请"
                    } else {
                        "撤销授权"
                    };
                    if super::secondary(ui, l(action))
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
                });
                if grant.blocked {
                    ui.caption(&client);
                    return;
                }
                let level = if grant.scopes.iter().all(|s| s.read()) {
                    l("只读")
                } else if crate::mcp::consent::options(target)
                    .iter()
                    .all(|s| grant.scopes.contains(s))
                {
                    l("所有权限")
                } else {
                    l("自定义")
                };
                ui.caption(format!(
                    "{} · {}  {}",
                    client,
                    level,
                    scope_names(target, &grant.scopes)
                ));
            });
        }
    }
    if !events.is_empty() && !journal.is_some_and(|db| db.submit(events)) {
        hub.pause();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extending_duration_requires_fresh_shell_confirmation() -> Result<(), &'static str> {
        let ctx = egui::Context::default();
        ctx.set_fonts(crate::desktop_fonts());
        super::super::theme::install(&ctx);
        let mut choice = Choice {
            mode: 2,
            minutes: 15,
            custom: vec![],
            confirm: true,
        };
        let mut draw = |events| {
            ctx.run(
                egui::RawInput {
                    events,
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(432., 170.),
                    )),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        ui.set_width(400.);
                        duration(ui, &mut choice);
                    });
                },
            )
        };
        let frame = draw(vec![]);
        let pos = frame
            .shapes
            .iter()
            .find_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.text() == l("8 小时") => {
                    Some(t.pos + t.galley.size() * 0.5)
                }
                _ => None,
            })
            .ok_or("duration not visible")?;
        for pressed in [true, false] {
            draw(vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                },
            ]);
        }
        assert_eq!(choice.minutes, 480);
        assert!(!choice.confirm);
        Ok(())
    }
}
