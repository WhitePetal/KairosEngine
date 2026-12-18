//! The game slice: play-mode intent and the Game panel's render-target size.
//!
//! The editor decides *what the user asked the simulation to do* — play, pause
//! or advance one frame. Turning that into a frozen or running virtual clock is
//! host work ([`Time`] lives in the engine's world), so this slice is plain
//! data the app reads after a committed pass.
//!
//! The Game panel's view size is the same kind of intent: the panel measures
//! its body in physical pixels and asks for that target size; the app writes
//! it to the engine's `GameView` resource.

/// The simulation's play state, shaped like the editor toolbar's three buttons.
///
/// - [`Stopped`](Self::Stopped): not playing; the virtual clock is frozen.
/// - [`Playing`](Self::Playing): the virtual clock advances every frame.
/// - [`Paused`](Self::Paused): in play mode, frozen until Play or Step.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PlayMode {
    #[default]
    Stopped,
    Playing,
    Paused,
}

impl PlayMode {
    /// Whether play mode is active (running or paused).
    pub fn is_playing(self) -> bool {
        !matches!(self, Self::Stopped)
    }

    pub fn is_paused(self) -> bool {
        matches!(self, Self::Paused)
    }
}

/// Everything the game slice owns.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GameState {
    pub play: PlayMode,
    /// Whether Pause was engaged while stopped.
    ///
    /// A Pause pressed before Play arms "start paused": the next Play enters
    /// [`PlayMode::Paused`] instead of [`PlayMode::Playing`], holding the
    /// simulation on its first frame. Play consumes the request.
    pub pause_armed: bool,
    /// Monotonic count of "next frame" requests.
    ///
    /// The host has to know when a new request arrived, but the clock itself
    /// lives outside the state tree. A running count lets the app remember how
    /// many it has already handed to the clock without clearing this field
    /// (the reducer is the only writer).
    pub step_requests: u64,
    /// Monotonic count of "stop and rewind the demo" requests.
    ///
    /// Leaving play mode toggles the scene back to its pre-play state; the
    /// scene reset lives in the engine, so the app sees a new count and runs
    /// it once (same host-visible counter pattern as `step_requests`).
    pub reset_requests: u64,
    /// The Game panel's body size in physical pixels. `(0, 0)` means no Game
    /// panel is asking for a render target.
    pub view_size: (u32, u32),
}

impl GameState {
    /// Whether the Pause toggle reads as pressed: the simulation is paused,
    /// or Pause has been armed before Play.
    pub fn pause_toggle_on(&self) -> bool {
        self.play.is_paused() || (self.play == PlayMode::Stopped && self.pause_armed)
    }
}

/// Intents produced by the play toolbar and the Game panel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GameAction {
    /// The Play button: Unity's play-mode toggle. Stopped → Playing; in play
    /// mode (running or paused) → Stopped, which also requests a scene reset
    /// so the next Play starts from the beginning.
    TogglePlay,
    /// The Pause button: Unity's pause toggle. Playing ↔ Paused; while stopped
    /// it arms (or disarms) a "start paused" request for the next Play.
    TogglePause,
    /// Advance exactly one frame, staying paused. Only play mode can step.
    Step,
    /// The Game panel measured its body: the render target should be this many
    /// physical pixels.
    SetViewSize { width: u32, height: u32 },
}
