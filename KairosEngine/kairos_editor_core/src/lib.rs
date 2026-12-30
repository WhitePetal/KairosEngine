//! # kairos_editor_core
//!
//! The editor's state tree and its one writer: no egui, no window, no IO.
//!
//! This is the production counterpart of the prototype's
//! `editor-core-prototype` crate (`prototypes/editor-ui/crates/editor-core`).
//! It currently carries the layout slice (`LayoutState` + `LayoutAction`), the
//! project slice ([`ProjectState`] + `ProjectAction`/`ProjectEffect`: the asset
//! workspace's tree, view intent and scan protocol), the app lifecycle slice
//! (quit: `AppAction`/`AppEffect`, no state of its own) and the style slices
//! (panel skins and editor-shell shared styles: `StyleAction`/`StyleEffect` and
//! `SharedStyleAction`/`SharedStyleEffect`, also no state — a skin belongs to the
//! panel or shell value that draws from it);
//! document/selection/viewport slices land here as the editor grows, with the
//! prototype's `reduce/` split.
//!
//! Dependency direction (enforced by cargo):
//!
//! ```text
//! kairos_editor_core        (state + actions + reducers, no egui)
//! kairos_editor_widgets     (L1 widget kit, no domain types)
//! kairos_editor_docking     (dock layout, only ids + egui)
//!             \                  |                  /
//!              +--► kairos_editor_component ◄--+
//!                              |
//!                     kairos_editor_app   (composition root + window backend)
//! ```
//!
//! Nothing in this crate may know that egui exists.

#![forbid(unsafe_code)]

// The builtin file-type view is collected across linked crates. Unit tests
// of this crate link the crate that declares the runtime file families; the
// real editor links it (and the other owners) through the app.
#[cfg(test)]
use kairos_engine as _;

pub mod action;
pub mod asset_database;
pub mod asset_libraries;
pub mod effect;
pub mod external_launchers;
pub mod game;
pub mod inspector;
pub mod panel;
pub mod project;
pub mod reduce;
pub mod selection;
pub mod source_sync;
pub mod state;
pub mod style;

pub use action::{Action, AppAction, LayoutAction, SharedStyleAction, StyleAction};
pub use asset_libraries::{
    AssetLibrariesAction, AssetLibrariesEffect, AssetLibrariesState, GitBranchProbe, ImportDialog,
    ImportFailure, ImportOutcome, ImportedAssetLocation, LibraryBindingState, LibraryFileOperation,
    LibraryScanFailure, PendingLibraryAdd, PublishDialog, PublishFailure, PublishOutcome,
    UpdateDialog, UpdateFailure, UpdateOutcome,
};
pub use effect::{AppEffect, Effect, LayoutEffect, SharedStyleEffect, StyleEffect};
pub use external_launchers::{
    AskCandidate, BrowseTarget, DetectedApp, DetectedAppKind, DetectionState, EffectiveLauncher,
    ExternalLaunchersAction, ExternalLaunchersEffect, ExternalLaunchersState, INSTALLABLE_APPS,
    InstallPhase, InstallPreparation, InstallRelease, InstallState, InstallTask, InstallableApp,
    LauncherKey, LauncherProgram, LauncherSettings, LauncherSource, LauncherTarget,
    MissingPrograms, OpenFileRef, PendingAsk, ResolvedTarget, default_install_directory,
    install_supported, installable_app, installable_apps, installable_path, sniffed_editor,
};
pub use game::{GameAction, GameState, PlayMode};
pub use panel::{PanelId, PanelInstanceId};
pub use project::{ProjectAction, ProjectEffect, ProjectError, ProjectState};
pub use reduce::reduce;
pub use source_sync::{
    SourceConflict, SourceConflictDetail, SourceSyncAction, SourceSyncChoice, SourceSyncDialog,
    SourceSyncEffect, SourceSyncState,
};
pub use state::{EditorState, LayoutState};
pub use style::SharedStyleId;
