//! Drawing a [`Scene`] with the GPU: one small pipeline for rectangles, and
//! glyphon for text. The same code draws to a window surface and to an
//! off-screen texture (used for screenshots).

use std::{ops::Range, path::Path};

use anyhow::{Context, anyhow};
use glyphon::{
    Cache, FontSystem, Resolution, SwashCache, TextArea, TextAtlas, TextBounds, TextRenderer,
    Viewport,
};

use crate::scene::{Rgba, Scene};

pub struct Gpu {
    pub instance: wgpu::Instance,
    pub adapter: wgpu::Adapter,
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
}

impl Gpu {
    /// Pick an adapter (one that can present to `surface`, if given) and
    /// open a device on it.
    pub async fn new(
        instance: wgpu::Instance,
        surface: Option<&wgpu::Surface<'_>>,
    ) -> anyhow::Result<Gpu> {
        let adapter = instance
            .request_adapter(&wgpu::RequestAdapterOptions {
                compatible_surface: surface,
                ..Default::default()
            })
            .await
            .context("no usable graphics adapter")?;
        let (device, queue) = adapter
            .request_device(&wgpu::DeviceDescriptor::default())
            .await
            .context("could not open the graphics device")?;
        Ok(Gpu {
            instance,
            adapter,
            device,
            queue,
        })
    }
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct Vertex {
    position: [f32; 2],
    color: [f32; 4],
}

const QUAD_SHADER: &str = r#"
struct VertexOutput {
    @builtin(position) position: vec4<f32>,
    @location(0) color: vec4<f32>,
};

@vertex
fn vs_main(@location(0) position: vec2<f32>, @location(1) color: vec4<f32>) -> VertexOutput {
    var out: VertexOutput;
    out.position = vec4<f32>(position, 0.0, 1.0);
    out.color = color;
    return out;
}

@fragment
fn fs_main(in: VertexOutput) -> @location(0) vec4<f32> {
    return in.color;
}
"#;

/// Draws scenes into targets of one texture format.
pub struct Painter {
    format: wgpu::TextureFormat,
    quad_pipeline: wgpu::RenderPipeline,
    quad_buffer: wgpu::Buffer,
    /// How many vertices `quad_buffer` holds.
    quad_capacity: usize,
    vertices: Vec<Vertex>,
    swash: SwashCache,
    atlas: TextAtlas,
    viewport: Viewport,
    /// One text renderer per layer, since each holds the glyphs of exactly
    /// one batch of text.
    text: Vec<TextRenderer>,
}

impl Painter {
    pub fn new(gpu: &Gpu, format: wgpu::TextureFormat) -> Self {
        let device = &gpu.device;
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("quad shader"),
            source: wgpu::ShaderSource::Wgsl(QUAD_SHADER.into()),
        });
        let vertex_layout = wgpu::VertexBufferLayout {
            array_stride: size_of::<Vertex>() as wgpu::BufferAddress,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &wgpu::vertex_attr_array![0 => Float32x2, 1 => Float32x4],
        };
        let quad_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("quad pipeline"),
            layout: None,
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_main"),
                buffers: &[Some(vertex_layout)],
                compilation_options: wgpu::PipelineCompilationOptions::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_main"),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: wgpu::PipelineCompilationOptions::default(),
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            cache: None,
            multiview_mask: None,
        });

        let quad_capacity = 6 * 512;
        let quad_buffer = Self::quad_buffer(device, quad_capacity);

        let cache = Cache::new(device);
        let viewport = Viewport::new(device, &cache);
        let atlas = TextAtlas::new(device, &gpu.queue, &cache, format);

        Painter {
            format,
            quad_pipeline,
            quad_buffer,
            quad_capacity,
            vertices: Vec::new(),
            swash: SwashCache::new(),
            atlas,
            viewport,
            text: Vec::new(),
        }
    }

    fn quad_buffer(device: &wgpu::Device, vertices: usize) -> wgpu::Buffer {
        device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("quads"),
            size: (vertices * size_of::<Vertex>()) as wgpu::BufferAddress,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        })
    }

    /// A colour as the render target expects it: linear if the target does
    /// the sRGB encoding itself, unchanged otherwise.
    fn color(&self, c: Rgba) -> [f32; 4] {
        let channel = |v: u8| {
            let v = v as f32 / 255.0;
            if !self.format.is_srgb() {
                v
            } else if v <= 0.04045 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        };
        [channel(c.0), channel(c.1), channel(c.2), c.3 as f32 / 255.0]
    }

    /// Draw `scene` into `target`, which is `width` by `height` pixels.
    pub fn paint(
        &mut self,
        gpu: &Gpu,
        fonts: &mut FontSystem,
        target: &wgpu::TextureView,
        (width, height): (u32, u32),
        scene: &Scene<'_>,
    ) -> anyhow::Result<()> {
        // Rectangles of every layer go into one vertex buffer: two triangles
        // each, already in clip space.
        self.vertices.clear();
        let (w, h) = (width.max(1) as f32, height.max(1) as f32);
        let mut quad_ranges: Vec<Range<u32>> = Vec::with_capacity(scene.layers.len());
        for layer in &scene.layers {
            let start = self.vertices.len() as u32;
            for quad in layer.quads {
                let color = self.color(quad.color);
                let left = quad.x / w * 2.0 - 1.0;
                let right = (quad.x + quad.w) / w * 2.0 - 1.0;
                let top = 1.0 - quad.y / h * 2.0;
                let bottom = 1.0 - (quad.y + quad.h) / h * 2.0;
                for position in [
                    [left, top],
                    [right, top],
                    [left, bottom],
                    [left, bottom],
                    [right, top],
                    [right, bottom],
                ] {
                    self.vertices.push(Vertex { position, color });
                }
            }
            quad_ranges.push(start..self.vertices.len() as u32);
        }
        if self.vertices.len() > self.quad_capacity {
            self.quad_capacity = self.vertices.len().next_power_of_two();
            self.quad_buffer = Self::quad_buffer(&gpu.device, self.quad_capacity);
        }
        gpu.queue
            .write_buffer(&self.quad_buffer, 0, bytemuck::cast_slice(&self.vertices));

        // Text, one batch per layer.
        self.viewport
            .update(&gpu.queue, Resolution { width, height });
        while self.text.len() < scene.layers.len() {
            self.text.push(TextRenderer::new(
                &mut self.atlas,
                &gpu.device,
                wgpu::MultisampleState::default(),
                None,
            ));
        }
        for (layer, renderer) in scene.layers.iter().zip(&mut self.text) {
            let areas = layer.texts.iter().map(|block| TextArea {
                buffer: block.buffer,
                left: block.x,
                top: block.y,
                scale: 1.0,
                bounds: TextBounds {
                    left: block.clip[0].floor() as i32,
                    top: block.clip[1].floor() as i32,
                    right: block.clip[2].ceil() as i32,
                    bottom: block.clip[3].ceil() as i32,
                },
                default_color: glyphon::Color::rgba(
                    block.color.0,
                    block.color.1,
                    block.color.2,
                    block.color.3,
                ),
                custom_glyphs: &[],
            });
            renderer
                .prepare(
                    &gpu.device,
                    &gpu.queue,
                    fonts,
                    &mut self.atlas,
                    &self.viewport,
                    areas,
                    &mut self.swash,
                )
                .map_err(|e| anyhow!("could not prepare text: {e:?}"))?;
        }

        let background = self.color(scene.background);
        let mut encoder = gpu
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor { label: None });
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: None,
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: target,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color {
                            r: background[0] as f64,
                            g: background[1] as f64,
                            b: background[2] as f64,
                            a: 1.0,
                        }),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            // Bottom layer first: its rectangles, then its text.
            for (range, renderer) in quad_ranges.into_iter().zip(&self.text) {
                if !range.is_empty() {
                    pass.set_pipeline(&self.quad_pipeline);
                    pass.set_vertex_buffer(0, self.quad_buffer.slice(..));
                    pass.draw(range, 0..1);
                }
                renderer
                    .render(&self.atlas, &self.viewport, &mut pass)
                    .map_err(|e| anyhow!("could not draw text: {e:?}"))?;
            }
        }
        gpu.queue.submit(Some(encoder.finish()));
        self.atlas.trim();
        Ok(())
    }
}

