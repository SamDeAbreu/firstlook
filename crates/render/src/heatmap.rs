//! GPU heatmap: values live in `R32Float` tile textures; normalization and
//! the colormap lookup run in the fragment shader, so changing color limits
//! or colormaps costs no upload.
//!
//! A paint draws any number of tiles (coarse levels first, finer on top),
//! each with its own texture. Per-draw uniforms go into a ring buffer bound
//! with dynamic offsets, so several panes can draw the same tile with
//! different styles in one frame. Textures unused for a while are evicted.

use crate::colormap::ColormapRegistry;
use crate::norm::{Norm, NormKind};
use crate::projection::{CoordLut, LUT_N, ProjParams};
use bytemuck::{Pod, Zeroable};
use egui_wgpu::wgpu;
use std::collections::HashMap;
use std::sync::Arc;

/// A 2-D field ready for upload: `data[row * width + col]`.
#[derive(Debug, Clone)]
pub struct Grid2D {
    pub width: u32,
    pub height: u32,
    pub data: Arc<[f32]>,
    /// Identifies the contents; a tile with the same id is never re-uploaded.
    pub version: u64,
}

/// How a layer is colored.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HeatmapStyle {
    pub norm: Norm,
    pub cmap_row: u32,
    pub reversed: bool,
    pub smooth: bool,
    pub opacity: f32,
    /// sRGB color for missing values (alpha 0 = transparent).
    pub nan_color: [f32; 4],
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
struct Uniforms {
    view_min: [f32; 2],
    view_max: [f32; 2],
    data_size: [f32; 2],
    frange: [f32; 2],
    nan_color: [f32; 4],
    cmap_row: f32,
    cmap_rows: f32,
    opacity: f32,
    linthresh: f32,
    scale: u32,
    levels: u32,
    flags: u32,
    _pad: u32,
    clip_max: [f32; 2],
    _pad2: [f32; 2],
    plane_min: [f32; 2],
    plane_max: [f32; 2],
    center: [f32; 2],
    tile_origin: [f32; 2],
    lut_lon: [f32; 2],
    lut_lat: [f32; 2],
    proj: u32,
    tile_factor: f32,
    _pad3: [f32; 2],
}

/// One tile to draw: its data (uploaded once per `grid.version`) and the
/// window of the tile, in tile cells, that the callback rect shows.
#[derive(Debug, Clone)]
pub struct TileDraw {
    pub grid: Grid2D,
    /// Unprojected: the window of the tile shown. Projected: the part of
    /// the callback rect the tile can reach, as fractions (x right, y
    /// down; see [`crate::projection::tile_box`]), or zeros for all of it.
    pub view_min: [f32; 2],
    pub view_max: [f32; 2],
    /// Plane edge in tile cells; cells beyond it are not drawn.
    pub clip_max: [f32; 2],
    /// For projected paints: the tile's first source cell and its cells per
    /// tile cell.
    pub origin: [f32; 2],
    pub factor: f32,
}

/// A projected paint: the view window of the map plane and the coordinate
/// lookup that turns longitude/latitude into source cells.
#[derive(Debug, Clone)]
pub struct GeoDraw {
    pub params: ProjParams,
    /// Plane window shown in the callback rect: x left→right, y bottom→top.
    pub plane_min: [f64; 2],
    pub plane_max: [f64; 2],
    pub lut: Arc<CoordLut>,
}

/// One heatmap paint, handed to egui as a paint callback.
pub struct HeatmapPaint {
    /// Unique per paint in a frame (e.g. the pane id).
    pub paint_id: u64,
    /// Drawn in order: coarse first, finer on top.
    pub tiles: Vec<TileDraw>,
    pub style: HeatmapStyle,
    /// Draw through a map projection instead of the index-space window.
    pub geo: Option<GeoDraw>,
}

struct LutTex {
    texture: wgpu::Texture,
    bind_group: wgpu::BindGroup,
}

struct TileTex {
    texture: wgpu::Texture,
    bind_group: wgpu::BindGroup,
    bytes: u64,
    last_used: u64,
}

/// Uniform ring: 256-byte slots (the dynamic-offset alignment).
const SLOT: u64 = 256;
const SLOTS: u64 = 4096;
/// GPU memory kept for tile textures before least-recently-used eviction.
const TEXTURE_BUDGET: u64 = 512 << 20;

