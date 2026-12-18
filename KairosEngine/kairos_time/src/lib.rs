//! Time and fixed-timestep clocks for the Kairos engine.
//!
//! Extracted from `kairos_engine` as a standalone crate (bevy `bevy_time`
//! parity): the two clock [`Resource`]s the engine's schedule rails drive and
//! read each frame.
//!
//! - [`Time`] is the per-frame virtual clock, registered during engine
//!   bootstrap and advanced exactly once per frame at the `First` stage.
//! - [`FixedTime`] is the fixed-timestep clock consumed by the fixed-step
//!   driver (bevy `Time<Fixed>` parity).

use kairos_ecs::resource::Resource;
use std::time::{Duration, Instant};

#[cfg(test)]
mod tests;

/// Default ceiling for the raw (unscaled) wall-clock delta of a single frame.
///
/// Mirrors bevy's `Time<Virtual>` default `max_delta` (250 ms). It stops a
/// single over-long frame (a blocked main thread, a breakpoint, a slow first
/// frame) from jumping the virtual clock forward by the whole stall — which
/// also indirectly bounds how many fixed steps the `RunFixedMainLoop` driver
/// has to catch up in one frame ("spiral of death" protection lives on the
/// virtual side).
const DEFAULT_MAX_DELTA: Duration = Duration::from_millis(250);

/// The virtual delta one paused `step` frame advances.
///
/// One 64 Hz fixed timestep, so a "next frame" click pays for exactly one
/// `FixedUpdate` step and does not depend on how long the user took to click.
/// It is the same length as [`FixedTime`]'s default timestep.
pub const STEP_DELTA: Duration = Duration::from_micros(15_625);

/// The engine's per-frame virtual clock: raw wall-clock measurement unified
/// with `time_scale` and `paused` into one clock.
///
/// This is an ECS `World` resource: the engine registers it during bootstrap
/// (`install`) and advances it exactly once per frame by its `First`-stage
/// `time_system` (bevy `TimePlugin` parity). Engine-side (non-system) code
/// only ever reads it — via the `World` resource or an engine read accessor.
#[derive(Resource, Debug)]
pub struct Time {
    start_time: Instant,
    pre_time: Instant,

    total_time: Duration,
    delta_time: Duration,

    total_frame: u64,

    time_scale: f32,
    paused: bool,
    /// One-frame steps requested while paused (editor "Next Frame").
    ///
    /// Every entry buys exactly one paused update with [`STEP_DELTA`]; normal
    /// unpaused frames do not consume them. `resume` drops whatever is left:
    /// after resuming the clock runs every frame anyway.
    pending_steps: u32,

    /// Ceiling for the raw frame delta before `time_scale` scaling (250 ms).
    max_delta: Duration,
}

impl Time {
    pub fn new() -> Self {
        let now = Instant::now();

        Self {
            start_time: now,
            pre_time: now,
            total_time: Duration::ZERO,
            delta_time: Duration::ZERO,
            total_frame: 0,
            time_scale: 1.0,
            paused: false,
            pending_steps: 0,
            max_delta: DEFAULT_MAX_DELTA,
        }
    }

    /// Advances the clock by the wall-clock time elapsed since the previous
    /// call.
    ///
    /// Invoked exactly once per frame by the engine's `First`-stage
    /// `time_system`.
    pub fn update(&mut self) {
        let now = Instant::now();
        let raw_delta = now.duration_since(self.pre_time);
        self.pre_time = now;

        self.update_with_raw_delta(raw_delta);
    }

    /// Advances the clock by an externally supplied raw (unscaled, unclamped)
    /// delta — the shared core of [`update`](Self::update).
    ///
    /// `raw_delta` is clamped to `max_delta` before `time_scale` scaling;
    /// `paused` freezes `delta_time` at zero without accumulating a catch-up
    /// debt (the next frame measures from scratch), except for a frame bought
    /// with [`request_step`](Self::request_step): that one reports
    /// [`STEP_DELTA`] and the steps after it go back to zero. Public so the
    /// engine's schedule smoke tests can script deterministic per-frame deltas;
    /// only the wall-clock [`update`](Self::update) drives it in production.
    pub fn update_with_raw_delta(&mut self, raw_delta: Duration) {
        self.total_frame = self.total_frame + 1;

        if self.paused {
            if self.pending_steps > 0 {
                self.pending_steps -= 1;
                self.delta_time = STEP_DELTA.mul_f32(self.time_scale);
                self.total_time += self.delta_time;
                return;
            }
            self.delta_time = Duration::ZERO;
            return;
        }

        let raw_delta = if raw_delta > self.max_delta {
            self.max_delta
        } else {
            raw_delta
        };

        self.delta_time = raw_delta.mul_f32(self.time_scale);
        self.total_time += self.delta_time;
    }

