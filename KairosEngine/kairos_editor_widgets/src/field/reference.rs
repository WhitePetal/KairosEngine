//! Read-only object reference. A click can reveal the target, never assign it.
//! Navigation belongs to the caller, so the widget takes no asset handle.
use super::FieldStyle;
use crate::ui_image;
use egui::{Color32, CursorIcon, Id, Rect, Response, Role, Sense, Ui, Vec2, pos2};

/// The glyph is part of the field, never a separate picker or lock toggle.
#[derive(Clone, Copy)]
pub enum ReferenceIndicator<'a> {
    /// The reference can be revealed but never reassigned.
    Locked(&'a str),
    Unavailable,
}

pub struct ReferenceField<'a> {
    pub label: &'a str,
    pub icon: Option<&'a str>,
    pub indicator: ReferenceIndicator<'a>,
    pub style: &'a FieldStyle,
}

impl ReferenceField<'_> {
    pub fn show(self, ui: &mut Ui, id: Id, rect: Rect) -> Response {
        let glyph = match self.indicator {
            ReferenceIndicator::Locked(icon) => Some(icon),
            ReferenceIndicator::Unavailable => None,
        };
        let active = glyph.is_some() && ui.is_enabled();
        let sense = if active {
            Sense::click()
        } else {
            Sense::hover()
        };
        let mut response = ui.interact(rect, id, sense);
        response.widget_info(|| egui::WidgetInfo::labeled(Role::Link, active, self.label));
        if !ui.is_rect_visible(rect) {
            return response;
        }
        if active {
            response = response.on_hover_cursor(CursorIcon::PointingHand);
        }
        let style = self.style;
        let hover = active && response.hovered();
        let focus = response.has_focus() || response.is_pointer_button_down_on();
        // Use a flat band for every reference, including unresolved ones.
        // Only references get a minimum radius, leaving other fields unchanged.
        let radius = style.corner_radius.max(3);
        let fill = style
            .fill
            .lerp_to_gamma(style.label, if hover { 0.22 } else { 0.15 });
        ui.painter().rect_filled(rect, radius, fill);
        if focus && style.border_width > 0. {
            ui.painter().rect_stroke(
                rect,
                radius,
                (style.border_width, style.accent),
                egui::StrokeKind::Inside,
            );
        }

        let size = (rect.height() - 2.).clamp(0., 16.);
        let mut inner = rect.shrink2(egui::vec2(3., 0.));
        let y = inner.center().y;
        if let Some(icon) = self.icon
            && inner.width() >= size
        {
            let center = pos2(inner.left() + size * 0.5, y);
            ui_image::paint(
                ui,
                Rect::from_center_size(center, Vec2::splat(size)),
                icon,
                Color32::WHITE,
            );
            inner.min.x += size + 4.;
        }
        if let Some(icon) = glyph
            && inner.width() >= size + 8.
        {
            let center = pos2(inner.right() - size * 0.5, y);
            ui_image::paint(
                ui,
                Rect::from_center_size(center, Vec2::splat(size)),
                icon,
                Color32::WHITE,
            );
            inner.max.x -= size + 3.;
        }
        if inner.width() > 0. {
            let color = if glyph.is_some() {
                style.label
            } else {
                ui.visuals().warn_fg_color
            };
            let mut job = egui::text::LayoutJob::simple_singleline(
                self.label.into(),
                style.text.font_id(ui.style()),
                color,
            );
            job.wrap = egui::text::TextWrapping::truncate_at_width(inner.width());
            let galley = ui.painter().layout_job(job);
            ui.painter().with_clip_rect(inner).galley(
                pos2(inner.left(), y - galley.size().y * 0.5),
                galley,
                color,
            );
        }
        response
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::field::testing::{click, input, rect, style};

    #[test]
    fn locked_reference_has_a_flat_rounded_background() {
        let style = style();
        let output = crate::test_util::run_ui(&egui::Context::default(), input(), |ui| {
            ReferenceField {
                label: "Floor (Material)",
                icon: None,
                indicator: ReferenceIndicator::Locked("locked.png"),
                style: &style,
            }
            .show(ui, Id::unique("locked-reference"), rect());
        });
        let mut fills = Vec::new();
        for shape in output.shapes {
            if let egui::Shape::Rect(r) = shape.shape
                && r.rect == rect()
            {
                assert!(r.stroke.is_empty());
                assert_eq!(r.corner_radius, egui::CornerRadius::same(3));
                fills.push(r.fill);
            }
        }
        assert_eq!(fills.len(), 1);
        assert_ne!(fills[0], style.fill);
    }

    #[test]
    fn navigation_never_edits_or_opens_a_picker() {
        for (indicator, expected_clicks) in [
            (ReferenceIndicator::Locked("locked.png"), 2),
            (ReferenceIndicator::Unavailable, 0),
        ] {
            let ctx = egui::Context::default();
            let mut clicks = 0;
            let mut draw = |ui: &mut Ui| {
                let response = ReferenceField {
                    label: "very long texture filename (Texture)",
                    icon: None,
                    indicator,
                    style: &style(),
                }
                .show(ui, Id::unique("reference"), rect());
                assert!(!response.changed());
                clicks += usize::from(response.clicked());
            };
            crate::test_util::run_ui(&ctx, input(), &mut draw);
            click(&ctx, rect().center(), &mut draw);
            click(&ctx, rect().right_center() - egui::vec2(8., 0.), &mut draw);
            assert_eq!(clicks, expected_clicks);
            assert!(!egui::Popup::is_any_open(&ctx));
        }
    }
}
