//! Export: images of a pane or the whole view (PNG, JPEG, WebP, SVG, PDF).
//!
//! An export draws one clean frame (no tool strips, hover cards or focus
//! borders), copies the shapes egui painted in the target's rectangle and
//! takes a screenshot of that frame. Raster formats crop the screenshot;
//! vector formats convert the shapes and embed only what the GPU drew.

pub mod anim;
pub mod data;
pub mod svg;

use crate::panes::PaneId;
use egui::epaint::ClippedShape;
use egui::{ColorImage, LayerId, Rect};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageFormat {
    Png,
    Jpeg,
    Webp,
    Svg,
    Pdf,
}

impl ImageFormat {
    pub const ALL: [ImageFormat; 5] = [
        ImageFormat::Png,
        ImageFormat::Jpeg,
        ImageFormat::Webp,
        ImageFormat::Svg,
        ImageFormat::Pdf,
    ];

    pub fn label(self) -> &'static str {
        match self {
            ImageFormat::Png => "PNG",
            ImageFormat::Jpeg => "JPEG",
            ImageFormat::Webp => "WebP (lossless)",
            ImageFormat::Svg => "SVG (vector)",
            ImageFormat::Pdf => "PDF (vector)",
        }
    }

    pub fn ext(self) -> &'static str {
        match self {
            ImageFormat::Png => "png",
            ImageFormat::Jpeg => "jpg",
            ImageFormat::Webp => "webp",
            ImageFormat::Svg => "svg",
            ImageFormat::Pdf => "pdf",
        }
    }

    pub fn vector(self) -> bool {
        matches!(self, ImageFormat::Svg | ImageFormat::Pdf)
    }
}

/// What to export.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    Pane(PaneId),
    /// Every pane, as laid out (with their tab bars).
    All,
}

/// A capture in progress.
pub struct Capture {
    pub target: Target,
    pub format: ImageFormat,
    pub path: PathBuf,
    pub requested: bool,
    pub frames: u32,
    pub image: Arc<Mutex<Option<Arc<ColorImage>>>>,
    pub shapes: Vec<ClippedShape>,
    pub rect: Option<Rect>,
}

impl Capture {
    pub fn new(target: Target, format: ImageFormat, path: PathBuf) -> Capture {
        Capture {
            target,
            format,
            path,
            requested: false,
            frames: 0,
            image: Arc::new(Mutex::new(None)),
            shapes: vec![],
            rect: None,
        }
    }
}

/// An animation being captured: one clean frame per step of `dim` in
/// pane `pane`, each taken once every pane is fully drawn.
pub struct AnimCapture {
    pub target: Target,
    pub pane: PaneId,
    pub dim: usize,
    pub steps: Vec<usize>,
    pub k: usize,
    /// Frames drawn since the last step (let new tiles arrive first).
    pub settle: u32,
    /// Frames spent waiting at this step.
    pub waited: u32,
    pub requested: bool,
    pub image: Arc<Mutex<Option<Arc<ColorImage>>>>,
    pub encoder: Option<anim::Encoder>,
    pub path: PathBuf,
    /// The step shown before, restored at the end.
    pub restore: usize,
    /// Color settings before the export: limits are frozen meanwhile so
    /// colors mean the same in every frame.
    pub colors: Vec<(PaneId, crate::state::ColorSettings)>,
    /// An orbit of a 3-D pane: the camera yaw before (restored at the end)
    /// and the frame whose angle is set.
    pub orbit: Option<(f32, Option<usize>)>,
    /// While the first pass runs (color limits over all frames): the range
    /// each pane needs so far.
    pub scan: Option<Vec<(PaneId, (f64, f64))>>,
    pub cancel: bool,
}

/// Where each pane (and the whole canvas) was drawn this frame.
#[derive(Default)]
pub struct Rects {
    pub panes: std::collections::HashMap<PaneId, (Rect, LayerId)>,
    pub canvas: Option<(Rect, LayerId)>,
}

impl Rects {
    pub fn of(&self, t: Target) -> Option<(Rect, LayerId)> {
        match t {
            Target::Pane(p) => self.panes.get(&p).copied(),
            Target::All => self.canvas,
        }
    }
}

