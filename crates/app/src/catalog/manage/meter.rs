//! One bounded snapshot per desktop transfer. Each pass over a table counts
//! as a step. Rows count successful writes to the stream or staging transaction,
//! not committed rows. Completion is signalled by the operation result only.
use super::{Action, Plan, Table};
use std::sync::{Arc, Mutex};

#[derive(Default, Clone)]
pub struct Meter(Option<Arc<Mutex<Status>>>);

#[derive(Clone, Default)]
pub struct Status {
    pub phase: &'static str,
    pub table: String,
    pub index: usize,
    pub tables: usize,
    pub step: usize,
    pub total: usize,
    pub rows: u64,
    pub saving: bool,
    pub non_atomic: bool,
    pub input: Option<(u64, u64)>,
    cancelled: bool,
}

impl Meter {
    pub fn start(plan: &Plan, tables: usize) -> Self {
        let total = match plan.op {
            Action::Export => {
                let ddl = !plan.json && plan.mode != 1;
                tables * (1 + usize::from(ddl) + usize::from(plan.mode != 0)) + 1
            }
            Action::Import => 0,
            Action::Migrate if plan.mapping.is_none() => tables,
            Action::Migrate => 2 * tables,
            Action::SyncData | Action::SyncSchema => 2 * tables + 1,
            _ => return Self::default(),
        };
        Self(Some(Arc::new(Mutex::new(Status {
            phase: "准备中",
            total,
            tables,
            ..Default::default()
        }))))
    }

    fn update(&self, f: impl FnOnce(&mut Status)) {
        if let Some(state) = &self.0 {
            f(&mut state.lock().unwrap_or_else(|e| e.into_inner()));
        }
    }

    pub fn snapshot(&self) -> Option<Status> {
        Some(
            self.0
                .as_ref()?
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone(),
        )
    }

    pub(super) fn table(&self, phase: &'static str, index: usize, t: &Table) {
        self.update(|state| {
            state.phase = phase;
            state.table = t.label(false);
            state.index = index + 1;
            state.step += 1;
        });
    }

    // DDL on this connection can survive a later rollback or lost response.
    pub(super) fn non_atomic(&self) {
        self.update(|state| state.non_atomic = true);
    }

    pub(super) fn focus(&self, table: &Table) {
        self.update(|state| state.table = table.label(false));
    }

    pub(super) fn phase(&self, phase: &'static str) {
        self.update(|state| state.phase = phase);
    }

    pub(super) fn rows(&self, n: u64) {
        if n != 0 {
            self.update(|state| state.rows += n);
        }
    }

    // Avoid sharing the lock with the UI for every row on a bulk export.
    pub(super) fn streamed(&self, count: u64) {
        if count.is_multiple_of(128) {
            self.rows(128);
        }
    }

    // Cancellation must not report success if the file can still be published.
    pub fn cancel(&self) -> bool {
        let mut accepted = false;
        self.update(|state| {
            if !state.saving {
                state.cancelled = true;
                accepted = true;
            }
        });
        accepted
    }

    pub(super) fn finalize(&self, phase: &'static str) -> bool {
        let mut allowed = true;
        self.update(|state| {
            allowed = !state.cancelled;
            state.saving = true;
            state.phase = phase;
            state.step += 1;
        });
        allowed
    }
}

// Count consumed input, not buffered read-ahead. With transactional safety
// preflight enabled the SQL script is consumed twice. Both passes count.
pub(super) struct Reader<'a> {
    meter: &'a Meter,
    size: u64,
    read: u64,
    last: u64,
}

impl<'a> Reader<'a> {
    pub(super) fn new(meter: &'a Meter, size: u64, preflight: bool) -> Self {
        let size = if preflight {
            size.saturating_mul(2)
        } else {
            size
        };
        meter.update(|state| {
            state.input = Some((0, size));
            state.phase = if preflight { "预检" } else { "导入数据" };
        });
        Self {
            meter,
            size,
            read: 0,
            last: 0,
        }
    }
    pub(super) fn advance(&mut self, bytes: usize) {
        self.read = self.read.saturating_add(bytes as u64);
        if self.read - self.last >= 65536 || self.read >= self.size {
            self.meter
                .update(|state| state.input = Some((self.read, self.size)));
            self.last = self.read;
        }
    }
}

#[test]
fn transfer_progress_import() -> super::Result<()> {
    let plan = Plan::new(Action::Import, None);
    let meter = Meter::start(&plan, 0);
    let mut r = Reader::new(&meter, 65536, true);
    r.advance(65536);
    assert_eq!(
        meter.snapshot().ok_or(super::INVALID)?.input,
        Some((65536, 131072))
    );
    meter.phase("导入数据");
    r.advance(65530);
    r.advance(6);
    assert_eq!(
        meter.snapshot().ok_or(super::INVALID)?.input,
        Some((131072, 131072))
    );
    Ok(())
}

#[test]
fn transfer_progress_cancellation_is_serialized_with_publication() -> super::Result<()> {
    let t = Table {
        schema: "sales".into(),
        name: "orders".into(),
        comment: String::new(),
        base: true,
    };
    let mut plan = Plan::new(Action::Export, None);
    for (mode, expected) in [(0, 3), (1, 3), (2, 4)] {
        plan.mode = mode;
        let m = Meter::start(&plan, 1);
        let worker = m.clone();
        worker.table("检查表", 0, &t);
        if mode != 1 {
            worker.table("导出表结构", 0, &t);
        }
        if mode != 0 {
            worker.table("导出表数据", 0, &t);
            for i in 1..=261 {
                worker.streamed(i);
            }
            worker.rows(261 % 128);
        }
        let state = m.snapshot().ok_or(super::INVALID)?;
        assert_eq!(
            (state.table.as_str(), state.index, state.tables),
            ("sales.orders", 1, 1)
        );
        assert_eq!(state.rows, if mode == 0 { 0 } else { 261 });
        assert!(worker.finalize("保存文件"));
        assert!(!m.cancel());
        let state = m.snapshot().ok_or(super::INVALID)?;
        assert_eq!((state.step, state.total), (expected, expected));
        let cancelled = Meter::start(&plan, 1);
        assert!(cancelled.cancel());
        assert!(!cancelled.finalize("保存文件"));
    }
    Ok(())
}
