//! Maps drawn in tiles look exactly like the same data drawn as one tile:
//! each tile draws only its own rectangle, and no pixel on a seam between
//! tiles is left out or drawn twice. Needs a GPU adapter (a software one
//! will do); skipped without one.

use egui_wgpu::CallbackTrait;
use firstlook_render::{
    ColormapRegistry, Grid2D, HeatmapPaint, HeatmapRenderer, HeatmapStyle, Norm, TileDraw,
};
use std::sync::Arc;

const W: u32 = 333;
const H: u32 = 217;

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
    resources.insert(HeatmapRenderer::new(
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
    fn draw(&mut self, paint: &HeatmapPaint) -> Vec<[u8; 4]> {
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

/// A view of a `nx` × `ny` field split into `t` × `t` tiles (the last ones
/// partial), or as one tile when `t` covers it.
fn paint(
    field: &[f32],
    nx: usize,
    ny: usize,
    t: usize,
    view: ([f32; 2], [f32; 2]),
    smooth: bool,
    id: u64,
) -> HeatmapPaint {
    let mut tiles = vec![];
    let mut k = 0;
    for ty in (0..ny).step_by(t) {
        for tx in (0..nx).step_by(t) {
            // Tiles hold a full t × t texture; cells past the plane are
            // clipped.
            let mut data = vec![f32::NAN; t * t];
            for j in 0..t.min(ny - ty) {
                for i in 0..t.min(nx - tx) {
                    data[j * t + i] = field[(ty + j) * nx + tx + i];
                }
            }
            k += 1;
            tiles.push(TileDraw {
                grid: Grid2D {
                    width: t as u32,
                    height: t as u32,
                    data: Arc::from(data),
                    version: id * 1000 + k,
                },
                view_min: [view.0[0] - tx as f32, view.0[1] - ty as f32],
                view_max: [view.1[0] - tx as f32, view.1[1] - ty as f32],
                clip_max: [(nx - tx).min(t) as f32, (ny - ty).min(t) as f32],
                origin: [tx as f32, ty as f32],
                factor: 1.0,
            });
        }
    }
    HeatmapPaint {
        paint_id: id,
        tiles,
        style: HeatmapStyle {
            norm: Norm::linear(0.0, 1.0),
            cmap_row: 0,
            reversed: false,
            smooth,
            opacity: 1.0,
            nan_color: [0.0, 0.0, 0.0, 1.0],
        },
        geo: None,
    }
}

/// Whether pixel `i`'s centre is within rounding of a cell's edge.
fn on_edge(view: ([f32; 2], [f32; 2]), i: usize) -> bool {
    let (px, py) = ((i % W as usize) as f64 + 0.5, (i / W as usize) as f64 + 0.5);
    let at = |a: f32, b: f32, p: f64, n: u32| a as f64 + (b as f64 - a as f64) * p / n as f64;
    let near = |x: f64| (x - x.round()).abs() < 1e-3;
    near(at(view.0[0], view.1[0], px, W)) || near(at(view.0[1], view.1[1], py, H))
}

#[test]
fn tiles_draw_like_one_tile() {
    let Some(mut g) = gpu() else {
        eprintln!("skipped: no GPU adapter");
        return;
    };
    let (nx, ny) = (97, 71);
    let field: Vec<f32> = (0..nx * ny)
        .map(|i| {
            let (x, y) = ((i % nx) as f32, (i / nx) as f32);
            ((x * 0.37).sin() * (y * 0.23).cos() * 0.5 + 0.5).fract()
        })
        .collect();
    // Whole field, a zoom across seams (y flipped, as maps are), the field
    // smaller than the view (its edges show), and far zoomed in.
    let views = [
        // (No pixel centre falls exactly on a cell edge, where either cell
        // would be right.)
        ([0.013, 71.017], [97.011, 0.007]),
        ([13.31, 51.71], [61.93, 22.13]),
        ([-20.03, 90.07], [130.01, -15.03]),
        ([31.917, 32.213], [32.311, 31.951]),
        ([0.017, 0.013], [97.023, 71.019]),
    ];
    let magenta = |p: &[[u8; 4]]| p.iter().filter(|c| **c == [255, 0, 255, 255]).count();
    let mut id = 0;
    for smooth in [false, true] {
        for (vi, v) in views.iter().enumerate() {
            id += 1;
            let one = g.draw(&paint(&field, nx, ny, 128, *v, smooth, id));
            for t in [16, 32, 64] {
                id += 1;
                let many = g.draw(&paint(&field, nx, ny, t, *v, smooth, id));
                // No pixel left out (the clear colour shows through).
                assert_eq!(
                    magenta(&many),
                    magenta(&one),
                    "view {vi} (smooth {smooth}) in {t}-cell tiles: pixels left out"
                );
                // Each cell as in one tile (smoothing differs within half
                // a cell of a tile's edge, which cannot see its neighbour),
                // but for pixels whose centre is on a cell's edge, where
                // GPUs round to either side.
                if !smooth {
                    let diff: Vec<usize> = (0..one.len()).filter(|&i| one[i] != many[i]).collect();
                    let far: Vec<_> = diff.iter().filter(|&&i| !on_edge(*v, i)).collect();
                    assert!(
                        far.is_empty(),
                        "view {vi} in {t}-cell tiles: {} pixels differ away from cell edges",
                        far.len()
                    );
                    assert!(
                        diff.len() < 100,
                        "view {vi} in {t}-cell tiles: {} pixels differ",
                        diff.len()
                    );
                }
            }
        }
    }
}

/// Projected tiles drawn in their boxes (`projection::tile_box`) give the
/// same pixels as each tile drawn over the whole view, on world maps, polar
/// views and the globe, zoomed out and in, and across the antimeridian.
#[test]
fn projected_tiles_in_boxes_draw_like_full_passes() {
    use firstlook_render::projection::tile_box;
    use firstlook_render::{CoordLut, GeoDraw, ProjParams, Projection};
    let Some(mut g) = gpu() else {
        eprintln!("skipped: no GPU adapter");
        return;
    };
    let (nx, ny) = (360usize, 180usize);
    let lon: Vec<f64> = (0..nx).map(|i| i as f64 + 0.5).collect();
    let lat: Vec<f64> = (0..ny).map(|j| 89.5 - j as f64).collect();
    let lut = Arc::new(CoordLut::build(7, &lon, &lat).unwrap());
    let field: Vec<f32> = (0..nx * ny)
        .map(|i| {
            let (x, y) = ((i % nx) as f32, (i / nx) as f32);
            ((x * 0.37).sin() * (y * 0.23).cos() * 0.5 + 0.5).fract()
        })
        .collect();
    let t = 32usize;
    let mut id = 10_000;
    let mut boxed_px = 0f64;
    let mut tiles_full = 0usize;
    for proj in Projection::ALL {
        let def = ProjParams::new(proj);
        for (lon0, lat0, zoom, off) in [
            (0.0, def.lat0, 1.0, [0.0, 0.0]),
            (
                180.0,
                if proj.uses_lat0() { -30.0 } else { def.lat0 },
                1.0,
                [0.0, 0.0],
            ),
            (-120.0, def.lat0, 5.0, [0.2, 0.1]),
            (175.0, def.lat0, 8.0, [0.0, 0.05]),
        ] {
            let params = ProjParams { proj, lon0, lat0 };
            let e = params.extent();
            let c = [(e[0] + e[2]) / 2.0 + off[0], (e[1] + e[3]) / 2.0 + off[1]];
            let aspect = W as f64 / H as f64;
            let hh = (e[3] - e[1]) / 2.0 / zoom * 1.05;
            let window = (
                [c[0] - hh * aspect, c[1] - hh],
                [c[0] + hh * aspect, c[1] + hh],
            );
            let geo = GeoDraw {
                params,
                plane_min: window.0,
                plane_max: window.1,
                lut: lut.clone(),
            };
            let mut full = vec![];
            let mut boxed = vec![];
            for ty in (0..ny).step_by(t) {
                for tx in (0..nx).step_by(t) {
                    let mut data = vec![f32::NAN; t * t];
                    for j in 0..t.min(ny - ty) {
                        for i in 0..t.min(nx - tx) {
                            data[j * t + i] = field[(ty + j) * nx + tx + i];
                        }
                    }
                    id += 1;
                    let draw = TileDraw {
                        grid: Grid2D {
                            width: t as u32,
                            height: t as u32,
                            data: Arc::from(data),
                            version: id,
                        },
                        view_min: [0.0; 2],
                        view_max: [0.0; 2],
                        clip_max: [(nx - tx).min(t) as f32, (ny - ty).min(t) as f32],
                        origin: [tx as f32, ty as f32],
                        factor: 1.0,
                    };
                    full.push(draw.clone());
                    tiles_full += 1;
                    let xr = (tx as f64, (tx + t).min(nx) as f64);
                    let yr = (ty as f64, (ty + t).min(ny) as f64);
                    if let Some(b) = tile_box(&params, &lut, window, xr, yr) {
                        boxed_px += ((b[2] - b[0]) * (b[3] - b[1])) as f64;
                        boxed.push(TileDraw {
                            view_min: [b[0], b[1]],
                            view_max: [b[2], b[3]],
                            ..draw
                        });
                    }
                }
            }
            let mk = |tiles: Vec<TileDraw>, paint_id: u64| HeatmapPaint {
                paint_id,
                tiles,
                style: HeatmapStyle {
                    norm: Norm::linear(0.0, 1.0),
                    cmap_row: 0,
                    reversed: false,
                    smooth: false,
                    opacity: 1.0,
                    nan_color: [0.0, 0.0, 0.0, 1.0],
                },
                geo: Some(geo.clone()),
            };
            let a = g.draw(&mk(full, 1));
            let b = g.draw(&mk(boxed, 1));
            let diff = (0..a.len()).filter(|&i| a[i] != b[i]).count();
            // Identical on lavapipe. Other GPUs run the inverse projection
            // with looser f32 math: a full pass then paints a one-pixel ring
            // of the tiles just past a projection's edge (the polar views'
            // equator), which their boxes leave out. Allow such a ring, not
            // a missing tile.
            let (w, h) = (W as usize, H as usize);
            let px = a.len() / (w * h);
            let differs = |x: usize, y: usize| {
                let i = (y * w + x) * px;
                a[i..i + px] != b[i..i + px]
            };
            let mut thick = 0;
            for y in 1..h - 1 {
                for x in 1..w - 1 {
                    if differs(x, y)
                        && differs(x - 1, y)
                        && differs(x + 1, y)
                        && differs(x, y - 1)
                        && differs(x, y + 1)
                    {
                        thick += 1;
                    }
                }
            }
            assert!(
                diff <= (W + H) as usize && thick == 0,
                "{proj:?} lon0 {lon0} lat0 {lat0} zoom {zoom}: {diff} pixels differ \
                 ({thick} inside a patch)"
            );
        }
    }
    eprintln!(
        "projected: {:.1} % of the full-view fragments",
        100.0 * boxed_px / tiles_full as f64
    );
}
