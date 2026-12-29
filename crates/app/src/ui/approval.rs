//! Per-attachment desktop consent. Widget state is keyed by a local request id.
use super::{Desktop, Profile, Ui, egui, localize as l, theme::Caption as _};
use crate::mcp::consent::{MINUTES, Prompt, Scope, Session};
use std::time::Duration;

#[derive(Clone)]
struct Choice {
    mode: usize,
    minutes: u64,
    confirm: bool,
}
impl Choice {
    fn new() -> Self {
        Self {
            mode: 0,
            minutes: 60,
            confirm: false,
        }
    }
    fn selected(&self, p: &Prompt) -> Vec<Scope> {
        match self.mode {
            1 => p.choices.clone(),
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
        "dm" if !p.has_mcp_sql_scope() => "未选择模式，仅可查看元数据。",
        "mysql" | "postgres" if !p.has_mcp_sql_scope() => "未选择数据库，仅可查看元数据。",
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

pub(super) fn scope_names(target: &Profile, items: &[Scope]) -> String {
    let shell = items.contains(&Scope::Shell);
    items
        .iter()
        .filter(|s| !shell || !matches!(s, Scope::Command(_)))
        .map(|&s| operation_name(target, s))
        .collect::<Vec<_>>()
        .join(" · ")
}
pub(super) fn ceiling(p: &Profile) -> &'static str {
    l(match (p.driver.as_str(), p.mcp_protected()) {
        ("ssh", true) => "诊断与读取远程文件",
        ("ssh", false) => "命令与远程文件管理",
        ("mysql" | "postgres" | "dm", _) if !p.has_mcp_sql_scope() => "元数据",
        (_, true) => "只读",
        ("kafka" | "rocketmq" | "rabbitmq", false) => "消息队列",
        ("docker", false) => "Docker",
        ("mqtt", false) => "订阅与发布",
        ("redis", false) => "条件修改键值和有效期",
        _ => "数据与结构管理",
    })
}

#[test]
fn dm_access_ceiling_follows_selected_schema_on_either_transport() {
    let mut p = Profile::new("dm");
    p.mcp_access = true;
    assert_eq!(ceiling(&p), l("只读"));
    p.database = "FDS_LAB".into();
    assert_eq!(ceiling(&p), l("只读"));
    p.protect = false;
    assert_eq!(ceiling(&p), l("数据与结构管理"));
    p.tls = false;
    assert_eq!(ceiling(&p), l("数据与结构管理"));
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
            assert_eq!(
                ceiling(&p),
                l(if driver == "mysql" {
                    "元数据"
                } else {
                    "数据与结构管理"
                })
            );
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
            let expected = prompt
                .choices
                .iter()
                .copied()
                .filter(|s| !need.read() || s.read())
                .collect::<Vec<_>>();
            if !need.read() {
                click(&ctx, l("所有权限"), &mut paint)?;
            }
            click(&ctx, l("15 分钟"), &mut paint)?;
            if expected.contains(&Scope::Shell) {
                click(&ctx, l("确认允许该账号执行任意命令"), &mut paint)?;
            }
            click(&ctx, l("允许"), &mut paint)?;
            assert!(session.pending().is_none(), "{driver} {i} {need:?}");
            let (permit, first) = rt.block_on(task)?;
            assert!(first && permit.valid());
            let grant = session.live().pop().ok_or("missing grant")?;
            assert_eq!(grant.scopes, expected);
            assert!(grant.left.as_secs() <= 900);
            assert!(session.revoke(p.id, prompt.id, false));
            assert!(!permit.valid());
        }
    }
    Ok(())
}

