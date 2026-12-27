//! Bounded DX12 startup workaround, independent of animations and materials.
use std::time::{Duration, Instant};

use crate::egui;

// In the minimal eframe reproducer the driver worker was still busy after
// 121 frames and asleep by 131. Include a few frames for initial resizing.
// Do not apply to untested adapters or newer drivers. See docs/05-verification.md.
const FRAME_LIMIT: u64 = 136;
const TIME_LIMIT: Duration = Duration::from_secs(6);

pub(crate) struct Startup(Instant);

impl Startup {
    pub(crate) fn for_adapter(info: &wgpu::AdapterInfo) -> Option<Self> {
        (info.backend == wgpu::Backend::Dx12
            && info.vendor == 0x1002
            && info.device == 0x1636
            && info.driver == "31.0.21925.1001")
            .then(|| Self(Instant::now()))
    }

    pub(crate) fn advance(&self, ctx: &egui::Context) -> bool {
        let pending = Self::pending(ctx.cumulative_frame_nr(), self.0.elapsed());
        // No timer, no work while minimized. On restore the same absolute
        // deadline applies. Never restart on focus, settings or tab changes.
        if pending && !ctx.input(|i| i.viewport().minimized == Some(true)) {
            ctx.request_repaint();
        }
        pending
    }

    fn pending(frames: u64, elapsed: Duration) -> bool {
        frames < FRAME_LIMIT && elapsed < TIME_LIMIT
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_reproduced_driver_and_backend_are_eligible() {
        let mut info = wgpu::AdapterInfo {
            backend: wgpu::Backend::Dx12,
            vendor: 0x1002,
            device: 0x1636,
            driver: "31.0.21925.1001".to_owned(),
            device_type: wgpu::DeviceType::IntegratedGpu,
            name: String::new(),
            driver_info: String::new(),
        };
        assert!(Startup::for_adapter(&info).is_some());
        info.device += 1;
        assert!(Startup::for_adapter(&info).is_none());
        info.device -= 1;
        info.vendor += 1;
        assert!(Startup::for_adapter(&info).is_none());
        info.vendor -= 1;
        info.backend = wgpu::Backend::Vulkan;
        assert!(Startup::for_adapter(&info).is_none());
        info.backend = wgpu::Backend::Dx12;
        info.driver.push('0');
        assert!(Startup::for_adapter(&info).is_none());
    }

    #[test]
    fn either_cutoff_ends_startup() {
        assert!(Startup::pending(121, Duration::from_secs(2)));
        assert!(!Startup::pending(FRAME_LIMIT, Duration::ZERO));
        assert!(!Startup::pending(0, TIME_LIMIT));
        assert!(!Startup::pending(u64::MAX, Duration::MAX));
    }
}
