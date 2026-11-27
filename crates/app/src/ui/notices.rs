//! Toast notices in the top-right corner of the canvas.

use crate::{FirstLookApp, NoticeKind};
use egui::{Align2, Color32, FontId, Rect, Stroke, Ui, pos2, vec2};

pub fn show(app: &mut FirstLookApp, ui: &mut Ui) {
    let rect = ui.max_rect();
    let painter = ui.ctx().layer_painter(egui::LayerId::new(
        egui::Order::Foreground,
        egui::Id::unique("notices"),
    ));
    let dark = ui.visuals().dark_mode;
    let mut y = rect.top() + 44.0;
    let mut dismiss = None;
    for (i, n) in app.notices.iter().enumerate() {
        let age = n.at.elapsed().as_secs_f32();
        let alpha = ((6.0 - age).clamp(0.0, 1.0) * 255.0) as u8;
        let accent = match n.kind {
            NoticeKind::Error => Color32::from_rgb(0xE0, 0x6C, 0x6C),
            NoticeKind::Info => crate::theme::ACCENT_LIGHT,
        };
        let text_color = ui
            .visuals()
            .text_color()
            .gamma_multiply(alpha as f32 / 255.0);
        let galley = painter.layout(
            n.text.clone(),
            FontId::proportional(13.0),
            text_color,
            380.0,
        );
        let size = galley.size() + vec2(28.0, 16.0);
        let r = Rect::from_min_size(pos2(rect.right() - size.x - 12.0, y), size);
        painter.rect(
            r,
            8.0,
            crate::theme::card_fill(dark).gamma_multiply(alpha as f32 / 255.0),
            Stroke::new(1.0, ui.visuals().window_stroke.color),
            egui::StrokeKind::Inside,
        );
        painter.rect_filled(
            Rect::from_min_size(r.min + vec2(6.0, 8.0), vec2(3.0, r.height() - 16.0)),
            2.0,
            accent,
        );
        painter.galley(r.min + vec2(18.0, 8.0), galley, text_color);
        let resp = ui.interact(r, ui.scope_id().with(("notice", i)), egui::Sense::click());
        if resp.clicked() {
            dismiss = Some(i);
        }
        y += size.y + 8.0;
    }
    if let Some(i) = dismiss {
        app.notices.remove(i);
    }
    let _ = Align2::LEFT_TOP;
}
