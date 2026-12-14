//! Cells of curvilinear and unstructured grids drawn through a map
//! projection. The polygons stay as the core gives them (flat corner
//! lists with offsets) and are pulled by the vertex shader from textures:
//! corners, per-cell offsets, and the cell of each fan triangle. A hexagon
//! costs 72 bytes of GPU memory (its value 4 more), there are no vertex
//! buffers to outgrow `max_buffer_size`, and every array is laid out in
//! square layers of a 2-D array texture, within the device's limits. One
//! value texture per field; colors from the shared colormap atlas.

use crate::colormap::ColormapRegistry;
use crate::heatmap::HeatmapStyle;
use crate::norm::NormKind;
use crate::projection::ProjParams;
use bytemuck::{Pod, Zeroable};
use egui_wgpu::wgpu;
use std::collections::HashMap;
use std::sync::Arc;

/// Cells to draw: cell `c` is the polygon `verts[offsets[c]..offsets[c + 1]]`
/// (degrees, unwrapped around the cell), drawn as a triangle fan.
#[derive(Debug, Clone)]
pub struct MeshTriangles {
    pub id: u64,
    pub offsets: Arc<[u32]>,
    pub verts: Arc<[[f32; 2]]>,
    /// The cell of each fan triangle.
    pub tri_cell: Arc<[u32]>,
    /// Per cell: its offset, and its offset less its first triangle.
    cells: Arc<[[u32; 2]]>,
    /// Widest cell in longitude (degrees), polar caps aside, and the
    /// latitude beyond which polar caps reach (91 without any): how far
    /// from the seam of a world map cells may need their wrapped copies.
    pub seam_width: f32,
    pub cap_lat: f32,
}

impl MeshTriangles {
    /// Cells from flat polygons (shared with the caller, not copied).
    pub fn new(id: u64, offsets: Arc<[u32]>, verts: Arc<[[f32; 2]]>) -> MeshTriangles {
        let ncells = offsets.len().saturating_sub(1);
        let mut tri_cell = Vec::new();
        let mut cells = Vec::with_capacity(ncells);
        let (mut seam_width, mut cap_lat) = (0.0f32, 91.0f32);
        for c in 0..ncells {
            let (o0, o1) = (offsets[c], offsets[c + 1]);
            cells.push([o0, o0 - tri_cell.len() as u32]);
            let n = (o1 - o0) as usize;
            tri_cell.extend(std::iter::repeat_n(c as u32, n.saturating_sub(2)));
            let p = &verts[o0 as usize..o1 as usize];
            let (x0, x1) = p
                .iter()
                .fold((f32::MAX, f32::MIN), |(a, b), v| (a.min(v[0]), b.max(v[0])));
            if x1 - x0 > 180.0 {
                let low = p.iter().map(|v| v[1].abs()).fold(90.0f32, f32::min);
                cap_lat = cap_lat.min(low);
            } else if n > 0 {
                seam_width = seam_width.max(x1 - x0);
            }
        }
        MeshTriangles {
            id,
            offsets,
            verts,
            tri_cell: tri_cell.into(),
            cells: cells.into(),
            seam_width,
            cap_lat,
        }
    }

    /// Fan-triangulate polygons: `polygon(i)` gives cell `i`'s corners
    /// (degrees, unwrapped around the cell).
    pub fn from_polygons(
        id: u64,
        ncells: usize,
        polygon: impl Fn(usize) -> Vec<[f32; 2]>,
    ) -> MeshTriangles {
        let mut offsets = vec![0u32];
        let mut verts = Vec::new();
        for c in 0..ncells {
            verts.extend(polygon(c));
            offsets.push(verts.len() as u32);
        }
        MeshTriangles::new(id, offsets.into(), verts.into())
    }

    pub fn ncells(&self) -> usize {
        self.cells.len()
    }

    /// Bytes this mesh takes on the GPU.
    pub fn gpu_bytes(&self) -> usize {
        self.verts.len() * 8 + self.cells.len() * 8 + self.tri_cell.len() * 4
    }

