//! Drawing a [`Scene`] with the GPU: one small pipeline for rectangles, one
//! for pictures, and glyphon for text. The same code draws to a window
//! surface and to an off-screen texture (used for screenshots).

use std::{collections::HashMap, ops::Range, path::Path, sync::Arc};

use anyhow::{Context, anyhow};
use glyphon::{
    Cache, ColorMode, FontSystem, Resolution, SwashCache, TextArea, TextAtlas, TextBounds,
    TextRenderer, Viewport,
};

use folio_typst::Picture;

use crate::scene::{Rgba, Scene};

/// A picture's texture is let go once this many frames have been drawn
/// without it.
const KEEP_FRAMES: u64 = 30;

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
    /// Where in its rectangle this is, in pixels from the middle of it;
    /// half the rectangle's size; and how round its corners are.
    local: [f32; 2],
    half: [f32; 2],
    radius: f32,
}

/// Rectangles, with corners that may be rounded: each pixel is as opaque as
/// it is far inside the shape, so that a curve has a smooth edge.
const QUAD_SHADER: &str = r#"
struct VertexOutput {
    @builtin(position) position: vec4<f32>,
    @location(0) color: vec4<f32>,
    @location(1) local: vec2<f32>,
    @location(2) half: vec2<f32>,
    @location(3) radius: f32,
};

@vertex
fn vs_main(
    @location(0) position: vec2<f32>,
    @location(1) color: vec4<f32>,
    @location(2) local: vec2<f32>,
    @location(3) half: vec2<f32>,
    @location(4) radius: f32,
) -> VertexOutput {
    var out: VertexOutput;
    out.position = vec4<f32>(position, 0.0, 1.0);
    out.color = color;
    out.local = local;
    out.half = half;
    out.radius = radius;
    return out;
}

@fragment
fn fs_main(in: VertexOutput) -> @location(0) vec4<f32> {
    let radius = min(in.radius, min(in.half.x, in.half.y));
    let corner = abs(in.local) - in.half + vec2<f32>(radius, radius);
    let outside = length(max(corner, vec2<f32>(0.0, 0.0)));
    let inside = min(max(corner.x, corner.y), 0.0);
    let covered = clamp(0.5 - (outside + inside - radius), 0.0, 1.0);
    return vec4<f32>(in.color.rgb, in.color.a * covered);
}
"#;

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct ImageVertex {
    position: [f32; 2],
    /// Where in the picture, from 0 to 1 each way.
    at: [f32; 2],
}

const IMAGE_SHADER: &str = r#"
struct VertexOutput {
    @builtin(position) position: vec4<f32>,
    @location(0) at: vec2<f32>,
};

@group(0) @binding(0) var picture: texture_2d<f32>;
@group(0) @binding(1) var picture_sampler: sampler;

@vertex
fn vs_main(@location(0) position: vec2<f32>, @location(1) at: vec2<f32>) -> VertexOutput {
    var out: VertexOutput;
    out.position = vec4<f32>(position, 0.0, 1.0);
    out.at = at;
    return out;
}

@fragment
fn fs_main(in: VertexOutput) -> @location(0) vec4<f32> {
    return textureSample(picture, picture_sampler, in.at);
}
"#;

/// A picture as the graphics card holds it.
struct Held {
    /// Kept so that the address it is known by is not given to another.
    _picture: Arc<Picture>,
    bind_group: wgpu::BindGroup,
    /// The frame it was last drawn in.
    used: u64,
}

/// Draws scenes into targets of one texture format.
pub struct Painter {
    pub format: wgpu::TextureFormat,
    quad_pipeline: wgpu::RenderPipeline,
    quad_buffer: wgpu::Buffer,
    /// How many vertices `quad_buffer` holds.
    quad_capacity: usize,
    vertices: Vec<Vertex>,
    image_pipeline: wgpu::RenderPipeline,
    image_layout: wgpu::BindGroupLayout,
    image_sampler: wgpu::Sampler,
    image_buffer: wgpu::Buffer,
    image_capacity: usize,
    image_vertices: Vec<ImageVertex>,
    /// Pictures already sent to the graphics card, by where they are in
    /// memory.
    held: HashMap<usize, Held>,
    frame: u64,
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
            attributes: &wgpu::vertex_attr_array![
                0 => Float32x2, 1 => Float32x4, 2 => Float32x2, 3 => Float32x2, 4 => Float32
            ],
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

