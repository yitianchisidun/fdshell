//! Allocate one graphics device. Initializing DX12 alongside Vulkan keeps
//! large driver heaps alive even when no DX12 commands are ever submitted.
use eframe::egui_wgpu::{WgpuConfiguration, WgpuSetup, WgpuSetupCreateNew, WgpuSetupExisting};

fn limits(adapter: &wgpu::Adapter, mut limits: wgpu::Limits) -> wgpu::Limits {
    // Only D3D12 allocates a shader-visible heap of this size up front.
    // This is the number of simultaneous GPU bindings, not rows or glyphs.
    if adapter.get_info().backend == wgpu::Backend::Dx12 {
        limits.max_non_sampler_bindings = limits.max_non_sampler_bindings.min(8192);
    }
    limits
}

fn memory(adapter: &wgpu::Adapter) -> wgpu::MemoryHints {
    // The UI updates small buffers and atlas regions. Large dedicated textures
    // can exceed this chunk size. These are allocation hints, not image limits.
    let first = match adapter.get_info().backend {
        wgpu::Backend::Vulkan => 128 * 1024,
        wgpu::Backend::Dx12 => 4 * 1024 * 1024,
        _ => return wgpu::MemoryHints::MemoryUsage,
    };
    wgpu::MemoryHints::Manual {
        suballocated_device_memory_block_size: first..(first * 2).max(2 * 1024 * 1024),
    }
}

pub(super) async fn configuration() -> WgpuConfiguration {
    let mut options = WgpuConfiguration::default();
    if let WgpuSetup::CreateNew(create) = &mut options.wgpu_setup {
        let previous = create.device_descriptor.clone();
        create.device_descriptor = std::sync::Arc::new(move |adapter| {
            let mut descriptor = previous(adapter);
            descriptor.memory_hints = memory(adapter);
            descriptor.required_limits = limits(adapter, descriptor.required_limits);
            descriptor
        });
        #[cfg(windows)]
        if create
            .instance_descriptor
            .backends
            .contains(wgpu::Backends::VULKAN)
            && let Some(device) = low_power_device(create).await
        {
            // Vulkan clamps this hint to the surface's supported range. Limit
            // queued frames on integrated GPUs sharing system memory. Never
            // wait on the UI thread or change the renderer on a failed probe.
            if device.adapter.get_info().device_type == wgpu::DeviceType::IntegratedGpu {
                options.desired_maximum_frame_latency = Some(1);
            }
            options.wgpu_setup = WgpuSetup::Existing(device);
            return options;
        }
        #[cfg(windows)]
        {
            create.instance_descriptor.backends = wgpu::Backends::DX12;
        }
    }
    options
}

#[cfg(windows)]
async fn low_power_device(create: &WgpuSetupCreateNew) -> Option<WgpuSetupExisting> {
    // A missing loader, CPU-only driver, unsupported limits or failed device
    // request all take the normal eframe DX12 path. WGPU_BACKEND=dx12 skips
    // the probe entirely. Only load the system Vulkan runtime.
    let system = winsafe::GetSystemDirectory().ok()?;
    let _loader = winsafe::HINSTANCE::LoadLibrary(&format!(r"{system}\vulkan-1.dll")).ok()?;
    let mut config = create.instance_descriptor.clone();
    config.backends = wgpu::Backends::VULKAN;
    let instance = wgpu::Instance::new(&config);
    let adapter = instance
        .request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::from_env()
                .unwrap_or(wgpu::PowerPreference::LowPower),
            ..Default::default()
        })
        .await
        .ok()?;
    if adapter.get_info().device_type == wgpu::DeviceType::Cpu {
        return None;
    }
    let (device, queue) = adapter
        .request_device(&(create.device_descriptor)(&adapter))
        .await
        .ok()?;
    Some(WgpuSetupExisting {
        instance,
        adapter,
        device,
        queue,
    })
}

// Headless runs must select the same adapter and allocator as desktop.
// The fallback has no surface and therefore requests its device directly.
#[cfg(test)]
pub(super) async fn capture_device() -> Result<WgpuSetupExisting, Box<dyn std::error::Error>> {
    match configuration().await.wgpu_setup {
        WgpuSetup::Existing(setup) => Ok(setup),
        WgpuSetup::CreateNew(create) => {
            let instance = wgpu::Instance::new(&create.instance_descriptor);
            let adapter = instance
                .request_adapter(&wgpu::RequestAdapterOptions {
                    power_preference: create.power_preference,
                    ..Default::default()
                })
                .await?;
            let (device, queue) = adapter
                .request_device(&(create.device_descriptor)(&adapter))
                .await?;
            Ok(WgpuSetupExisting {
                instance,
                adapter,
                device,
                queue,
            })
        }
    }
}

// This integrated Vulkan driver keeps upload pools for each in-flight
// submission. Recycle completed work before the next buffer upload. Only
// spend spare time on ordinary display frames, never wait without a limit.
pub(super) fn install_reuse(ctx: &crate::egui::Context, state: &eframe::egui_wgpu::RenderState) {
    let info = state.adapter.get_info();
    if info.backend == wgpu::Backend::Vulkan
        && info.device_type == wgpu::DeviceType::IntegratedGpu
        && info.vendor == 0x1002
        && info.device == 0x1636
    {
        ctx.add_plugin(FrameReuse {
            device: state.device.clone(),
            started: std::time::Instant::now(),
            misses: 0,
        });
    }
}

