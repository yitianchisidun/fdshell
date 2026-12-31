//! The strip can hide offscreen tabs. Always plan against the full ordered list.
use super::{CloseTarget, Desktop, Tab, Ui, egui, l};
use std::collections::HashSet;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Scope {
    Current,
    Others,
    All,
    Unmodified,
    Left,
    Right,
}

impl Scope {
    fn label(self) -> &'static str {
        l(match self {
            Self::Current => "关闭标签",
            Self::Others => "关闭其他标签",
            Self::All => "关闭所有标签",
            Self::Unmodified => "关闭未修改的标签",
            Self::Left => "关闭左侧标签",
            Self::Right => "关闭右侧标签",
        })
    }
    fn includes(self, pos: usize, anchor: usize) -> bool {
        match self {
            Self::Current => pos == anchor,
            Self::Others => pos != anchor,
            Self::All | Self::Unmodified => true,
            Self::Left => pos < anchor,
            Self::Right => pos > anchor,
        }
    }
}

#[derive(Default)]
pub(super) struct Batch {
    targets: Vec<Tab>,
    focus: Option<Tab>,
    pub(super) drafts: HashSet<Tab>,
    pub(super) discard: bool,
    // A retained child still needs its connection. Keep it in the tab list,
    // without putting a second header beside the retained document.
    pub(super) folded: Vec<(Tab, Tab)>,
}

impl Desktop {
    pub(super) fn tab_commands(
        &self,
        ui: &mut Ui,
        tab: Tab,
        choice: &mut Option<(Tab, Scope)>,
        another: &mut Option<(u64, Option<crate::catalog::Table>)>,
    ) {
        use Scope::*;
        let Some(index) = self.shell.tabs.opened.iter().position(|&t| t == tab) else {
            return;
        };
        let actions = [Current, Others, All, Unmodified, Left, Right];
        let menu = super::super::MenuWidth::fit(ui, &actions.map(Scope::label));
        match tab {
            Tab::Table(id, slot)
                if self
                    .databases
                    .get(&id)
                    .and_then(|b| b.table(slot))
                    .is_some() =>
            {
                if menu.item(ui, "new-query", l("新建查询")).clicked() {
                    *another = Some((
                        id,
                        self.databases.get(&id).and_then(|b| b.table(slot)).cloned(),
                    ));
                    ui.close();
                }
                ui.separator();
            }
            Tab::Query(key) if self.queries.open.contains_key(&key) => {
                if menu.item(ui, "new-query", l("另开查询")).clicked() {
                    let d = &self.queries.open[&key].doc;
                    let table = d
                        .source
                        .as_ref()
                        .map(|(schema, name)| crate::catalog::Table {
                            schema: schema.clone(),
                            name: name.clone(),
                            base: true,
                            comment: String::new(),
                        });
                    *another = Some((d.owner, table));
                    ui.close();
                }
                ui.separator();
            }
            _ => {}
        }
        for scope in actions {
            if scope == Left {
                ui.separator();
            }
            let enabled = self.shell.tabs.opened.iter().enumerate().any(|(i, &t)| {
                scope.includes(i, index) && (scope != Unmodified || !self.keep_tab(t))
            });
            if ui
                .add_enabled_ui(enabled, |ui| menu.item(ui, "", scope.label()))
                .inner
                .clicked()
            {
                *choice = Some((tab, scope));
                ui.close();
            }
        }
    }

    fn keep_tab(&self, tab: Tab) -> bool {
        self.tab_busy(tab) || self.modified(tab)
    }

    fn modified(&self, tab: Tab) -> bool {
        match tab {
            Tab::Query(k) => {
                self.queries.open.get(&k).is_some_and(|d| d.dirty())
                    || self.studio.structures.get(&k).is_some_and(|s| s.dirty())
            }
            Tab::Table(id, n) => self.databases.get(&id).is_some_and(|b| b.dirty_slot(n)),
            Tab::Key(id, n) => self.key_snapshot((id, n)).is_some_and(|s| s.edit.is_some()),
            Tab::Redis(id) => self
                .consoles
                .get(&id)
                .is_some_and(|c| !c.text.trim().is_empty()),
            _ => false,
        }
    }

