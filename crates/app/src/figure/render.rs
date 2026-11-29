//! Figure export: the page laid out again in its own egui context, with
//! one point per typographic point and `dpi / 72` pixels per point, and
//! rendered offscreen with the app's own wgpu renderer (so tiles, globes
//! and 3-D scenes already on the GPU are reused). Raster formats write the
//! pixels; PDF and SVG convert the page's shapes to vectors and embed only
//! what the GPU drew (the data) at the chosen resolution.

use super::PageMap;
use crate::{FirstLookApp, NoticeKind};
use egui::epaint::{ClippedPrimitive, Primitive};
use egui::{Pos2, Rect, TextureId};
use egui_wgpu::wgpu;
use std::collections::HashSet;
use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FigFormat {
    Pdf,
    Svg,
    Png,
    Tiff,
    /// A matplotlib script with the data next to it.
    Python,
}

impl FigFormat {
    pub const ALL: [FigFormat; 5] = [
        FigFormat::Pdf,
        FigFormat::Svg,
        FigFormat::Png,
        FigFormat::Tiff,
        FigFormat::Python,
    ];

    pub fn label(self) -> &'static str {
        match self {
            FigFormat::Pdf => "PDF (vector)",
            FigFormat::Svg => "SVG (vector)",
            FigFormat::Png => "PNG",
            FigFormat::Tiff => "TIFF",
            FigFormat::Python => "Python (matplotlib)",
        }
    }

    pub fn ext(self) -> &'static str {
        match self {
            FigFormat::Pdf => "pdf",
            FigFormat::Svg => "svg",
            FigFormat::Png => "png",
            FigFormat::Tiff => "tif",
            FigFormat::Python => "py",
        }
    }
}

/// An export in progress.
pub struct FigExport {
    pub path: PathBuf,
    pub format: FigFormat,
    ctx: egui::Context,
    passes: u32,
    /// Textures of the export context, under ids of their own in the
    /// app's renderer.
    textures: HashSet<TextureId>,
}

/// The export context's textures live in the app's renderer next to the
/// app's own: give them ids that cannot clash.
fn remap(id: TextureId) -> TextureId {
    match id {
        TextureId::Managed(n) => TextureId::User(0x4649_4700_0000_0000 | n),
        user => user,
    }
}

impl FigExport {
    pub fn new(path: PathBuf, format: FigFormat) -> FigExport {
        let ctx = egui::Context::default();
        crate::theme::install(&ctx);
        ctx.set_visuals(egui::Visuals::light());
        FigExport {
            path,
            format,
            ctx,
            passes: 0,
            textures: HashSet::new(),
        }
    }
}

/// The dialog: format and resolution, then a file name.
pub fn open_dialog(app: &mut FirstLookApp) {
    if app.figure.figure.panels.is_empty() && app.figure.figure.texts.is_empty() {
        app.notify(
            NoticeKind::Error,
            "The figure is empty: add panels first (click a cell, or send panes from View mode)."
                .to_string(),
        );
        return;
    }
    app.fig_dialog = Some(app.fig_dialog.unwrap_or(FigFormat::Pdf));
}

pub fn dialog(app: &mut FirstLookApp, ctx: &egui::Context) {
    if let Some(passes) = app.fig_export.as_ref().map(|e| e.passes) {
        let mut cancel = false;
        egui::Window::new("Exporting the figure")
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::LEFT_BOTTOM, [16.0, -48.0])
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(format!("Reading data at {} dpi…", app.figure.figure.dpi));
                });
                cancel = passes > 20 && ui.button("Cancel").clicked();
            });
        if cancel {
            app.fig_export = None;
        }
    }
    let Some(mut format) = app.fig_dialog else {
        return;
    };
    let mut open = true;
    let mut go = false;
    let f = &mut app.figure.figure;
    egui::Window::new("Export figure")
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_TOP, [0.0, 60.0])
        .show(ctx, |ui| {
            ui.horizontal(|ui| {
                for fmt in FigFormat::ALL {
                    ui.radio_value(&mut format, fmt, fmt.label());
                }
            });
            ui.horizontal(|ui| {
                ui.label("Resolution");
                ui.add(egui::DragValue::new(&mut f.dpi).range(72..=2400).speed(10).suffix(" dpi"));
                for d in [300, 600, 1200] {
                    if ui.small_button(d.to_string()).clicked() {
                        f.dpi = d;
                    }
                }
            });
            let px = f.page() * f.dpi as f32 / 72.0;
            ui.label(
                egui::RichText::new(format!(
                    "{:.1} × {:.1} cm, {:.0} × {:.0} pixels. {}",
                    f.width_cm,
                    f.height_cm,
                    px.x,
                    px.y,
                    if format == FigFormat::Python {
                        "Writes NAME.py (matplotlib, and cartopy for maps), NAME_data.nc with the data each panel shows, and images of 3-D and mesh panels at this resolution. Running the script writes NAME.pdf and NAME.png."
                    } else if matches!(format, FigFormat::Pdf | FigFormat::Svg) {
                        "Text, axes, lines and coastlines are vectors; the data is embedded at this resolution."
                    } else {
                        "The resolution is recorded in the file."
                    }
                ))
                .weak()
                .small(),
            );
            ui.add_space(4.0);
            go = ui.button(egui::RichText::new("Save…").strong()).clicked();
        });
    app.fig_dialog = if open && !go { Some(format) } else { None };
    if go {
        app.save_dialog(
            crate::SaveKind::Figure { format },
            "Export figure",
            &format!("figure.{}", format.ext()),
            &[(format.label(), &[format.ext()])],
        );
    }
}