fn settings(ui: &mut Ui, p: &Prompt, target: &Profile, c: &mut Choice) {
    let full = p.choices.iter().any(|scope| !scope.read());
    let old = c.mode;
    if !full {
        c.mode = 0;
    }
    super::theme::limited_segments(
        ui,
        &mut c.mode,
        &[l("只读"), l("所有权限")],
        if full { 2 } else { 1 },
    );
    if old != c.mode {
        c.confirm = false;
    }
    ui.caption(scope_names(target, &c.selected(p)));
    if !full {
        ui.caption(format!(
            "{} · {}",
            l("所有权限不可用"),
            read_only_reason(target)
        ));
        ui.caption(l("请先编辑连接并保存，再由客户端重新申请。"));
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
                Choice::new()
            });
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
                        match (target.driver.as_str(), target.database.as_str()) {
                            ("postgres", "") => "postgres".to_owned(),
                            ("dm", "") => l("服务端默认模式").to_owned(),
                            _ => target.database.clone(),
                        }
                    };
                    let mut endpoint = if !target.tls && target.driver == "docker" {
                        r"\\.\pipe\docker_engine".to_owned()
                    } else {
                        target.target()
                    };
                    if !target.user.is_empty() {
                        endpoint = format!("{}@{endpoint}", target.user);
                    }
                    if !db.is_empty() {
                        endpoint.push_str("  ·  ");
                        endpoint.push_str(&db);
                    }
                    ui.caption(endpoint);
                    if target.mcp_unencrypted() {
                        ui.colored_label(
                            ui.visuals().warn_fg_color,
                            l("服务端连接未启用 TLS，凭据和数据可能被截获。"),
                        );
                    }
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
                        .add_enabled_ui(ok, |ui| {
                            super::primary(
                                ui,
                                l(if target.mcp_unencrypted() {
                                    "允许非 TLS 访问"
                                } else {
                                    "允许"
                                }),
                            )
                        })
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
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn approval_full_access_requires_a_real_write_scope() -> Result<(), Box<dyn std::error::Error>>
    {
        use super::super::ops_lab::{click, frame, scene};
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        for (tls, db, protected, full) in [
            (false, "sample", false, true),
            (false, "", false, true),
            (true, "", false, true),
            (true, "sample", true, false),
            (true, "sample", false, true),
        ] {
            let ctx = scene();
            let mut desktop = Desktop::from_book(
                tokio::runtime::Builder::new_current_thread().build()?,
                &ctx,
                None,
                Default::default(),
                String::new(),
            );
            let mut p = Profile::new("postgres");
            p.id = 1;
            p.name = "Lab".into();
            p.host = "localhost".into();
            p.mcp_access = true;
            p.database = db.into();
            p.protect = protected;
            p.tls = tls;
            desktop.book.profiles.push(p.clone());
            let session = Session::default();
            let mut req = Box::pin(session.authorize(&p, 1, Scope::Snapshot, &ctx));
            rt.block_on(async {
                tokio::select!{ biased; _=&mut req=>panic!("missing prompt"), _=tokio::task::yield_now()=>{} }
            });
            let prompt = session.pending().ok_or("no prompt")?;
            let mut paint = |ui: &mut Ui| {
                desktop.approval_ui(ui.ctx(), "Lab".into(), session.clone(), prompt.clone())
            };
            click(&ctx, l("所有权限"), &mut paint)?;
            if !full {
                frame(&ctx, vec![], &mut paint);
                let visible = frame(&ctx, vec![], &mut paint);
                assert!(visible.shapes.iter().any(|s|matches!(&s.shape,egui::Shape::Text(t) if t.galley.text().contains(l("所有权限不可用")))));
                assert!(!visible.shapes.iter().any(
                    |s| matches!(&s.shape,egui::Shape::Text(t) if t.galley.text()==l("自定义"))
                ));
            }
            click(
                &ctx,
                l(if tls {
                    "允许"
                } else {
                    "允许非 TLS 访问"
                }),
                &mut paint,
            )?;
            rt.block_on(req)?;
            assert_eq!(session.live()[0].scopes.contains(&Scope::Update), full);
        }
        Ok(())
    }

    #[test]
    fn extending_duration_requires_fresh_shell_confirmation() -> Result<(), &'static str> {
        let ctx = egui::Context::default();
        ctx.set_fonts(crate::desktop_fonts());
        super::super::theme::install(&ctx);
        let mut choice = Choice {
            mode: 1,
            minutes: 15,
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
