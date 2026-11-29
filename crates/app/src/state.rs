//! Application state that is independent of how it is drawn.

use firstlook_core::{DatasetMeta, SharedSource};
use firstlook_render::NormKind;
use serde::{Deserialize, Serialize};
use std::sync::Arc;

pub type DatasetId = u64;

pub struct OpenDataset {
    pub id: DatasetId,
    pub source: SharedSource,
    pub meta: Arc<DatasetMeta>,
    pub open_ms: f64,
}

impl OpenDataset {
    pub fn display_name(&self) -> String {
        self.source.location().file_name()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum PlotKind {
    Heatmap,
    Line,
}

impl PlotKind {
    pub fn label(self) -> &'static str {
        match self {
            PlotKind::Heatmap => "Heatmap",
            PlotKind::Line => "Line",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum LimitsMode {
    /// Slice minimum and maximum.
    Auto,
    /// 2nd to 98th percentile: ignores outliers.
    Robust,
    Manual,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ColorSettings {
    pub cmap: String,
    pub reversed: bool,
    pub norm: NormKind,
    pub linthresh: f64,
    pub limits: LimitsMode,
    pub manual: (f64, f64),
    /// Center the color range on zero (diverging data).
    pub symmetric: bool,
    /// Discrete color levels; 0 = continuous.
    pub levels: u32,
    pub smooth: bool,
    pub opacity: f32,
}

impl Default for ColorSettings {
    fn default() -> Self {
        ColorSettings {
            cmap: "viridis".into(),
            reversed: false,
            norm: NormKind::Linear,
            linthresh: 1.0,
            limits: LimitsMode::Auto,
            manual: (0.0, 1.0),
            symmetric: false,
            levels: 0,
            smooth: false,
            opacity: 1.0,
        }
    }
}

/// The visible window: source cells per screen point and the center, in
/// source index space where cell `i` spans `[i, i + 1)`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct View {
    pub center: [f64; 2],
    pub scale: [f64; 2],
}

impl View {
    pub fn lerp(&self, to: &View, t: f64) -> View {
        let l = |a: f64, b: f64| a + (b - a) * t;
        // Interpolate zoom geometrically so it feels uniform.
        let g = |a: f64, b: f64| (a.ln() + (b.ln() - a.ln()) * t).exp();
        View {
            center: [
                l(self.center[0], to.center[0]),
                l(self.center[1], to.center[1]),
            ],
            scale: [g(self.scale[0], to.scale[0]), g(self.scale[1], to.scale[1])],
        }
    }

    pub fn close_to(&self, other: &View) -> bool {
        let dc = (self.center[0] - other.center[0]).abs() / self.scale[0]
            + (self.center[1] - other.center[1]).abs() / self.scale[1];
        let ds = (self.scale[0] / other.scale[0]).ln().abs()
            + (self.scale[1] / other.scale[1]).ln().abs();
        dc < 0.5 && ds < 1e-3
    }
}

/// Maps between screen points and source index space for one canvas rect.
#[derive(Debug, Clone, Copy)]
pub struct Mapping {
    pub rect: egui::Rect,
    pub view: View,
    /// +1 when the coordinate grows rightwards with the index.
    pub xsign: f64,
    /// -1 when larger indices are drawn higher up (the usual case).
    pub ysign: f64,
}

impl Mapping {
    pub fn to_index(&self, p: egui::Pos2) -> [f64; 2] {
        let c = self.rect.center();
        [
            self.view.center[0] + self.xsign * (p.x - c.x) as f64 * self.view.scale[0],
            self.view.center[1] + self.ysign * (p.y - c.y) as f64 * self.view.scale[1],
        ]
    }

    pub fn to_screen(&self, i: [f64; 2]) -> egui::Pos2 {
        let c = self.rect.center();
        egui::pos2(
            c.x + ((i[0] - self.view.center[0]) / (self.xsign * self.view.scale[0])) as f32,
            c.y + ((i[1] - self.view.center[1]) / (self.ysign * self.view.scale[1])) as f32,
        )
    }

    pub fn x_to_screen(&self, ix: f64) -> f32 {
        self.to_screen([ix, self.view.center[1]]).x
    }

    pub fn y_to_screen(&self, iy: f64) -> f32 {
        self.to_screen([self.view.center[0], iy]).y
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mapping_roundtrip() {
        let m = Mapping {
            rect: egui::Rect::from_min_size(egui::pos2(10.0, 20.0), egui::vec2(400.0, 200.0)),
            view: View {
                center: [50.0, 25.0],
                scale: [0.25, 0.25],
            },
            xsign: 1.0,
            ysign: -1.0,
        };
        let p = egui::pos2(123.0, 45.0);
        let i = m.to_index(p);
        let q = m.to_screen(i);
        assert!((p - q).length() < 1e-3);
        // Top of the rect shows larger y indices.
        assert!(m.to_index(m.rect.left_top())[1] > m.to_index(m.rect.left_bottom())[1]);
    }

    #[test]
    fn view_lerp_ends() {
        let a = View {
            center: [0.0, 0.0],
            scale: [1.0, 1.0],
        };
        let b = View {
            center: [10.0, 4.0],
            scale: [4.0, 2.0],
        };
        let m = a.lerp(&b, 0.5);
        assert_eq!(m.center, [5.0, 2.0]);
        assert!((m.scale[0] - 2.0).abs() < 1e-12);
        assert!(a.lerp(&b, 1.0).close_to(&b));
    }
}