/// Pipeline, colormap atlas and tile textures. Lives in egui-wgpu's
/// `CallbackResources`.
pub struct HeatmapRenderer {
    pipeline: wgpu::RenderPipeline,
    tile_layout: wgpu::BindGroupLayout,
    lut_layout: wgpu::BindGroupLayout,
    luts: HashMap<u64, LutTex>,
    dummy_lut: LutTex,
    shared_bind: wgpu::BindGroup,
    uniforms: wgpu::Buffer,
    cmap_rows: u32,
    srgb_target: bool,
    max_texture: u32,
    tiles: HashMap<u64, TileTex>,
    tex_bytes: u64,
    frame: u64,
    new_frame: bool,
    next_slot: u64,
    slots: HashMap<(u64, usize), u32>,
}

impl HeatmapRenderer {
    /// Create the renderer and register it with egui-wgpu.
    pub fn install(rs: &egui_wgpu::RenderState, colormaps: &ColormapRegistry) {
        let r = Self::new(&rs.device, &rs.queue, rs.target_format, colormaps);
        rs.renderer.write().callback_resources.insert(r);
    }

    pub fn new(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        target: wgpu::TextureFormat,
        colormaps: &ColormapRegistry,
    ) -> Self {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("heatmap.wgsl"),
            source: wgpu::ShaderSource::Wgsl(heatmap_source().into()),
        });
        let shared_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("heatmap shared"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: true,
                        min_binding_size: wgpu::BufferSize::new(
                            std::mem::size_of::<Uniforms>() as u64
                        ),
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let tile_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("heatmap tile"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: false },
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            }],
        });
        let lut_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("heatmap coordinate lookup"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: false },
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            }],
        });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("heatmap"),
            bind_group_layouts: &[Some(&shared_layout), Some(&tile_layout), Some(&lut_layout)],
            immediate_size: 0,
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("heatmap"),
            layout: Some(&layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_main"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_main"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: target,
                    blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        let rows = colormaps.len().max(1) as u32;
        let cmap_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("colormap atlas"),
            size: wgpu::Extent3d {
                width: 256,
                height: rows,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &cmap_tex,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            &colormaps.atlas_rgba(),
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(256 * 4),
                rows_per_image: Some(rows),
            },
            wgpu::Extent3d {
                width: 256,
                height: rows,
                depth_or_array_layers: 1,
            },
        );
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("colormap"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            ..Default::default()
        });
        let uniforms = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("heatmap uniform ring"),
            size: SLOT * SLOTS,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let cmap_view = cmap_tex.create_view(&Default::default());
        let shared_bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("heatmap shared"),
            layout: &shared_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                        buffer: &uniforms,
                        offset: 0,
                        size: wgpu::BufferSize::new(std::mem::size_of::<Uniforms>() as u64),
                    }),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&cmap_view),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Sampler(&sampler),
                },
            ],
        });
        let dummy_lut = make_lut(device, queue, &lut_layout, &vec![0.0f32; 2 * LUT_N]);
        HeatmapRenderer {
            pipeline,
            tile_layout,
            lut_layout,
            luts: HashMap::new(),
            dummy_lut,
            shared_bind,
            uniforms,
            cmap_rows: rows,
            srgb_target: target.is_srgb(),
            max_texture: device.limits().max_texture_dimension_2d,
            tiles: HashMap::new(),
            tex_bytes: 0,
            frame: 0,
            new_frame: true,
            next_slot: 0,
            slots: HashMap::new(),
        }
    }

    /// Largest texture side the device accepts.
    pub fn max_texture_size(&self) -> u32 {
        self.max_texture
    }

    /// Tile textures resident on the GPU and their bytes.
    pub fn resident(&self) -> (usize, u64) {
        (self.tiles.len(), self.tex_bytes)
    }

    fn upload(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, grid: &Grid2D) {
        let (w, h) = (grid.width.max(1), grid.height.max(1));
        if (w as usize) * (h as usize) != grid.data.len()
            || w > self.max_texture
            || h > self.max_texture
        {
            log::error!(
                "heatmap tile {w}x{h} does not fit ({} values)",
                grid.data.len()
            );
            return;
        }
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("heatmap tile"),
            size: wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::R32Float,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            bytemuck::cast_slice(&grid.data),
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(w * 4),
                rows_per_image: Some(h),
            },
            wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
        );
        let view = texture.create_view(&Default::default());
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("heatmap tile"),
            layout: &self.tile_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(&view),
            }],
        });
        let bytes = w as u64 * h as u64 * 4;
        self.tex_bytes += bytes;
        self.tiles.insert(
            grid.version,
            TileTex {
                texture,
                bind_group,
                bytes,
                last_used: self.frame,
            },
        );
    }

    /// Evict least-recently-drawn tiles beyond the budget (never ones drawn
    /// this frame).
    fn evict(&mut self) {
        if self.tex_bytes <= TEXTURE_BUDGET {
            return;
        }
        let mut by_age: Vec<(u64, u64)> = self
            .tiles
            .iter()
            .map(|(id, t)| (t.last_used, *id))
            .collect();
        by_age.sort_unstable();
        for (used, id) in by_age {
            if self.tex_bytes <= TEXTURE_BUDGET * 3 / 4 || used >= self.frame {
                break;
            }
            if let Some(t) = self.tiles.remove(&id) {
                self.tex_bytes -= t.bytes;
                t.texture.destroy();
            }
        }
    }
}