    #[inline(always)]
    pub fn total_time(&self) -> Duration {
        self.total_time
    }

    #[inline(always)]
    pub fn delta_time(&self) -> Duration {
        self.delta_time
    }

    #[inline(always)]
    pub fn delta_time_secs(&self) -> f32 {
        self.delta_time().as_secs_f32()
    }

    #[inline(always)]
    pub fn total_frame(&self) -> u64 {
        self.total_frame
    }

    #[inline(always)]
    pub fn total_time_ignore_scale(&self) -> Duration {
        Instant::now().duration_since(self.start_time)
    }

    #[inline(always)]
    pub fn set_time_scale(&mut self, scale: f32) {
        self.time_scale = scale
    }

    #[inline(always)]
    pub fn pause(&mut self) {
        self.paused = true;
    }

    /// Whether the clock is frozen (`pause` is in effect).
    #[inline(always)]
    pub fn is_paused(&self) -> bool {
        self.paused
    }

    /// Buy one paused frame: the next update reports [`STEP_DELTA`] instead of
    /// zero, then the clock is frozen again. Queued requests are served one per
    /// update. A host pauses first (the editor's Step action does), so this
    /// does not change `paused` itself.
    #[inline(always)]
    pub fn request_step(&mut self) {
        self.pending_steps = self.pending_steps.saturating_add(1);
    }

    /// How many step frames are still waiting to be served.
    #[inline(always)]
    pub fn pending_steps(&self) -> u32 {
        self.pending_steps
    }

    #[inline(always)]
    pub fn resume(&mut self) {
        self.paused = false;
        self.pending_steps = 0;
        self.pre_time = Instant::now();
    }
}

/// Default fixed timestep: 64 Hz (15 625 µs).
///
/// Mirrors bevy's `Time<Fixed>` default. 64 Hz is preferred over 60 Hz: at
/// common monitor refresh rates 60 Hz risks a pathological alternation between
/// frames that run two fixed steps and frames that run none, and a 64 Hz step
/// is 1/64 s — an exact power of two in seconds that converts losslessly to
/// f32/f64 and to the integer 15 625 µs.
const DEFAULT_FIXED_TIMESTEP: Duration = Duration::from_micros(15_625);

/// The engine's fixed-timestep clock: the kairos shape of bevy's `Time<Fixed>`
/// as a single concrete (non-generic) `World` resource.
///
/// Registered during engine bootstrap (`install`); every frame the fixed-step
/// driver accumulates the virtual clock's delta into it and then expends one
/// step at a time, running the `FixedUpdate` schedule once per step. Its unit
/// tests drive it directly; the fixed driver integration lives in the engine's
/// schedule tests.
///
/// Semantics mirror bevy `Time<Fixed>`:
///
/// - [`accumulate`](Self::accumulate) is pure addition onto the `overstep`
///   accumulator — one frame's worth of virtual time, however long;
/// - [`expend`](Self::expend) prepays exactly one step with a `checked_sub`:
///   if less than a full timestep remains it deducts nothing and returns
///   `false`, and the remainder is kept for the next frame;
/// - a successful step reports one timestep as [`delta`](Self::delta) and
///   moves [`elapsed`](Self::elapsed) forward by one timestep. On a frame
///   where no step runs, both keep their last-step values.
#[derive(Resource, Debug)]
pub struct FixedTime {
    /// Virtual time that must accrue before one fixed step runs.
    timestep: Duration,
    /// Accumulated-but-unspent virtual time; the sub-step remainder is never
    /// reset, it carries across frames.
    overstep: Duration,
    /// Time reported for the most recent successful step — exactly one
    /// `timestep`.
    delta: Duration,
    /// Total fixed time elapsed, advanced by one `timestep` per step.
    elapsed: Duration,
}

impl FixedTime {
    /// Returns a new fixed clock at the default 64 Hz timestep with nothing
    /// accumulated and zero delta/elapsed.
    pub fn new() -> Self {
        Self {
            timestep: DEFAULT_FIXED_TIMESTEP,
            overstep: Duration::ZERO,
            delta: Duration::ZERO,
            elapsed: Duration::ZERO,
        }
    }

