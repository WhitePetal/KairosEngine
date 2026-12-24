extern crate self as kairos_engine;

// The engine core: `Engine` and its private `build_world` bootstrap. `Engine`
// lives at the crate root (`kairos_engine::Engine`) because it is engine core,
// not a host concept — hosts (the editor) consume it from there.
pub mod engine;
pub use engine::Engine;

// The bevy_app-style schedule rails: the labeled sub-schedules the engine drives
// each frame, plus the `install` bootstrap that creates them. Engine core, like
// `engine`, so it lives at the crate root (was `kairos_editor::schedule`).
pub mod schedule;

pub mod math;

pub mod log;

pub mod kairos_game;
pub mod kairos_settings;
pub mod kairos_ui;
pub mod project_assets;

// Project-layout path constants live in the leaf `kairos_editor_paths` crate so the
// asset layer and the editor core can share them. Re-exported under the path
// engine and editor code already uses.
pub use kairos_editor_paths;

// The content asset crates declare their file families at the type (and the
// link-section table only sees linked crates). Engine is the umbrella that
// links the runtime content kinds it ships; each type still lives in its own
// crate, not in an engine module.
use kairos_markdown as _;
use kairos_script as _;
use kairos_toml as _;

// The asset core is its own crate (`kairos_asset`); re-export it under the name
// engine code uses, so `crate::asset::…` resolves like `crate::graphics` /
// `kairos_graphics`.
pub use kairos_asset as asset;

// The audio subsystem is its own crate (`kairos_audio`); re-export it under the
// name engine code already uses, so `crate::audio::…` keeps resolving exactly
// like `crate::graphics` / `kairos_graphics`.
pub use kairos_audio as audio;

pub mod inputs;
// The window and frame loop: the engine is the runtime. Hosts plug a `Layer`
// in (the editor draws its UI there); a game build is the same loop with a
// layer that draws nothing. Lives in the engine rather than a separate runtime
// crate because the engine already owns the windowing, rendering and input
// dependencies it needs.
pub mod runtime;
pub mod spatial;

// The offline half of the asset pipeline: the instruments that boot the engine's
// own `AssetProcessor` over a source and drive it to completion, writing the
// processed assets under `Library/imported_assets/Default`. The bake *command* —
// what the project is and which directories it owns — is the editor's
// (`kairos_editor_app`'s `bake_assets` bin, ADR 0018); this module stays
// policy-free.
pub mod asset_pipeline;

// The physics subsystem is its own crate (`kairos_physics`); re-export it under
// the name engine code already uses, so `crate::physics::…` keeps resolving
// exactly like `crate::graphics` / `kairos_graphics`.
pub use kairos_physics as physics;

// The graphics subsystem is its own crate (`kairos_graphics`); re-export it
// under the name engine code already uses, so `crate::graphics::…` keeps
// resolving exactly like `crate::time` / `kairos_time`.
pub use kairos_graphics as graphics;

// Bevy parity: re-export the time crate so `crate::time` resolves like
// `bevy::time` (bevy re-exports `bevy_time` under the same name).
pub use kairos_time as time;