/// The heatmap shader with the shared projection functions.
pub(crate) fn heatmap_source() -> String {
    format!(
        "{}\n{}",
        include_str!("shaders/heatmap.wgsl"),
        include_str!("shaders/projection.wgsl")
    )
}

fn make_lut(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    layout: &wgpu::BindGroupLayout,
    data: &[f32],
) -> LutTex {
    let size = wgpu::Extent3d {
        width: LUT_N as u32,
        height: 2,
        depth_or_array_layers: 1,
    };
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("coordinate lookup"),
        size,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::R32Float,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    queue.write_texture(
        wgpu::TexelCopyTextureInfo {
            texture: &texture,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        bytemuck::cast_slice(data),
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(LUT_N as u32 * 4),
            rows_per_image: Some(2),
        },
        size,
    );
    let view = texture.create_view(&Default::default());
    let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("coordinate lookup"),
        layout,
        entries: &[wgpu::BindGroupEntry {
            binding: 0,
            resource: wgpu::BindingResource::TextureView(&view),
        }],
    });
    LutTex {
        texture,
        bind_group,
    }
}

fn uniforms_for(
    style: &HeatmapStyle,
    t: &TileDraw,
    geo: Option<&GeoDraw>,
    rows: u32,
    srgb: bool,
) -> Uniforms {
    let n = &style.norm;
    let fwd = |v: f64| -> f32 {
        (match n.kind {
            NormKind::Linear => v,
            NormKind::Log => v.max(1e-37).ln(),
            NormKind::SymLog => v.signum() * (v.abs() / n.linthresh.max(1e-30)).ln_1p(),
        }) as f32
    };
    let mut flags = 0;
    if style.reversed {
        flags |= 1;
    }
    if srgb {
        flags |= 2;
    }
    if style.smooth {
        flags |= 4;
    }
    Uniforms {
        view_min: t.view_min,
        view_max: t.view_max,
        data_size: [t.grid.width as f32, t.grid.height as f32],
        frange: [fwd(n.effective_vmin()), fwd(n.vmax)],
        nan_color: style.nan_color,
        cmap_row: style.cmap_row.min(rows - 1) as f32,
        cmap_rows: rows as f32,
        opacity: style.opacity.clamp(0.0, 1.0),
        linthresh: n.linthresh.max(1e-30) as f32,
        scale: n.kind.as_u32(),
        levels: n.levels,
        flags,
        _pad: 0,
        clip_max: t.clip_max,
        _pad2: [0.0; 2],
        plane_min: geo
            .map(|g| [g.plane_min[0] as f32, g.plane_min[1] as f32])
            .unwrap_or_default(),
        plane_max: geo
            .map(|g| [g.plane_max[0] as f32, g.plane_max[1] as f32])
            .unwrap_or_default(),
        center: geo
            .map(|g| {
                [
                    g.params.lon0.to_radians() as f32,
                    g.params.lat0.to_radians() as f32,
                ]
            })
            .unwrap_or_default(),
        tile_origin: t.origin,
        lut_lon: geo
            .map(|g| [g.lut.lon_start as f32, g.lut.lon_span as f32])
            .unwrap_or_default(),
        lut_lat: geo
            .map(|g| [g.lut.lat_start as f32, g.lut.lat_span as f32])
            .unwrap_or_default(),
        proj: geo.map(|g| g.params.proj.id()).unwrap_or(0),
        tile_factor: t.factor.max(1.0),
        _pad3: [0.0; 2],
    }
}

