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
    renderer: std::sync::Arc<egui::epaint::mutex::RwLock<Renderer>>,
}
impl Capture {
    pub(crate) fn texture_limit(&self) -> usize {
        self.device.limits().max_texture_dimension_2d as usize
    }
    const FORMAT: TextureFormat = TextureFormat::Rgba8Unorm;

    pub(crate) fn new(rt: &tokio::runtime::Runtime, ctx: &egui::Context) -> Result<Self> {
        rt.block_on(Self::open(ctx))
    }

    pub(crate) async fn open(ctx: &egui::Context) -> Result<Self> {
        Self::with_compiler(ctx, false).await
    }

    pub(crate) async fn with_compiler(ctx: &egui::Context, background: bool) -> Result<Self> {
        let setup = crate::graphics::capture_device().await?;
        let (device, queue) = (setup.device, setup.queue);
        let renderer = std::sync::Arc::new(egui::epaint::mutex::RwLock::new(Renderer::new(
            &device,
            Self::FORMAT,
            Default::default(),
        )));
        super::theme::glass::install(ctx, &device, &queue, Self::FORMAT, &renderer, background);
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
                .write()
                .update_texture(&self.device, &self.queue, *id, delta);
        }
        if render {
            self.draw(ctx, output, path)?;
        }
        for id in &output.textures_delta.free {
            self.renderer.write().free_texture(id);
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
        let commands = self.renderer.write().update_buffers(
            &self.device,
            &self.queue,
            &mut encoder,
            &jobs,
            &screen,
        );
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
            self.renderer.read().render(&mut pass, &jobs, &screen);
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

/// Compare the production font budget against the full device width.
/// Check the first upload, new glyphs, DPI changes and a 4096px preview.
#[test]
#[ignore = "native GPU and FDSHELL_GLASS_PATH"]
fn atlas_density_capture() -> Result<()> {
    let root = std::path::PathBuf::from(std::env::var("FDSHELL_GLASS_PATH")?);
    let rt = tokio::runtime::Runtime::new()?;
    for compact in [false, true] {
        let ctx = egui::Context::default();
        crate::apply_mono(&ctx, crate::desktop_fonts(), Default::default());
        super::theme::install(&ctx);
        if compact {
            ctx.add_plugin(crate::graphics::FontSheet::default());
        }
        let mut cap = Capture::new(&rt, &ctx)?;
        let side = cap.texture_limit();
        for (i, scale) in [1., 1.25, 1.5, 2., 1.].into_iter().enumerate() {
            let mut raw = egui::RawInput {
                max_texture_side: (i == 0).then_some(side),
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(460., 105.),
                )),
                ..Default::default()
            };
            raw.viewports
                .get_mut(&egui::ViewportId::ROOT)
                .ok_or("missing root viewport")?
                .native_pixels_per_point = Some(scale);
            let out = ctx.run(raw, |ctx| {
                let w = ctx.fonts(|f| f.font_image_size()[0]);
                assert_eq!(
                    w,
                    side.min(if compact {
                        crate::graphics::INITIAL_ATLAS
                    } else {
                        16384
                    })
                );
                egui::CentralPanel::default().show(ctx, |ui| {
                    ui.heading("数据库 · SQL / 消息队列");
                    ui.label(format!("订单 {i}   已连接    2026-05-22 09:12:25.000"));
                    ui.monospace("SELECT id, '上海' FROM orders WHERE id > 12;");
                    let image = ctx.load_texture(
                        "preview",
                        egui::ColorImage::filled([4096, 128], egui::Color32::GREEN),
                        Default::default(),
                    );
                    // Match the SFTP viewer's texture path and require visible
                    // content, not just equal captures of a missing texture.
                    let (rect, _) =
                        ui.allocate_exact_size(egui::vec2(384., 12.), egui::Sense::hover());
                    ui.painter().image(
                        image.id(),
                        rect,
                        egui::Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1., 1.)),
                        egui::Color32::WHITE,
                    );
                });
            });
            let path = root.join(format!("sheet-{i}-{compact}.png"));
            cap.push(&ctx, &out, Some(&path))?;
            let rgb = image::open(&path)?.into_rgb8();
            assert!(
                rgb.pixels().filter(|p| p.0 == [0, 255, 0]).count() >= 3000,
                "missing 4096px preview, DPI {scale}"
            );
            if compact {
                let reference = root.join(format!("sheet-{i}-false.png"));
                assert!(
                    std::fs::read(reference)? == std::fs::read(&path)?,
                    "DPI {scale}"
                );
            }
        }
    }
    Ok(())
}
