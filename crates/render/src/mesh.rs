//! Cells of curvilinear and unstructured grids drawn through a map
//! projection: one vertex buffer per mesh (triangle fans of the cell
//! polygons), one value texture per field, colors from the shared
//! colormap atlas.

use crate::colormap::ColormapRegistry;
use crate::heatmap::HeatmapStyle;
use crate::norm::NormKind;
use crate::projection::ProjParams;
use bytemuck::{Pod, Zeroable};
use egui_wgpu::wgpu;
use std::collections::HashMap;
use std::sync::Arc;

/// One triangle corner: position, the cell's centre longitude (to keep the
/// cell in one piece across the antimeridian) and the cell index.
#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
pub struct MeshVertex {
    pub lon: f32,
    pub lat: f32,
    pub center_lon: f32,
    pub cell: u32,
}

/// Triangulated cells of a mesh.
#[derive(Debug, Clone)]
pub struct MeshTriangles {
    pub id: u64,
    pub verts: Arc<[MeshVertex]>,
}

impl MeshTriangles {
    /// Fan-triangulate polygons: `polygon(i)` gives cell `i`'s corners
    /// (degrees) and `center_lon(i)` its centre.
    pub fn from_polygons(
        id: u64,
        ncells: usize,
        polygon: impl Fn(usize) -> Vec<[f32; 2]>,
        center_lon: impl Fn(usize) -> f32,
    ) -> MeshTriangles {
        let mut verts = Vec::new();
        for c in 0..ncells {
            let p = polygon(c);
            let cl = center_lon(c);
            for k in 1..p.len().saturating_sub(1) {
                for q in [p[0], p[k], p[k + 1]] {
                    verts.push(MeshVertex {
                        lon: q[0],
                        lat: q[1],
                        center_lon: cl,
                        cell: c as u32,
                    });
                }
            }
        }
        MeshTriangles {
            id,
            verts: verts.into(),
        }
    }
}

/// Values per cell.
#[derive(Debug, Clone)]
pub struct MeshValues {
    pub version: u64,
    pub data: Arc<[f32]>,
}

pub struct MeshPaint {
    pub paint_id: u64,
    pub mesh: MeshTriangles,
    pub values: MeshValues,
    pub params: ProjParams,
    pub plane_min: [f64; 2],
    pub plane_max: [f64; 2],
    pub style: HeatmapStyle,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
struct Uniforms {
    plane_min: [f32; 2],
    plane_max: [f32; 2],
    center: [f32; 2],
    frange: [f32; 2],
    cmap_row: f32,
    cmap_rows: f32,
    linthresh: f32,
    scale: u32,
    levels: u32,
    flags: u32,
    proj: u32,
    opacity: f32,
    values_width: u32,
    _pad: [u32; 3],
}

const VALUES_WIDTH: u32 = 4096;

struct Buffer {
    buffer: wgpu::Buffer,
    count: u32,
    last_used: u64,
}

struct Values {
    texture: wgpu::Texture,
    bind: wgpu::BindGroup,
    last_used: u64,
}

struct PaintRes {
    uniforms: wgpu::Buffer,
    bind: wgpu::BindGroup,
    last_used: u64,
}

pub struct MeshRenderer {
    pipeline: wgpu::RenderPipeline,
    shared_layout: wgpu::BindGroupLayout,
    values_layout: wgpu::BindGroupLayout,
    cmap_view: wgpu::TextureView,
    sampler: wgpu::Sampler,
    cmap_rows: u32,
    srgb: bool,
    meshes: HashMap<u64, Buffer>,
    values: HashMap<u64, Values>,
    paints: HashMap<u64, PaintRes>,
    frame: u64,
    new_frame: bool,
}

impl MeshRenderer {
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
            label: Some("mesh.wgsl"),
            source: wgpu::ShaderSource::Wgsl(mesh_source().into()),
        });
        let vf = wgpu::ShaderStages::VERTEX_FRAGMENT;
        let shared_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("mesh shared"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: vf,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: wgpu::BufferSize::new(
                            std::mem::size_of::<Uniforms>() as u64
                        ),
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: vf,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: vf,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let values_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("mesh values"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: vf,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: false },
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            }],
        });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("mesh"),
            bind_group_layouts: &[Some(&shared_layout), Some(&values_layout)],
            immediate_size: 0,
        });
        let attrs = [
            wgpu::VertexAttribute {
                format: wgpu::VertexFormat::Float32x2,
                offset: 0,
                shader_location: 0,
            },
            wgpu::VertexAttribute {
                format: wgpu::VertexFormat::Float32,
                offset: 8,
                shader_location: 1,
            },
            wgpu::VertexAttribute {
                format: wgpu::VertexFormat::Uint32,
                offset: 12,
                shader_location: 2,
            },
        ];
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("mesh"),
            layout: Some(&layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_mesh"),
                compilation_options: Default::default(),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: 16,
                    step_mode: wgpu::VertexStepMode::Vertex,
                    attributes: &attrs,
                })],
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_mesh"),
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
        let size = wgpu::Extent3d {
            width: 256,
            height: rows,
            depth_or_array_layers: 1,
        };
        let cmap = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("mesh colormaps"),
            size,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        queue.write_texture(
            cmap.as_image_copy(),
            &colormaps.atlas_rgba(),
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(256 * 4),
                rows_per_image: Some(rows),
            },
            size,
        );
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("mesh colormap"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        MeshRenderer {
            pipeline,
            shared_layout,
            values_layout,
            cmap_view: cmap.create_view(&Default::default()),
            sampler,
            cmap_rows: rows,
            srgb: target.is_srgb(),
            meshes: HashMap::new(),
            values: HashMap::new(),
            paints: HashMap::new(),
            frame: 0,
            new_frame: true,
        }
    }

    fn evict(&mut self) {
        let f = self.frame;
        self.meshes.retain(|_, b| {
            let keep = f - b.last_used.min(f) < 300;
            if !keep {
                b.buffer.destroy();
            }
            keep
        });
        self.values.retain(|_, v| {
            let keep = f - v.last_used.min(f) < 300;
            if !keep {
                v.texture.destroy();
            }
            keep
        });
        self.paints.retain(|_, p| f - p.last_used.min(f) < 300);
    }
}