impl egui_wgpu::CallbackTrait for HeatmapPaint {
    fn prepare(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        _screen: &egui_wgpu::ScreenDescriptor,
        _encoder: &mut wgpu::CommandEncoder,
        resources: &mut egui_wgpu::CallbackResources,
    ) -> Vec<wgpu::CommandBuffer> {
        let Some(r) = resources.get_mut::<HeatmapRenderer>() else {
            return vec![];
        };
        if r.new_frame {
            r.new_frame = false;
            r.frame += 1;
            r.next_slot = 0;
            r.slots.clear();
        }
        if let Some(g) = &self.geo
            && !r.luts.contains_key(&g.lut.id)
        {
            let lut = make_lut(device, queue, &r.lut_layout, &g.lut.data);
            r.luts.insert(g.lut.id, lut);
            // Keep a handful; lookups are small and change rarely.
            if r.luts.len() > 32 {
                let keep = g.lut.id;
                if let Some(old) = r.luts.keys().copied().find(|k| *k != keep)
                    && let Some(t) = r.luts.remove(&old)
                {
                    t.texture.destroy();
                }
            }
        }
        for (i, t) in self.tiles.iter().enumerate() {
            if !r.tiles.contains_key(&t.grid.version) {
                r.upload(device, queue, &t.grid);
            }
            let frame = r.frame;
            let Some(tex) = r.tiles.get_mut(&t.grid.version) else {
                continue;
            };
            tex.last_used = frame;
            if r.next_slot >= SLOTS {
                log::warn!("heatmap: more than {SLOTS} tile draws in one frame");
                break;
            }
            let slot = r.next_slot;
            r.next_slot += 1;
            let u = uniforms_for(
                &self.style,
                t,
                self.geo.as_ref(),
                r.cmap_rows,
                r.srgb_target,
            );
            queue.write_buffer(&r.uniforms, slot * SLOT, bytemuck::bytes_of(&u));
            r.slots.insert((self.paint_id, i), slot as u32);
        }
        r.evict();
        vec![]
    }

    fn finish_prepare(
        &self,
        _device: &wgpu::Device,
        _queue: &wgpu::Queue,
        _encoder: &mut wgpu::CommandEncoder,
        resources: &mut egui_wgpu::CallbackResources,
    ) -> Vec<wgpu::CommandBuffer> {
        if let Some(r) = resources.get_mut::<HeatmapRenderer>() {
            r.new_frame = true;
        }
        vec![]
    }

    fn paint(
        &self,
        _info: egui::PaintCallbackInfo,
        pass: &mut wgpu::RenderPass<'static>,
        resources: &egui_wgpu::CallbackResources,
    ) {
        let Some(r) = resources.get::<HeatmapRenderer>() else {
            return;
        };
        pass.set_pipeline(&r.pipeline);
        let lut = self
            .geo
            .as_ref()
            .and_then(|g| r.luts.get(&g.lut.id))
            .unwrap_or(&r.dummy_lut);
        pass.set_bind_group(2, &lut.bind_group, &[]);
        for (i, t) in self.tiles.iter().enumerate() {
            let (Some(slot), Some(tex)) = (
                r.slots.get(&(self.paint_id, i)),
                r.tiles.get(&t.grid.version),
            ) else {
                continue;
            };
            pass.set_bind_group(0, &r.shared_bind, &[slot * SLOT as u32]);
            pass.set_bind_group(1, &tex.bind_group, &[]);
            pass.draw(0..6, 0..1);
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn uniform_layout_is_std140_sized() {
        // 4 vec2 (32) + vec4 (16) + 8 scalars (32) + 2 vec2 (16) = 96,
        // then 6 vec2 (48) and 4 scalars (16) for projections = 160.
        assert_eq!(std::mem::size_of::<super::Uniforms>(), 160);
        const { assert!(160 <= super::SLOT) };
    }

    #[test]
    fn shader_parses_and_validates() {
        let src = &super::heatmap_source();
        let module = naga::front::wgsl::parse_str(src).expect("WGSL parses");
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::empty(),
        )
        .validate(&module)
        .expect("WGSL validates");
    }
}