/// The part of a screenshot (physical pixels) under `r` (points).
pub fn crop(img: &ColorImage, r: Rect, ppp: f32) -> ColorImage {
    let [w, h] = img.size;
    let px = |v: f32, lim: usize| ((v * ppp).round().max(0.0) as usize).min(lim);
    let (x0, y0, x1, y1) = (
        px(r.min.x, w),
        px(r.min.y, h),
        px(r.max.x, w),
        px(r.max.y, h),
    );
    let (cw, ch) = (x1.saturating_sub(x0), y1.saturating_sub(y0));
    let mut out = ColorImage::filled([cw, ch], egui::Color32::TRANSPARENT);
    for y in 0..ch {
        out.pixels[y * cw..(y + 1) * cw]
            .copy_from_slice(&img.pixels[(y0 + y) * w + x0..(y0 + y) * w + x0 + cw]);
    }
    out
}

fn to_rgba(img: &ColorImage) -> image::RgbaImage {
    let [w, h] = img.size;
    let mut out = image::RgbaImage::new(w as u32, h as u32);
    for (i, c) in img.pixels.iter().enumerate() {
        let [r, g, b, a] = c.to_srgba_unmultiplied();
        out.put_pixel((i % w) as u32, (i / w) as u32, image::Rgba([r, g, b, a]));
    }
    out
}

/// Encode and write a captured region.
pub fn write(
    format: ImageFormat,
    path: &std::path::Path,
    img: &ColorImage,
    shapes: &[ClippedShape],
    rect: Rect,
    ppp: f32,
) -> Result<(), String> {
    let bytes: Vec<u8> = match format {
        ImageFormat::Svg => svg::to_svg(shapes, rect, ppp, img).into_bytes(),
        ImageFormat::Pdf => svg::svg_to_pdf(&svg::to_svg(shapes, rect, ppp, img))?,
        raster => {
            let rgba = to_rgba(img);
            let mut out = Vec::new();
            let mut cur = std::io::Cursor::new(&mut out);
            match raster {
                ImageFormat::Png => rgba.write_to(&mut cur, image::ImageFormat::Png),
                ImageFormat::Webp => rgba.write_to(&mut cur, image::ImageFormat::WebP),
                _ => image::DynamicImage::ImageRgba8(rgba)
                    .to_rgb8()
                    .write_to(&mut cur, image::ImageFormat::Jpeg),
            }
            .map_err(|e| e.to_string())?;
            out
        }
    };
    std::fs::write(path, bytes).map_err(|e| format!("{}: {e}", path.display()))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExportKind {
    Image,
    Animation,
    Data,
}

/// How an animation's color limits follow its frames.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AnimColors {
    /// One range for every frame, from the limits mode (2–98 %, min–max)
    /// applied to each frame in a first pass: every frame keeps its own
    /// 2–98 % (or min–max) inside the colorbar.
    #[default]
    AllFrames,
    /// Each frame its own range (the colorbar changes between frames).
    PerFrame,
    /// The range shown now, for every frame.
    AsShown,
}

/// The Export dialog's choices.
#[derive(Debug, Clone)]
pub struct ExportDialog {
    pub kind: ExportKind,
    pub whole_view: bool,
    pub format: ImageFormat,
    pub anim: anim::AnimFormat,
    pub fps: f32,
    /// Steps to animate (inclusive), and every how many.
    pub from: usize,
    pub to: usize,
    pub every: usize,
    /// For a 3-D pane: orbit the camera instead of stepping through time.
    pub orbit: bool,
    /// Frames in one turn of an orbit.
    pub orbit_frames: usize,
    /// How the color limits follow the steps.
    pub colors: AnimColors,
    pub data: DataFormat,
}

impl Default for ExportDialog {
    fn default() -> Self {
        ExportDialog {
            kind: ExportKind::Image,
            whole_view: false,
            format: ImageFormat::Png,
            anim: anim::AnimFormat::Mp4,
            fps: 6.0,
            from: 0,
            to: usize::MAX,
            every: 1,
            orbit: false,
            orbit_frames: 72,
            colors: AnimColors::AllFrames,
            data: DataFormat::Csv,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DataFormat {
    Csv,
    NetCdf,
}

impl DataFormat {
    pub fn ext(self) -> &'static str {
        match self {
            DataFormat::Csv => "csv",
            DataFormat::NetCdf => "nc",
        }
    }
}
