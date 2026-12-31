//! Client-specific MCP activity. No local operations enter this stream.
use super::{Desktop, localize as l};
use crate::mcp::{
    Entry, Stats,
    journal::{Journal, Reply, Rows},
};
use crate::ui::theme::Caption as _;
use eframe::egui::{self, Ui};
use std::time::{Duration, Instant};

pub(super) use crate::mcp::journal::PAGE;
pub(super) const RESULTS: [&str; 3] = ["全部结果", "成功", "失败"];
pub(super) fn scope_key(index: usize) -> &'static str {
    index
        .checked_sub(1)
        .and_then(|i| crate::mcp::AUDIT_SERVICES.get(i))
        .copied()
        .unwrap_or_default()
}
pub(super) fn scope_labels() -> [&'static str; crate::mcp::AUDIT_SERVICES.len() + 1] {
    std::array::from_fn(|i| match scope_key(i) {
        "" => "全部服务",
        "MCP" => "未关联连接",
        service => service,
    })
}
#[test]
fn audit_picker_matches_persisted_services() {
    let labels = scope_labels();
    assert_eq!(scope_key(0), "");
    assert_eq!(scope_key(1), "MCP");
    assert!(labels.contains(&"MQTT"));
    assert!(labels.contains(&"达梦 DM8"));
    assert!(labels.contains(&crate::Profile::new("dm").label()));
    for (i, label) in labels.iter().enumerate().skip(2) {
        assert_eq!(scope_key(i), *label);
    }
}
#[derive(Default, PartialEq, Clone)]
pub(super) struct Filter {
    pub current: bool,
    pub scope: usize,
    pub result: usize,
    pub text: String,
}
#[derive(Default)]
pub(super) struct History {
    pub filter: Filter,
    pub rows: Rows,
    pub selected: Option<u64>,
    pub loading: Option<(u64, std::sync::mpsc::Receiver<Option<String>>)>,
    pub loaded: Option<(u64, String)>,
    pub confirm: Option<Option<u64>>,
    pub page: usize,
    pub total: usize,
    top: u64,
    cursor: Option<crate::mcp::journal::Cursor>,
    pub reset: bool,
    pub pending: Option<Reply>,
    pub deleting: bool,
    revision: Option<u64>,
    search_at: Option<Instant>,
    last: Option<Instant>,
}
impl History {
    pub fn command_detail(&mut self, db: &Journal) {
        let Some(id) = self
            .selected
            .filter(|id| self.rows.iter().any(|(k, e)| k == id && e.detail.is_some()))
        else {
            self.loaded = None;
            self.loading = None;
            return;
        };
        if self.loaded.as_ref().is_some_and(|(k, _)| *k == id) {
            return;
        }
        self.loaded = None;
        if let Some((k, rx)) = &self.loading
            && *k == id
        {
            match rx.try_recv() {
                Ok(value) => self.loaded = Some((id, value.unwrap_or_default())),
                Err(std::sync::mpsc::TryRecvError::Empty) => return,
                Err(_) => self.loaded = Some((id, String::new())),
            }
            self.loading = None;
        } else {
            self.loading = Some((id, db.detail(id)));
        }
    }
    pub fn seek(&mut self, page: usize) {
        self.cursor = if page == 0 {
            None
        } else {
            let (ceiling, skip) = if page == self.page + 1 && self.rows.len() > PAGE {
                (self.rows[PAGE - 1].0.saturating_sub(1), 0)
            } else {
                (self.top, page.saturating_mul(PAGE))
            };
            Some(crate::mcp::journal::Cursor {
                ceiling,
                skip,
                total: self.total,
            })
        };
        self.page = page;
        self.invalidate(false);
    }
    pub fn invalidate(&mut self, search: bool) {
        self.revision = None;
        self.selected = None;
        self.reset = true;
        self.search_at = search.then(Instant::now);
    }
    pub fn refresh(&mut self, ctx: &egui::Context, db: &Journal) {
        if let Some(reply) = &self.pending {
            match reply.try_recv() {
                Ok(Some((rows, total))) => {
                    if self.deleting {
                        self.deleting = false;
                        self.seek(0);
                    } else if self.revision.is_some() {
                        if self.page == 0 {
                            self.top = rows.first().map_or(0, |r| r.0);
                        } else if rows.is_empty() {
                            self.seek(0);
                        }
                        self.total = total;
                        self.rows = rows;
                        if self
                            .selected
                            .is_some_and(|id| !self.rows.iter().take(PAGE).any(|(k, _)| *k == id))
                        {
                            self.selected = None;
                        }
                    }
                    self.pending = None;
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => return,
                _ => {
                    self.pending = None;
                    self.deleting = false;
                    return;
                }
            }
        }
        if self.filter.current || self.confirm.is_some() {
            return;
        }
        if let Some(at) = self.search_at
            && at.elapsed() < Duration::from_millis(180)
        {
            ctx.request_repaint_after(Duration::from_millis(180).saturating_sub(at.elapsed()));
            return;
        }
        let latest = db.revision();
        if let Some(rev) = self.revision {
            if self.page > 0 || rev == latest {
                return;
            }
            if self
                .last
                .is_some_and(|t| t.elapsed() < Duration::from_millis(500))
            {
                ctx.request_repaint_after(Duration::from_millis(500));
                return;
            }
        }
        self.last = Some(Instant::now());
        self.revision = Some(latest);
        self.pending = Some(db.page(
            self.cursor,
            scope_key(self.filter.scope),
            match self.filter.result {
                1 => Some(true),
                2 => Some(false),
                _ => None,
            },
            self.filter.text.chars().take(128).collect(),
        ));
    }
}
impl Entry {
    fn local(&self, date: bool) -> String {
        let ms = self
            .at
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis();
        super::local_time::format(ms.try_into().unwrap_or(u64::MAX), date, false)
    }
    pub fn clock(&self) -> String {
        self.local(false)
    }
    pub fn stamp(&self) -> String {
        self.local(true)
    }
}
impl Desktop {
    fn mcp_view(&self, p: &crate::Profile) -> Option<Stats> {
        let id = p.id;
        match p.driver.as_str() {
            "ssh" => {
                let t = self.terminals.get(&id)?;
                if t.status() != crate::terminal::Status::Interactive {
                    return None;
                }
                let s = t.metrics.history.back()?;
                if s.at.elapsed() > Duration::from_secs(30) {
                    return None;
                }
                Some(Stats::Ssh {
                    cores: s.cores(),
                    memory_kib: s.memory?.0,
                })
            }
            "mysql" | "postgres" | "dm" => {
                let db = self.databases.get(&id).filter(|b| {
                    b.active() && (p.database.is_empty() || b.target().database == p.database)
                })?;
                let n = db.page.tables.len();
                Some(if p.driver == "mysql" {
                    Stats::Mysql(n)
                } else if p.driver == "dm" {
                    Stats::Dm(n)
                } else {
                    Stats::Postgres(n)
                })
            }
            "redis" if self.selected == Some(id) => self
                .directory
                .as_ref()
                .filter(|d| d.active() && !d.overview && d.target.db_index() == p.db_index())
                .map(|d| Stats::Redis(d.target.db_index(), d.names.len())),
            _ => None,
        }
    }
    pub(crate) fn poll_mcp(&mut self, ctx: &egui::Context) {
        let Some(db) = self.journal.as_ref().filter(|db| !db.failed()) else {
            if !self.mcp.paused {
                self.mcp.pause();
            }
            return;
        };
        if !self
            .shell
            .agents
            .poll(ctx, &self.runtime, self.vault.as_ref(), &mut self.mcp)
        {
            return;
        }
        for i in 0..self.mcp.slots.len() {
            let queue = self.mcp.slots[i].poll(ctx);
            if !queue.is_empty() && !db.submit(queue) {
                self.mcp.pause();
                return;
            }
        }
        let online = self.mcp.slots.iter().any(|s| !s.client.is_empty());
        if !self.mcp.paused && self.mcp.access.needs_refresh(online) {
            self.mcp.access.refresh_desktop(
                &self.book.profiles,
                |p| self.mcp_view(p),
                |id| {
                    let page = self.db_lists.get(&id)?;
                    let mut names = Vec::new();
                    let mut bytes = 0;
                    for (name, _, _) in &page.rows {
                        bytes += serde_json::to_string(name).ok()?.len() + 1;
                        if bytes > 5200 {
                            break;
                        }
                        names.push(name);
                    }
                    Some(
                        serde_json::json!({"source":"desktop","page":page.index+1,"more":page.more,
                        "truncated":names.len()<page.rows.len(),"databases":names})
                        .to_string(),
                    )
                },
            );
        }
        self.mcp.listen(&self.runtime, ctx, db);
    }
    pub(super) fn mcp_controls(&mut self, ui: &mut Ui, pairing: &mut super::pairing::Editor) {
        let db = self.journal.as_ref().filter(|db| !db.failed());
        let ready = self.shell.agents.ready();
        let mut enabled = db.is_some() && ready && !self.mcp.paused;
        let initial = enabled;
        super::theme::control_row(ui, |ui| {
            ui.heading(l("MCP 与 Agent"));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let text = l("本机接入");
                let width = ui
                    .painter()
                    .layout_no_wrap(
                        text.into(),
                        egui::FontId::proportional(super::theme::BODY),
                        ui.visuals().text_color(),
                    )
                    .size()
                    .x
                    + 62.;
                ui.allocate_ui_with_layout(
                    egui::vec2(width.min(ui.available_width()), super::theme::CONTROL),
                    egui::Layout::left_to_right(egui::Align::Center),
                    |ui| {
                        if !ready || db.is_none() {
                            ui.disable();
                        }
                        super::option(ui, text, &mut enabled);
                    },
                );
            });
        });
        if enabled != initial {
            if enabled {
                self.mcp.paused = false;
            } else {
                self.mcp.pause();
            }
            ui.ctx().request_repaint();
        }
        let Some(db) = db else {
            ui.colored_label(ui.visuals().error_fg_color, l("审计存储不可用，已禁用接入"));
            return;
        };
        if !ready {
            pairing.show(
                ui,
                &mut self.shell.agents,
                &self.runtime,
                self.vault.as_ref(),
            );
            return;
        }
        if !crate::mcp::Hub::available(db) {
            ui.caption(l("本地通道不可用"));
            return;
        }
        ui.add_space(8.);
        pairing.show(
            ui,
            &mut self.shell.agents,
            &self.runtime,
            self.vault.as_ref(),
        );
        ui.add_space(12.);
        let n = self
            .mcp
            .slots
            .iter()
            .filter(|s| !s.client.is_empty())
            .count();
        super::tools::group(ui, |ui| {
            super::theme::control_row(ui, |ui| {
                ui.label(l("在线客户端"))
                    .on_hover_text(l("有效授权期间保持连接。无授权且空闲 30 分钟后断开。"));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.caption(format!("{n} / {}", self.mcp.slots.len()));
                });
            });
            if n > 0 || self.mcp.access.pairings().has_entries() {
                super::agent::sessions(
                    ui,
                    &mut self.mcp,
                    &self.book.profiles,
                    self.journal.as_ref(),
                );
            }
            ui.separator();
            super::theme::disclosure(l("连接权限")).show(ui, |ui| {
                ui.caption(l(
                    "客户端可看到已开放的连接名称和环境，请勿在名称中填写密钥。",
                ));
                ui.caption(l("首次使用需本机批准，权限不超过连接设置。"));
                for p in self
                    .book
                    .profiles
                    .iter()
                    .filter(|p| crate::mcp::operation::discoverable(p))
                {
                    ui.horizontal_wrapped(|ui| {
                        ui.monospace(format!("#{}", p.id));
                        ui.label(&p.name);
                        let level = super::approval::level(p);
                        ui.label(level);
                        let detail = super::approval::ceiling(p);
                        if detail != level {
                            ui.caption(detail);
                        }
                    });
                }
            });
        });
    }
}
