//! GPU heatmap: values live in an `R32Float` texture; normalization and the
//! colormap lookup run in the fragment shader, so changing color limits or
//! colormaps costs no upload.

use crate::colormap::ColormapRegistry;
use crate::norm::{Norm, NormKind};
use bytemuck::{Pod, Zeroable};
use egui_wgpu::wgpu;
use std::collections::HashMap;
use std::sync::Arc;

/// A 2-D field ready for upload: `data[row * width + col]`, row 0 drawn at
/// the top of the texture.
#[derive(Debug, Clone)]
pub struct Grid2D {
    pub width: u32,
    pub height: u32,
    pub data: Arc<[f32]>,
    /// Changes whenever `data` does; the renderer re-uploads on change.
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
}

/// One heatmap draw, handed to egui as a paint callback.
pub struct HeatmapPaint {
    pub layer: u64,
    pub grid: Grid2D,
    /// Visible window in index space (x: columns, y: rows from the top).
    pub view_min: [f32; 2],
    pub view_max: [f32; 2],
    pub style: HeatmapStyle,
}

struct Layer {
    version: u64,
    size: (u32, u32),
    texture: wgpu::Texture,
    uniforms: wgpu::Buffer,
    bind_group: wgpu::BindGroup,
}

/// Pipeline, colormap atlas and per-layer textures. Lives in egui-wgpu's
/// `CallbackResources`.
pub struct HeatmapRenderer {
    pipeline: wgpu::RenderPipeline,
    bind_layout: wgpu::BindGroupLayout,
    cmap_view: wgpu::TextureView,
    sampler: wgpu::Sampler,
    cmap_rows: u32,
    srgb_target: bool,
    max_texture: u32,
    layers: HashMap<u64, Layer>,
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
            source: wgpu::ShaderSource::Wgsl(include_str!("shaders/heatmap.wgsl").into()),
        });
        let bind_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("heatmap"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: false },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("heatmap"),
            bind_group_layouts: &[Some(&bind_layout)],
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
        HeatmapRenderer {
            pipeline,
            bind_layout,
            cmap_view: cmap_tex.create_view(&Default::default()),
            sampler,
            cmap_rows: rows,
            srgb_target: target.is_srgb(),
            max_texture: device.limits().max_texture_dimension_2d,
            layers: HashMap::new(),
        }
    }

    /// Largest texture side the device accepts.
    pub fn max_texture_size(&self) -> u32 {
        self.max_texture
    }

    fn upload(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, layer: u64, grid: &Grid2D) {
        let (w, h) = (grid.width.max(1), grid.height.max(1));
        if (w as usize) * (h as usize) != grid.data.len()
            || w > self.max_texture
            || h > self.max_texture
        {
            log::error!(
                "heatmap grid {w}x{h} does not fit ({} values)",
                grid.data.len()
            );
            return;
        }
        let needs_new = self.layers.get(&layer).is_none_or(|l| l.size != (w, h));
        if needs_new {
            let texture = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("heatmap data"),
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
            let uniforms = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("heatmap uniforms"),
                size: std::mem::size_of::<Uniforms>() as u64,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            let view = texture.create_view(&Default::default());
            let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("heatmap"),
                layout: &self.bind_layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: uniforms.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::TextureView(&view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: wgpu::BindingResource::TextureView(&self.cmap_view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 3,
                        resource: wgpu::BindingResource::Sampler(&self.sampler),
                    },
                ],
            });
            self.layers.insert(
                layer,
                Layer {
                    version: u64::MAX,
                    size: (w, h),
                    texture,
                    uniforms,
                    bind_group,
                },
            );
        }
        let Some(l) = self.layers.get_mut(&layer) else {
            return;
        };
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &l.texture,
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
        l.version = grid.version;
    }

    /// Drop GPU resources of layers no longer drawn.
    pub fn retain_layers(&mut self, keep: impl Fn(u64) -> bool) {
        self.layers.retain(|id, _| keep(*id));
    }
}

fn uniforms_for(p: &HeatmapPaint, rows: u32, srgb: bool) -> Uniforms {
    let s = &p.style;
    let n = &s.norm;
    let fwd = |v: f64| -> f32 {
        (match n.kind {
            NormKind::Linear => v,
            NormKind::Log => v.max(1e-37).ln(),
            NormKind::SymLog => v.signum() * (v.abs() / n.linthresh.max(1e-30)).ln_1p(),
        }) as f32
    };
    let mut flags = 0;
    if s.reversed {
        flags |= 1;
    }
    if srgb {
        flags |= 2;
    }
    if s.smooth {
        flags |= 4;
    }
    Uniforms {
        view_min: p.view_min,
        view_max: p.view_max,
        data_size: [p.grid.width as f32, p.grid.height as f32],
        frange: [fwd(n.effective_vmin()), fwd(n.vmax)],
        nan_color: s.nan_color,
        cmap_row: s.cmap_row.min(rows - 1) as f32,
        cmap_rows: rows as f32,
        opacity: s.opacity.clamp(0.0, 1.0),
        linthresh: n.linthresh.max(1e-30) as f32,
        scale: n.kind.as_u32(),
        levels: n.levels,
        flags,
        _pad: 0,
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
        let stale = r
            .layers
            .get(&self.layer)
            .is_none_or(|l| l.version != self.grid.version);
        if stale {
            r.upload(device, queue, self.layer, &self.grid);
        }
        let u = uniforms_for(self, r.cmap_rows, r.srgb_target);
        if let Some(l) = r.layers.get(&self.layer) {
            queue.write_buffer(&l.uniforms, 0, bytemuck::bytes_of(&u));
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
        let Some(l) = r.layers.get(&self.layer) else {
            return;
        };
        if l.version != self.grid.version {
            return;
        }
        pass.set_pipeline(&r.pipeline);
        pass.set_bind_group(0, &l.bind_group, &[]);
        pass.draw(0..3, 0..1);
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn uniform_layout_is_std140_sized() {
        // 4 vec2 (32) + vec4 (16) + 8 scalars (32) = 80, a multiple of 16.
        assert_eq!(std::mem::size_of::<super::Uniforms>(), 80);
    }

    #[test]
    fn shader_parses_and_validates() {
        let src = include_str!("shaders/heatmap.wgsl");
        let module = naga::front::wgsl::parse_str(src).expect("WGSL parses");
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::empty(),
        )
        .validate(&module)
        .expect("WGSL validates");
    }
}
