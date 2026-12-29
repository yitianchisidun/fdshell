//! A release download has one bounded stream and a single live byte counter.
use super::{Release, l};
use crate::{
    egui::{self, Ui},
    queue::{self, Reply},
    ui::{
        progress_track,
        theme::{self, Caption as _},
    },
};
use std::{
    io,
    sync::atomic::{AtomicU64, Ordering},
    time::{Duration, Instant},
};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, BufReader};
use zeroize::Zeroizing;

pub(super) struct Download {
    version: String,
    digest: String,
    total: u64,
    received: AtomicU64,
    started: Instant,
}

impl Download {
    pub(super) fn new(release: &Release) -> Self {
        Self {
            version: release.version.clone(),
            digest: release.digest.clone(),
            total: release.size,
            received: AtomicU64::new(0),
            started: Instant::now(),
        }
    }

    pub(super) fn matches(&self, file: &Release) -> bool {
        self.version == file.version
            && !self.digest.is_empty()
            && self.digest == file.digest
            && self.total == file.size
            && self.received.load(Ordering::Relaxed) == self.total
    }

    pub(super) async fn fetch(&self) -> io::Result<Reply> {
        let body = serde_json::json!({
            "Driver":"release", "Op":"download-progress",
            "Target":self.version, "Key":self.digest
        });
        let mut child =
            queue::start_exchange(Zeroizing::new(body.to_string().into_bytes())).await?;
        let stdout = child.stdout.take().ok_or(io::ErrorKind::BrokenPipe)?;
        let reply = self.read(stdout).await?;
        if !child.wait().await?.success() {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(reply)
    }

    // A five-minute transfer sends at most ~3,002 decimal lines, followed
    // by one small JSON object. Only a verified file can enable installation.
    async fn read(&self, stream: impl AsyncRead + Unpin) -> io::Result<Reply> {
        let mut input = BufReader::new(stream.take(65537));
        let mut line = Vec::with_capacity(256);
        let mut remaining = 65536;
        let mut previous = 0;
        loop {
            line.clear();
            let n = input.read_until(b'\n', &mut line).await?;
            if n == 0 || n > remaining {
                return Err(io::ErrorKind::InvalidData.into());
            }
            remaining -= n;
            let Some(bytes) = line.strip_suffix(b"\n") else {
                return Ok(serde_json::from_slice(&line)?);
            };
            let count = serde_json::from_slice::<u64>(bytes)?;
            if count <= previous || count > self.total {
                return Err(io::ErrorKind::InvalidData.into());
            }
            previous = count;
            self.received.store(count, Ordering::Relaxed);
        }
    }

    pub(super) fn percent(&self) -> u8 {
        (100 * self.received.load(Ordering::Relaxed) / self.total.max(1)).min(100) as u8
    }

    pub(super) fn show(&self, ui: &mut Ui) {
        let done = self.received.load(Ordering::Relaxed);
        let total = self.total.max(1);
        let downloading = done > 0 && done < total;
        let title = if done == 0 {
            l("正在连接")
        } else if downloading {
            l("下载中")
        } else {
            l("正在校验安装包…")
        };
        ui.horizontal(|ui| {
            ui.spacing_mut().interact_size.y = 20.;
            ui.label(title);
            if downloading {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let percent = format!("{}%", done * 100 / total);
                    ui.label(percent);
                    let received = crate::ui::ssh::file_size(done);
                    let amount = received.strip_suffix(" MiB").unwrap_or(&received);
                    ui.caption(format!("{amount} / {}", crate::ui::ssh::file_size(total)));
                });
            }
        });
        let fraction = downloading.then(|| {
            let target = done as f32 / total as f32;
            if theme::motion_enabled(ui) {
                ui.ctx()
                    .animate_value_with_time(ui.id().with(("download", self.started)), target, 0.10)
                    .min(target)
            } else {
                target
            }
        });
        progress_track(ui, fraction, theme::colors(ui).primary, false);
        // The detailed view samples at 10 Hz. The sidebar uses a slower cadence.
        if ui.is_rect_visible(ui.min_rect()) && !ui.input(|i| i.viewport().minimized == Some(true))
        {
            ui.ctx().request_repaint_after(Duration::from_millis(100));
        }
    }
}

#[cfg(test)]
mod tests;
