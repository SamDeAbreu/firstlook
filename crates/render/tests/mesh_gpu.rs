//! Meshes drawn on a GPU (a software adapter will do; skipped without
//! one): every cell shows with its value, across the antimeridian too, on
//! world maps and the globe.

use egui_wgpu::CallbackTrait;
use firstlook_render::{
    ColormapRegistry, HeatmapStyle, MeshPaint, MeshRenderer, MeshTriangles, MeshValues, Norm,
    ProjParams, Projection,
};

const W: u32 = 400;
const H: u32 = 240;

struct Gpu {
    device: wgpu::Device,
    queue: wgpu::Queue,
    target: wgpu::Texture,
    resources: egui_wgpu::CallbackResources,
}

fn gpu() -> Option<Gpu> {
    let instance =
        wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
    let adapter =
        pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default()))
            .ok()?;
    let (device, queue) =
        pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default())).ok()?;
    let format = wgpu::TextureFormat::Rgba8Unorm;
    let target = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("test target"),
        size: wgpu::Extent3d {
            width: W,
            height: H,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let mut resources = egui_wgpu::CallbackResources::default();
    resources.insert(MeshRenderer::new(
        &device,
        &queue,
        format,
        &ColormapRegistry::builtin(),
    ));
    Some(Gpu {
        device,
        queue,
        target,
        resources,
    })
}

impl Gpu {
    fn draw(&mut self, paint: &MeshPaint) -> Vec<[u8; 4]> {
        let view = self.target.create_view(&Default::default());
        let mut enc = self.device.create_command_encoder(&Default::default());
        let screen = egui_wgpu::ScreenDescriptor {
            size_in_pixels: [W, H],
            pixels_per_point: 1.0,
        };
        let mut cmds = paint.prepare(
            &self.device,
            &self.queue,
            &screen,
            &mut enc,
            &mut self.resources,
        );
        cmds.extend(paint.finish_prepare(&self.device, &self.queue, &mut enc, &mut self.resources));
        {
            let pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: None,
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        // Magenta: never a colour of the map.
                        load: wgpu::LoadOp::Clear(wgpu::Color {
                            r: 1.0,
                            g: 0.0,
                            b: 1.0,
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
            let mut pass = pass.forget_lifetime();
            let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(W as f32, H as f32));
            let info = egui::PaintCallbackInfo {
                viewport: rect,
                clip_rect: rect,
                pixels_per_point: 1.0,
                screen_size_px: [W, H],
            };
            paint.paint(info, &mut pass, &self.resources);
        }
        let bpr = (W * 4).div_ceil(256) * 256;
        let buf = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: (bpr * H) as u64,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        enc.copy_texture_to_buffer(
            self.target.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &buf,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(bpr),
                    rows_per_image: None,
                },
            },
            self.target.size(),
        );
        cmds.push(enc.finish());
        self.queue.submit(cmds);
        buf.slice(..).map_async(wgpu::MapMode::Read, |_| {});
        let _ = self.device.poll(wgpu::PollType::wait_indefinitely());
        let data = buf.slice(..).get_mapped_range().unwrap().to_vec();
        let mut px = Vec::with_capacity((W * H) as usize);
        for y in 0..H {
            for x in 0..W {
                let o = (y * bpr + x * 4) as usize;
                px.push([data[o], data[o + 1], data[o + 2], data[o + 3]]);
            }
        }
        px
    }
}

