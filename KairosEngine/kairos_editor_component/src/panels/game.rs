//! Game panel: the game camera's view, rendered into a host-owned texture.
//!
//! The panel is deliberately thin. It measures its body, tells the host (via
//! `GameAction::SetViewSize`) what physical-pixel render target to allocate,
//! and paints the texture the host binds to that target. The engine's
//! `GameView` resource, the camera and the draws all belong to the host; this
//! panel never touches them.

use egui::{Context, Ui, WidgetText};
use kairos_editor_core::{Action, GameAction};
use kairos_editor_widgets::ui_image;

use crate::frame::{Frame, UiOut};
use crate::panel::Panel;

/// Tab-header artwork; a runtime file under `Preferences/Textures`, not an
/// embedded asset (see `kairos_editor_widgets::ui_image`).
const TAB_ICON: &str = "Preferences/Textures/tab_icons/game.png";

#[derive(Default)]
pub(crate) struct GamePanel;

#[crate::panel(GAME = "game")]
impl Panel for GamePanel {
    fn icon(&self) -> Option<&str> {
        Some(TAB_ICON)
    }

    fn init(&mut self, ctx: &Context) {
        ui_image::preload(ctx, TAB_ICON);
    }

    fn title(&self, _frame: &Frame) -> WidgetText {
        "Game".into()
    }

    fn scroll_bars(&self) -> [bool; 2] {
        [false, false]
    }

    fn ui(&mut self, ui: &mut Ui, frame: &Frame, out: &mut UiOut) {
        let (rect, _) =
            ui.allocate_exact_size(ui.available_size_before_wrap(), egui::Sense::hover());

        // The render target's size is the panel body in physical pixels, the
        // same measure the camera's projection uses. Announce it only when it
        // changes: the reducer stores the request and the host mirrors it into
        // the engine's `GameView` resource after the pass.
        let pixels_per_point = ui.pixels_per_point();
        let width = (rect.width() * pixels_per_point).round().max(1.0) as u32;
        let height = (rect.height() * pixels_per_point).round().max(1.0) as u32;
        if frame.state.game.view_size != (width, height) {
            out.push(Action::Game(GameAction::SetViewSize { width, height }));
        }

        // The Game view's background is black before the first frame arrives
        // (and behind any letterbox the host might add later).
        ui.painter()
            .rect_filled(rect, egui::CornerRadius::ZERO, egui::Color32::BLACK);

        if let Some(texture) = frame.host.game_view_texture() {
            ui.painter().image(
                texture,
                rect,
                egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                egui::Color32::WHITE,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use egui::{Context, Pos2, RawInput, Rect, TextureId, vec2};
    use kairos_editor_core::EditorState;

    use super::*;
    use crate::frame::HostView;
    use crate::shared_style::SharedStyles;

    struct GameHost(Option<TextureId>);

    impl HostView for GameHost {
        fn game_view_texture(&self) -> Option<TextureId> {
            self.0
        }
    }

    fn raw_input(size: egui::Vec2) -> RawInput {
        RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
            ..Default::default()
        }
    }

    fn draw(
        ctx: &Context,
        state: &mut EditorState,
        host: &dyn HostView,
        size: egui::Vec2,
    ) -> Vec<Action> {
        let shared = SharedStyles::default();
        let mut out = UiOut::new();
        let mut panel = GamePanel;
        let _ = kairos_editor_widgets::test_util::run_ui(&ctx, raw_input(size), |ui| {
            egui::CentralPanel::no_frame().show(ui, |ui| {
                let frame = Frame::new(state, host, &shared);
                panel.ui(ui, &frame, &mut out);
            });
        });
        out.take()
    }

    #[test]
    fn the_panel_asks_for_a_render_target_in_physical_pixels() {
        let ctx = Context::default();
        let mut state = EditorState::new();
        let host = GameHost(None);

        let actions = draw(&ctx, &mut state, &host, vec2(800.0, 600.0));

        assert_eq!(
            actions,
            vec![Action::Game(GameAction::SetViewSize {
                width: 800,
                height: 600
            })]
        );
        for action in actions {
            kairos_editor_core::reduce(&mut state, action);
        }

        // A second frame at the same size announces nothing: the reducer owns
        // the request and the host mirrors the state.
        let actions = draw(&ctx, &mut state, &host, vec2(800.0, 600.0));
        assert!(actions.is_empty());
    }

    #[test]
    fn the_panel_repaints_when_its_body_size_changes() {
        let ctx = Context::default();
        let mut state = EditorState::new();
        let host = GameHost(None);

        let _ = draw(&ctx, &mut state, &host, vec2(800.0, 600.0));
        let actions = draw(&ctx, &mut state, &host, vec2(640.0, 360.0));

        assert_eq!(
            actions,
            vec![Action::Game(GameAction::SetViewSize {
                width: 640,
                height: 360
            })]
        );
    }

    #[test]
    fn the_panel_paints_the_host_texture_when_there_is_one() {
        let ctx = Context::default();
        let state = EditorState::new();
        let host = GameHost(Some(TextureId::User(7)));

        let shared = SharedStyles::default();
        let mut out = UiOut::new();
        let mut panel = GamePanel;
        let output = kairos_editor_widgets::test_util::run_ui(&ctx, raw_input(vec2(320.0, 240.0)), |ui| {
            egui::CentralPanel::no_frame().show(ui, |ui| {
                let frame = Frame::new(&state, &host, &shared);
                panel.ui(ui, &frame, &mut out);
            });
        });

        let paints_the_texture = output
            .shapes
            .iter()
            .any(|clipped| {
                matches!(&clipped.shape, egui::Shape::Mesh(mesh) if mesh.texture_id == TextureId::User(7))
            });
        assert!(paints_the_texture, "the Game view texture is painted");
    }
}
