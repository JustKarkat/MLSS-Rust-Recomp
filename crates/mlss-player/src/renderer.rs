//! Renderer module - wgpu-based GBA PPU display
//!
//! Displays RGBA8888 frames produced by the GBA PPU (mlss-ppu) on a
//! full-screen quad via wgpu, with an optional on-screen text overlay
//! (FPS counter) drawn with a baked bitmap font in a second alpha-blended
//! pass so it does not disturb the GBA frame underneath.

use std::path::Path;
use std::time::{Duration, Instant};
use wgpu::util::DeviceExt;
use bytemuck::{Pod, Zeroable};
use mlss_gba::Input;

const GBA_W: u32 = 240;
const GBA_H: u32 = 160;
const SURFACE_W: u32 = 480;
const SURFACE_H: u32 = 320;

/// Bitmap-font cell size in pixels (glyph is 5x7 inside a 6x8 cell for
/// monospace spacing).
const FONT_CELL_W: u32 = 6;
const FONT_CELL_H: u32 = 8;

/// How long between FPS recomputes.
const FPS_UPDATE_INTERVAL: Duration = Duration::from_secs(1);

#[repr(C)]
#[derive(Copy, Clone, Debug, Pod, Zeroable)]
struct Vertex {
    position: [f32; 2],
    tex_coord: [f32; 2],
}

impl Vertex {
    fn desc() -> wgpu::VertexBufferLayout<'static> {
        wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<Vertex>() as wgpu::BufferAddress,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &[
                wgpu::VertexAttribute {
                    offset: 0,
                    shader_location: 0,
                    format: wgpu::VertexFormat::Float32x2,
                },
                wgpu::VertexAttribute {
                    offset: std::mem::size_of::<[f32; 2]>() as wgpu::BufferAddress,
                    shader_location: 1,
                    format: wgpu::VertexFormat::Float32x2,
                },
            ],
        }
    }
}

#[repr(C)]
#[derive(Copy, Clone, Debug, Pod, Zeroable)]
struct Uniforms {
    transform: [[f32; 4]; 4],
    screen_size: [f32; 2],
    // Pad to 16-byte alignment for wgpu uniform buffers (72 -> 80 bytes).
    _pad: [f32; 2],
}

/// 5x7 bitmap font: one [u8; 7] per char, bit c (0 = left column) of row r.
const GLYPHS: &[(char, &[u8; 7])] = &[
    (' ', &[0, 0, 0, 0, 0, 0, 0]),
    ('0', &[0b01110, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110]),
    ('1', &[0b00100, 0b01100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110]),
    ('2', &[0b01110, 0b10001, 0b00001, 0b00010, 0b00100, 0b01000, 0b11111]),
    ('3', &[0b01110, 0b10001, 0b00001, 0b00110, 0b00001, 0b10001, 0b01110]),
    ('4', &[0b00010, 0b00110, 0b01010, 0b10010, 0b11111, 0b00010, 0b00010]),
    ('5', &[0b11111, 0b10000, 0b10000, 0b11110, 0b00001, 0b10001, 0b01110]),
    ('6', &[0b01110, 0b10000, 0b10000, 0b11110, 0b10001, 0b10001, 0b01110]),
    ('7', &[0b11111, 0b00001, 0b00010, 0b00100, 0b00100, 0b00100, 0b00100]),
    ('8', &[0b01110, 0b10001, 0b10001, 0b01110, 0b10001, 0b10001, 0b01110]),
    ('9', &[0b01110, 0b10001, 0b10001, 0b01111, 0b00001, 0b00001, 0b01110]),
    (':', &[0, 0, 0b00100, 0, 0b00100, 0, 0]),
    ('.', &[0, 0, 0, 0, 0, 0b00100, 0]),
    ('F', &[0b11111, 0b10000, 0b10000, 0b11110, 0b10000, 0b10000, 0b10000]),
    ('P', &[0b11110, 0b10001, 0b10001, 0b11110, 0b10000, 0b10000, 0b10000]),
    ('S', &[0b01111, 0b10000, 0b10000, 0b01110, 0b00001, 0b10001, 0b01110]),
    ('A', &[0b00100, 0b01010, 0b10001, 0b11111, 0b10001, 0b10001, 0b10001]),
    ('B', &[0b11110, 0b10001, 0b10001, 0b11110, 0b10001, 0b10001, 0b11110]),
    ('R', &[0b11110, 0b10001, 0b10001, 0b11110, 0b10100, 0b10010, 0b10001]),
    ('L', &[0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b11111]),
    ('^', &[0b00100, 0b01110, 0b10101, 0b00100, 0b00100, 0b00100, 0b00100]),
    ('v', &[0b00100, 0b00100, 0b00100, 0b00100, 0b10101, 0b01110, 0b00100]),
    ('<', &[0b00100, 0b01100, 0b11110, 0b01100, 0b00100, 0, 0]),
    ('>', &[0b00100, 0b00110, 0b01111, 0b00110, 0b00100, 0, 0]),
];