impl FirstLookApp {
    /// Whether every figure panel has its data at the export resolution.
    fn figure_ready(&self) -> bool {
        self.figure
            .figure
            .panels
            .iter()
            .all(|p| self.pane_ready(p.pane))
    }
}

/// Each frame while exporting: lay the page out at the export resolution
/// (which asks for the data it needs); once everything has arrived,
/// render it and write the file.
pub fn tick(app: &mut FirstLookApp, frame: &eframe::Frame) {
    if app.fig_export.is_none() {
        return;
    }
    let Some(rs) = frame.wgpu_render_state() else {
        app.fig_export = None;
        app.notify(
            NoticeKind::Error,
            "Figure export needs the GPU renderer".to_string(),
        );
        return;
    };
    let page = app.figure.figure.page();
    let max_side = rs.device.limits().max_texture_dimension_2d.min(16384) as f32;
    let mut ppp = app.figure.figure.dpi as f32 / 72.0;
    if page.x.max(page.y) * ppp > max_side {
        ppp = max_side / page.x.max(page.y);
        let dpi = (ppp * 72.0).floor() as u32;
        app.figure.figure.dpi = dpi;
        app.notify(
            NoticeKind::Info,
            format!(
                "This GPU draws at most {max_side:.0} pixels per side: exporting at {dpi} dpi."
            ),
        );
        ppp = dpi as f32 / 72.0;
    }
    let ex_ctx = app.fig_export.as_ref().unwrap().ctx.clone();
    let mut raw = egui::RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, page)),
        max_texture_side: Some(max_side as usize),
        ..Default::default()
    };
    raw.viewports
        .entry(egui::ViewportId::ROOT)
        .or_default()
        .native_pixels_per_point = Some(ppp);
    let mut page_out = None;
    let mut out = ex_ctx.run_ui(raw, |ui| {
        page_out = Some(super::ui::draw_page(
            app,
            ui,
            PageMap {
                origin: Pos2::ZERO,
                z: 1.0,
            },
            false,
        ));
    });
    // Keep the renderer's copy of this context's textures (fonts) current.
    {
        let ex = app.fig_export.as_mut().unwrap();
        let mut r = rs.renderer.write();
        for (id, deltas) in &out.textures_delta.set {
            for delta in deltas {
                r.update_texture(&rs.device, &rs.queue, remap(*id), delta);
            }
            ex.textures.insert(remap(*id));
        }
        for id in &out.textures_delta.free {
            r.free_texture(&remap(*id));
            ex.textures.remove(&remap(*id));
        }
        ex.passes += 1;
    }
    out.textures_delta.clear();
    let passes = app.fig_export.as_ref().unwrap().passes;
    if passes < 3 || !app.figure_ready() {
        ex_ctx.request_repaint();
        app.egui_ctx.request_repaint();
        return;
    }
    let ex = app.fig_export.take().unwrap();
    // Vector formats take only the data from the raster (everything else
    // is drawn as vectors over it); raster formats take the whole page.
    let raster_shapes: Vec<egui::epaint::ClippedShape> = if matches!(
        ex.format,
        FigFormat::Pdf | FigFormat::Svg | FigFormat::Python
    ) {
        out.shapes
            .iter()
            .filter(|s| matches!(s.shape, egui::Shape::Callback(_)))
            .cloned()
            .collect()
    } else {
        out.shapes.clone()
    };
    let mut prims = ex_ctx.tessellate(raster_shapes, ppp);
    for p in &mut prims {
        if let Primitive::Mesh(m) = &mut p.primitive {
            m.texture_id = remap(m.texture_id);
        }
    }
    if ex.format == FigFormat::Python {
        // The script and its data: planes are read in the background.
        let plan = render(rs, &prims, page, ppp).and_then(|img| {
            let page_out = page_out.ok_or("the page was not laid out")?;
            super::python::plan(app, &page_out, &img, ppp, &ex.path)
        });
        {
            let mut r = rs.renderer.write();
            for id in &ex.textures {
                r.free_texture(id);
            }
        }
        match plan {
            Ok(plan) => {
                app.notify(
                    NoticeKind::Info,
                    "Writing the Python script and its data…".to_string(),
                );
                app.jobs.spawn(move || {
                    Some(crate::Msg::Exported {
                        result: super::python::write(plan),
                    })
                });
            }
            Err(e) => app.notify(NoticeKind::Error, format!("Python export failed: {e}")),
        }
        return;
    }
    let result = render(rs, &prims, page, ppp)
        .and_then(|img| write(&ex, &img, &out.shapes, page, ppp, app.figure.figure.dpi));
    {
        let mut r = rs.renderer.write();
        for id in &ex.textures {
            r.free_texture(id);
        }
    }
    match result {
        Ok(()) => app.notify(
            NoticeKind::Info,
            format!("Exported the figure to {}", ex.path.display()),
        ),
        Err(e) => app.notify(NoticeKind::Error, format!("Figure export failed: {e}")),
    }
}

