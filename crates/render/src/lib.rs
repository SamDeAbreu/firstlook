//! FirstLook renderers. Each plot type has a wgpu renderer that lives in
//! egui-wgpu's callback resources and draws inside an egui paint callback.

pub mod coast;
pub mod colormap;
pub mod heatmap;
pub mod mesh;
pub mod norm;
pub mod projection;
pub mod scene;

pub use colormap::{Colormap, ColormapKind, ColormapRegistry};
pub use heatmap::{GeoDraw, Grid2D, HeatmapPaint, HeatmapRenderer, HeatmapStyle, TileDraw};
pub use mesh::{MeshPaint, MeshRenderer, MeshTriangles, MeshValues, MeshVertex};
pub use norm::{Norm, NormKind};
pub use projection::{CoordLut, ProjParams, Projection};
pub use scene::{
    EVEN_Z, GlobeGeom, OrbitCamera, PickInput, Probe, SceneContent, ScenePaint, SceneRenderer,
    Volume3D, VolumeMode, ZMAP_N, pick, probe,
};