fn glyph_index(ch: char) -> Option<usize> {
    GLYPHS.iter().position(|(g, _)| *g == ch)
}

/// Compact on-screen representation of currently-pressed GBA buttons, in a
/// fixed order so the overlay text stays stable: `^v<>ABRLS` (up/down/left/
/// right, A, B, R, L, Start).
fn button_string(input: &Input) -> String {
    let mut s = String::new();
    if input.up {
        s.push('^');
    }
    if input.down {
        s.push('v');
    }
    if input.left {
        s.push('<');
    }
    if input.right {
        s.push('>');
    }
    if input.a {
        s.push('A');
    }
    if input.b {
        s.push('B');
    }
    if input.r {
        s.push('R');
    }
    if input.l {
        s.push('L');
    }
    if input.start {
        s.push('S');
    }
    s
}

/// Number of glyph cells that fit horizontally in the font atlas.
const FONT_ATLAS_ROW: usize = 16;

/// Atlas dimensions (one row of cells).
const FONT_ATLAS_W: u32 = (FONT_ATLAS_ROW as u32) * FONT_CELL_W;
const FONT_ATLAS_H: u32 = FONT_CELL_H;

pub struct Renderer {
    device: wgpu::Device,
    queue: wgpu::Queue,
    surface: wgpu::Surface<'static>,
    config: wgpu::SurfaceConfiguration,
    render_pipeline: wgpu::RenderPipeline,
    overlay_pipeline: wgpu::RenderPipeline,
    vertex_buffer: wgpu::Buffer,
    index_buffer: wgpu::Buffer,
    uniform_buffer: wgpu::Buffer,
    uniform_bind_group: wgpu::BindGroup,
    texture_bind_group_layout: wgpu::BindGroupLayout,
    texture_bind_group: wgpu::BindGroup,
    /// 240x160 RGBA8Unorm texture holding the latest GBA frame.
    frame_texture: wgpu::Texture,
    frame_texture_view: wgpu::TextureView,
    frame_sampler: wgpu::Sampler,
    num_indices: u32,
    // ---- Font / overlay ----
    font_texture: wgpu::Texture,
    font_texture_view: wgpu::TextureView,
    font_sampler: wgpu::Sampler,
    font_bind_group: wgpu::BindGroup,
    /// Persistent buffers for overlay text geometry (updated when text changes).
    overlay_vb: wgpu::Buffer,
    overlay_ib: wgpu::Buffer,
    overlay_index_count: u32,
    overlay_text: String,
    // ---- FPS ----
    fps_frames: u64,
    fps_last: Instant,
    fps_value: u64,
    /// Most recent GBA frame (RGBA8888, 240x160), kept so a screenshot can be
    /// written to disk on demand.
    last_frame: Option<Vec<u8>>,
}