        let image_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("image shader"),
            source: wgpu::ShaderSource::Wgsl(IMAGE_SHADER.into()),
        });
        let image_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("image"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let image_pipeline_layout =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("image"),
                bind_group_layouts: &[Some(&image_layout)],
                immediate_size: 0,
            });
        let image_vertex_layout = wgpu::VertexBufferLayout {
            array_stride: size_of::<ImageVertex>() as wgpu::BufferAddress,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &wgpu::vertex_attr_array![0 => Float32x2, 1 => Float32x2],
        };
        let image_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("image pipeline"),
            layout: Some(&image_pipeline_layout),
            vertex: wgpu::VertexState {
                module: &image_shader,
                entry_point: Some("vs_main"),
                buffers: &[Some(image_vertex_layout)],
                compilation_options: wgpu::PipelineCompilationOptions::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &image_shader,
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
        let image_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("image"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let image_capacity = 6 * 64;
        let image_buffer = Self::image_buffer(device, image_capacity);

        let cache = Cache::new(device);
        let viewport = Viewport::new(device, &cache);
        // Where the target is not one that turns light into colours itself,
        // text is blended as colours, the way browsers and most programs
        // blend it: see [`target_format`].
        let mode = match format.is_srgb() {
            true => ColorMode::Accurate,
            false => ColorMode::Web,
        };
        let atlas = TextAtlas::with_color_mode(device, &gpu.queue, &cache, format, mode);

        Painter {
            format,
            quad_pipeline,
            quad_buffer,
            quad_capacity,
            vertices: Vec::new(),
            image_pipeline,
            image_layout,
            image_sampler,
            image_buffer,
            image_capacity,
            image_vertices: Vec::new(),
            held: HashMap::new(),
            frame: 0,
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

    fn image_buffer(device: &wgpu::Device, vertices: usize) -> wgpu::Buffer {
        device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("images"),
            size: (vertices * size_of::<ImageVertex>()) as wgpu::BufferAddress,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        })
    }

    /// Send a picture to the graphics card, unless it is there already.
    fn hold(&mut self, gpu: &Gpu, picture: &Arc<Picture>) -> usize {
        let key = Arc::as_ptr(picture) as usize;
        if let Some(held) = self.held.get_mut(&key) {
            held.used = self.frame;
            return key;
        }
        let extent = wgpu::Extent3d {
            width: picture.width.max(1),
            height: picture.height.max(1),
            depth_or_array_layers: 1,
        };
        // Pictures hold sRGB colours. Where the target encodes sRGB itself,
        // the texture must decode them, so that the two cancel out.
        let format = if self.format.is_srgb() {
            wgpu::TextureFormat::Rgba8UnormSrgb
        } else {
            wgpu::TextureFormat::Rgba8Unorm
        };
        let texture = gpu.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("picture"),
            size: extent,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        if picture.rgba.len() == (extent.width * extent.height * 4) as usize {
            gpu.queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &texture,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                &picture.rgba,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(extent.width * 4),
                    rows_per_image: Some(extent.height),
                },
                extent,
            );
        }
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let bind_group = gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("picture"),
            layout: &self.image_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&self.image_sampler),
                },
            ],
        });
        self.held.insert(
            key,
            Held {
                _picture: picture.clone(),
                bind_group,
                used: self.frame,
            },
        );
        key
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
            let mut rounds = layer.rounds.iter().peekable();
            for (index, quad) in layer.quads.iter().enumerate() {
                let color = self.color(quad.color);
                let left = quad.x / w * 2.0 - 1.0;
                let right = (quad.x + quad.w) / w * 2.0 - 1.0;
                let top = 1.0 - quad.y / h * 2.0;
                let bottom = 1.0 - (quad.y + quad.h) / h * 2.0;
                // How round its corners are, if they are.
                while rounds.next_if(|(at, _)| *at < index).is_some() {}
                let radius = rounds
                    .next_if(|(at, _)| *at == index)
                    .map_or(0.0, |(_, radius)| *radius);
                let half = [quad.w / 2.0, quad.h / 2.0];
                for (position, corner) in [
                    ([left, top], [-1.0, -1.0]),
                    ([right, top], [1.0, -1.0]),
                    ([left, bottom], [-1.0, 1.0]),
                    ([left, bottom], [-1.0, 1.0]),
                    ([right, top], [1.0, -1.0]),
                    ([right, bottom], [1.0, 1.0]),
                ] {
                    self.vertices.push(Vertex {
                        position,
                        color,
                        local: [corner[0] * half[0], corner[1] * half[1]],
                        half,
                        radius,
                    });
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

        // Pictures: two triangles each, cut down to the part that shows.
        self.frame += 1;
        self.image_vertices.clear();
        let mut image_draws: Vec<Vec<(usize, Range<u32>)>> = Vec::with_capacity(scene.layers.len());
        for layer in &scene.layers {
            let mut draws = Vec::with_capacity(layer.images.len());
            for image in layer.images {
                let (pw, ph) = (image.picture.width as f32, image.picture.height as f32);
                let left = image.x.max(image.clip[0]);
                let top = image.y.max(image.clip[1]);
                let right = (image.x + pw).min(image.clip[2]);
                let bottom = (image.y + ph).min(image.clip[3]);
                if right <= left || bottom <= top || pw < 1.0 || ph < 1.0 {
                    continue;
                }
                let key = self.hold(gpu, &image.picture);
                let start = self.image_vertices.len() as u32;
                for (x, y) in [
                    (left, top),
                    (right, top),
                    (left, bottom),
                    (left, bottom),
                    (right, top),
                    (right, bottom),
                ] {
                    self.image_vertices.push(ImageVertex {
                        position: [x / w * 2.0 - 1.0, 1.0 - y / h * 2.0],
                        at: [(x - image.x) / pw, (y - image.y) / ph],
                    });
                }
                draws.push((key, start..self.image_vertices.len() as u32));
            }
            image_draws.push(draws);
        }
        if self.image_vertices.len() > self.image_capacity {
            self.image_capacity = self.image_vertices.len().next_power_of_two();
            self.image_buffer = Self::image_buffer(&gpu.device, self.image_capacity);
        }
        gpu.queue.write_buffer(
            &self.image_buffer,
            0,
            bytemuck::cast_slice(&self.image_vertices),
        );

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
        let as_light = self.format.is_srgb();
        for (layer, renderer) in scene.layers.iter().zip(&mut self.text) {
            let mut areas = Vec::with_capacity(layer.texts.len());
            for block in &layer.texts {
                let within = TextBounds {
                    left: block.clip[0].floor() as i32,
                    top: block.clip[1].floor() as i32,
                    right: block.clip[2].ceil() as i32,
                    bottom: block.clip[3].ceil() as i32,
                };
                let area = |bounds: TextBounds| TextArea {
                    buffer: block.buffer,
                    left: block.x,
                    top: block.y,
                    scale: 1.0,
                    bounds,
                    default_color: glyphon::Color::rgba(
                        block.color.0,
                        block.color.1,
                        block.color.2,
                        block.color.3,
                    ),
                    custom_glyphs: &[],
                };
                areas.push(area(within));
                // Letters that the target would leave thin (see [`thin`])
                // are drawn a second time over themselves, which fills
                // their soft edges in by about as much as the other way of
                // mixing would have: each stretch of them by itself, so
                // that the letters beside them are drawn once.
                let own = [block.color.0, block.color.1, block.color.2];
                let mut last: Option<([u8; 3], bool)> = None;
                for run in block.buffer.layout_runs() {
                    let glyphs = run.glyphs.iter().map(|glyph| {
                        let ink = glyph
                            .color_opt
                            .map_or(own, |ink| [ink.r(), ink.g(), ink.b()]);
                        let is_thin = match last {
                            Some((same, is_thin)) if same == ink => is_thin,
                            _ => thin(ink, scene.background, as_light),
                        };
                        last = Some((ink, is_thin));
                        (glyph.x, glyph.w, is_thin)
                    });
                    let (top, bottom) = (run.line_top, run.line_top + run.line_height);
                    for (from, to) in stretches(glyphs) {
                        let bounds = TextBounds {
                            left: within.left.max((block.x + from).floor() as i32),
                            top: within.top.max((block.y + top).floor() as i32),
                            right: within.right.min((block.x + to).ceil() as i32),
                            bottom: within.bottom.min((block.y + bottom).ceil() as i32),
                        };
                        if bounds.left < bounds.right && bounds.top < bounds.bottom {
                            areas.push(area(bounds));
                        }
                    }
                }
            }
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
            // Bottom layer first: its rectangles, its pictures, its text.
            let layers = quad_ranges.into_iter().zip(image_draws).zip(&self.text);
            for ((range, images), renderer) in layers {
                if !range.is_empty() {
                    pass.set_pipeline(&self.quad_pipeline);
                    pass.set_vertex_buffer(0, self.quad_buffer.slice(..));
                    pass.draw(range, 0..1);
                }
                if !images.is_empty() {
                    pass.set_pipeline(&self.image_pipeline);
                    pass.set_vertex_buffer(0, self.image_buffer.slice(..));
                    for (key, vertices) in images {
                        if let Some(held) = self.held.get(&key) {
                            pass.set_bind_group(0, &held.bind_group, &[]);
                            pass.draw(vertices, 0..1);
                        }
                    }
                }
                renderer
                    .render(&self.atlas, &self.viewport, &mut pass)
                    .map_err(|e| anyhow!("could not draw text: {e:?}"))?;
            }
        }
        gpu.queue.submit(Some(encoder.finish()));
        self.atlas.trim();
        let frame = self.frame;
        self.held.retain(|_, held| frame - held.used < KEEP_FRAMES);
        Ok(())
    }
}

