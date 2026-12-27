//! Shared content zoom control for ProjectPanel and Library Browser.
//!
//! The Project panel commits each completed gesture as
//! `ProjectAction::SetContentIconSize`; the Library Browser applies the same
//! icon size to its synthetic local view. Both use this one implementation for
//! geometry, local drag preview, click/drag/double-click semantics and the
//! committed size value.

use egui::{Rect, Ui, pos2};
use kairos_editor_core::project::{CONTENT_ICON_DEFAULT, CONTENT_ICON_MAX, CONTENT_ICON_MIN_GRID};
use kairos_editor_widgets::slider::Slider;

use super::style::ProjectStyle;

/// Gap between the zoom slider and the status bar's right edge.
const ZOOM_SLIDER_PAD: f32 = 6.0;

/// Where a completed zoom gesture commits its icon size.
pub(crate) trait ZoomSink {
    fn current_icon_size(&self) -> f32;
    fn set_icon_size(&mut self, size: f32);
}

/// Per-browser zoom gesture state.
#[derive(Default)]
pub(crate) struct ZoomControl {
    drag: Option<f32>,
}

impl ZoomControl {
    /// Effective icon size for the grid this pass: local drag preview first,
    /// committed state otherwise.
    pub(crate) fn preview_icon_size(&self, current: f32) -> f32 {
        self.drag.map(slider_to_icon_size).unwrap_or(current)
    }

    pub(crate) fn reset(&mut self) {
        self.drag = None;
    }

    /// Draw the status-bar slider at `slider_rect` and commit completed gestures
    /// through `sink`.
    pub(crate) fn show(
        &mut self,
        ui: &mut Ui,
        style: &ProjectStyle,
        slider_rect: Rect,
        id_salt: &str,
        sink: &mut impl ZoomSink,
    ) {
        if slider_rect.width() < 24.0 || slider_rect.height() <= 4.0 {
            return;
        }
        let released = ui.input(|input| input.pointer.any_released());
        let had_local = self.drag.is_some();
        let mut value = self
            .drag
            .unwrap_or_else(|| zoom_to_slider(sink.current_icon_size()));
        let slider_style = style.zoom_slider();
        let slider = Slider::new(ui.make_persistent_id(id_salt), &mut value, &slider_style)
            .show(ui, slider_rect);
        let mut finalize: Option<f32> = None;
        if slider.double_clicked {
            // Double-click is a completed gesture: restore the default size in
            // one commit and drop the local override.
            finalize = Some(CONTENT_ICON_DEFAULT);
            self.drag = None;
        } else if slider.drag_stopped || (released && had_local) {
            // One commit per completed gesture: a drag and a plain click both
            // end on release, carrying the final value.
            let value_now = if slider.changed {
                value
            } else {
                self.drag.unwrap_or(value)
            };
            finalize = Some(slider_to_icon_size(value_now));
            self.drag = None;
        } else if slider.changed {
            if slider.response.is_pointer_button_down_on() {
                // A press/drag reflows the grid immediately from the local value;
                // the commit leaves once, when the pointer comes up.
                self.drag = Some(value);
            } else {
                // Keyboard movement is a completed gesture in itself.
                finalize = Some(slider_to_icon_size(value));
                self.drag = None;
            }
        }
        if let Some(size) = finalize {
            sink.set_icon_size(size);
        }
        let _ = slider
            .response
            .on_hover_text("Icon size (drag to the far left for a list)");
    }
}

/// The rect of the zoom slider inside the content half of the status bar.
///
/// Shared by both browsers and the panel tests so a click lands on the track
/// without duplicating the arithmetic.
pub(crate) fn zoom_slider_rect(rect: Rect, boundary: f32, style: &ProjectStyle) -> Rect {
    let content = Rect::from_min_max(pos2(boundary.max(rect.left()), rect.top()), rect.max);
    let width = style
        .zoom_slider_width
        .min((content.width() - 2.0 * ZOOM_SLIDER_PAD).max(0.0));
    Rect::from_min_max(
        pos2(content.right() - ZOOM_SLIDER_PAD - width, rect.top() + 2.0),
        pos2(content.right() - ZOOM_SLIDER_PAD, rect.bottom() - 2.0),
    )
}

/// Slider position (`0..=1`) for a stored content icon size. `0` is the list
/// view; `24..=96` are grid icon sizes.
fn zoom_to_slider(icon_size: f32) -> f32 {
    if icon_size <= 0.0 {
        0.0
    } else {
        ((icon_size - CONTENT_ICON_MIN_GRID) / (CONTENT_ICON_MAX - CONTENT_ICON_MIN_GRID))
            .clamp(0.0, 1.0)
    }
}

/// Icon size for a slider position. The far left is the one-per-row list; any
/// position right of it is a grid of at least `CONTENT_ICON_MIN_GRID`.
fn slider_to_icon_size(value: f32) -> f32 {
    let value = value.clamp(0.0, 1.0);
    if value <= 0.0 {
        0.0
    } else {
        CONTENT_ICON_MIN_GRID + value * (CONTENT_ICON_MAX - CONTENT_ICON_MIN_GRID)
    }
}
