mod text;
use crate::view::Frame;
use figleaf::{
    Canvas,
    render::{CachedLayer, Renderer},
    text::{Axis, FontSource, coretext::CoreText},
};
use std::{rc::Rc, sync::Arc};
use text::Fonts;
use wgpu::*;
use winit::window::Window;
pub struct Gpu {
    device: Device,
    queue: Queue,
    renderer: Renderer,
    base: CachedLayer<Rc<Canvas>>,
    pub text: Fonts,
    surface: Option<(Surface<'static>, SurfaceConfiguration)>,
}
/// The system font at the design's three weights: regular, semibold and medium.
pub fn fonts() -> CoreText {
    let bytes = std::fs::read("/System/Library/Fonts/SFNS.ttf").unwrap();
    CoreText::new(&[
        Some(FontSource {
            bytes: &bytes,
            axes: &[],
        }),
        Some(FontSource {
            bytes: &bytes,
            axes: &[Axis {
                tag: *b"wght",
                value: 590.,
            }],
        }),
        Some(FontSource {
            bytes: &bytes,
            axes: &[Axis {
                tag: *b"wght",
                value: 510.,
            }],
        }),
    ])
    .unwrap()
}
impl Gpu {
    pub fn new(window: Option<Arc<Window>>) -> Self {
        let instance = Instance::new(InstanceDescriptor::new_without_display_handle());
        let surface = window.map(|w| instance.create_surface(w).unwrap());
        let adapter = pollster::block_on(instance.request_adapter(&RequestAdapterOptions {
            compatible_surface: surface.as_ref(),
            ..Default::default()
        }))
        .unwrap();
        let (device, queue) =
            pollster::block_on(adapter.request_device(&Default::default())).unwrap();
        let format = TextureFormat::Bgra8Unorm;
        let surface = surface.map(|s| {
            let mut config = s.get_default_config(&adapter, 1, 1).unwrap();
            config.format = format;
            // Keep the picture's alpha, so the desktop shows through the window.
            let modes = s.get_capabilities(&adapter).alpha_modes;
            for mode in [
                CompositeAlphaMode::PreMultiplied,
                CompositeAlphaMode::PostMultiplied,
            ] {
                if modes.contains(&mode) {
                    config.alpha_mode = mode;
                }
            }
            config.width = 0;
            (s, config)
        });
        let renderer = Renderer::new(&device, format);
        // Compile pipelines before the autoplay probe times its first frame.
        // The cached texture itself is allocated on the first inline frame.
        let base = CachedLayer::new(&device, format);
        let text = Fonts::new(fonts());
        Self {
            device,
            queue,
            renderer,
            base,
            text,
            surface,
        }
    }
    fn paint(&mut self, c: &Frame, size: [u32; 2], scale: f32, tex: &Texture) {
        if let Some(canvas) = &c.base {
            self.base
                .prepare(
                    &self.device,
                    &self.queue,
                    canvas,
                    size,
                    scale,
                    &mut self.text,
                    |key| Ok((**key).clone()),
                )
                .unwrap();
        }
        self.renderer
            .prepare(
                &self.device,
                &self.queue,
                &c.live,
                size,
                scale,
                &mut self.text,
            )
            .unwrap();
        let view = tex.create_view(&Default::default());
        let mut encoder = self.device.create_command_encoder(&Default::default());
        if c.base.is_some() {
            self.base.refresh(&mut encoder, Color::TRANSPARENT);
        }
        {
            let mut pass = encoder.begin_render_pass(&RenderPassDescriptor {
                color_attachments: &[Some(RenderPassColorAttachment {
                    view: &view,
                    resolve_target: None,
                    depth_slice: None,
                    ops: Operations {
                        load: LoadOp::Clear(Color::TRANSPARENT),
                        store: StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
            if c.base.is_some() {
                self.base.draw(&mut pass);
            }
            self.renderer.draw(&mut pass);
        }
        self.queue.submit([encoder.finish()]);
    }
    pub fn draw(&mut self, c: &Frame, w: &Window) -> bool {
        let size = w.inner_size();
        if size.width == 0 || size.height == 0 {
            return false;
        }
        let (s, config) = self.surface.as_mut().unwrap();
        if (config.width, config.height) != (size.width, size.height) {
            config.width = size.width;
            config.height = size.height;
            s.configure(&self.device, config);
        }
        let frame = match s.get_current_texture() {
            CurrentSurfaceTexture::Success(t) | CurrentSurfaceTexture::Suboptimal(t) => t,
            _ => {
                config.width = 0;
                return false;
            }
        };
        self.paint(
            c,
            [size.width, size.height],
            w.scale_factor() as f32,
            &frame.texture,
        );
        self.queue.present(frame);
        true
    }
    pub fn offscreen(&mut self, c: &Frame, size: [f32; 2]) -> Texture {
        let scale = 2.;
        let [width, height] = size.map(|v| (v * scale) as u32);
        let extent = Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        };
        let texture = self.device.create_texture(&TextureDescriptor {
            label: None,
            size: extent,
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format: TextureFormat::Bgra8Unorm,
            usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        self.paint(c, [width, height], scale, &texture);
        assert!(
            self.renderer.problems().is_empty(),
            "{:?}",
            self.renderer.problems()
        );
        if c.base.is_some() {
            assert!(
                self.base.problems().is_empty(),
                "{:?}",
                self.base.problems()
            );
        }
        texture
    }
    pub fn capture(&mut self, c: &Frame, size: [f32; 2], path: &std::path::Path) {
        let texture = self.offscreen(c, size);
        let extent = texture.size();
        let (width, height) = (extent.width, extent.height);
        let mut encoder = self.device.create_command_encoder(&Default::default());
        let stride = (width * 4).div_ceil(256) * 256;
        let readback = self.device.create_buffer(&BufferDescriptor {
            label: None,
            size: u64::from(stride * height),
            usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        encoder.copy_texture_to_buffer(
            TexelCopyTextureInfo {
                texture: &texture,
                mip_level: 0,
                origin: Origin3d::ZERO,
                aspect: TextureAspect::All,
            },
            TexelCopyBufferInfo {
                buffer: &readback,
                layout: TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(stride),
                    rows_per_image: Some(height),
                },
            },
            extent,
        );
        self.queue.submit([encoder.finish()]);
        let (tx, rx) = std::sync::mpsc::channel();
        readback.slice(..).map_async(MapMode::Read, move |r| {
            let _ = tx.send(r);
        });
        self.device
            .poll(PollType::Wait {
                submission_index: None,
                timeout: Some(std::time::Duration::from_secs(30)),
            })
            .unwrap();
        rx.recv_timeout(std::time::Duration::from_secs(30))
            .unwrap()
            .unwrap();
        let mapped = readback.slice(..).get_mapped_range().unwrap();
        let mut pixels: Vec<u8> = mapped
            .chunks(stride as usize)
            .flat_map(|row| &row[..width as usize * 4])
            .copied()
            .collect();
        for p in pixels.as_chunks_mut::<4>().0 {
            p.swap(0, 2);
            // The renderer multiplies colours by alpha. A PNG does not.
            let alpha = u32::from(p[3].max(1));
            for v in &mut p[..3] {
                *v = (u32::from(*v) * 255 / alpha).min(255) as u8
            }
        }
        let mut png = png::Encoder::new(std::fs::File::create(path).unwrap(), width, height);
        png.set_color(png::ColorType::Rgba);
        png.write_header()
            .unwrap()
            .write_image_data(&pixels)
            .unwrap();
    }
}
