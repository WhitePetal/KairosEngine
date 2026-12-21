//! Names in the Kairos project layout that more than one layer needs to agree on.
//!
//! These are directory names and project-relative paths, not any one crate's
//! policy. The crate is a dependency-free leaf so `kairos_asset` and
//! `kairos_editor_core` can share the names without either depending on the
//! other (or on `kairos_engine`, which sits above the asset layer).

/// The project-root directory that holds the engine's derived output.
///
/// Only a top-level `Library` is derived output; a nested directory with the
/// same name is ordinary project content (ADR 0017).
pub const LIBRARY_DIR: &str = "Library";

/// Cargo's build-output directory. Build products are never project assets.
pub const TARGET_DIR: &str = "target";

/// Path of the engine settings file, relative to the project root.
pub const PATH_KAIROS_SETTINGS: &str = "Preferences/Engine/KairosSettings.toml";
