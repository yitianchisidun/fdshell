//! Per-attachment desktop consent. Widget state is keyed by a local request id.
use super::{Desktop, Profile, Ui, egui, localize as l, theme::Caption as _};
use crate::mcp::consent::{MINUTES, Prompt, Scope, Session};
use std::time::Duration;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Once,
    Read,
    Full,
}

#[derive(Clone)]
struct Choice {
    mode: Mode,
    minutes: u64,
    confirm: bool,
    remember: bool,
}
impl Choice {
    fn new(prompt: &Prompt) -> Self {
        Self {
            mode: if prompt.offers_once() {
                Mode::Once
            } else {
                Mode::Read
            },
            minutes: 60,
            confirm: false,
            remember: false,
        }
    }
    fn selected(&self, p: &Prompt) -> Vec<Scope> {
        match self.mode {
            Mode::Once => vec![p.need],
            Mode::Full => p.choices.clone(),
            Mode::Read => p.choices.iter().copied().filter(|s| s.read()).collect(),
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

fn scope_target(p: &Profile) -> String {
    match p.driver.as_str() {
        "redis" => format!("DB {}", p.db_index()),
        "mysql" | "postgres" | "dm" if p.database.is_empty() => {
            super::check::all_sql_targets(p.driver == "dm").to_owned()
        }
        "mysql" | "postgres" | "dm" => format!(
            "{} · {}",
            l(if p.driver == "dm" {
                "仅限此模式"
            } else {
                "仅限此数据库"
            }),
            p.database
        ),
        _ => p.database.clone(),
    }
}

fn read_only_reason(p: &Profile) -> &'static str {
    l(match p.driver.as_str() {
        "ssh" => "此连接的 MCP 权限上限为只读。",
        _ if p.protect => "只读保护已开启，不能授予写入权限。",
        _ if p.mcp_read_only => "此连接的 MCP 权限上限为只读。",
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

fn scope_labels(target: &Profile, items: &[Scope]) -> Vec<&'static str> {
    let shell = items.contains(&Scope::Shell);
    items
        .iter()
        .filter(|s| !shell || !matches!(s, Scope::Command(_)))
        .map(|&s| operation_name(target, s))
        .collect()
}

pub(super) fn scope_names(target: &Profile, items: &[Scope]) -> String {
    scope_labels(target, items).join(" · ")
}

pub(super) fn scope_details(ui: &mut Ui, target: &Profile, items: &[Scope]) {
    let labels = scope_labels(target, items);
    if let [only] = labels.as_slice() {
        ui.caption(*only);
    } else if !labels.is_empty() {
        let title = format!("{} · {}", l("授权范围"), labels.len());
        super::theme::disclosure(egui::RichText::new(title).small())
            .id_salt(("scope-details", target.id))
            .show(ui, |ui| {
                for label in labels {
                    ui.caption(label);
                }
            });
    }
}

pub(super) fn ceiling(p: &Profile) -> &'static str {
    l(match (p.driver.as_str(), p.mcp_protected()) {
        ("ssh", true) => "诊断与读取远程文件",
        ("ssh", false) => "命令与远程文件管理",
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
            assert_eq!(ceiling(&p), l("数据与结构管理"));
            assert_eq!(level(&p), l("所有权限"));
            assert_eq!(
                scope_target(&p),
                super::check::all_sql_targets(driver == "dm")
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

fn settings(ui: &mut Ui, p: &Prompt, c: &mut Choice) {
    let full = p.choices.iter().any(|scope| !scope.read());
    let modes = [Mode::Once, Mode::Read, Mode::Full];
    let labels = [
        l("仅这一次"),
        l(if p.offers_once() {
            "限时只读"
        } else {
            "只读"
        }),
        l("所有权限"),
    ];
    let start = usize::from(!p.offers_once());
    let enabled = labels.len() - start - usize::from(!full);
    let mut index = modes[start..]
        .iter()
        .position(|&mode| mode == c.mode)
        .filter(|i| *i < enabled)
        .unwrap_or(0);
    let end = if p.offers_once() && !full {
        2
    } else {
        labels.len()
    };
    super::theme::limited_segments(ui, &mut index, &labels[start..end], enabled);
    let selected = modes[start + index];
    if c.mode != selected {
        c.mode = selected;
        c.confirm = false;
        c.remember = false;
    }
    if c.mode == Mode::Once {
        return;
    }
    if ui.available_width() >= 380. {
        ui.add_space(4.);
        ui.caption(l("有效期"));
    }
    duration(ui, c);
}

const DURATIONS: [&str; 4] = ["15 分钟", "1 小时", "4 小时", "8 小时"];

// Keep the shared scope next to the decision even if the details scroll.
fn decision_summary(target: &Profile, choice: &Choice) -> String {
    let level = match choice.mode {
        Mode::Once => return l("只允许这一次读取，其他请求仍需批准。").to_owned(),
        Mode::Read => l("只读"),
        Mode::Full => l("所有权限"),
    };
    let index = MINUTES
        .iter()
        .position(|&m| m == choice.minutes)
        .unwrap_or(0);
    let mut summary = format!(
        "{} · {} · {}",
        l(if choice.remember {
            "此配对配置的所有使用者共享"
        } else {
            "此通道的所有对话共享"
        }),
        level,
        l(DURATIONS[index])
    );
    if target.has_mcp_sql_scope() && target.database.is_empty() {
        summary.push_str(" · ");
        summary.push_str(&scope_target(target));
    }
    summary
}

fn duration(ui: &mut Ui, choice: &mut Choice) {
    let mut index = MINUTES
        .iter()
        .position(|&m| m == choice.minutes)
        .unwrap_or(0);
    let labels = DURATIONS.map(l);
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
        let mut reject = false;
        let mut accept = false;
        ctx.request_repaint_after(Duration::from_secs(1));
        let dialog = super::theme::dialog(ctx, key).show(ctx, |ui| {
            ui.set_width((ctx.content_rect().width() - 54.).clamp(250., 456.));
            let compact = ui.available_width() < 390.;
            ui.spacing_mut().item_spacing.y = if compact { 5. } else { 7. };
            crate::ui::theme::dialog_heading(ui, l("允许本次访问？"));
            let source = if compact {
                l("来源未验证")
            } else {
                l("本机会话 · 来源未验证")
            };
            let identity = session.label();
            let agent = session.agent_name();
            if let Some(code) = &identity {
                if let Some(name) = &agent {
                    ui.strong(name);
                }
                ui.caption(format!(
                    "{}  ·  {} {code}",
                    client.split(" #").next().unwrap_or("MCP"),
                    l("配对编号")
                ));
            } else {
                ui.caption(format!("{client}  ·  {source}"));
            }
            ui.separator();
            // Keep whole segmented controls, decisions and the sharing
            // boundary fixed. Only long target and capability text scroll.
            let mut reserved = if compact { 233. } else { 248. };
            if agent.is_some() {
                reserved += 28.;
            }
            if choice.mode != Mode::Once {
                reserved += if compact { 39. } else { 68. };
            }
            if identity.is_some() && choice.mode == Mode::Read && p.need.read() {
                reserved += if compact { 67. } else { 56. };
            }
            if choice.mode == Mode::Full || !choice.selected(&p).contains(&p.need) {
                reserved += 36.;
            }
            egui::ScrollArea::vertical()
                .max_height((ctx.content_rect().height() - reserved).max(76.))
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    if compact || ctx.content_rect().height() < 510. {
                        ui.set_width(
                            (ui.available_width() - ui.spacing().scroll.bar_width).max(1.),
                        );
                    }
                    ui.horizontal_wrapped(|ui| {
                        ui.strong(&target.name);
                        if let Some(env) = target.environment {
                            ui.caption(env.label());
                        }
                        ui.caption(target.label());
                        ui.caption(format!("{} · {}", l("可申请"), level(target)));
                    });
                    let db = scope_target(target);
                    let mut endpoint = if target.driver == "docker" {
                        target.docker_endpoint()
                    } else if !target.user.is_empty() {
                        format!("{}@{}", target.user, target.target())
                    } else {
                        target.target()
                    };
                    if !db.is_empty() && !(target.database.is_empty() && p.database.is_some()) {
                        endpoint.push_str("  ·  ");
                        endpoint.push_str(&db);
                    }
                    ui.caption(endpoint);
                    if target.docker_ssh() {
                        ui.caption(l("仅授权 Docker 工具，不开放 SSH 命令或文件访问。"));
                    }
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
                    if target.database.is_empty()
                        && let Some(name) = &p.database
                    {
                        ui.caption(format!("{} · {}", l("本次目标"), name));
                    }
                    if choice.mode != Mode::Once {
                        let selected = choice.selected(&p);
                        if compact
                            || ctx.content_rect().height() < 510.
                            || choice.mode == Mode::Read
                        {
                            scope_details(ui, target, &selected);
                        } else {
                            ui.caption(scope_names(target, &selected));
                        }
                    }
                    if !p.offers_once() && p.choices.iter().all(|scope| scope.read()) {
                        ui.caption(format!(
                            "{} · {}",
                            l("所有权限不可用"),
                            read_only_reason(target)
                        ));
                        ui.caption(l("请先编辑连接并保存，再由客户端重新申请。"));
                    }
                });
            settings(ui, &p, &mut choice);
            let selected = choice.selected(&p);
            if !selected.contains(&p.need) {
                ui.colored_label(ui.visuals().warn_fg_color, l("所选权限不包含本次操作"));
            }
            if selected.contains(&Scope::Shell) {
                super::theme::checkbox(ui, &mut choice.confirm, l("确认允许该账号执行任意命令"));
            } else if selected.iter().any(|s| !s.read()) {
                ui.colored_label(ui.visuals().warn_fg_color, l("有效期内可重复执行所选写入"));
            }
            if identity.is_some() && choice.mode == Mode::Read && p.need.read() {
                if session.can_remember(&p) {
                    super::theme::checkbox(ui, &mut choice.remember, l("有效期内重连免审批"));
                    ui.caption(l("同一 Windows 账户下持有此配置的应用都可复用只读权限。"));
                } else {
                    choice.remember = false;
                    ui.caption(l("此连接暂不能新增配对授权，请检查已有授权。"));
                }
            }
            ui.caption(decision_summary(target, &choice));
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
                                } else if choice.mode == Mode::Once {
                                    "允许一次"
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
            if choice.mode == Mode::Once {
                session.allow_once(&p);
            } else if choice.remember && choice.mode == Mode::Read {
                if !session.remember_read(&p, choice.minutes) {
                    // No fallback grant if another approval wins the race.
                    choice.remember = false;
                    ctx.data_mut(|d| d.insert_temp(key, choice));
                    ctx.request_repaint();
                    return;
                }
            } else {
                session.decide(&p, Some((choice.selected(&p), choice.minutes)));
            }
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
    fn scope_lists_expand_independently_and_leave_single_actions_visible()
    -> Result<(), Box<dyn std::error::Error>> {
        use super::super::ops_lab::{click, frame, scene};
        let ctx = scene();
        super::super::theme::reduce_motion(&ctx, true);
        let profile = Profile::new("postgres");
        let draw = |ui: &mut Ui| {
            for grant in [1, 2] {
                ui.push_id(grant, |ui| {
                    scope_details(ui, &profile, &[Scope::Snapshot, Scope::Inspect])
                });
            }
            scope_details(ui, &profile, &[Scope::Query]);
        };
        let count = |scope| {
            frame(&ctx, vec![], draw).shapes.iter().filter(|s| {
                matches!(&s.shape, egui::Shape::Text(t) if t.galley.text() == operation_name(&profile, scope))
            }).count()
        };
        let title = format!("{} · 2", l("授权范围"));
        assert_eq!(count(Scope::Query), 1);
        assert_eq!(count(Scope::Inspect), 0);
        click(&ctx, &title, draw)?;
        assert_eq!(count(Scope::Inspect), 1);
        click(&ctx, &title, draw)?;
        assert_eq!(count(Scope::Inspect), 0);
        Ok(())
    }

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
    fn direct_read_defaults_to_single_and_timed_access_is_explicit()
    -> Result<(), Box<dyn std::error::Error>> {
        use super::super::ops_lab::{click, frame, scene};
        use crate::mcp::consent::Intent;
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        for (timed, paired) in [(false, false), (true, false), (true, true)] {
            let ctx = scene();
            super::super::theme::reduce_motion(&ctx, true);
            let mut desktop = Desktop::from_book(
                tokio::runtime::Builder::new_current_thread().build()?,
                &ctx,
                None,
                Default::default(),
                String::new(),
            );
            let mut p = Profile::new("postgres");
            p.id = 42;
            p.name = "Lab 36".into();
            p.host = "127.0.0.1".into();
            p.tls = true;
            p.mcp_access = true;
            p.protect = true;
            p.database.clear();
            desktop.book.profiles.push(p.clone());
            let session = if paired {
                Session::paired_fixture("WorkBuddy #41")
            } else {
                Session::default()
            };
            let mut req = Box::pin(session.authorize_request(
                &p,
                1,
                Scope::Query,
                Intent::Operation(Some("sales")),
                &ctx,
            ));
            rt.block_on(async {
                tokio::select!{ biased; _=&mut req=>panic!("missing prompt"), _=tokio::task::yield_now()=>{} }
            });
            let prompt = session.pending().ok_or("prompt")?;
            let mut draw = |ui: &mut Ui| {
                desktop.approval_ui(
                    ui.ctx(),
                    "WorkBuddy #41".into(),
                    session.clone(),
                    prompt.clone(),
                )
            };
            frame(&ctx, vec![], &mut draw);
            let output = frame(&ctx, vec![], &mut draw);
            assert!(output.shapes.iter().any(
                |s| matches!(&s.shape,egui::Shape::Text(t) if t.galley.text().contains("sales"))
            ));
            if timed {
                click(&ctx, l("限时只读"), &mut draw)?;
                let choice = ctx
                    .data(|d| d.get_temp::<Choice>(egui::Id::new(("agent-approval", prompt.id))))
                    .ok_or("lost choice")?;
                assert!(choice.mode == Mode::Read, "duration choice did not commit");
                let summary = decision_summary(&p, &choice);
                assert!(summary.contains(l("此通道的所有对话共享")));
                assert!(summary.contains(l("1 小时")));
                assert!(summary.contains(super::super::check::all_sql_targets(false)));
                click(&ctx, l("15 分钟"), &mut draw)?;
                if paired {
                    click(&ctx, l("有效期内重连免审批"), &mut draw)?;
                }
            }
            click(&ctx, l(if timed { "允许" } else { "允许一次" }), &mut draw)?;
            assert!(session.pending().is_none());
            let (permit, _) = rt.block_on(req)?;
            assert!(permit.valid());
            assert_eq!(session.live()[0].once, !timed);
            assert_eq!(session.live()[0].paired, paired);
            drop(permit);
            assert_eq!(session.live().is_empty(), !timed);
        }
        Ok(())
    }

    #[test]
    #[ignore = "GPU capture of the native approval prompt"]
    fn native_direct_read_prompt() -> Result<(), Box<dyn std::error::Error>> {
        use super::super::{ops_lab::scene, test_frame::Capture, theme};
        let root = std::path::PathBuf::from(std::env::var("FDSHELL_GLASS_PATH")?);
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        for (name, theme_id, size, scale) in [
            ("approval-light", egui::Theme::Light, [600., 430.], 1.),
            ("approval-dark", egui::Theme::Dark, [360., 440.], 1.5),
            ("approval-timed", egui::Theme::Light, [600., 550.], 1.),
            ("approval-paired", egui::Theme::Light, [600., 600.], 1.),
            (
                "approval-paired-small",
                egui::Theme::Dark,
                [360., 460.],
                1.5,
            ),
            ("approval-narrow", egui::Theme::Dark, [330., 410.], 1.5),
        ] {
            let ctx = scene();
            ctx.set_theme(theme_id);
            theme::reduce_motion(&ctx, true);
            theme::glass::set_enabled(&ctx, true);
            let mut desktop = Desktop::from_book(
                tokio::runtime::Builder::new_current_thread().build()?,
                &ctx,
                None,
                Default::default(),
                String::new(),
            );
            let mut p = Profile::new("postgres");
            p.id = 42;
            p.name = "订单 · 测试环境".into();
            p.host = "db.example.org".into();
            p.user = "reader".into();
            p.tls = true;
            p.mcp_access = true;
            p.protect = true;
            p.database.clear();
            desktop.book.profiles.push(p.clone());
            let paired = name.starts_with("approval-paired");
            let session = if paired {
                Session::paired_fixture("WorkBuddy #41")
            } else {
                Session::default()
            };
            let mut req = Box::pin(session.authorize_request(
                &p,
                1,
                Scope::Query,
                crate::mcp::consent::Intent::Operation(Some("orders_demo")),
                &ctx,
            ));
            rt.block_on(async {
                tokio::select!{ biased; _=&mut req=>panic!("missing prompt"), _=tokio::task::yield_now()=>{} }
            });
            let prompt = session.pending().ok_or("prompt")?;
            if paired || matches!(name, "approval-timed" | "approval-narrow") {
                let mut choice = Choice::new(&prompt);
                choice.mode = Mode::Read;
                choice.remember = paired;
                ctx.data_mut(|d| {
                    d.insert_temp(egui::Id::new(("agent-approval", prompt.id)), choice)
                });
            }
            let mut capture = Capture::new(&rt, &ctx)?;
            let path = root.join(format!("{name}.png"));
            for i in 0..14 {
                let mut input = egui::RawInput {
                    time: Some(i as f64 * 0.03),
                    screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size.into())),
                    ..Default::default()
                };
                input
                    .viewports
                    .entry(egui::ViewportId::ROOT)
                    .or_default()
                    .native_pixels_per_point = Some(scale);
                let out = ctx.run(input, |ctx| {
                    egui::CentralPanel::default().show(ctx, |_| {});
                    desktop.approval_ui(
                        ctx,
                        "WorkBuddy #123456789101112".into(),
                        session.clone(),
                        prompt.clone(),
                    );
                });
                capture.push(&ctx, &out, (i == 13).then_some(path.as_path()))?;
            }
        }
        Ok(())
    }

    #[test]
    fn extending_duration_requires_fresh_shell_confirmation() -> Result<(), &'static str> {
        let ctx = egui::Context::default();
        ctx.set_fonts(crate::desktop_fonts());
        super::super::theme::install(&ctx);
        let mut choice = Choice {
            mode: Mode::Full,
            minutes: 15,
            confirm: true,
            remember: false,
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
