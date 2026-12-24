//! Horizontal progress tracks for inline task rows.
//!
//! The widget owns only the value and the painting: callers give it the
//! current progress and their own track/fill colours, so an editor panel can
//! reuse it without importing that panel's skin. It is deliberately slimmer
//! than egui's built-in progress bar and carries no text; a row paints its
//! status text separately.

use egui::{Color32, CornerRadius, Rect, Response, Role, Sense, Ui, Widget, WidgetInfo, vec2};

/// A horizontal progress bar filled from the left.
///
/// `progress` is clamped to `[0, 1]`; a non-finite value is treated as empty.
/// The default colours come from the active egui theme. Callers with their own
/// skin pass [`track`](Self::track) and [`fill`](Self::fill) explicitly.
#[derive(Clone, Debug)]
pub struct ProgressBar {
    progress: f32,
    height: f32,
    corner_radius: u8,
    track: Option<Color32>,
    fill: Option<Color32>,
}

impl ProgressBar {
    /// A bar at `progress` (`0.0` to `1.0`).
    pub fn new(progress: f32) -> Self {
        let progress = if progress.is_finite() {
            progress.clamp(0.0, 1.0)
        } else {
            0.0
        };
        Self {
            progress,
            height: 3.0,
            corner_radius: 1,
            track: None,
            fill: None,
        }
    }

    /// Height of the track in points.
    pub fn height(mut self, height: f32) -> Self {
        self.height = height.max(0.0);
        self
    }

    /// Corner radius of both the track and the filled part.
    pub fn corner_radius(mut self, corner_radius: u8) -> Self {
        self.corner_radius = corner_radius;
        self
    }

    /// Colour of the unfilled track; the theme's background colour when omitted.
    pub fn track(mut self, color: Color32) -> Self {
        self.track = Some(color);
        self
    }

    /// Colour of the filled part; the theme's selection colour when omitted.
    pub fn fill(mut self, color: Color32) -> Self {
        self.fill = Some(color);
        self
    }

    /// Paint into a rect the caller already measured.
    ///
    /// For hand-laid-out rows use [`Ui::place`] with the [`Widget`] impl
    /// instead: that also registers the progress indicator for accessibility.
    pub fn paint_in(&self, ui: &Ui, rect: Rect) {
        let visuals = ui.visuals();
        let track = self.track.unwrap_or(visuals.extreme_bg_color);
        let fill = self.fill.unwrap_or(visuals.selection.bg_fill);
        let corner_radius = CornerRadius::same(self.corner_radius);
        ui.painter().rect_filled(rect, corner_radius, track);
        if self.progress > 0.0 {
            let filled =
                Rect::from_min_size(rect.min, vec2(rect.width() * self.progress, rect.height()));
            ui.painter().rect_filled(filled, corner_radius, fill);
        }
    }
}

impl Widget for ProgressBar {
    fn ui(self, ui: &mut Ui) -> Response {
        let (rect, response) =
            ui.allocate_exact_size(vec2(ui.available_width(), self.height), Sense::hover());
        self.paint_in(ui, rect);
        let progress = self.progress;
        response.widget_info(|| {
            let mut info = WidgetInfo::new(Role::ProgressIndicator);
            info.value = Some(f64::from(progress) * 100.0);
            info
        });
        response
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Context, Pos2, RawInput, pos2};

    const TRACK: Color32 = Color32::from_rgb(0x25, 0x25, 0x25);
    const FILL: Color32 = Color32::from_rgb(0x4A, 0x90, 0xD9);

    fn input() -> RawInput {
        RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(240.0, 80.0))),
            ..Default::default()
        }
    }

    /// Every filled rect the pass painted, as `(rect, fill)`.
    fn painted(output: &egui::FullOutput) -> Vec<(Rect, Color32)> {
        output
            .shapes
            .iter()
            .filter_map(|clipped| match &clipped.shape {
                egui::Shape::Rect(shape) => Some((shape.rect, shape.fill)),
                _ => None,
            })
            .collect()
    }

    fn styled_bar(progress: f32) -> ProgressBar {
        ProgressBar::new(progress)
            .track(TRACK)
            .fill(FILL)
            .height(4.0)
            .corner_radius(2)
    }

    #[test]
    fn a_known_progress_paints_a_track_and_a_partial_fill() {
        let ctx = Context::default();
        let mut rect = Rect::NOTHING;
        let output = crate::test_util::run_ui(&ctx, input(), |ui| {
            rect = ui.add(styled_bar(0.25)).rect;
        });

        let expected = Rect::from_min_max(
            rect.min,
            pos2(rect.left() + rect.width() * 0.25, rect.bottom()),
        );
        assert_eq!(painted(&output), vec![(rect, TRACK), (expected, FILL)]);
    }

    #[test]
    fn progress_is_clamped_and_non_finite_values_draw_no_fill() {
        let ctx = Context::default();
        let mut empty = Rect::NOTHING;
        let output = crate::test_util::run_ui(&ctx, input(), |ui| {
            empty = ui.add(styled_bar(f32::NAN)).rect;
        });
        assert_eq!(painted(&output), vec![(empty, TRACK)]);

        let ctx = Context::default();
        let mut full = Rect::NOTHING;
        let output = crate::test_util::run_ui(&ctx, input(), |ui| {
            full = ui.add(styled_bar(3.0)).rect;
        });
        assert_eq!(painted(&output), vec![(full, TRACK), (full, FILL)]);
    }

    #[test]
    fn place_draws_in_the_measured_row_and_does_not_move_the_cursor() {
        let ctx = Context::default();
        let track = Rect::from_min_size(pos2(20.0, 30.0), vec2(120.0, 3.0));
        let mut cursor_before = Rect::NOTHING;
        let mut cursor_after = Rect::NOTHING;
        let output = crate::test_util::run_ui(&ctx, input(), |ui| {
            cursor_before = ui.cursor();
            ui.place(
                track,
                ProgressBar::new(0.5)
                    .track(TRACK)
                    .fill(FILL)
                    .height(track.height()),
            );
            cursor_after = ui.cursor();
        });

        assert_eq!(
            painted(&output),
            vec![
                (track, TRACK),
                (
                    Rect::from_min_max(track.min, pos2(track.center().x, track.bottom())),
                    FILL
                ),
            ]
        );
        assert_eq!(
            cursor_after, cursor_before,
            "place must not advance the row"
        );
    }
}
