//! Game slice reducer: play/pause/step intent and the Game view size.
//!
//! The reducer only writes the intent into [`EditorState::game`]. The app reads
//! it after a committed pass and applies it to the engine's virtual clock and
//! `GameView` resource; no host work effect is needed because both values are
//! plain state the host can mirror unconditionally every frame.

use crate::{EditorState, Effect, GameAction, PlayMode};

pub(super) fn reduce(state: &mut EditorState, action: GameAction) -> Vec<Effect> {
    let game = &mut state.game;
    match action {
        // Unity's Play button is a toggle: it enters play mode from Stopped,
        // and from play mode (running or paused) it stops. Stopping also asks
        // the host to rewind the demo scene for the next run.
        GameAction::TogglePlay => {
            if game.play == PlayMode::Stopped {
                // A Pause pressed before Play is a "start paused" request:
                // Play enters play mode already held on its first frame.
                game.play = if game.pause_armed {
                    PlayMode::Paused
                } else {
                    PlayMode::Playing
                };
                game.pause_armed = false;
            } else {
                game.play = PlayMode::Stopped;
                game.pause_armed = false;
                game.reset_requests = game.reset_requests.wrapping_add(1);
            }
        }
        // Unity's Pause button is a toggle: in play mode Pause freezes and a
        // second Pause resumes; while stopped it arms Pause for the next Play
        // (Play then enters Paused instead of Playing).
        GameAction::TogglePause => match game.play {
            PlayMode::Stopped => game.pause_armed = !game.pause_armed,
            PlayMode::Playing => {
                game.pause_armed = false;
                game.play = PlayMode::Paused;
            }
            PlayMode::Paused => {
                game.pause_armed = false;
                game.play = PlayMode::Playing;
            }
        },
        // A step belongs to play mode: it pauses the simulation (stepping while
        // running pauses first, as Unity's Step does) and buys exactly one
        // frame. A stopped editor has nothing to step.
        GameAction::Step => {
            if game.play.is_playing() {
                game.play = PlayMode::Paused;
                game.step_requests = game.step_requests.wrapping_add(1);
            }
        }
        GameAction::SetViewSize { width, height } => game.view_size = (width, height),
    }
    Vec::new()
}