    /// Returns a new fixed clock with the given [`Duration`] timestep.
    ///
    /// # Panics
    ///
    /// Panics if `timestep` is zero.
    pub fn from_duration(timestep: Duration) -> Self {
        let mut clock = Self::new();
        clock.set_timestep(timestep);
        clock
    }

    /// Returns a new fixed clock with the given timestep in seconds.
    ///
    /// # Panics
    ///
    /// Panics if `seconds` is zero, negative or not finite.
    pub fn from_seconds(seconds: f64) -> Self {
        let mut clock = Self::new();
        clock.set_timestep_seconds(seconds);
        clock
    }

    /// Returns a new fixed clock with the given timestep frequency in Hertz
    /// (steps per second).
    ///
    /// # Panics
    ///
    /// Panics if `hz` is zero, negative or not finite.
    pub fn from_hz(hz: f64) -> Self {
        let mut clock = Self::new();
        clock.set_timestep_hz(hz);
        clock
    }

    /// Returns the amount of virtual time that must pass before the fixed
    /// schedule runs again.
    #[inline(always)]
    pub fn timestep(&self) -> Duration {
        self.timestep
    }

    /// Sets the amount of virtual time that must pass before the fixed
    /// schedule runs again, as a [`Duration`].
    ///
    /// Takes effect for the next run; any leftover `overstep` is processed
    /// under the new timestep.
    ///
    /// # Panics
    ///
    /// Panics if `timestep` is zero.
    pub fn set_timestep(&mut self, timestep: Duration) {
        assert!(
            timestep > Duration::ZERO,
            "attempted to set fixed timestep to zero"
        );
        self.timestep = timestep;
    }

    /// Sets the timestep in seconds.
    ///
    /// # Panics
    ///
    /// Panics if `seconds` is zero, negative or not finite.
    pub fn set_timestep_seconds(&mut self, seconds: f64) {
        assert!(
            seconds.is_finite() && seconds > 0.0,
            "timestep seconds must be positive and finite, got {seconds}"
        );
        self.set_timestep(Duration::from_secs_f64(seconds));
    }

    /// Sets the timestep frequency in Hertz (steps per second).
    ///
    /// The timestep is set to `1 / hz`, converted to a [`Duration`].
    ///
    /// # Panics
    ///
    /// Panics if `hz` is zero, negative or not finite.
    pub fn set_timestep_hz(&mut self, hz: f64) {
        assert!(
            hz.is_finite() && hz > 0.0,
            "timestep hz must be positive and finite, got {hz}"
        );
        self.set_timestep_seconds(1.0 / hz);
    }

    /// Returns the amount of virtual time accumulated toward the next step.
    #[inline(always)]
    pub fn overstep(&self) -> Duration {
        self.overstep
    }

    /// Adds a frame's worth of virtual time to the accumulator — pure
    /// addition, no stepping.
    ///
    /// Mirrors bevy's `Time<Fixed>::accumulate_overstep`; in production the
    /// fixed-step driver calls this once per frame with the virtual clock's
    /// delta.
    pub fn accumulate(&mut self, delta: Duration) {
        self.overstep += delta;
    }

    /// Attempts to consume exactly one timestep from the accumulator.
    ///
    /// Prepaid deduction via `checked_sub`: only a full timestep of overstep
    /// is ever deducted, and never more. On success the remainder (if any) is
    /// kept, [`delta`](Self::delta) reports one timestep, and
    /// [`elapsed`](Self::elapsed) advances by one timestep. Returns `false`
    /// when less than a full timestep remains, deducting nothing.
    pub fn expend(&mut self) -> bool {
        let Some(remaining) = self.overstep.checked_sub(self.timestep) else {
            return false;
        };

        self.overstep = remaining;
        self.delta = self.timestep;
        self.elapsed += self.timestep;
        true
    }

    /// Returns the time reported for the most recent successful step — always
    /// exactly one timestep while steps have run, zero before the first.
    #[inline(always)]
    pub fn delta(&self) -> Duration {
        self.delta
    }

    /// Returns the total fixed time elapsed, advanced by one timestep per
    /// successful step.
    #[inline(always)]
    pub fn elapsed(&self) -> Duration {
        self.elapsed
    }
}

impl Default for FixedTime {
    fn default() -> Self {
        Self::new()
    }
}
