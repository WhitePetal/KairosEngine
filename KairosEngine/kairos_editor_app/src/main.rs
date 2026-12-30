//! Kairos editor app shell (composition root).
//!
//! This crate is the composition root: it installs the process logger,
//! registers panels, owns the concrete `EditorState`, reconciles open panels
//! with the dock layout, and draws the dock through `kairos_editor_docking`.
//! Panel implementations live in `kairos_editor_component` and the state tree
//! in `kairos_editor_core`; this crate has no panel impls and no headless core
//! of its own.
//!
//! The window, the swapchain and the frame loop are the engine's
//! (`kairos_engine::runtime`). This crate is one `Layer` on that loop: it draws
//! panels and nothing else. The shell borrows the loop's engine for the
//! Profiler panel — there is no second recorder in this process.

mod app;
mod asset_database;
mod asset_library;
mod consts;
mod effects;
mod external_launchers;
mod game_view;
mod host;
mod layout;
mod paths;
mod project;
mod source_sync;

#[cfg(test)]
mod source_import_tests;

use std::path::Path;

use kairos_editor_platform::branding;
use kairos_engine::{
    Engine,
    kairos_settings::EngineSettings,
    runtime::{RuntimeConfig, run},
    time::Time,
};
use winit::{dpi::LogicalSize, window::Theme};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    // One process logger for the whole run: stderr plus
    // `Library/Logs/KairosEngine.log` by default. The app attaches the Console
    // panel sink when it is constructed; the guard flushes the file on exit, so
    // it must outlive the event loop.
    let _log = match kairos_log::init() {
        Ok(guard) => Some(guard),
        Err(error) => {
            eprintln!("kairos_log: {error}; continuing without the process logger");
            None
        }
    };

    kairos_log::info!(target: "kairos_editor", "editor starting");

    // `Preferences/Engine/KairosSettings.toml` is resolved against the working
    // directory, which the editor treats as the project root. This is the boot
    // check that the process was started inside a project, so its error names
    // the file and the directory (see `EngineSettings::load`).
    let settings = EngineSettings::load()?;

    // The shell hosts an engine; a machine without an audio device still gets a
    // working editor, so a failed boot falls back to the headless shape.
    let engine = match Engine::new() {
        Ok(engine) => engine,
        Err(error) => {
            kairos_log::warn!(
                target: "kairos_editor",
                "engine boot failed ({error}); continuing headless"
            );
            Engine::headless()
        }
    };

    let config = RuntimeConfig {
        title: format!("{} {}", consts::APP_NAME, consts::VERSION),
        size: LogicalSize::new(1280.0, 820.0),
        maximized: true,
        theme: Some(Theme::Dark),
        min_size: Some(LogicalSize::new(960.0, 600.0)),
        icon: branding::load_icon(Path::new(paths::PATH_ENGINE_ICON)),
        texture_compression: settings.texture_compression,
    };

    run(engine, config, |engine, proxy| {
        // The `KairosGame` lab demo (tiled floor, checker walls, Kairos
        // emblem, 25 falling balls, a looping BGM and a sky clear colour) is
        // the game content the Game panel shows. It is assembled once, before
        // the first frame, exactly as the legacy editor did in `Editor::new`.
        //
        // The audio scene needs the engine's `AudioEngine` resource. A machine
        // that fell back to `Engine::headless` (no audio device) still gets
        // the editor; there is simply no demo to play there.
        if engine
            .world
            .contains_resource::<kairos_engine::audio::AudioEngine>()
        {
            kairos_engine::kairos_game::KairosGame::new(engine);
            // The editor boots with the simulation stopped. The first
            // `Engine::update` runs before any UI exists, so freeze the clock
            // here rather than after the first toolbar pass.
            engine.world.resource_mut::<Time>().pause();
        } else {
            kairos_log::warn!(
                target: "kairos_editor",
                "audio engine unavailable; the demo scene was not assembled"
            );
        }
        host::EditorLayer::new(proxy)
    })
}
