//! Offscreen rendering for opt-in native interaction tests. Feed every frame so
//! the egui renderer sees the full font atlas and subsequent texture patches.
use eframe::{
    egui,
    egui_wgpu::{Renderer, ScreenDescriptor},
};
use std::path::Path;
use wgpu::*;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

pub(crate) struct Capture {
    device: Device,
    queue: Queue,
    renderer: Renderer,
}
impl Capture {
    const FORMAT: TextureFormat = TextureFormat::Rgba8Unorm;

    pub(crate) fn new(rt: &tokio::runtime::Runtime, ctx: &egui::Context) -> Result<Self> {
        rt.block_on(Self::open(ctx))
    }

    pub(crate) async fn open(ctx: &egui::Context) -> Result<Self> {
        Self::with_compiler(ctx, false).await
    }

    pub(crate) async fn with_compiler(ctx: &egui::Context, background: bool) -> Result<Self> {
        let adapter = Instance::new(&wgpu::InstanceDescriptor::from_env_or_default())
            .request_adapter(&Default::default())
            .await?;
        let (device, queue) = adapter
            .request_device(&wgpu::DeviceDescriptor {
                memory_hints: crate::graphics::memory(&adapter),
                required_limits: crate::graphics::limits(&adapter, wgpu::Limits::default()),
                ..Default::default()
            })
            .await?;
        super::theme::glass::install(ctx, &device, &queue, Self::FORMAT, background);
        let renderer = Renderer::new(&device, Self::FORMAT, Default::default());
        Ok(Self {
            device,
            queue,
            renderer,
        })
    }

    pub(crate) fn push(
        &mut self,
        ctx: &egui::Context,
        output: &egui::FullOutput,
        path: Option<&Path>,
    ) -> Result<()> {
        self.process(ctx, output, path, path.is_some())
    }

    /// Synchronous test submission without mapping, reading or encoding an image.
    pub(crate) fn present(&mut self, ctx: &egui::Context, output: &egui::FullOutput) -> Result<()> {
        self.process(ctx, output, None, true)
    }

    fn process(
        &mut self,
        ctx: &egui::Context,
        output: &egui::FullOutput,
        path: Option<&Path>,
        render: bool,
    ) -> Result<()> {
        for (id, delta) in &output.textures_delta.set {
            self.renderer
                .update_texture(&self.device, &self.queue, *id, delta);
        }
        if render {
            self.draw(ctx, output, path)?;
        }
        for id in &output.textures_delta.free {
            self.renderer.free_texture(id);
        }
        Ok(())
    }

    fn draw(
        &mut self,
        ctx: &egui::Context,
        output: &egui::FullOutput,
        path: Option<&Path>,
    ) -> Result<()> {
        let pixels_per_point = output.pixels_per_point;
        let dimensions = ctx.viewport_rect().size() * pixels_per_point;
        let width = dimensions.x.round() as u32;
        let height = dimensions.y.round() as u32;
        let screen = ScreenDescriptor {
            size_in_pixels: [width, height],
            pixels_per_point,
        };
        let size = Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        };
        let texture = self.device.create_texture(&TextureDescriptor {
            label: None,
            size,
            format: Self::FORMAT,
            dimension: TextureDimension::D2,
            mip_level_count: 1,
            sample_count: 1,
            usage: TextureUsages::COPY_SRC | TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        let view = texture.create_view(&Default::default());
        let jobs = ctx.tessellate(output.shapes.clone(), pixels_per_point);
        let mut encoder = self.device.create_command_encoder(&Default::default());
        let commands =
            self.renderer
                .update_buffers(&self.device, &self.queue, &mut encoder, &jobs, &screen);
        {
            let mut pass = encoder
                .begin_render_pass(&RenderPassDescriptor {
                    color_attachments: &[Some(RenderPassColorAttachment {
                        view: &view,
                        resolve_target: None,
                        depth_slice: None,
                        ops: Operations {
                            load: LoadOp::Clear(Color::BLACK),
                            store: StoreOp::Store,
                        },
                    })],
                    ..Default::default()
                })
                .forget_lifetime();
            self.renderer.render(&mut pass, &jobs, &screen);
        }
        let Some(path) = path else {
            self.queue
                .submit(commands.into_iter().chain([encoder.finish()]));
            self.device.poll(PollType::wait_indefinitely())?;
            return Ok(());
        };
        let stride = (width * 4).next_multiple_of(COPY_BYTES_PER_ROW_ALIGNMENT);
        let buffer = self.device.create_buffer(&BufferDescriptor {
            label: None,
            size: u64::from(stride) * u64::from(height),
            usage: BufferUsages::MAP_READ | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        encoder.copy_texture_to_buffer(
            texture.as_image_copy(),
            TexelCopyBufferInfo {
                buffer: &buffer,
                layout: TexelCopyBufferLayout {
                    bytes_per_row: Some(stride),
                    ..Default::default()
                },
            },
            size,
        );
        self.queue
            .submit(commands.into_iter().chain([encoder.finish()]));
        buffer
            .slice(..)
            .map_async(MapMode::Read, |r| assert!(r.is_ok()));
        self.device.poll(PollType::wait_indefinitely())?;
        let data = buffer.slice(..).get_mapped_range();
        let mut pixels = Vec::with_capacity((width * height * 4) as usize);
        for row in data.chunks_exact(stride as usize) {
            pixels.extend_from_slice(&row[..(width * 4) as usize]);
        }
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        image::save_buffer(path, &pixels, width, height, image::ColorType::Rgba8)?;
        Ok(())
    }
}