    fn tab_busy(&self, tab: Tab) -> bool {
        match tab {
            Tab::Query(key) => {
                self.queries
                    .open
                    .get(&key)
                    .is_some_and(|d| d.busy || d.insert.is_some() || d.switching.is_some())
                    || self
                        .studio
                        .structures
                        .get(&key)
                        .is_some_and(|s| s.writing())
                    || self.studio.objects.writing(key)
            }
            Tab::Table(id, _) => self.databases.get(&id).is_some_and(|b| b.saving()),
            Tab::Key(..) => false,
            Tab::Redis(id) => self.consoles.get(&id).is_some_and(|c| c.busy()),
            Tab::Connection(id) => {
                self.file_blocker(id).is_some()
                    || self.databases.get(&id).is_some_and(|b| b.saving())
                    || self.brokers.get(&id).is_some_and(|b| b.protected())
                    || self.engines.get(&id).is_some_and(|e| e.live())
                    || self.queues.get(&id).is_some_and(|q| q.has_work())
            }
            Tab::Audit | Tab::Local(_) => false,
        }
    }

    fn child_owner(&self, t: Tab) -> Option<u64> {
        match t {
            Tab::Key(id, _) | Tab::Table(id, _) | Tab::Redis(id) => Some(id),
            Tab::Query(key) => self.queries.open.get(&key).map(|d| d.doc.owner),
            _ => None,
        }
    }

    pub(super) fn request_group(&mut self, ctx: &egui::Context, anchor: Tab, scope: Scope) {
        if scope == Scope::Current {
            return self.request_close(ctx, anchor);
        }
        if self.shell.tabs.pending.is_some() || self.committing || self.saving.is_some() {
            return;
        }
        let tabs = &self.shell.tabs.opened;
        let Some(i) = tabs.iter().position(|&t| t == anchor) else {
            return;
        };
        let targets: Vec<_> = tabs
            .iter()
            .enumerate()
            .filter(|(j, _)| scope.includes(*j, i))
            .map(|(_, t)| *t)
            .collect();
        if targets.is_empty() {
            return;
        }
        let live = targets.iter().any(|&t| match t {
            Tab::Local(id) => self.local_live(id),
            Tab::Connection(id) => self.session_live(Some(id)),
            Tab::Redis(id) => self.consoles.get(&id).is_some_and(|c| c.connected()),
            Tab::Key(id, n) => self
                .key_snapshot((id, n))
                .is_some_and(|k| !k.browsing && (k.connection.is_some() || k.loading())),
            _ => false,
        });
        self.shell.tabs.group.drafts = targets
            .iter()
            .copied()
            .filter(|&t| scope != Scope::Unmodified && !self.tab_busy(t) && self.modified(t))
            .collect();
        self.shell.tabs.group.discard = false;
        self.shell.tabs.group.targets = targets;
        self.shell.tabs.group.focus = (scope == Scope::Others).then_some(anchor);
        if live || !self.shell.tabs.group.drafts.is_empty() {
            self.shell.tabs.pending = Some(CloseTarget::Group);
        } else {
            self.close_group(ctx);
        }
    }

    pub(super) fn cancel_group(&mut self) {
        let group = &mut self.shell.tabs.group;
        group.targets.clear();
        group.focus = None;
        group.drafts.clear();
        group.discard = false;
    }