/// Render primitives to an offscreen texture and read it back.
fn render(
    rs: &egui_wgpu::RenderState,
    prims: &[ClippedPrimitive],
    page: egui::Vec2,
    ppp: f32,
) -> Result<egui::ColorImage, String> {
    let (w, h) = ((page.x * ppp).round() as u32, (page.y * ppp).round() as u32);
    let device = &rs.device;
    let format = rs.target_format;
    let target = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("figure export"),
        size: wgpu::Extent3d {
            width: w,
            height: h,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let view = target.create_view(&Default::default());
    let screen = egui_wgpu::ScreenDescriptor {
        size_in_pixels: [w, h],
        pixels_per_point: ppp,
    };
    let mut encoder = device.create_command_encoder(&Default::default());
    let mut cmds = {
        let mut r = rs.renderer.write();
        r.update_buffers(device, &rs.queue, &mut encoder, prims, &screen)
    };
    {
        let r = rs.renderer.read();
        let pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("figure export"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &view,
                resolve_target: None,
                depth_slice: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::WHITE),
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        let mut pass = pass.forget_lifetime();
        r.render(&mut pass, prims, &screen);
    }
    // Read back, with rows padded to 256 bytes.
    let row = (w * 4).div_ceil(256) * 256;
    let buf = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("figure readback"),
        size: (row * h) as u64,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    encoder.copy_texture_to_buffer(
        target.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &buf,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(row),
                rows_per_image: Some(h),
            },
        },
        wgpu::Extent3d {
            width: w,
            height: h,
            depth_or_array_layers: 1,
        },
    );
    cmds.push(encoder.finish());
    rs.queue.submit(cmds);
    let slice = buf.slice(..);
    let (tx, rx) = std::sync::mpsc::channel();
    slice.map_async(wgpu::MapMode::Read, move |r| {
        let _ = tx.send(r);
    });
    device
        .poll(wgpu::PollType::wait_indefinitely())
        .map_err(|e| e.to_string())?;
    rx.recv()
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string())?;
    let data = slice.get_mapped_range().map_err(|e| e.to_string())?;
    let bgra = matches!(
        format,
        wgpu::TextureFormat::Bgra8Unorm | wgpu::TextureFormat::Bgra8UnormSrgb
    );
    let mut pixels = Vec::with_capacity((w * h) as usize);
    for y in 0..h as usize {
        let r = &data[y * row as usize..y * row as usize + w as usize * 4];
        for p in r.as_chunks::<4>().0 {
            let (r, g, b) = if bgra {
                (p[2], p[1], p[0])
            } else {
                (p[0], p[1], p[2])
            };
            pixels.push(egui::Color32::from_rgb(r, g, b));
        }
    }
    drop(data);
    buf.unmap();
    Ok(egui::ColorImage {
        size: [w as usize, h as usize],
        source_size: egui::vec2(w as f32, h as f32),
        pixels,
    })
}

