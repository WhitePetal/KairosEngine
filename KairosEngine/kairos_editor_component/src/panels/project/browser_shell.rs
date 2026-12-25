//! Browser chrome shared by the Project panel and the embedded Library
//! Browser: the two-column split layout, splitter, status bar paint and its
//! text.
//!
//! The surrounding browser remains each panel's own (the Project panel talks
//! to the project slice; the Library Browser projects a local
//! [`ProjectState`](kairos_editor_core::project::ProjectState)). The geometry
//! rules, however, are one visual and interaction contract: both surfaces
//! clamp their columns the same way, split at the same fraction, and paint the
//! same status row. Sharing them here is what keeps the embedded browser from
//! drifting into a second dialect.

use egui::{Align2, CornerRadius, Rect, Ui, pos2, vec2};
use kairos_editor_core::project::{ProjectState, ProjectView, RelPath};
use kairos_editor_widgets::color::ColorExt;
use kairos_editor_widgets::splitter::Splitter;
use kairos_editor_widgets::text::TextStyle;

use super::style::ProjectStyle;

/// Inset of the status bar's left text from its band and pane edge.
pub(crate) const STATUS_PAD: f32 = 6.0;

/// The measured two-column browser body, with the status band already carved
/// off below it.
#[derive(Clone, Copy, Debug)]
pub(crate) struct BrowserLayout {
    /// The body above the status bar.
    content_rect: Rect,
    /// The full-width strip under both panes.
    pub(crate) status_rect: Rect,
    /// The folder tree, left of `boundary`.
    pub(crate) tree_rect: Rect,
    /// The breadcrumb/content pane, right of `boundary`.
    pub(crate) content_pane: Rect,
    /// The x coordinate where the two panes meet.
    pub(crate) boundary: f32,
    /// The current fraction of the body width given to the tree.
    pub(crate) left_width: f32,
    /// The full body width.
    pub(crate) total: f32,
    min_tree: f32,
    min_content: f32,
}

impl BrowserLayout {
    /// Split `body` into tree, content and status bands using `tree_split`.
    pub(crate) fn new(body: Rect, style: &ProjectStyle, tree_split: f32) -> Self {
        let status_height = style.status_height.min(body.height() * 0.5).max(0.0);
        let content_rect = Rect::from_min_max(
            body.min,
            pos2(body.max.x, (body.max.y - status_height).max(body.min.y)),
        );
        let status_rect = Rect::from_min_max(pos2(body.min.x, content_rect.max.y), body.max);

        let total = content_rect.width().max(0.0);
        let styled_tree_min = style.min_tree_width.max(0.0);
        let styled_content_min = style.min_content_width.max(0.0);
        // Below the width both style minimums need, keep their *ratio* instead
        // of abandoning the bounds. Dropping them entirely at that threshold
        // made the tree jump when the panel was resized across it. Keeping the
        // same splitter limits also means the widget's defensive clamp cannot
        // disagree with the geometry and look like a user drag.
        let (min_tree, min_content) = if styled_tree_min + styled_content_min > total
            && styled_tree_min + styled_content_min > 0.0
        {
            let scale = total / (styled_tree_min + styled_content_min);
            (styled_tree_min * scale, styled_content_min * scale)
        } else {
            (styled_tree_min, styled_content_min)
        };
        let max_tree = (total - min_content).max(min_tree);
        let left_width = (tree_split * total).clamp(min_tree, max_tree);
        let boundary = content_rect.left() + left_width;
        let tree_rect = Rect::from_min_max(content_rect.min, pos2(boundary, content_rect.max.y));
        let content_pane = Rect::from_min_max(pos2(boundary, content_rect.min.y), content_rect.max);

        Self {
            content_rect,
            status_rect,
            tree_rect,
            content_pane,
            boundary,
            left_width,
            total,
            min_tree,
            min_content,
        }
    }

