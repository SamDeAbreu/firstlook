//! FirstLook renderers. Each plot type has a wgpu renderer that lives in
//! egui-wgpu's callback resources and draws inside an egui paint callback.

pub mod colormap;
pub mod heatmap;
pub mod norm;

pub use colormap::{Colormap, ColormapKind, ColormapRegistry};
pub use heatmap::{Grid2D, HeatmapPaint, HeatmapRenderer, HeatmapStyle, TileDraw};
pub use norm::{Norm, NormKind};