    pub(super) fn close_group(&mut self, ctx: &egui::Context) {
        // Recheck drafts and transfers after confirmation, never include new tabs.
        let targets = std::mem::take(&mut self.shell.tabs.group.targets);
        let discard = std::mem::take(&mut self.shell.tabs.group.discard);
        let drafts = std::mem::take(&mut self.shell.tabs.group.drafts);
        let mut closing: HashSet<_> = targets
            .iter()
            .copied()
            .filter(|&t| !self.tab_busy(t) && (!self.modified(t) || discard && drafts.contains(&t)))
            .collect();
        let kept = closing.len() != targets.len();
        let active = self.selected_tab();
        let mut folded = Vec::new();
        for &child in &self.shell.tabs.opened {
            if !closing.contains(&child)
                && let Some(owner) = self.child_owner(child)
            {
                let parent = Tab::Connection(owner);
                if closing.remove(&parent) {
                    folded.push((parent, child));
                }
            }
        }
        // Avoid focusing intermediate tabs, which could otherwise open network sessions.
        for parent in [false, true] {
            for &t in targets.iter().rev() {
                if matches!(t, Tab::Connection(_)) == parent && closing.contains(&t) {
                    if let Tab::Connection(id) = t
                        && (self.databases.get(&id).is_some_and(|b| b.has_changes())
                            || self.key_draft(Some(id)).is_some())
                    {
                        continue;
                    }
                    self.remove_tab(ctx, t, false, discard && drafts.contains(&t));
                }
            }
        }
        let focus = self.shell.tabs.group.focus.take();
        if let Some(t) = focus.filter(|t| self.shell.tabs.opened.contains(t)) {
            if active != Some(t) {
                self.choose_tab(ctx, t);
            }
        } else if active.is_some_and(|t| closing.contains(&t)) {
            self.shell.audit = false;
            if let Some(&t) = self
                .shell
                .tabs
                .opened
                .iter()
                .rev()
                .find(|t| !folded.iter().any(|(p, _)| p == *t))
            {
                self.choose_tab(ctx, t);
            } else {
                self.select(None);
            }
        }
        for (parent, child) in folded {
            self.shell.tabs.group.folded.retain(|(t, _)| *t != parent);
            self.shell.tabs.group.folded.push((parent, child));
        }
        self.shell.tabs.changed();
        if kept {
            super::super::feedback::post(
                ctx,
                super::super::feedback::Tone::Warning,
                "已保留未保存或正在处理的标签。",
            );
        }
        ctx.request_repaint();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        model::Profile,
        ui::{
            ops_lab::{TestResult, scene},
            test_frame::Capture,
        },
    };
    use egui::{Event, PointerButton};
    use std::path::PathBuf;

    fn app(ctx: &egui::Context) -> std::io::Result<Desktop> {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let mut app = Desktop::from_book(rt, ctx, None, Default::default(), String::new());
        for (id, name) in [(1, "Alpha"), (2, "Bravo"), (3, "Charlie"), (4, "Delta")] {
            let mut p = Profile::new("ssh");
            p.name = name.to_owned();
            p.host = "localhost".into();
            p.id = id;
            app.book.profiles.push(p);
            app.select(Some(id));
        }
        Ok(app)
    }

    #[test]
    fn group_uses_real_tab_order_and_preserves_documents() -> TestResult {
        use Tab::*;
        let ctx = egui::Context::default();
        for (scope, ids) in [
            (Scope::Others, vec![2]),
            (Scope::Left, vec![2, 3, 4]),
            (Scope::Right, vec![1, 2]),
            (Scope::Current, vec![1, 3, 4]),
            (Scope::All, vec![]),
        ] {
            let mut a = app(&ctx)?;
            a.shell.tabs.visible(2, Some(Connection(4)));
            a.request_group(&ctx, Connection(2), scope);
            assert_eq!(
                a.shell.tabs.opened,
                ids.into_iter().map(Connection).collect::<Vec<_>>()
            );
            assert_eq!(a.selected_tab(), a.shell.tabs.opened.last().copied());
        }
        let mut a = app(&ctx)?;
        let p = &mut a.book.profiles[0];
        p.driver = "mysql".into();
        let mut doc = crate::query::Document::new(p, None, "Draft".into());
        doc.text = "SELECT 123".into();
        let k = a.queries.insert(doc)?;
        a.focus_query(k);
        a.request_group(&ctx, Connection(2), Scope::Unmodified);
        assert_eq!(a.shell.tabs.visible(6, a.selected_tab()), vec![Query(k)]);
        assert_eq!(a.queries.open[&k].doc.text, "SELECT 123");
        assert_eq!(a.selected_tab(), Some(Query(k)));
        for _ in 0..3 {
            a.request_group(&ctx, Query(k), Scope::Others);
            assert_eq!(a.shell.tabs.group.folded.len(), 1);
        }
        a.request_group(&ctx, Query(k), Scope::All);
        assert_eq!(a.shell.tabs.pending, Some(CloseTarget::Group));
        a.approve_disconnect(&ctx, CloseTarget::Group);
        assert!(a.queries.open.contains_key(&k));
        a.request_group(&ctx, Query(k), Scope::All);
        a.shell.tabs.group.discard = true;
        a.approve_disconnect(&ctx, CloseTarget::Group);
        assert!(a.shell.tabs.opened.is_empty());
        assert!(!a.queries.open.contains_key(&k));
        Ok(())
    }