    /// Which wrapped copies of a world map (one turn west, one east) show
    /// anything in the window `plane_min..plane_max`: those whose seam
    /// band — the cells within `seam_width` of the antimeridian — is in
    /// view.
    pub fn copies(
        &self,
        params: &ProjParams,
        plane_min: [f64; 2],
        plane_max: [f64; 2],
    ) -> [bool; 2] {
        if !params.proj.has_seam() {
            return [false, false];
        }
        let steps = 90;
        let hit = |east: bool| {
            let mut out = false;
            for k in 0..steps {
                let lats = [
                    -90.0 + 180.0 * k as f64 / steps as f64,
                    -90.0 + 180.0 * (k + 1) as f64 / steps as f64,
                ];
                let m = if lats.iter().any(|l| l.abs() >= self.cap_lat as f64) {
                    359.0
                } else {
                    (self.seam_width as f64 + 1e-3).min(359.0)
                };
                let edge = if east { 180.0 - 1e-6 } else { -180.0 + 1e-6 };
                let inner = if east { 180.0 - m } else { -180.0 + m };
                let (mut x0, mut y0, mut x1, mut y1) = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
                for lat in lats {
                    // Points across the band at this latitude.
                    for f in 0..=8 {
                        let lon = edge + (inner - edge) * f as f64 / 8.0;
                        if let Some(q) = params.forward(params.lon0 + lon, lat) {
                            x0 = x0.min(q[0]);
                            x1 = x1.max(q[0]);
                            y0 = y0.min(q[1]);
                            y1 = y1.max(q[1]);
                        }
                    }
                }
                if x0 <= plane_max[0]
                    && x1 >= plane_min[0]
                    && y0 <= plane_max[1]
                    && y1 >= plane_min[1]
                {
                    out = true;
                    break;
                }
            }
            out
        };
        // The copy one turn west fills the west edge with cells beyond
        // the east one, and the other way round.
        [hit(false), hit(true)]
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
    /// Width (and rows per layer) of the array textures.
    tex_width: u32,
    _pad: [u32; 3],
}

/// Widest layer used: square layers of this size (or the device's
/// largest 2-D texture, if smaller).
const MAX_WIDTH: u32 = 4096;

/// Bytes written to a texture per call (bands of rows).
const WRITE_BYTES: usize = 32 << 20;

struct MeshRes {
    textures: Vec<wgpu::Texture>,
    bind: wgpu::BindGroup,
    triangles: u32,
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
    mesh_layout: wgpu::BindGroupLayout,
    cmap_view: wgpu::TextureView,
    sampler: wgpu::Sampler,
    cmap_rows: u32,
    srgb: bool,
    /// Layer width and the most layers per texture, from the device.
    width: u32,
    max_layers: u32,
    all_copies: bool,
    meshes: HashMap<u64, MeshRes>,
    values: HashMap<u64, Values>,
    paints: HashMap<u64, PaintRes>,
    frame: u64,
    new_frame: bool,
}

/// An array texture's binding in the vertex or fragment shader.
fn array_entry(
    binding: u32,
    visibility: wgpu::ShaderStages,
    sample_type: wgpu::TextureSampleType,
) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility,
        ty: wgpu::BindingType::Texture {
            sample_type,
            view_dimension: wgpu::TextureViewDimension::D2Array,
            multisampled: false,
        },
        count: None,
    }
}

