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
    fn pairing_options(ui: &mut Ui) {
        super::theme::disclosure(l("配对客户端")).show(ui, |ui| {
            ui.caption(l(
                "每个客户端单独复制一份。仅保存到本机用户设置，勿分享或提交到项目。",
            ));
            ui.caption(l(
                "核对配对编号后，可在限时只读审批中允许重连。复制配置不会授予权限。",
            ));
            let id = ui.id().with("paired-config-receipt");
            ui.horizontal_wrapped(|ui| {
                use crate::mcp::PairedClient;
                for (host, title) in [
                    (PairedClient::Codex, "复制 Codex 配对配置"),
                    (PairedClient::WorkBuddy, "复制 WorkBuddy 配对配置"),
                    (PairedClient::Json, "复制 JSON 配对配置"),
                ] {
                    if super::secondary(ui, l(title)) {
                        let receipt =
                            if let Some((label, config)) = crate::mcp::Hub::paired_config(host) {
                                ui.ctx().copy_text(config);
                                format!("{} · {} {label}", l("已复制"), l("配对编号"))
                            } else {
                                l("无法生成配对配置").to_owned()
                            };
                        ui.ctx().data_mut(|d| d.insert_temp(id, receipt));
                    }
                }
            });
            if let Some(receipt) = ui.ctx().data(|d| d.get_temp::<String>(id)) {
                ui.caption(receipt);
            }
        });
    }
    pub(super) fn mcp_controls(&mut self, ui: &mut Ui) {
        let Some(db) = self.journal.as_ref().filter(|db| !db.failed()) else {
            ui.colored_label(ui.visuals().error_fg_color, l("审计存储不可用，已禁用接入"));
            return;
        };
        let n = self
            .mcp
            .slots
            .iter()
            .filter(|ep| !ep.client.is_empty())
            .count();
        ui.horizontal_wrapped(|ui| {
            ui.colored_label(
                if self.mcp.paused {
                    ui.visuals().weak_text_color()
                } else {
                    super::success(ui)
                },
                l(if self.mcp.paused {
                    "已暂停"
                } else {
                    "允许本机接入"
                }),
            );
            ui.caption(format!("{} {n} / {}", l("已连接"), self.mcp.slots.len()));
            if self.mcp.paused {
                if super::secondary(ui, l("恢复接入")) {
                    self.mcp.paused = false;
                    ui.ctx().request_repaint();
                }
            } else if super::secondary(ui, l("暂停接入")) {
                self.mcp.pause();
                ui.ctx().request_repaint();
            }
        });
        if !crate::mcp::Hub::available(db) {
            ui.caption(l("本地通道不可用"));
            return;
        }
        ui.add_space(8.);
        ui.label(super::bold(l("连接 AI 客户端"), 15.));
        ui.label(l("复制配置到客户端的全局 MCP 设置，保持 fdshell 运行。"));
        ui.horizontal_wrapped(|ui| {
            for (codex, name) in [(true, "复制 Codex 配置"), (false, "复制 JSON 配置")] {
                if super::secondary(ui, l(name))
                    && let Some(config) = crate::mcp::Hub::config(codex)
                {
                    ui.ctx().copy_text(config);
                }
            }
        });
        Self::pairing_options(ui);
        crate::ui::theme::disclosure(l("查看配置")).show(ui, |ui| {
            if let Some(config) = crate::mcp::Hub::config(true) {
                ui.add(egui::Label::new(egui::RichText::new(config).monospace()).wrap());
            }
        });
        ui.add_space(10.);
        ui.separator();
        ui.label(super::bold(l("连接权限"), 15.));
        ui.caption(l(
            "客户端可看到已开放的连接名称和环境，请勿在名称中填写密钥。",
        ));
        ui.label(l("首次使用需本机批准，权限不超过连接设置。"));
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
        ui.add_space(10.);
        ui.separator();
        ui.label(super::bold(l("在线客户端"), 15.));
        ui.caption(l("有效授权期间保持连接。无授权且空闲 30 分钟后断开。"));
        super::agent::sessions(
            ui,
            &mut self.mcp,
            &self.book.profiles,
            self.journal.as_ref(),
        );
    }
}
