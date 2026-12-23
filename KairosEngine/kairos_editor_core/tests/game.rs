//! Game slice: the play toolbar's intent and the Game view size are pure state.

// Link the crates whose file-family declarations the builtin view collects.
use kairos_engine as _;

use kairos_editor_core::{Action, EditorState, GameAction, PlayMode, reduce};

fn game(action: GameAction) -> Action {
    Action::Game(action)
}

#[test]
fn the_editor_starts_stopped_with_no_view_request() {
    let state = EditorState::new();

    assert_eq!(state.game.play, PlayMode::Stopped);
    assert!(!state.game.pause_armed);
    assert!(!state.game.pause_toggle_on());
    assert_eq!(state.game.step_requests, 0);
    assert_eq!(state.game.reset_requests, 0);
    assert_eq!(state.game.view_size, (0, 0));
}

#[test]
fn the_play_button_toggles_play_mode_and_requests_a_reset_on_stop() {
    let mut state = EditorState::new();

    reduce(&mut state, game(GameAction::TogglePlay));
    assert_eq!(state.game.play, PlayMode::Playing);
    assert_eq!(state.game.reset_requests, 0);

    reduce(&mut state, game(GameAction::TogglePlay));
    assert_eq!(state.game.play, PlayMode::Stopped);
    assert_eq!(state.game.reset_requests, 1, "stopping rewinds the demo");

    reduce(&mut state, game(GameAction::TogglePlay));
    assert_eq!(state.game.play, PlayMode::Playing);
    assert_eq!(state.game.reset_requests, 1);
}

#[test]
fn the_pause_button_toggles_between_playing_and_paused() {
    let mut state = EditorState::new();

    reduce(&mut state, game(GameAction::TogglePlay));
    reduce(&mut state, game(GameAction::TogglePause));
    assert_eq!(state.game.play, PlayMode::Paused);

    reduce(&mut state, game(GameAction::TogglePause));
    assert_eq!(state.game.play, PlayMode::Playing);
}

#[test]
fn pause_can_be_armed_while_stopped_and_play_then_holds_the_first_frame() {
    let mut state = EditorState::new();

    reduce(&mut state, game(GameAction::TogglePause));
    assert_eq!(state.game.play, PlayMode::Stopped);
    assert!(state.game.pause_armed, "Pause stays on while stopped");
    assert!(state.game.pause_toggle_on());

    reduce(&mut state, game(GameAction::TogglePlay));
    assert_eq!(state.game.play, PlayMode::Paused);
    assert!(!state.game.pause_armed, "Play consumes the pre-play pause");
    assert!(state.game.pause_toggle_on());
    assert_eq!(
        state.game.reset_requests, 0,
        "arming Pause is not a stop and needs no rewind"
    );

    reduce(&mut state, game(GameAction::TogglePause));
    assert_eq!(state.game.play, PlayMode::Playing);
    assert!(!state.game.pause_toggle_on());
}

#[test]
fn a_second_pause_click_while_stopped_disarms_it() {
    let mut state = EditorState::new();

    reduce(&mut state, game(GameAction::TogglePause));
    reduce(&mut state, game(GameAction::TogglePause));

    assert!(!state.game.pause_armed);
    assert!(!state.game.pause_toggle_on());
    reduce(&mut state, game(GameAction::TogglePlay));
    assert_eq!(state.game.play, PlayMode::Playing);
}

#[test]
fn stopping_clears_the_pause_toggle() {
    let mut state = EditorState::new();

    reduce(&mut state, game(GameAction::TogglePause));
    reduce(&mut state, game(GameAction::TogglePlay));
    reduce(&mut state, game(GameAction::TogglePlay));

    assert_eq!(state.game.play, PlayMode::Stopped);
    assert!(!state.game.pause_armed);
    assert!(!state.game.pause_toggle_on());
}

#[test]
fn stopping_while_paused_also_requests_a_reset() {
    let mut state = EditorState::new();
    reduce(&mut state, game(GameAction::TogglePlay));
    reduce(&mut state, game(GameAction::TogglePause));

    reduce(&mut state, game(GameAction::TogglePlay));

    assert_eq!(state.game.play, PlayMode::Stopped);
    assert_eq!(state.game.reset_requests, 1);
}

#[test]
fn step_requests_one_frame_and_pauses_play_mode() {
    let mut state = EditorState::new();

    reduce(&mut state, game(GameAction::TogglePlay));
    reduce(&mut state, game(GameAction::Step));

    assert_eq!(state.game.play, PlayMode::Paused);
    assert_eq!(state.game.step_requests, 1);

    reduce(&mut state, game(GameAction::Step));
    assert_eq!(state.game.step_requests, 2);
}

#[test]
fn a_stopped_editor_cannot_step() {
    let mut state = EditorState::new();

    reduce(&mut state, game(GameAction::Step));

    assert_eq!(state.game.play, PlayMode::Stopped);
    assert_eq!(state.game.step_requests, 0);
}

#[test]
fn the_game_view_size_records_the_panels_pixel_request() {
    let mut state = EditorState::new();

    reduce(
        &mut state,
        game(GameAction::SetViewSize {
            width: 1280,
            height: 720,
        }),
    );

    assert_eq!(state.game.view_size, (1280, 720));
}
