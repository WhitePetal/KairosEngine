pub mod button;
pub mod color;
pub mod color_picker;
pub mod content_grid;
pub mod divider;
pub mod field;
pub mod fonts;
pub mod form;
pub mod menu;
pub mod min_max_scroll;
pub mod modal;
pub mod paint;
pub mod progress;
pub mod search;
pub mod slider;
pub mod splitter;
pub mod style;
pub mod text;
pub mod timeline_axis;
pub mod tree;
pub mod ui_image;
pub mod window_controls;

/// Test-only helpers shared by the editor crates' headless UI tests.
#[doc(hidden)]
pub mod test_util {
    use egui::{Context, FullOutput, RawInput, Ui};

    /// [`egui::Context::run_ui`] for tests that have no renderer.
    ///
    /// egui 0.38 keeps texture deltas in the [`FullOutput`] and asserts on drop
    /// that they were applied. A headless test never uploads them, so discard
    /// them right away and keep the rest of the output for assertions.
    pub fn run_ui(
        ctx: &Context,
        input: RawInput,
        run_ui: impl FnMut(&mut Ui),
    ) -> FullOutput {
        let mut output = ctx.run_ui(input, run_ui);
        output.textures_delta.clear();
        output
    }
}