/// A hexagon tiling of the sphere between ±`rows`/2 rows: `cols` hexagons
/// per row, each polygon unwrapped around its centre (as `core::mesh`
/// makes them), and a value per cell.
fn hexagons(cols: usize, rows: usize) -> (Vec<Vec<[f32; 2]>>, Vec<f32>) {
    let w = 360.0 / cols as f64;
    let r = w / 3f64.sqrt();
    let dy = 1.5 * r;
    let (mut polys, mut vals) = (vec![], vec![]);
    for j in 0..rows {
        for i in 0..cols {
            let cx = -180.0 + (i as f64 + 0.5 * (j % 2) as f64 + 0.25) * w;
            let cy = (j as f64 - (rows as f64 - 1.0) / 2.0) * dy;
            let cx = (cx + 180.0).rem_euclid(360.0) - 180.0;
            let p: Vec<[f32; 2]> = (0..6)
                .map(|k| {
                    let a = (30.0 + 60.0 * k as f64).to_radians();
                    [(cx + r * a.cos()) as f32, (cy + r * a.sin()) as f32]
                })
                .collect();
            polys.push(p);
            let v = ((cx.to_radians() * 3.0).sin() * (cy.to_radians() * 2.0).cos()) * 0.5 + 0.5;
            vals.push(if (i * 7 + j * 3) % 97 == 0 {
                f32::NAN
            } else {
                v as f32
            });
        }
    }
    (polys, vals)
}

fn style() -> HeatmapStyle {
    HeatmapStyle {
        norm: Norm::linear(0.0, 1.0),
        cmap_row: 0,
        reversed: false,
        smooth: false,
        opacity: 1.0,
        nan_color: [0.0; 4],
    }
}

/// The scenes compared: (name, projection, lon0, plane window).
fn scenes() -> Vec<(&'static str, Projection, f64, [f64; 4])> {
    use std::f64::consts::PI;
    vec![
        (
            "world",
            Projection::PlateCarree,
            0.0,
            [-PI * 1.05, -PI * 0.55, PI * 1.05, PI * 0.55],
        ),
        (
            "world-160",
            Projection::PlateCarree,
            160.0,
            [-PI, -PI * 0.5, PI, PI * 0.5],
        ),
        ("seam", Projection::PlateCarree, 0.0, [2.9, -0.2, 3.4, 0.1]),
        (
            "inside",
            Projection::PlateCarree,
            0.0,
            [0.3, 0.2, 0.7, 0.44],
        ),
        (
            "mollweide",
            Projection::Mollweide,
            30.0,
            [-2.9, -1.5, 2.9, 1.5],
        ),
        (
            "globe",
            Projection::Orthographic,
            170.0,
            [-1.05, -1.05, 1.05, 1.05],
        ),
    ]
}

#[test]
fn meshes_draw_the_same_in_layers_and_with_fewer_copies() {
    let Some(mut g) = gpu() else {
        eprintln!("skipped: no GPU adapter");
        return;
    };
    let (polys, vals) = hexagons(360, 150);
    let mesh = MeshTriangles::from_polygons(1, polys.len(), |c| polys[c].clone());
    let values = MeshValues {
        version: 2,
        data: vals.into(),
    };
    let magenta = |p: &[[u8; 4]]| p.iter().filter(|c| **c == [255, 0, 255, 255]).count();
    for (k, (name, proj, lon0, win)) in scenes().into_iter().enumerate() {
        let mut params = ProjParams::new(proj);
        params.lon0 = lon0;
        let p = MeshPaint {
            paint_id: 10 + k as u64,
            mesh: mesh.clone(),
            values: values.clone(),
            params,
            plane_min: [win[0], win[1]],
            plane_max: [win[2], win[3]],
            style: style(),
        };
        // Reference: one layer per texture, every copy drawn.
        let r = g.resources.get_mut::<MeshRenderer>().unwrap();
        r.set_test_layout(4096, true);
        let all = g.draw(&p);
        // 64-wide layers (corners in 85 of them), copies only where
        // they show.
        let r = g.resources.get_mut::<MeshRenderer>().unwrap();
        r.set_test_layout(64, false);
        let fewer = g.draw(&p);
        let diff = (0..all.len()).filter(|&i| all[i] != fewer[i]).count();
        assert_eq!(diff, 0, "{name}: {diff} pixels differ");
        // The cells cover the map (some are missing values).
        let shown = all.len() - magenta(&all);
        assert!(shown > all.len() / 3, "{name}: only {shown} pixels drawn");
    }
}