struct FrameReuse {
    device: wgpu::Device,
    started: std::time::Instant,
    misses: u8,
}

impl FrameReuse {
    fn budget(interval: f32, elapsed: std::time::Duration) -> std::time::Duration {
        use std::time::Duration;
        if !(0.013..=0.040).contains(&interval) {
            return Duration::ZERO;
        }
        Duration::from_millis(8)
            .saturating_sub(elapsed)
            .min(Duration::from_micros(2500))
    }
}

impl crate::egui::Plugin for FrameReuse {
    fn debug_name(&self) -> &'static str {
        "fdshell/frame-reuse"
    }

    fn on_begin_pass(&mut self, _: &crate::egui::Context) {
        self.started = std::time::Instant::now();
    }

    fn on_end_pass(&mut self, ctx: &crate::egui::Context) {
        if self.misses >= 3
            || ctx.will_discard()
            || ctx.viewport_id() != crate::egui::ViewportId::ROOT
        {
            return;
        }
        // Never wait on a submitted frame during direct manipulation.
        let interval = ctx.input(|i| {
            if i.pointer.any_down() {
                0.
            } else {
                i.unstable_dt
            }
        });
        let budget = Self::budget(interval, self.started.elapsed());
        let mode = if budget.is_zero() {
            wgpu::PollType::Poll
        } else {
            wgpu::PollType::Wait {
                submission_index: None,
                timeout: Some(budget),
            }
        };
        let start = std::time::Instant::now();
        let result = self.device.poll(mode);
        if start.elapsed() > std::time::Duration::from_millis(4) {
            self.misses = 3;
        } else if result.is_err() {
            self.misses += 1;
        } else if !budget.is_zero() {
            self.misses = 0;
        }
    }
}

#[test]
fn gpu_reuse_skips_fast_displays_stalls_and_busy_frames() {
    use std::time::Duration;
    for dt in [1. / 144., 1. / 90., 0., 1., f32::NAN] {
        assert!(FrameReuse::budget(dt, Duration::ZERO).is_zero());
    }
    let budget = |ms| FrameReuse::budget(1. / 60., Duration::from_millis(ms));
    assert_eq!(budget(0), Duration::from_micros(2500));
    assert_eq!(budget(7), Duration::from_millis(1));
    assert!(budget(12).is_zero());
}

// Keep the initial font sheet compact. This is an egui upload limit, never
// a device or viewport limit. Preserve the largest supported image preview.
// Grow back to the native ceiling before a dense atlas would start thrashing.
#[derive(Default)]
pub(super) struct FontSheet {
    ceiling: Option<usize>,
    expanded: bool,
}
pub(super) const INITIAL_ATLAS: usize = 2048;

impl crate::egui::Plugin for FontSheet {
    fn debug_name(&self) -> &'static str {
        "fdshell/font-sheet"
    }

    fn input_hook(&mut self, raw: &mut crate::egui::RawInput) {
        if let Some(side) = raw.max_texture_side {
            self.ceiling = Some(side);
        }
        raw.max_texture_side = self.ceiling.map(|side| {
            if self.expanded {
                side
            } else {
                side.min(INITIAL_ATLAS)
            }
        });
    }

    fn on_begin_pass(&mut self, ctx: &crate::egui::Context) {
        // egui sizes its atlas before on_begin_pass. Never clamp subsequent
        // user image uploads, including in secondary viewports.
        if let Some(side) = self.ceiling
            && !self.expanded
            && side > INITIAL_ATLAS
        {
            ctx.input_mut(|i| i.max_texture_side = side);
        }
    }

    fn on_end_pass(&mut self, ctx: &crate::egui::Context) {
        if !self.expanded && self.ceiling.is_some_and(|n| n > INITIAL_ATLAS) {
            self.expanded = ctx.fonts(|f| f.font_image_size()[1] >= INITIAL_ATLAS / 2);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::FontSheet;
    use crate::egui::{self, Plugin};

    #[test]
    fn font_budget_follows_the_device_and_restores_capacity() {
        let mut sheet = FontSheet::default();
        for (side, expected) in [
            (None, None),
            (Some(2048), Some(2048)),
            (Some(8192), Some(super::INITIAL_ATLAS)),
            (None, Some(super::INITIAL_ATLAS)),
        ] {
            let mut raw = egui::RawInput {
                max_texture_side: side,
                ..Default::default()
            };
            sheet.input_hook(&mut raw);
            assert_eq!(raw.max_texture_side, expected);
        }
        let ctx = egui::Context::default();
        let _ = ctx.run(
            egui::RawInput {
                max_texture_side: Some(4096),
                ..Default::default()
            },
            |ctx| {
                ctx.fonts_mut(|f| {
                    for size in [170., 180., 190., 200.] {
                        f.layout_no_wrap(
                            (33u8..127).map(char::from).collect(),
                            egui::FontId::monospace(size),
                            egui::Color32::WHITE,
                        );
                    }
                });
                sheet.on_end_pass(ctx);
            },
        );
        let mut raw = egui::RawInput::default();
        sheet.input_hook(&mut raw);
        assert_eq!(raw.max_texture_side, Some(8192));
        raw.max_texture_side = Some(2048);
        sheet.input_hook(&mut raw);
        assert_eq!(raw.max_texture_side, Some(2048));
    }
}