/// Format of the off-screen target used for screenshots.
pub const OFFSCREEN_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8UnormSrgb;

/// Draw one frame off-screen and save it as a PNG.
pub fn render_to_png(
    gpu: &Gpu,
    painter: &mut Painter,
    fonts: &mut FontSystem,
    (width, height): (u32, u32),
    scene: &Scene<'_>,
    file: &Path,
) -> anyhow::Result<()> {
    let extent = wgpu::Extent3d {
        width,
        height,
        depth_or_array_layers: 1,
    };
    let texture = gpu.device.create_texture(&wgpu::TextureDescriptor {
        label: Some("screenshot"),
        size: extent,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: OFFSCREEN_FORMAT,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
    painter.paint(gpu, fonts, &view, (width, height), scene)?;

    // Rows in the read-back buffer are padded to a multiple of 256 bytes.
    let row_bytes = width * 4;
    let padded_row_bytes =
        row_bytes.div_ceil(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT) * wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
    let readback = gpu.device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("screenshot readback"),
        size: (padded_row_bytes * height) as wgpu::BufferAddress,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = gpu
        .device
        .create_command_encoder(&wgpu::CommandEncoderDescriptor { label: None });
    encoder.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo {
            texture: &texture,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::TexelCopyBufferInfo {
            buffer: &readback,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(padded_row_bytes),
                rows_per_image: Some(height),
            },
        },
        extent,
    );
    gpu.queue.submit(Some(encoder.finish()));

    let (sender, receiver) = std::sync::mpsc::channel();
    readback.map_async(wgpu::MapMode::Read, .., move |result| {
        let _ = sender.send(result);
    });
    gpu.device
        .poll(wgpu::PollType::wait_indefinitely())
        .map_err(|e| anyhow!("waiting for the GPU failed: {e:?}"))?;
    receiver
        .recv()?
        .map_err(|e| anyhow!("could not read the frame back: {e:?}"))?;

    let mapped = readback
        .get_mapped_range(..)
        .map_err(|e| anyhow!("could not read the frame back: {e:?}"))?;
    let mut pixels = Vec::with_capacity((row_bytes * height) as usize);
    for row in mapped.chunks(padded_row_bytes as usize) {
        pixels.extend_from_slice(&row[..row_bytes as usize]);
    }
    drop(mapped);

    if let Some(parent) = file.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let out = std::io::BufWriter::new(
        std::fs::File::create(file)
            .with_context(|| format!("could not create {}", file.display()))?,
    );
    let mut encoder = png::Encoder::new(out, width, height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.write_header()?.write_image_data(&pixels)?;
    Ok(())
}