/// The format to draw a frame in, of those a target can have: its usual one
/// (which holds colours, and is given light to turn into them), or its
/// plain one (which is given the colours as they are), if it has one.
///
/// Which it is decides how the soft edges of letters are mixed with what is
/// behind them: as light, or as colours. Mixed as light, light letters on a
/// dark ground come out full and dark letters on a light ground come out
/// thin and grey, which is why the same text looked well in a dark theme
/// and weak in a light one. So a light theme is drawn the plain way, as
/// browsers draw everything, and a dark theme the way it always was.
pub fn target_format(
    light: bool,
    usual: wgpu::TextureFormat,
    plain: Option<wgpu::TextureFormat>,
) -> wgpu::TextureFormat {
    match (light, plain) {
        (true, Some(plain)) => plain,
        _ => usual,
    }
}

/// How bright a colour is, as light: from nothing to one.
fn brightness([red, green, blue]: [u8; 3]) -> f32 {
    let light = |v: u8| {
        let v = v as f32 / 255.0;
        match v <= 0.04045 {
            true => v / 12.92,
            false => ((v + 0.055) / 1.055).powf(2.4),
        }
    };
    0.2126 * light(red) + 0.7152 * light(green) + 0.0722 * light(blue)
}

/// Whether letters of a colour come out thin in a target, which mixes
/// their soft edges with what is behind them either as light or as colours
/// (see [`target_format`]). Mixed as light, letters darker than what they
/// are on are thin; mixed as colours, letters lighter than it are.
///
/// What they are on is the ground of the scene, unless they are much the
/// colour of that ground themselves. Then they are on something else, or
/// they could not be read: on a fill that stands out from the ground, as
/// the mark of the mode does, which is lighter than a dark ground and
/// darker than a light one.
pub fn thin(ink: [u8; 3], ground: Rgba, as_light: bool) -> bool {
    /// How little two colours differ in brightness, as a ratio, for one to
    /// be much the colour of the other.
    const ALIKE: f32 = 1.5;
    /// The brightest a ground can be and still be a dark one.
    const DARK: f32 = 0.2;
    let (ink, ground) = (brightness(ink), brightness([ground.0, ground.1, ground.2]));
    let alike = (ink.max(ground) + 0.05) / (ink.min(ground) + 0.05) < ALIKE;
    let darker = match alike {
        true => ground < DARK,
        false => ink < ground,
    };
    darker == as_light
}

