//! Headless GPU frame time: draw a full-resolution window of tiles at the
//! viewport size while panning, through the same renderer the app uses.

use firstlook_core::tiles::Tile;
use firstlook_render::{
    ColormapRegistry, Grid2D, HeatmapPaint, HeatmapRenderer, HeatmapStyle, Norm, TileDraw,
};
use serde::Serialize;
use std::sync::Arc;
use std::time::Instant;

#[derive(Debug, Clone, Serialize)]
pub struct FrameStats {
    pub adapter: String,
    pub frames: usize,
    pub first_ms: f64,
    pub mean_ms: f64,
    pub p95_ms: f64,
    pub max_ms: f64,
}

pub struct Gpu {
    device: wgpu::Device,
    queue: wgpu::Queue,
    target: wgpu::Texture,
    resources: egui_wgpu::CallbackResources,
    adapter: String,
}

impl Gpu {
    pub fn new(size: (usize, usize)) -> Option<Gpu> {
        let instance =
            wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            ..Default::default()
        }))
        .ok()?;
        let info = adapter.get_info();
        let (device, queue) =
            pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default())).ok()?;
        let format = wgpu::TextureFormat::Rgba8Unorm;
        let target = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("bench target"),
            size: wgpu::Extent3d {
                width: size.0 as u32,
                height: size.1 as u32,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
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
            adapter: format!("{} ({:?})", info.name, info.backend),
        })
    }

    /// Pan across `tiles` (covering `win` in source cells) for `frames` frames.
    pub fn pan_frames(
        &mut self,
        tiles: &[Arc<Tile>],
        win: ((usize, usize), (usize, usize)),
        viewport: (usize, usize),
        frames: usize,
    ) -> FrameStats {
        use egui_wgpu::CallbackTrait;
        let view = self.target.create_view(&Default::default());
        let (w, h) = viewport;
        let mut times = Vec::with_capacity(frames);
        let mut first = 0.0;
        let style = HeatmapStyle {
            norm: Norm::linear(220.0, 300.0),
            cmap_row: 0,
            reversed: false,
            smooth: false,
            opacity: 1.0,
            nan_color: [0.0; 4],
        };
        for f in 0..=frames {
            // Pan by up to a quarter of the window and back.
            let shift = ((f as f64 / frames as f64) * std::f64::consts::TAU).sin()
                * (win.0.1 - win.0.0) as f64
                * 0.25;
            let x0 = win.0.0 as f64 + shift;
            let y0 = win.1.0 as f64;
            let draws: Vec<TileDraw> = tiles
                .iter()
                .enumerate()
                .map(|(i, t)| TileDraw {
                    grid: Grid2D {
                        width: t.w as u32,
                        height: t.h as u32,
                        data: t.data.clone(),
                        version: i as u64 + 1,
                    },
                    view_min: [
                        (x0 - t.x0 as f64) as f32,
                        (y0 + h as f64 - t.y0 as f64) as f32,
                    ],
                    view_max: [
                        (x0 + w as f64 - t.x0 as f64) as f32,
                        (y0 - t.y0 as f64) as f32,
                    ],
                    clip_max: [t.w as f32, t.h as f32],
                    origin: [t.x0 as f32, t.y0 as f32],
                    factor: t.factor as f32,
                })
                .collect();
            let paint = HeatmapPaint {
                paint_id: 1,
                tiles: draws,
                style,
                geo: None,
            };
            let t0 = Instant::now();
            let mut enc = self.device.create_command_encoder(&Default::default());
            let screen = egui_wgpu::ScreenDescriptor {
                size_in_pixels: [w as u32, h as u32],
                pixels_per_point: 1.0,
            };
            let mut cmds = paint.prepare(
                &self.device,
                &self.queue,
                &screen,
                &mut enc,
                &mut self.resources,
            );
            cmds.extend(paint.finish_prepare(
                &self.device,
                &self.queue,
                &mut enc,
                &mut self.resources,
            ));
            {
                let pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("bench"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &view,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: None,
                    timestamp_writes: None,
                    occlusion_query_set: None,
                    multiview_mask: None,
                });
                let mut pass = pass.forget_lifetime();
                let rect =
                    egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(w as f32, h as f32));
                let info = egui::PaintCallbackInfo {
                    viewport: rect,
                    clip_rect: rect,
                    pixels_per_point: 1.0,
                    screen_size_px: [w as u32, h as u32],
                };
                paint.paint(info, &mut pass, &self.resources);
            }
            cmds.push(enc.finish());
            self.queue.submit(cmds);
            let _ = self.device.poll(wgpu::PollType::wait_indefinitely());
            let dt = t0.elapsed().as_secs_f64() * 1000.0;
            if f == 0 {
                first = dt; // includes texture uploads
            } else {
                times.push(dt);
            }
        }
        times.sort_by(f64::total_cmp);
        let mean = times.iter().sum::<f64>() / times.len().max(1) as f64;
        FrameStats {
            adapter: self.adapter.clone(),
            frames,
            first_ms: first,
            mean_ms: mean,
            p95_ms: times[(times.len() as f64 * 0.95) as usize - 1],
            max_ms: *times.last().unwrap_or(&0.0),
        }
    }
}