    /// Draw the splitter over the boundary and adjust `left_width` while it is
    /// dragged. The caller decides what a completed gesture means: the
    /// Project panel emits one `SetTreeSplit` action, the Library Browser
    /// writes its local `tree_split`.
    pub(crate) fn splitter(
        &self,
        ui: &mut Ui,
        id_salt: &str,
        style: &ProjectStyle,
        left_width: &mut f32,
    ) -> SplitterOutcome {
        let grab = style.splitter_grab.max(style.splitter_width * 0.5);
        let strip = Rect::from_min_max(
            pos2(self.boundary - grab, self.content_rect.top()),
            pos2(self.boundary + grab, self.content_rect.bottom()),
        );
        let response = Splitter::vertical()
            .line(style.splitter_width)
            .grab(2.0 * grab)
            .limits(self.min_tree, self.min_content)
            .reset_to(ProjectView::default().tree_split * self.total)
            .colors(
                style.splitter_idle.to_egui(),
                style.splitter_hover.to_egui(),
                style.splitter_active.to_egui(),
            )
            .show_in(
                ui,
                ui.scope_id().with(id_salt),
                strip,
                left_width,
                self.total,
            );
        SplitterOutcome {
            // `Response::changed` also fires when the widget merely clamps a
            // stored width to the current panel size. That is geometry, not a
            // pointer gesture: feeding it back as the new split ratio makes the
            // ratio ratchet narrower on every resize pass (the tree then pops
            // wide again once the panel is restored).
            changed: response.changed() && response.dragged(),
            double_clicked: response.double_clicked(),
            drag_stopped: response.drag_stopped(),
        }
    }
}

/// What the splitter did this pass. A drag emits `changed` every frame; only a
/// completed gesture (`double_clicked` or `drag_stopped`) commits a value.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct SplitterOutcome {
    pub(crate) changed: bool,
    pub(crate) double_clicked: bool,
    pub(crate) drag_stopped: bool,
}

/// Paint the status band's fill, top rule and the rule that continues the
/// column boundary through it. Kept separate from [`status_text`] so the
/// Project panel can place its zoom slider in the right half before the text
/// is clipped around it.
pub(crate) fn status_chrome(ui: &Ui, style: &ProjectStyle, rect: Rect, boundary: f32) {
    let painter = ui.painter();
    painter.rect_filled(rect, CornerRadius::ZERO, style.status_bg.to_egui());
    painter.rect_filled(
        Rect::from_min_size(rect.min, vec2(rect.width(), style.separator_width)),
        CornerRadius::ZERO,
        style.separator.to_egui(),
    );
    // The rule under the column splitter: each half of the row belongs to the
    // pane above it, so the boundary's own line continues through the status
    // row. It uses the splitter's idle colour, not `separator`, because the
    // status background already is `separator` in the dark skin.
    if boundary > rect.left() && boundary < rect.right() {
        painter.rect_filled(
            Rect::from_min_size(
                pos2(boundary, rect.top()),
                vec2(style.separator_width, rect.height()),
            ),
            CornerRadius::ZERO,
            style.splitter_idle.to_egui(),
        );
    }
}

/// Draw the status row's two text halves: the item count on the left and the
/// selected path / error on the right. `right_edge` is where the right text
/// must stop; the Project panel puts its zoom slider before it.
pub(crate) fn status_text(
    ui: &Ui,
    style: &ProjectStyle,
    rect: Rect,
    boundary: f32,
    left: &str,
    detail: &str,
    error: Option<&str>,
    right_edge: f32,
) {
    let text_style = TextStyle::sized(style.status_text.to_egui(), style.status_text_size);
    text_style.paint(
        ui,
        pos2(rect.left() + STATUS_PAD, rect.center().y),
        Align2::LEFT_CENTER,
        left,
    );

    let text_left = boundary.max(rect.left()) + STATUS_PAD;
    let text_rect = Rect::from_min_max(
        pos2(text_left, rect.top()),
        pos2(right_edge.max(text_left), rect.bottom()),
    );
    let clipped = ui.painter().with_clip_rect(text_rect);
    if let Some(message) = error {
        clipped.text(
            pos2(text_rect.right(), rect.center().y),
            Align2::RIGHT_CENTER,
            message,
            text_style.font_id(ui.style()),
            text_style.text_color(),
        );
    } else if text_rect.width() > 4.0 {
        clipped.text(
            pos2(text_rect.left(), rect.center().y),
            Align2::LEFT_CENTER,
            detail,
            text_style.font_id(ui.style()),
            text_style.text_color(),
        );
    }
}

