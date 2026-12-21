//! The Play / Pause / Next Frame row under the editor's menu bar.
//!
//! Unity and Tuanjie put the play controls in the middle of their main
//! toolbar: three square 16 px icon buttons on a 30 px dark strip, drawn with
//! the editor's own `PlayButton` / `PauseButton` / `StepButton` textures (the
//! `On` variant for the active state). This component reproduces that strip.
//!
//! It is host chrome, not a docked panel: [`crate::toolbar::ToolBar`] draws the
//! menu bar, this draws the row directly below it, and the app draws both
//! before the dock. It reads the play state from [`Frame`](crate::Frame) and
//! only pushes [`GameAction`]s into [`UiOut`]; whether the virtual clock runs is
//! the app's decision after the reducer has seen the action.

use egui::{Id, Panel, Ui};
use kairos_editor_core::{Action, GameAction};
use kairos_editor_widgets::button::Button;
use kairos_editor_widgets::color::ColorExt;

use crate::{Frame, UiOut};

pub mod style;

#[derive(Default)]
pub struct PlayToolBar;

impl PlayToolBar {
    pub fn new() -> Self {
        Self
    }

    pub fn ui(&mut self, ui: &mut Ui, frame: &Frame, out: &mut UiOut) {
        let style = frame.play_toolbar_style();
        let button = style.button_style();
        let play = frame.state.game.play;
        let playing = play.is_playing();
        // Pause reads as pressed while paused, and also while stopped after a
        // pre-play Pause: that click arms "start paused" for the next Play.
        let paused = frame.state.game.pause_toggle_on();

        Panel::top("play_toolbar")
            .exact_size(style.height)
            .frame(egui::Frame::NONE.fill(style.background_color.to_egui()))
            .show(ui, |ui| {
                // Unity's main toolbar centres the play controls in its middle
                // zone. The same three buttons sit in the middle of this row.
                let group_width = style.button_width * 3.0 + style.button_spacing * 2.0;
                let side = ((ui.available_width() - group_width) * 0.5).max(0.0);

                ui.horizontal(|ui| {
                    // The buttons are a strip: adjacent fills, separated by a
                    // 1 px gap that shows the toolbar background (Unity's button
                    // border), not the default item spacing.
                    ui.spacing_mut().item_spacing = egui::Vec2::ZERO;
                    ui.add_space(side);

                    let play_icon = if playing {
                        style.icons.play_on.as_str()
                    } else {
                        style.icons.play.as_str()
                    };
                    let response = ui.add(
                        Button::icon_only(play_icon, style.icon_size, &button)
                            .id(Id::unique(("play_toolbar", "play")))
                            .width(style.button_width)
                            .selected(playing)
                            .tooltip("Play"),
                    );
                    paint_bevel(ui, response.rect, style);
                    if response.clicked() {
                        out.push(Action::Game(GameAction::TogglePlay));
                    }

                    ui.add_space(style.button_spacing);

                    let pause_icon = if paused {
                        style.icons.pause_on.as_str()
                    } else {
                        style.icons.pause.as_str()
                    };
                    let response = ui.add(
                        Button::icon_only(pause_icon, style.icon_size, &button)
                            .id(Id::unique(("play_toolbar", "pause")))
                            .width(style.button_width)
                            .selected(paused)
                            .tooltip("Pause"),
                    );
                    paint_bevel(ui, response.rect, style);
                    if response.clicked() {
                        out.push(Action::Game(GameAction::TogglePause));
                    }

                    ui.add_space(style.button_spacing);

                    let response = ui.add(
                        Button::icon_only(style.icons.step.as_str(), style.icon_size, &button)
                            .id(Id::unique(("play_toolbar", "next_frame")))
                            .width(style.button_width)
                            .enabled(playing)
                            .tooltip("Next Frame"),
                    );
                    paint_bevel(ui, response.rect, style);
                    if response.clicked() {
                        out.push(Action::Game(GameAction::Step));
                    }
                });
            });
    }
}

/// Paint the 1 px light/dark lines that give a button its raised look.
///
/// The generic `Button` paints the fill and the 1 px outline; this adds the
/// bevel inside that outline (a light top edge and a dark bottom edge). It is
/// skipped for disabled buttons so their dimmed icon reads as disabled while
/// the box stays in place (the disabled fill keeps Unity's button strip look).
fn paint_bevel(ui: &Ui, rect: egui::Rect, style: &style::PlayToolBarStyle) {
    let left = rect.left() + 2.0;
    let right = rect.right() - 2.0;
    if right <= left {
        return;
    }
    let highlight = egui::Stroke::new(1.0, style.button_highlight.to_egui());
    ui.painter().line_segment(
        [
            egui::pos2(left, rect.top() + 1.0),
            egui::pos2(right, rect.top() + 1.0),
        ],
        highlight,
    );
    let shadow = egui::Stroke::new(1.0, style.button_shadow.to_egui());
    ui.painter().line_segment(
        [
            egui::pos2(left, rect.bottom() - 2.0),
            egui::pos2(right, rect.bottom() - 2.0),
        ],
        shadow,
    );
}

