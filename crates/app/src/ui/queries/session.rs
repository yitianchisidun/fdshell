use super::*;
use crate::{task::Task, ui::theme};
use std::time::Instant;

pub(super) fn recover(app: &mut Desktop, ctx: &egui::Context) {
    let w = &mut app.queries;
    if !w.recovery.show {
        return;
    }
    let mut restore = None;
    let mut discard = None;
    let mut close = false;
    let dialog = theme::dialog(ctx, egui::Id::new("sql-recovery")).show(ctx, |ui| {
        ui.set_width((ctx.content_rect().width() - 72.).clamp(230., 510.));
        close = theme::inspection_heading(ui, l("恢复 SQL 草稿"));
        ui.caption(l("只恢复编辑文本，不自动连接或执行。"));
        egui::ScrollArea::vertical()
            .max_height((ctx.content_rect().height() - 210.).clamp(70., 360.))
            .show(ui, |ui| {
                for (&id, doc) in &w.recovery.copies {
                    let target = app.shell.profile(&app.book, doc.owner).and_then(|p| {
                        Some(format!(
                            "{} · {}@{}:{} / {}",
                            p.name,
                            p.user,
                            p.host,
                            p.port,
                            doc.database_for(p)?
                        ))
                    });
                    ui.horizontal_wrapped(|ui| {
                        ui.strong(&doc.title);
                        if target.is_some() && secondary(ui, l("恢复草稿")) {
                            restore = Some(id);
                        }
                        if secondary(ui, l("移除副本")) {
                            discard = Some(id);
                        }
                    });
                    ui.caption(target.unwrap_or_else(|| l(query::CONFLICT).to_owned()));
                    ui.separator();
                }
            });
        close |= secondary(ui, l("关闭"));
    });
    if close || theme::cancel_edit(&dialog) {
        w.recovery.show = false;
    }
    if let Some(id) = discard {
        w.recovery.discard(id);
        for draft in w.open.values_mut() {
            if draft.session.recovery_id == Some(id) {
                draft.session.recovery_id = None;
            }
        }
    }
    if let Some(id) = restore
        && let Some(doc) = w.recovery.copies.get(&id).cloned()
    {
        w.recovery.show = false;
        if let Some((&key, _)) = w
            .open
            .iter()
            .find(|(_, d)| d.session.recovery_id == Some(id))
        {
            app.focus_query(key);
        } else {
            match w.insert(doc) {
                Ok(key) => {
                    if let Some(d) = w.open.get_mut(&key) {
                        d.session.recovery_id = Some(id);
                    }
                    app.focus_query(key);
                }
                Err(e) => app.notice = e.into(),
            }
        }
    }
}
pub(super) fn menu(ui: &mut Ui, d: &mut Draft) {
    if menu_item(ui, "reload", l("在此标签重连")).clicked() {
        d.session.reconnect = true;
        ui.close();
    }
    if menu_item(ui, "plan", l("锁等待")).clicked() {
        d.session.inspect = true;
        ui.close();
    }
    if menu_item(
        ui,
        "save",
        l(if d.session.recovery_id.is_some() {
            "停止并移除恢复副本"
        } else {
            "自动保存加密恢复副本"
        }),
    )
    .clicked()
    {
        d.session.recover = true;
        ui.close();
    }
    if menu_item(ui, "folder", l("恢复 SQL 草稿")).clicked() {
        d.session.monitor = true;
        ui.close();
    }
    ui.separator();
}
pub(super) fn session(app: &mut Desktop, ui: &mut Ui, key: u64) {
    let w = &mut app.queries;
    let Some(d) = w.open.get_mut(&key) else {
        return;
    };
    let Some(base) = app.shell.profile(&app.book, d.doc.owner) else {
        return;
    };
    let ctx = ui.ctx();
    if std::mem::take(&mut d.session.recover) {
        if !w.recovery.loaded || w.recovery.failed {
            d.notice = Some(crate::storage::recovery::FAILED);
        } else if let Some(id) = d.session.recovery_id.take() {
            w.recovery.discard(id);
        } else if let Ok(id) = getrandom::u64() {
            d.session.recovery_id = Some(id);
            d.session.due = Some(Instant::now());
            d.notice = Some("已开启本标签的加密恢复副本。");
        }
        ctx.request_repaint();
    }
    if std::mem::take(&mut d.session.monitor) {
        if w.recovery.copies.is_empty() {
            d.notice = Some("暂无恢复副本");
        } else {
            w.recovery.show = true;
        }
    }
    if !d.session.reconnect && !d.session.inspect {
        return;
    }
    let Some(db) = d.doc.database_for(base) else {
        d.notice = Some(query::CONFLICT);
        d.session.reconnect = false;
        d.session.inspect = false;
        return;
    };
    let mut target = base.clone();
    target.database = db.to_owned();
    let prior = w
        .alternate
        .get(&key)
        .or_else(|| app.databases.get(&base.id));
    let login = prior.map_or_else(|| base.clone(), |b| b.authenticated().clone());
    if login.credential_target() != target.credential_target()
        || !d.doc.matches(&target)
        || !target.valid()
    {
        d.session.inspect = false;
        d.session.reconnect = false;
        d.notice = Some(query::CONFLICT);
        return;
    }
    let label = format!(
        "{} · {}@{}:{} / {}",
        base.name, base.user, base.host, base.port, db
    );
    let mut close = false;
    if d.session.reconnect {
        let mut connect = false;
        let dialog = theme::dialog(ctx, ui.id().with(("sql-reconnect", key))).show(ctx, |ui| {
            ui.set_width((ctx.content_rect().width() - 64.).clamp(200., 426.));
            theme::dialog_heading(ui, l("在此标签重连"));
            ui.label(&label);
            ui.caption(l(
                "保留编辑和旧结果，不重放 SQL。未提交事务无法恢复，写入结果请先核实。",
            ));
            ui.horizontal(|ui| {
                close = secondary(ui, l("取消"));
                connect = primary(ui, l("重新连接"));
            });
        });
        if connect || close || theme::cancel_edit(&dialog) {
            d.session.reconnect = false;
        }
        if connect && !d.busy && d.switching.is_none() && d.insert.is_none() {
            d.session.reconnecting = true;
            d.choose = None;
            d.db_lookup = None;
            d.db_request = false;
            d.risk = None;
            w.pending_tasks.insert(key);
            d.switching = Some(Task::start(
                &app.runtime,
                ctx,
                crate::catalog::CLOSED,
                async move {
                    let secret = login.password()?;
                    let mut b = crate::adapter::open_using(&target, &secret, true, None).await?;
                    b.resume_login(&login);
                    Ok(b)
                },
            ));
        }
        return;
    }
    if let Some(r) = d.session.waits.as_mut().and_then(Task::poll) {
        d.session.waits = None;
        d.session.rows = Some(r);
    }
    let dialog = theme::dialog(ctx, ui.id().with(("sql-waits", key))).show(ctx, |ui| {
        ui.set_width((ctx.content_rect().width() - 64.).clamp(220., 480.));
        close = theme::inspection_heading(ui, l("锁等待"));
        ui.label(&label);
        ui.caption(l("仅显示同账号的可见阻塞，时长和对象以服务端信息为准。"));
        ui.caption(l(if target.driver == "dm" {
            "等待事务 → 阻塞事务"
        } else {
            "等待会话 → 阻塞会话"
        }));
        if let Some(result) = &d.session.rows {
            match result {
                Err(e) => {
                    ui.colored_label(ui.visuals().error_fg_color, l(e));
                }
                Ok(v) if v.is_empty() => {
                    ui.label(l("当前范围内未观察到锁等待"));
                }
                Ok(v) => {
                    egui::ScrollArea::vertical()
                        .max_height((ctx.content_rect().height() - 270.).clamp(52., 320.))
                        .show(ui, |ui| {
                            for edge in v.iter().take(100) {
                                ui.horizontal_wrapped(|ui| {
                                    ui.monospace(format!("{}  →  {}", edge.waiter, edge.blocker));
                                    if let Some(ms) = edge.wait_ms {
                                        let elapsed = if target.driver == "mysql" {
                                            format!("{} s", ms / 1000)
                                        } else {
                                            format!("{ms} ms")
                                        };
                                        ui.caption(format!("{} {elapsed}", l("已等待")));
                                    }
                                });
                                if let Some(object) = edge.object.as_deref() {
                                    ui.add(egui::Label::new(object).truncate())
                                        .on_hover_text(object);
                                }
                            }
                            if v.len() > 100 {
                                ui.caption(l("已截断"));
                            }
                        });
                }
            }
        }
        ui.horizontal(|ui| {
            close |= secondary(ui, l("关闭"));
            if d.session.waits.is_some() {
                ui.spinner();
            } else if primary(ui, l("检查锁等待")) {
                d.session.rows = None;
                d.session.waits = Some(Task::start(
                    &app.runtime,
                    ctx,
                    crate::catalog::CLOSED,
                    async move {
                        let secret = login.password()?;
                        query::waits::fetch(&target, &secret).await
                    },
                ));
            }
        });
    });
    if close || theme::cancel_edit(&dialog) {
        d.session.inspect = false;
        d.session.waits = None;
        d.session.rows = None;
    }
}