impl Renderer {
    pub async fn new(instance: &wgpu::Instance, surface: wgpu::Surface<'static>, width: u32, height: u32) -> Result<Self, Box<dyn std::error::Error>> {
        let size = winit::dpi::PhysicalSize::new(width, height);

        let surface = surface;

        let adapter = instance
            .request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::HighPerformance,
                compatible_surface: Some(&surface),
                force_fallback_adapter: false,
            })
            .await
            .ok_or("No suitable GPU adapter found")?;

        let (device, queue) = adapter
            .request_device(
                &wgpu::DeviceDescriptor {
                    label: Some("MLSS Renderer"),
                    required_features: wgpu::Features::empty(),
                    required_limits: wgpu::Limits::default(),
                },
                None,
            )
            .await?;

        let surface_caps = surface.get_capabilities(&adapter);
        let surface_format = surface_caps
            .formats
            .iter()
            .find(|f| f.is_srgb())
            .copied()
            .unwrap_or(wgpu::TextureFormat::Bgra8UnormSrgb);

        let config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format: surface_format,
            width: size.width,
            height: size.height,
            present_mode: wgpu::PresentMode::Fifo,
            alpha_mode: surface_caps.alpha_modes[0],
            view_formats: vec![],
            desired_maximum_frame_latency: 2,
        };
        surface.configure(&device, &config);

        // Shader
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("GBA PPU Shader"),
            source: wgpu::ShaderSource::Wgsl(std::borrow::Cow::Borrowed(include_str!("shader.wgsl"))),
        });

        // Uniform buffer
        let uniform_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("Uniform Buffer"),
            contents: bytemuck::cast_slice(&[Uniforms {
                transform: glam::Mat4::IDENTITY.to_cols_array_2d(),
                screen_size: [GBA_W as f32, GBA_H as f32],
                _pad: [0.0; 2],
            }]),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        });

        // Uniform bind group layout
        let uniform_bind_group_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Uniform Bind Group Layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX | wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
            ],
        });

        let uniform_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Uniform Bind Group"),
            layout: &uniform_bind_group_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: uniform_buffer.as_entire_binding(),
                },
            ],
        });

        // Texture bind group layout (group 1: texture + sampler)
        let texture_bind_group_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Texture Bind Group Layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        multisampled: false,
                        view_dimension: wgpu::TextureViewDimension::D2,
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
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

        // GBA frame texture: 240x160 RGBA8Unorm, usable as a copy destination
        // and sampled by the fragment shader.
        let frame_texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("GBA Frame Texture"),
            size: wgpu::Extent3d {
                width: GBA_W,
                height: GBA_H,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });

        let frame_texture_view = frame_texture.create_view(&wgpu::TextureViewDescriptor::default());

        let frame_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("GBA Frame Sampler"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::FilterMode::Nearest,
            ..Default::default()
        });

        let texture_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Texture Bind Group"),
            layout: &texture_bind_group_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&frame_texture_view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&frame_sampler),
                },
            ],
        });

        // ---- Font atlas ----
        let (font_texture, font_texture_view, font_sampler, font_bind_group) =
            Self::build_font(&device, &queue, &texture_bind_group_layout)?;

        // Pipelines
        let render_pipeline = Self::create_pipeline(&device, &shader, &uniform_bind_group_layout, &texture_bind_group_layout, config.format, wgpu::BlendState::REPLACE);
        let overlay_pipeline = Self::create_pipeline(&device, &shader, &uniform_bind_group_layout, &texture_bind_group_layout, config.format, wgpu::BlendState::ALPHA_BLENDING);

        // Vertex data for a full-screen quad
        let vertices = [
            Vertex { position: [-1.0, -1.0], tex_coord: [0.0, 1.0] },
            Vertex { position: [1.0, -1.0], tex_coord: [1.0, 1.0] },
            Vertex { position: [1.0, 1.0], tex_coord: [1.0, 0.0] },
            Vertex { position: [-1.0, 1.0], tex_coord: [0.0, 0.0] },
        ];

        let indices: [u16; 6] = [0, 1, 2, 2, 3, 0];

        let vertex_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("Vertex Buffer"),
            contents: bytemuck::cast_slice(&vertices),
            usage: wgpu::BufferUsages::VERTEX,
        });

        let index_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("Index Buffer"),
            contents: bytemuck::cast_slice(&indices),
            usage: wgpu::BufferUsages::INDEX,
        });

        let num_indices = indices.len() as u32;

        // Persistent overlay buffers (sized for a generous amount of text).
        const MAX_OVERLAY_CHARS: usize = 128;
        let overlay_vb = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Overlay Vertex Buffer"),
            size: (MAX_OVERLAY_CHARS * 4 * std::mem::size_of::<Vertex>()) as wgpu::BufferAddress,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let overlay_ib = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Overlay Index Buffer"),
            size: (MAX_OVERLAY_CHARS * 6 * std::mem::size_of::<u16>()) as wgpu::BufferAddress,
            usage: wgpu::BufferUsages::INDEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        let fps_last = Instant::now();

        Ok(Self {
            device,
            queue,
            surface,
            config,
            render_pipeline,
            overlay_pipeline,
            vertex_buffer,
            index_buffer,
            uniform_buffer,
            uniform_bind_group,
            texture_bind_group_layout,
            texture_bind_group,
            frame_texture,
            frame_texture_view,
            frame_sampler,
            num_indices,
            font_texture,
            font_texture_view,
            font_sampler,
            font_bind_group,
            overlay_vb,
            overlay_ib,
            overlay_index_count: 0,
            overlay_text: String::new(),
            fps_frames: 0,
            fps_last,
            fps_value: 0,
            last_frame: None,
        })
    }

    /// Build the bitmap-font atlas texture plus its sampler and bind group.
    fn build_font(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        layout: &wgpu::BindGroupLayout,
    ) -> Result<(wgpu::Texture, wgpu::TextureView, wgpu::Sampler, wgpu::BindGroup), Box<dyn std::error::Error>> {
        let mut texels = vec![0u8; (FONT_ATLAS_W * FONT_ATLAS_H * 4) as usize];
        for (gi, (_ch, bitmap)) in GLYPHS.iter().enumerate() {
            if gi >= FONT_ATLAS_ROW {
                break;
            }
            let base_x = gi * FONT_CELL_W as usize;
            for (r, row) in bitmap.iter().enumerate() {
                if r >= FONT_CELL_H as usize {
                    break;
                }
                for c in 0..5u32 {
                    if (row >> c) & 1 != 0 {
                        let px = base_x + c as usize;
                        let py = r;
                        let off = (py * FONT_ATLAS_W as usize + px) * 4;
                        texels[off] = 255;
                        texels[off + 1] = 255;
                        texels[off + 2] = 255;
                        texels[off + 3] = 255;
                    }
                }
            }
        }

        let font_texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("Font Atlas"),
            size: wgpu::Extent3d {
                width: FONT_ATLAS_W,
                height: FONT_ATLAS_H,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        queue.write_texture(
            wgpu::ImageCopyTexture {
                texture: &font_texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            &texels,
            wgpu::ImageDataLayout {
                offset: 0,
                bytes_per_row: Some(FONT_ATLAS_W * 4),
                rows_per_image: Some(FONT_ATLAS_H),
            },
            wgpu::Extent3d {
                width: FONT_ATLAS_W,
                height: FONT_ATLAS_H,
                depth_or_array_layers: 1,
            },
        );
        let font_texture_view = font_texture.create_view(&wgpu::TextureViewDescriptor::default());
        let font_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("Font Sampler"),
            mag_filter: wgpu::FilterMode::Nearest,
            min_filter: wgpu::FilterMode::Nearest,
            mipmap_filter: wgpu::FilterMode::Nearest,
            ..Default::default()
        });
        let font_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Font Bind Group"),
            layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&font_texture_view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&font_sampler),
                },
            ],
        });
        Ok((font_texture, font_texture_view, font_sampler, font_bind_group))
    }

    /// Create a render pipeline identical except for the fragment blend state.
    fn create_pipeline(
        device: &wgpu::Device,
        shader: &wgpu::ShaderModule,
        uniform_layout: &wgpu::BindGroupLayout,
        texture_layout: &wgpu::BindGroupLayout,
        format: wgpu::TextureFormat,
        blend: wgpu::BlendState,
    ) -> wgpu::RenderPipeline {
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("Render Pipeline Layout"),
            bind_group_layouts: &[uniform_layout, texture_layout],
            push_constant_ranges: &[],
        });
        device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("Render Pipeline"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: shader,
                entry_point: "vs_main",
                buffers: &[Vertex::desc()],
            },
            fragment: Some(wgpu::FragmentState {
                module: shader,
                entry_point: "fs_main",
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: Some(blend),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                strip_index_format: None,
                front_face: wgpu::FrontFace::Ccw,
                cull_mode: Some(wgpu::Face::Back),
                polygon_mode: wgpu::PolygonMode::Fill,
                unclipped_depth: false,
                conservative: false,
            },
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview: None,
        })
    }

    pub fn resize(&mut self, width: u32, height: u32) {
        if width > 0 && height > 0 {
            self.config.width = width;
            self.config.height = height;
            self.surface.configure(&self.device, &self.config);
        }
    }

    /// Build overlay geometry for `text` starting near the top-left corner.
    fn build_overlay(&mut self, text: &str) {
        const MAX_CHARS: usize = 128;
        let mut verts: Vec<Vertex> = Vec::with_capacity(text.len().min(MAX_CHARS) * 4);
        let mut idxs: Vec<u16> = Vec::with_capacity(text.len().min(MAX_CHARS) * 6);

        // NDC per surface pixel.
        let x_px = 2.0f32 / SURFACE_W as f32;
        let y_px = 2.0f32 / SURFACE_H as f32;
        let cell_w = FONT_CELL_W as f32 * x_px;
        let cell_h = FONT_CELL_H as f32 * y_px;

        // Top-left corner, a few px in from the edges.
        let start_x = -1.0 + 4.0 * x_px;
        let start_y = 1.0 - 4.0 * y_px;

        let mut vbase: u16 = 0;
        for (i, ch) in text.char_indices() {
            if i >= MAX_CHARS {
                break;
            }
            let Some(gi) = glyph_index(ch) else {
                continue;
            };
            let x0 = start_x + i as f32 * cell_w;
            let x1 = x0 + cell_w;
            let y1 = start_y;
            let y0 = y1 - cell_h;
            // Atlas UV: glyph occupies columns [gi*6, gi*6+5] of width FONT_ATLAS_W,
            // rows [0, 7] of height FONT_ATLAS_H.
            let u0 = (gi * FONT_CELL_W as usize) as f32 / FONT_ATLAS_W as f32;
            let u1 = ((gi * FONT_CELL_W as usize) + 5) as f32 / FONT_ATLAS_W as f32;
            let v0 = 0.0f32;
            let v1 = (FONT_CELL_H - 1) as f32 / FONT_ATLAS_H as f32;

            // tl, tr, br, bl
            verts.push(Vertex { position: [x0, y1], tex_coord: [u0, v0] });
            verts.push(Vertex { position: [x1, y1], tex_coord: [u1, v0] });
            verts.push(Vertex { position: [x1, y0], tex_coord: [u1, v1] });
            verts.push(Vertex { position: [x0, y0], tex_coord: [u0, v1] });
            idxs.extend([vbase, vbase + 1, vbase + 2, vbase + 2, vbase + 3, vbase]);
            vbase += 4;
        }

        self.queue.write_buffer(&self.overlay_vb, 0, bytemuck::cast_slice(&verts));
        self.queue.write_buffer(&self.overlay_ib, 0, bytemuck::cast_slice(&idxs));
        self.overlay_index_count = idxs.len() as u32;
        self.overlay_text = text.to_string();
    }

    /// Upload an RGBA8888 GBA frame (240x160) and render it to the surface,
    /// followed by the FPS/input overlay.
    ///
    /// `frame_data` must be exactly `240 * 160 * 4` bytes. If it is empty or
    /// the wrong size, the previous texture contents are left in place.
    pub fn render(&mut self, frame_data: &[u8], input: &Input) -> Result<(), wgpu::SurfaceError> {
        // ---- FPS bookkeeping ----
        self.fps_frames += 1;
        if self.fps_last.elapsed() >= FPS_UPDATE_INTERVAL {
            self.fps_value = self.fps_frames;
            self.fps_frames = 0;
            self.fps_last = Instant::now();
            let text = format!("FPS {} {}", self.fps_value, button_string(input));
            let text = text.trim_end();
            if text != self.overlay_text {
                self.build_overlay(&text);
            }
        }

        if frame_data.len() == GBA_W as usize * GBA_H as usize * 4 {
            self.queue.write_texture(
                wgpu::ImageCopyTexture {
                    texture: &self.frame_texture,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                frame_data,
                wgpu::ImageDataLayout {
                    offset: 0,
                    bytes_per_row: Some(GBA_W * 4),
                    rows_per_image: Some(GBA_H),
                },
                wgpu::Extent3d {
                    width: GBA_W,
                    height: GBA_H,
                    depth_or_array_layers: 1,
                },
            );
            // Keep a CPU copy so screenshots can be written on demand.
            self.last_frame = Some(frame_data.to_vec());
        }

        let output = self.surface.get_current_texture()?;
        let view = output.texture.create_view(&wgpu::TextureViewDescriptor::default());

        let mut encoder = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("Render Encoder"),
        });

        {
            let mut render_pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Render Pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
            });

            // 1. GBA frame (opaque replace).
            render_pass.set_pipeline(&self.render_pipeline);
            render_pass.set_bind_group(0, &self.uniform_bind_group, &[]);
            render_pass.set_bind_group(1, &self.texture_bind_group, &[]);
            render_pass.set_vertex_buffer(0, self.vertex_buffer.slice(..));
            render_pass.set_index_buffer(self.index_buffer.slice(..), wgpu::IndexFormat::Uint16);
            render_pass.draw_indexed(0..self.num_indices, 0, 0..1);

            // 2. FPS overlay (alpha-blended on top).
            if self.overlay_index_count > 0 {
                render_pass.set_pipeline(&self.overlay_pipeline);
                render_pass.set_bind_group(0, &self.uniform_bind_group, &[]);
                render_pass.set_bind_group(1, &self.font_bind_group, &[]);
                render_pass.set_vertex_buffer(0, self.overlay_vb.slice(..));
                render_pass.set_index_buffer(self.overlay_ib.slice(..), wgpu::IndexFormat::Uint16);
                render_pass.draw_indexed(0..self.overlay_index_count, 0, 0..1);
            }
        }

        self.queue.submit(std::iter::once(encoder.finish()));
        output.present();
        Ok(())
    }

    /// Write the most recent GBA frame (240x160 RGBA8888) to `path` as a PNG.
    /// Returns an error if no frame has been rendered yet.
    pub fn screenshot(&self, path: &Path) -> Result<(), Box<dyn std::error::Error>> {
        let data = self.last_frame.as_deref().ok_or("no frame captured yet")?;
        image::save_buffer(path, data, GBA_W, GBA_H, image::ColorType::Rgba8)?;
        Ok(())
    }
}