#[cfg(test)]
mod tests {
    use egui::{Context, Event, PointerButton, Pos2, RawInput, Rect, vec2};
    use kairos_editor_core::{EditorState, PlayMode};

    use super::*;
    use crate::frame::HostView;
    use crate::shared_style::SharedStyles;

    struct EmptyHost;

    impl HostView for EmptyHost {}

    const CANVAS: egui::Vec2 = vec2(960.0, 240.0);

    fn raw_input() -> RawInput {
        RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, CANVAS)),
            ..Default::default()
        }
    }

    fn press(pos: Pos2) -> Vec<Event> {
        vec![
            Event::PointerMoved(pos),
            Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            },
        ]
    }

    fn release(pos: Pos2) -> Vec<Event> {
        vec![Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        }]
    }

    struct Harness {
        ctx: Context,
        state: EditorState,
        shared_styles: SharedStyles,
        toolbar: PlayToolBar,
        out: UiOut,
        time: f64,
    }

    impl Harness {
        fn new() -> Self {
            let mut harness = Self {
                ctx: Context::default(),
                state: EditorState::new(),
                shared_styles: SharedStyles::default(),
                toolbar: PlayToolBar::new(),
                out: UiOut::new(),
                time: 0.0,
            };
            // egui hit-tests against the previous pass's widget rects.
            let _ = harness.frame_output(Vec::new());
            harness
        }

        fn frame_output(&mut self, events: Vec<Event>) -> egui::FullOutput {
            self.time += 0.016;
            let mut input = raw_input();
            input.time = Some(self.time);
            input.events = events;
            let Self {
                ctx,
                state,
                shared_styles,
                toolbar,
                out,
                ..
            } = self;
            let frame = Frame::new(state, &EmptyHost, shared_styles);
            kairos_editor_widgets::test_util::run_ui(&ctx, input, |ui| toolbar.ui(ui, &frame, out))
        }

        fn actions(&mut self, events: Vec<Event>) -> Vec<Action> {
            let _ = self.frame_output(events);
            self.out.take()
        }

        fn click(&mut self, at: Pos2) -> Vec<Action> {
            let mut actions = self.actions(press(at));
            actions.extend(self.actions(release(at)));
            actions
        }

        fn rect(&mut self, name: &str) -> Rect {
            let _ = self.frame_output(Vec::new());
            self.ctx
                .read_response(Id::unique(("play_toolbar", name)))
                .unwrap_or_else(|| panic!("the {name} button has a response"))
                .rect
        }
    }

    #[test]
    fn the_strip_is_centred_on_a_thirty_pixel_bar() {
        let mut harness = Harness::new();
        let play = harness.rect("play");
        let pause = harness.rect("pause");
        let next = harness.rect("next_frame");

        assert_eq!(play.size(), vec2(30.0, 30.0));
        assert_eq!(
            play.width() + 1.0 + pause.width() + 1.0 + next.width(),
            92.0
        );
        let left = play.left();
        let right = next.right();
        assert!(
            (left - (CANVAS.x - right)).abs() <= 1.0,
            "the group is centred: left {left}, right {right}"
        );
    }

    #[test]
    fn play_emits_the_play_action() {
        let mut harness = Harness::new();
        let at = harness.rect("play").center();
        assert_eq!(
            harness.click(at),
            vec![Action::Game(GameAction::TogglePlay)]
        );
    }

    #[test]
    fn next_frame_is_disabled_while_stopped() {
        let mut harness = Harness::new();
        assert_eq!(harness.state.game.play, PlayMode::Stopped);

        // Unity leaves the Pause toggle enabled in edit mode: the reducer arms
        // it for the next Play instead of ignoring the click.
        let pause = harness.rect("pause").center();
        assert_eq!(
            harness.click(pause),
            vec![Action::Game(GameAction::TogglePause)]
        );
        let next = harness.rect("next_frame").center();
        assert!(harness.click(next).is_empty());
    }

    #[test]
    fn pause_and_next_frame_act_in_play_mode() {
        let mut harness = Harness::new();
        harness.state.game.play = PlayMode::Playing;

        let pause = harness.rect("pause").center();
        assert_eq!(
            harness.click(pause),
            vec![Action::Game(GameAction::TogglePause)]
        );
        let next = harness.rect("next_frame").center();
        assert_eq!(harness.click(next), vec![Action::Game(GameAction::Step)]);
    }
}