/// The item count in the status bar's left half, shared wording for both
/// browsers.
pub(crate) fn count_label(search_active: bool, item_count: usize) -> String {
    if search_active {
        format!("{item_count} results")
    } else {
        format!("{item_count} items")
    }
}

/// The text at the left of the content half of the status bar: the selected
/// item's path as `Project/relative/path`, `N selected` for a multi-selection,
/// or the active directory when nothing is selected.
///
/// Both browsers use this same label, so a library status row follows the
/// Project panel's path and multi-selection wording instead of a second
/// convention.
pub(crate) fn selection_label(project: &ProjectState) -> String {
    match project.view.selection.len() {
        0 => project_path_label(project, project.view.active.as_ref()),
        1 => project_path_label(project, project.view.selection.iter().next()),
        count => format!("{count} selected"),
    }
}

fn project_path_label(project: &ProjectState, path: Option<&RelPath>) -> String {
    match path {
        Some(path) if !path.is_root() => format!("{}/{}", project.name, path),
        _ => project.name.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kairos_editor_widgets::style::Style;

    #[test]
    fn the_layout_scales_both_minimums_when_they_do_not_fit() {
        let style = ProjectStyle::dark();
        let body = Rect::from_min_size(egui::Pos2::ZERO, vec2(1000.0, 500.0));
        let layout = BrowserLayout::new(body, &style, 0.01);
        assert_eq!(layout.left_width, style.min_tree_width);
        assert_eq!(layout.boundary, style.min_tree_width);
        assert_eq!(layout.tree_rect.right(), layout.content_pane.left());

        let narrow = Rect::from_min_size(egui::Pos2::ZERO, vec2(10.0, 500.0));
        let layout = BrowserLayout::new(narrow, &style, 0.5);
        let expected =
            10.0 * style.min_tree_width / (style.min_tree_width + style.min_content_width);
        assert!((layout.left_width - expected).abs() < 0.001);
        assert!((layout.boundary - expected).abs() < 0.001);
    }

    #[test]
    fn narrowing_the_layout_never_jumps_at_the_minimum_width_threshold() {
        let style = ProjectStyle::dark();
        let mut previous = 0.0;
        for width in 1..=1000 {
            let body = Rect::from_min_size(egui::Pos2::ZERO, vec2(width as f32, 500.0));
            let layout = BrowserLayout::new(body, &style, 0.28);
            assert!(layout.left_width.is_finite());
            assert!(layout.left_width >= 0.0 && layout.left_width <= width as f32);
            assert!(
                (layout.left_width - previous).abs() <= 1.0,
                "tree width jumped from {previous} to {} at width {width}",
                layout.left_width
            );
            previous = layout.left_width;
        }
    }

    #[test]
    fn the_status_band_is_carved_out_of_the_body_below_the_panes() {
        let style = ProjectStyle::dark();
        let body = Rect::from_min_size(egui::Pos2::ZERO, vec2(1000.0, 500.0));
        let layout = BrowserLayout::new(body, &style, 0.3);
        assert_eq!(layout.status_rect.bottom(), body.bottom());
        assert!((layout.status_rect.height() - style.status_height).abs() < 0.001);
        assert_eq!(layout.content_rect.bottom(), layout.status_rect.top());
    }
}