    #[test]
    fn tab_context_click_closes_others_without_switching_early() -> TestResult {
        let root = std::env::var_os("FDSHELL_TAB_MENU_DIR").map(PathBuf::from);
        for (scale, dark) in [(1., false), (1.5, true)] {
            let ctx = scene();
            ctx.set_theme(if dark {
                egui::Theme::Dark
            } else {
                egui::Theme::Light
            });
            crate::ui::theme::glass::set_enabled(&ctx, dark);
            let mut a = app(&ctx)?;
            let mut cap = root
                .as_ref()
                .map(|_| Capture::new(&a.runtime, &ctx))
                .transpose()?;
            let mut pos = egui::Pos2::ZERO;
            for i in 0..12 {
                let mut input = egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(760., 355.),
                    )),
                    time: Some(i as f64 * 0.2),
                    ..Default::default()
                };
                input
                    .viewports
                    .entry(egui::ViewportId::ROOT)
                    .or_default()
                    .native_pixels_per_point = Some(scale);
                if matches!(i, 2 | 8) {
                    input.events.push(Event::PointerMoved(pos));
                }
                if matches!(i, 3 | 4 | 9 | 10) {
                    input.events.push(Event::PointerButton {
                        pos,
                        button: if i < 6 {
                            PointerButton::Secondary
                        } else {
                            PointerButton::Primary
                        },
                        pressed: matches!(i, 3 | 9),
                        modifiers: Default::default(),
                    });
                }
                let out = ctx.run(input, |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        ui.horizontal(|ui| a.tabs(ui));
                    });
                });
                if let (Some(root), Some(cap)) = (&root, &mut cap) {
                    let path = root.join(format!("tabs-{scale}-{i}.png"));
                    cap.push(&ctx, &out, matches!(i, 7 | 11).then_some(path.as_path()))?;
                }
                if i == 11 && !dark {
                    let center = out
                        .shapes
                        .iter()
                        .find_map(|s| match &s.shape {
                            egui::Shape::Text(t) if t.galley.text() == "Bravo" => {
                                Some(t.visual_bounding_rect().center())
                            }
                            _ => None,
                        })
                        .ok_or("remaining label")?;
                    assert!(out.shapes.iter().any(|s| matches!(&s.shape,
                        egui::Shape::Rect(r) if (r.rect.width()-28.).abs()<1. && r.rect.height()<4.
                            && (r.rect.center().x-center.x).abs()<15. && r.rect.center().y>center.y
                    )), "indicator must follow the remaining tab on the first frame");
                }
                if matches!(i, 1 | 7) {
                    let label = if i == 1 {
                        "Bravo"
                    } else {
                        l("关闭其他标签")
                    };
                    pos = out
                        .shapes
                        .iter()
                        .find_map(|s| match &s.shape {
                            egui::Shape::Text(t) if t.galley.text() == label => {
                                Some(t.pos + t.galley.size() * 0.5)
                            }
                            _ => None,
                        })
                        .ok_or(label)?;
                    assert_eq!(a.selected_tab(), Some(Tab::Connection(4)));
                }
            }
            assert_eq!(a.shell.tabs.opened, [Tab::Connection(2)]);
            assert_eq!(a.selected_tab(), Some(Tab::Connection(2)));
        }
        Ok(())
    }
}
