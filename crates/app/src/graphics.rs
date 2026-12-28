//! Allocate one graphics device. Initializing DX12 alongside Vulkan keeps
//! large driver heaps alive even when no DX12 commands are ever submitted.
use eframe::egui_wgpu::{WgpuConfiguration, WgpuSetup, WgpuSetupCreateNew, WgpuSetupExisting};

pub(super) fn limits(adapter: &wgpu::Adapter, mut limits: wgpu::Limits) -> wgpu::Limits {
    // Only D3D12 allocates a shader-visible heap of this size up front.
    // This is the number of simultaneous GPU bindings, not rows or glyphs.
    if adapter.get_info().backend == wgpu::Backend::Dx12 {
        limits.max_non_sampler_bindings = limits.max_non_sampler_bindings.min(8192);
    }
    limits
}

pub(super) fn memory(adapter: &wgpu::Adapter) -> wgpu::MemoryHints {
    // The UI updates small buffers and atlas regions. Large dedicated textures
    // can exceed this chunk size. These are allocation hints, not image limits.
    let first = match adapter.get_info().backend {
        wgpu::Backend::Vulkan => 512 * 1024,
        wgpu::Backend::Dx12 => 4 * 1024 * 1024,
        _ => return wgpu::MemoryHints::MemoryUsage,
    };
    wgpu::MemoryHints::Manual {
        suballocated_device_memory_block_size: first..8 * 1024 * 1024,
    }
}

pub(super) fn configuration() -> WgpuConfiguration {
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
            && let Some(device) = low_power_device(create)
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
fn low_power_device(create: &WgpuSetupCreateNew) -> Option<WgpuSetupExisting> {
    // A missing loader, CPU-only driver, unsupported limits or failed device
    // request all take the normal eframe DX12 path. WGPU_BACKEND=dx12 skips
    // the probe entirely. Only load the system Vulkan runtime.
    let system = winsafe::GetSystemDirectory().ok()?;
    let _loader = winsafe::HINSTANCE::LoadLibrary(&format!(r"{system}\vulkan-1.dll")).ok()?;
    let mut config = create.instance_descriptor.clone();
    config.backends = wgpu::Backends::VULKAN;
    let instance = wgpu::Instance::new(&config);
    let runtime = tokio::runtime::Builder::new_current_thread().build().ok()?;
    let adapter = runtime
        .block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference:
                wgpu::PowerPreference::from_env().unwrap_or(wgpu::PowerPreference::LowPower),
            ..Default::default()
        }))
        .ok()?;
    if adapter.get_info().device_type == wgpu::DeviceType::Cpu {
        return None;
    }
    let (device, queue) = runtime
        .block_on(adapter.request_device(&(create.device_descriptor)(&adapter)))
        .ok()?;
    Some(WgpuSetupExisting {
        instance,
        adapter,
        device,
        queue,
    })
}

// Keep the initial font sheet compact. This is an egui upload limit, never
// a device or viewport limit. Preserve the largest supported image preview.
// Grow back to the native ceiling before a dense atlas would start thrashing.
#[derive(Default)]
pub(super) struct FontSheet {
    ceiling: Option<usize>,
    expanded: bool,
}
impl crate::egui::Plugin for FontSheet {
    fn debug_name(&self) -> &'static str {
        "fdshell/font-sheet"
    }

    fn input_hook(&mut self, raw: &mut crate::egui::RawInput) {
        if let Some(side) = raw.max_texture_side {
            self.ceiling = Some(side);
        }
        raw.max_texture_side = self
            .ceiling
            .map(|side| if self.expanded { side } else { side.min(4096) });
    }

    fn on_end_pass(&mut self, ctx: &crate::egui::Context) {
        if !self.expanded && self.ceiling.is_some_and(|n| n > 4096) {
            self.expanded = ctx.fonts(|f| f.font_image_size()[1] >= 2048);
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
            (Some(8192), Some(4096)),
            (None, Some(4096)),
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
