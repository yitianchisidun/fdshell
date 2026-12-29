//! Optional per-journal timing for the isolated MCP benchmark. Never record
//! request arguments, credentials, targets, or audit records.
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

type Report = BTreeMap<&'static str, Vec<Duration>>;

#[derive(Clone, Default)]
pub(in crate::mcp) struct Samples(Arc<Mutex<Option<Report>>>);

impl Samples {
    pub fn begin(&self) {
        *self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(Report::new());
    }

    pub fn lap(&self, start: &mut Instant, stage: &'static str) {
        let elapsed = start.elapsed();
        if let Some(report) = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_mut()
        {
            let samples = report.entry(stage).or_default();
            if samples.len() < 2048 {
                samples.push(elapsed);
            }
        }
        *start = Instant::now();
    }

    pub fn finish(&self, workload: &str) {
        let report = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
            .unwrap_or_default();
        for (stage, mut samples) in report {
            samples.sort_unstable();
            let n = samples.len();
            eprintln!(
                "MCP {workload} {stage} n={n} p50={} p95={} us",
                samples[(n - 1) / 2].as_micros(),
                samples[(n * 95).div_ceil(100) - 1].as_micros(),
            );
        }
    }
}