/// The size of an array texture holding `n` texels, `width` wide in
/// square layers.
fn array_size(n: usize, width: u32) -> wgpu::Extent3d {
    let w = width as usize;
    let n = n.max(1);
    let layer = w * w;
    let layers = n.div_ceil(layer);
    wgpu::Extent3d {
        width: w.min(n) as u32,
        height: if layers > 1 { w } else { n.div_ceil(w) } as u32,
        depth_or_array_layers: layers as u32,
    }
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
        let unfiltered = wgpu::TextureSampleType::Float { filterable: false };
        let values_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("mesh values"),
            entries: &[array_entry(0, wgpu::ShaderStages::FRAGMENT, unfiltered)],
        });
        let vs = wgpu::ShaderStages::VERTEX;
        let mesh_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("mesh cells"),
            entries: &[
                array_entry(0, vs, unfiltered),
                array_entry(1, vs, wgpu::TextureSampleType::Uint),
                array_entry(2, vs, wgpu::TextureSampleType::Uint),
            ],
        });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("mesh"),
            bind_group_layouts: &[
                Some(&shared_layout),
                Some(&values_layout),
                Some(&mesh_layout),
            ],
            immediate_size: 0,
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("mesh"),
            layout: Some(&layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_mesh"),
                compilation_options: Default::default(),
                buffers: &[],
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
        let limits = device.limits();
        MeshRenderer {
            pipeline,
            shared_layout,
            values_layout,
            mesh_layout,
            cmap_view: cmap.create_view(&Default::default()),
            sampler,
            cmap_rows: rows,
            srgb: target.is_srgb(),
            width: MAX_WIDTH.min(limits.max_texture_dimension_2d).max(1),
            max_layers: limits.max_texture_array_layers.max(1),
            all_copies: false,
            meshes: HashMap::new(),
            values: HashMap::new(),
            paints: HashMap::new(),
            frame: 0,
            new_frame: true,
        }
    }

    /// Test hook: lay textures out `width` wide (for many layers on small
    /// meshes), and draw both wrapped copies of world maps whether or not
    /// they show.
    #[doc(hidden)]
    pub fn set_test_layout(&mut self, width: u32, all_copies: bool) {
        self.width = width.clamp(1, self.width);
        self.all_copies = all_copies;
        self.meshes.clear();
        self.values.clear();
    }

    /// The most texels one array texture holds on this device.
    pub fn capacity(&self) -> usize {
        self.width as usize * self.width as usize * self.max_layers as usize
    }

    /// An array texture holding `data` (`T` is one texel of `format`),
    /// padded with zeros; `None` when the device cannot hold it.
    fn array_texture<T: Pod>(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        label: &str,
        format: wgpu::TextureFormat,
        data: &[T],
    ) -> Option<wgpu::Texture> {
        if data.len() > self.capacity() {
            log::warn!(
                "{label}: {} texels do not fit in a texture on this device ({} at most)",
                data.len(),
                self.capacity()
            );
            return None;
        }
        let size = array_size(data.len(), self.width);
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some(label),
            size,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        // Rows of whole texels, in bands, the last row padded.
        let w = size.width as usize;
        let texel = std::mem::size_of::<T>();
        let band = (WRITE_BYTES / (w * texel)).max(1);
        let rows_total = data.len().div_ceil(w);
        let mut row = 0;
        while row < rows_total {
            let layer = row / size.height as usize;
            let y = row % size.height as usize;
            let n = band.min(size.height as usize - y).min(rows_total - row);
            let lo = row * w;
            let hi = ((row + n) * w).min(data.len());
            let mut bytes = bytemuck::cast_slice::<T, u8>(&data[lo..hi]).to_vec();
            bytes.resize(n * w * texel, 0);
            queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &texture,
                    mip_level: 0,
                    origin: wgpu::Origin3d {
                        x: 0,
                        y: y as u32,
                        z: layer as u32,
                    },
                    aspect: wgpu::TextureAspect::All,
                },
                &bytes,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some((w * texel) as u32),
                    rows_per_image: Some(n as u32),
                },
                wgpu::Extent3d {
                    width: w as u32,
                    height: n as u32,
                    depth_or_array_layers: 1,
                },
            );
            row += n;
        }
        Some(texture)
    }

    fn evict(&mut self) {
        let f = self.frame;
        self.meshes.retain(|_, b| {
            let keep = f - b.last_used.min(f) < 300;
            if !keep {
                b.textures.iter().for_each(|t| t.destroy());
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

fn view_of(t: &wgpu::Texture) -> wgpu::TextureView {
    t.create_view(&wgpu::TextureViewDescriptor {
        dimension: Some(wgpu::TextureViewDimension::D2Array),
        ..Default::default()
    })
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
        if !r.meshes.contains_key(&self.mesh.id) {
            let m = &self.mesh;
            let made = (|| {
                let verts = r.array_texture(
                    device,
                    queue,
                    "mesh corners",
                    wgpu::TextureFormat::Rg32Float,
                    &m.verts,
                )?;
                let cells = r.array_texture(
                    device,
                    queue,
                    "mesh cells",
                    wgpu::TextureFormat::Rg32Uint,
                    &m.cells,
                )?;
                let tris = r.array_texture(
                    device,
                    queue,
                    "mesh triangles",
                    wgpu::TextureFormat::R32Uint,
                    &m.tri_cell,
                )?;
                let views = [view_of(&verts), view_of(&cells), view_of(&tris)];
                let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("mesh cells"),
                    layout: &r.mesh_layout,
                    entries: &[0, 1, 2].map(|k| wgpu::BindGroupEntry {
                        binding: k,
                        resource: wgpu::BindingResource::TextureView(&views[k as usize]),
                    }),
                });
                Some(MeshRes {
                    textures: vec![verts, cells, tris],
                    bind,
                    triangles: m.tri_cell.len() as u32,
                    last_used: frame,
                })
            })();
            if let Some(res) = made {
                r.meshes.insert(m.id, res);
            }
        }
        if !r.values.contains_key(&self.values.version)
            && let Some(texture) = r.array_texture(
                device,
                queue,
                "mesh values",
                wgpu::TextureFormat::R32Float,
                &self.values.data,
            )
        {
            let view = view_of(&texture);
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
            tex_width: r.width,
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
        if m.triangles == 0 {
            return;
        }
        pass.set_pipeline(&r.pipeline);
        pass.set_bind_group(0, &p.bind, &[]);
        pass.set_bind_group(1, &v.bind, &[]);
        pass.set_bind_group(2, &m.bind, &[]);
        // World maps: copies one turn to each side, where cells across the
        // seam show (instance 0 is shifted west, 2 east).
        let [west, east] = if r.all_copies && self.params.proj.has_seam() {
            [true, true]
        } else {
            self.mesh
                .copies(&self.params, self.plane_min, self.plane_max)
        };
        let first = if west { 0 } else { 1 };
        let last = if east { 3 } else { 2 };
        pass.draw(0..m.triangles * 3, first..last);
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
        // A triangle, a quad, a degenerate two-corner cell and a pentagon.
        let t = super::MeshTriangles::from_polygons(1, 4, |c| vec![[0.0, 0.0]; [3, 4, 2, 5][c]]);
        assert_eq!(&*t.tri_cell, &[0, 1, 1, 3, 3, 3]);
        // Each cell's corners less its first triangle: the shader's
        // corner index for fan triangle `t` is that plus `t` plus 1 or 2.
        assert_eq!(&*t.cells, &[[0, 0], [3, 2], [7, 4], [9, 6]]);
        assert_eq!(t.gpu_bytes(), 14 * 8 + 4 * 8 + 6 * 4);
    }

    #[test]
    fn array_textures_fit_square_layers() {
        let s = super::array_size(10, 4);
        assert_eq!((s.width, s.height, s.depth_or_array_layers), (4, 3, 1));
        let s = super::array_size(40, 4);
        assert_eq!((s.width, s.height, s.depth_or_array_layers), (4, 4, 3));
        let s = super::array_size(0, 4);
        assert_eq!((s.width, s.height, s.depth_or_array_layers), (1, 1, 1));
    }

    #[test]
    fn copies_only_near_the_seam() {
        use crate::projection::{ProjParams, Projection};
        use std::f64::consts::PI;
        // Hexagons 1° wide.
        let t = super::MeshTriangles::from_polygons(1, 1, |_| {
            vec![[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]]
        });
        let p = ProjParams::new(Projection::PlateCarree);
        assert_eq!(t.copies(&p, [-PI, -1.0], [PI, 1.0]), [true, true]);
        assert_eq!(t.copies(&p, [0.1, 0.1], [0.5, 0.4]), [false, false]);
        assert_eq!(t.copies(&p, [3.0, 0.1], [3.13, 0.4]), [false, true]);
        assert_eq!(t.copies(&p, [-PI + 0.01, 0.1], [-3.0, 0.4]), [true, false]);
        // Not 1° from the seam: no copy.
        assert_eq!(t.copies(&p, [2.0, 0.1], [PI - 0.05, 0.4]), [false, false]);
        let g = ProjParams::new(Projection::Orthographic);
        assert_eq!(t.copies(&g, [-1.0, -1.0], [1.0, 1.0]), [false, false]);
    }
}