fn write(
    ex: &FigExport,
    img: &egui::ColorImage,
    shapes: &[egui::epaint::ClippedShape],
    page: egui::Vec2,
    ppp: f32,
    dpi: u32,
) -> Result<(), String> {
    let area = Rect::from_min_size(Pos2::ZERO, page);
    // In vector formats the page is white already: leave the embedded data
    // images transparent there, so no box shows around them.
    let clear = || {
        let mut c = img.clone();
        for p in &mut c.pixels {
            if *p == egui::Color32::WHITE {
                *p = egui::Color32::TRANSPARENT;
            }
        }
        c
    };
    let bytes = match ex.format {
        FigFormat::Svg => crate::export::svg::to_svg(shapes, area, ppp, &clear()).into_bytes(),
        FigFormat::Pdf => crate::export::svg::svg_to_pdf(&crate::export::svg::to_svg(
            shapes,
            area,
            ppp,
            &clear(),
        ))?,
        FigFormat::Png => png_with_dpi(img, dpi)?,
        FigFormat::Tiff => tiff_with_dpi(img, dpi)?,
        FigFormat::Python => return Err("not an image format".into()),
    };
    std::fs::write(&ex.path, bytes).map_err(|e| format!("{}: {e}", ex.path.display()))
}

fn rgb(img: &egui::ColorImage) -> Vec<u8> {
    img.pixels
        .iter()
        .flat_map(|c| [c.r(), c.g(), c.b()])
        .collect()
}

/// PNG with a pHYs chunk, so programs know its print size.
fn png_with_dpi(img: &egui::ColorImage, dpi: u32) -> Result<Vec<u8>, String> {
    let [w, h] = img.size;
    let buf = image::RgbImage::from_raw(w as u32, h as u32, rgb(img)).ok_or("bad image")?;
    let mut png = Vec::new();
    buf.write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
        .map_err(|e| e.to_string())?;
    // Insert pHYs right after IHDR (8-byte signature + 25-byte IHDR chunk).
    let ppm = (dpi as f64 / 0.0254).round() as u32;
    let mut chunk = Vec::new();
    chunk.extend_from_slice(b"pHYs");
    chunk.extend_from_slice(&ppm.to_be_bytes());
    chunk.extend_from_slice(&ppm.to_be_bytes());
    chunk.push(1);
    let crc = crc32fast::hash(&chunk);
    let mut out = Vec::with_capacity(png.len() + 21);
    out.extend_from_slice(&png[..33]);
    out.extend_from_slice(&9u32.to_be_bytes());
    out.extend_from_slice(&chunk);
    out.extend_from_slice(&crc.to_be_bytes());
    out.extend_from_slice(&png[33..]);
    Ok(out)
}

fn tiff_with_dpi(img: &egui::ColorImage, dpi: u32) -> Result<Vec<u8>, String> {
    use tiff::encoder::{Rational, TiffEncoder, colortype};
    use tiff::tags::ResolutionUnit;
    let [w, h] = img.size;
    let mut out = std::io::Cursor::new(Vec::new());
    let mut enc = TiffEncoder::new(&mut out).map_err(|e| e.to_string())?;
    let mut im = enc
        .new_image::<colortype::RGB8>(w as u32, h as u32)
        .map_err(|e| e.to_string())?;
    im.resolution(ResolutionUnit::Inch, Rational { n: dpi, d: 1 });
    im.write_data(&rgb(img)).map_err(|e| e.to_string())?;
    Ok(out.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn image() -> egui::ColorImage {
        egui::ColorImage::filled([30, 20], egui::Color32::from_rgb(10, 200, 30))
    }

    #[test]
    fn png_records_its_resolution() {
        let png = png_with_dpi(&image(), 600).unwrap();
        let d = image::load_from_memory(&png).unwrap();
        assert_eq!((d.width(), d.height()), (30, 20));
        let i = png.windows(4).position(|w| w == b"pHYs").unwrap();
        let ppm = u32::from_be_bytes(png[i + 4..i + 8].try_into().unwrap());
        assert_eq!(ppm, 23622); // 600 dpi
    }

    #[test]
    fn tiff_reads_back() {
        let t = tiff_with_dpi(&image(), 300).unwrap();
        let d = image::load_from_memory(&t).unwrap();
        assert_eq!((d.width(), d.height()), (30, 20));
        assert_eq!(d.to_rgb8().get_pixel(3, 3).0, [10, 200, 30]);
    }
}