/// The mesh shader with the shared projection functions.
pub(crate) fn mesh_source() -> String {
    format!(
        "{}\n{}",
        include_str!("shaders/mesh.wgsl"),
        include_str!("shaders/projection.wgsl")
    )
}

impl egui_wgpu::CallbackTrait for MeshPaint {
    fn prepare(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        _screen: &egui_wgpu::ScreenDescriptor,
        _encoder: &mut wgpu::CommandEncoder,
        resources: &mut egui_wgpu::CallbackResources,
    ) -> Vec<wgpu::CommandBuffer> {
        let Some(r) = resources.get_mut::<MeshRenderer>() else {
            return vec![];
        };
        if r.new_frame {
            r.new_frame = false;
            r.frame += 1;
            r.evict();
        }
        let frame = r.frame;
        if let std::collections::hash_map::Entry::Vacant(slot) = r.meshes.entry(self.mesh.id) {
            use wgpu::util::DeviceExt;
            let data: &[MeshVertex] = if self.mesh.verts.is_empty() {
                &[MeshVertex {
                    lon: 0.0,
                    lat: 0.0,
                    center_lon: 0.0,
                    cell: 0,
                }]
            } else {
                &self.mesh.verts
            };
            let buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("mesh vertices"),
                contents: bytemuck::cast_slice(data),
                usage: wgpu::BufferUsages::VERTEX,
            });
            slot.insert(Buffer {
                buffer,
                count: self.mesh.verts.len() as u32,
                last_used: frame,
            });
        }
        if !r.values.contains_key(&self.values.version) {
            let n = self.values.data.len().max(1) as u32;
            let (w, h) = (VALUES_WIDTH.min(n), n.div_ceil(VALUES_WIDTH));
            let mut padded = self.values.data.to_vec();
            padded.resize((w * h) as usize, f32::NAN);
            let size = wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            };
            let texture = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("mesh values"),
                size,
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::R32Float,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            });
            queue.write_texture(
                texture.as_image_copy(),
                bytemuck::cast_slice(&padded),
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(w * 4),
                    rows_per_image: Some(h),
                },
                size,
            );
            let view = texture.create_view(&Default::default());
            let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("mesh values"),
                layout: &r.values_layout,
                entries: &[wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&view),
                }],
            });
            r.values.insert(
                self.values.version,
                Values {
                    texture,
                    bind,
                    last_used: frame,
                },
            );
        }
        if let Some(m) = r.meshes.get_mut(&self.mesh.id) {
            m.last_used = frame;
        }
        if let Some(v) = r.values.get_mut(&self.values.version) {
            v.last_used = frame;
        }
        if !r.paints.contains_key(&self.paint_id) {
            let uniforms = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("mesh uniforms"),
                size: std::mem::size_of::<Uniforms>() as u64,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("mesh shared"),
                layout: &r.shared_layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: uniforms.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::TextureView(&r.cmap_view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: wgpu::BindingResource::Sampler(&r.sampler),
                    },
                ],
            });
            r.paints.insert(
                self.paint_id,
                PaintRes {
                    uniforms,
                    bind,
                    last_used: frame,
                },
            );
        }
        let n = &self.style.norm;
        let fwd = |v: f64| -> f32 {
            (match n.kind {
                NormKind::Linear => v,
                NormKind::Log => v.max(1e-37).ln(),
                NormKind::SymLog => v.signum() * (v.abs() / n.linthresh.max(1e-30)).ln_1p(),
            }) as f32
        };
        let u = Uniforms {
            plane_min: [self.plane_min[0] as f32, self.plane_min[1] as f32],
            plane_max: [self.plane_max[0] as f32, self.plane_max[1] as f32],
            center: [
                self.params.lon0.to_radians() as f32,
                self.params.lat0.to_radians() as f32,
            ],
            frange: [fwd(n.effective_vmin()), fwd(n.vmax)],
            cmap_row: self.style.cmap_row.min(r.cmap_rows - 1) as f32,
            cmap_rows: r.cmap_rows as f32,
            linthresh: n.linthresh.max(1e-30) as f32,
            scale: n.kind.as_u32(),
            levels: n.levels,
            flags: self.style.reversed as u32 | if r.srgb { 2 } else { 0 },
            proj: self.params.proj.id(),
            opacity: self.style.opacity.clamp(0.0, 1.0),
            values_width: VALUES_WIDTH,
            _pad: [0; 3],
        };
        if let Some(p) = r.paints.get_mut(&self.paint_id) {
            p.last_used = frame;
            queue.write_buffer(&p.uniforms, 0, bytemuck::bytes_of(&u));
        }
        vec![]
    }

    fn finish_prepare(
        &self,
        _device: &wgpu::Device,
        _queue: &wgpu::Queue,
        _encoder: &mut wgpu::CommandEncoder,
        resources: &mut egui_wgpu::CallbackResources,
    ) -> Vec<wgpu::CommandBuffer> {
        if let Some(r) = resources.get_mut::<MeshRenderer>() {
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
        let Some(r) = resources.get::<MeshRenderer>() else {
            return;
        };
        let (Some(m), Some(v), Some(p)) = (
            r.meshes.get(&self.mesh.id),
            r.values.get(&self.values.version),
            r.paints.get(&self.paint_id),
        ) else {
            return;
        };
        if m.count == 0 {
            return;
        }
        pass.set_pipeline(&r.pipeline);
        pass.set_bind_group(0, &p.bind, &[]);
        pass.set_bind_group(1, &v.bind, &[]);
        pass.set_vertex_buffer(0, m.buffer.slice(..));
        // World maps: the mesh and copies one turn to each side.
        let instances = if self.params.proj.id() <= 4 { 3 } else { 1 };
        let first = if instances == 1 { 1 } else { 0 };
        pass.draw(0..m.count, first..first + instances);
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn shader_validates_and_uniforms_fit() {
        assert_eq!(std::mem::size_of::<super::Uniforms>(), 80);
        let module = naga::front::wgsl::parse_str(&super::mesh_source()).expect("WGSL parses");
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::empty(),
        )
        .validate(&module)
        .expect("WGSL validates");
    }

    #[test]
    fn fans() {
        let t = super::MeshTriangles::from_polygons(1, 2, |c| vec![[0.0, 0.0]; 3 + c], |_| 0.0);
        // A triangle and a quad: 1 + 2 triangles.
        assert_eq!(t.verts.len(), 9);
        assert_eq!(t.verts[8].cell, 1);
    }
}