/// The stretches of a line whose letters are marked, each from where it
/// starts to where it ends across the line. Each letter is given as where
/// it starts, how wide it is, and whether it is marked.
fn stretches(letters: impl IntoIterator<Item = (f32, f32, bool)>) -> Vec<(f32, f32)> {
    let mut found: Vec<(f32, f32)> = Vec::new();
    let mut open = false;
    for (at, wide, marked) in letters {
        match (marked, open, found.last_mut()) {
            (true, true, Some(last)) => *last = (last.0.min(at), last.1.max(at + wide)),
            (true, ..) => found.push((at, at + wide)),
            (false, ..) => {}
        }
        open = marked;
    }
    found
}

/// The formats of the off-screen target used for screenshots: the usual
/// one, and the plain one.
pub const OFFSCREEN_FORMATS: (wgpu::TextureFormat, wgpu::TextureFormat) = (
    wgpu::TextureFormat::Rgba8UnormSrgb,
    wgpu::TextureFormat::Rgba8Unorm,
);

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
        format: painter.format,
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn letters_that_a_target_leaves_thin_are_told_from_those_it_does_not() {
        let (dark, light) = (Rgba::rgb(40, 40, 40), Rgba::rgb(250, 249, 246));
        let (pale, inky) = ([235, 219, 178], [50, 48, 47]);
        // Mixed as light, as a dark theme is: light letters on the dark
        // ground are full, and letters of the ground's own colour, which
        // are on some lighter fill, are thin.
        assert!(!thin(pale, dark, true));
        assert!(thin(inky, dark, true));
        assert!(thin([0, 0, 0], dark, true));
        // What only recedes is still lighter than the ground it is on.
        assert!(!thin([146, 131, 116], dark, true));
        // Mixed as colours, as a light theme is: dark letters on the light
        // ground are as they should be, and letters of the ground's own
        // colour, on some darker fill, are thin.
        assert!(!thin(inky, light, false));
        assert!(thin([232, 231, 226], light, false));
        assert!(thin([255, 255, 255], light, false));
        // And where a theme has to be mixed the other way from its own (a
        // target with one format only), it is all its ordinary letters
        // that are thin, and those on a fill that are not.
        assert!(thin(inky, light, true));
        assert!(!thin([232, 231, 226], light, true));
        assert!(thin(pale, dark, false));
        assert!(!thin(inky, dark, false));
    }

    #[test]
    fn letters_that_are_marked_are_gathered_into_stretches() {
        assert_eq!(stretches([]), []);
        assert_eq!(stretches([(0.0, 8.0, false), (8.0, 8.0, false)]), []);
        // One stretch for letters that follow each other, and another
        // after a letter that is not marked.
        let line = [
            (0.0, 8.0, true),
            (8.0, 8.0, true),
            (16.0, 8.0, false),
            (24.0, 8.0, true),
        ];
        assert_eq!(stretches(line), [(0.0, 16.0), (24.0, 32.0)]);
        // Letters that run from right to left are a stretch all the same.
        assert_eq!(
            stretches([(16.0, 8.0, true), (8.0, 8.0, true)]),
            [(8.0, 24.0)]
        );
    }
}
