//! Built-in panels: one file per panel, each registering itself.
//!
//! Every panel's `impl Panel` block carries the `#[panel]` attribute, which
//! declares its id, implements `PanelRegister`, submits its `PanelDef` and (with
//! `skin = StyleType`) writes the five skin methods into the impl; `catalog()`
//! collects the submissions from the link-section table. Nothing here names a
//! panel's factory, and there is no table to keep in sync with the files.
//!
//! What remains in this module is the module plumbing Rust requires: the `mod`
//! declaration makes the file part of the crate, and the `pub use` keeps the
//! public vocabulary at `panels::SCENE`. A file that nothing declares is never
//! compiled, so its `#[panel]` submission never runs.
//!
//! Panels are defined here and nowhere else: `PanelRegister` is sealed against
//! other crates, and `Panel` requires it. In this crate the seal cannot tell a
//! `#[panel]` expansion from a hand-written impl; the compiler note on the
//! missing seal points back to the attribute.
//!
//! `about` is the first panel ported from the legacy `kairos_editor` whose
//! body has real content (the others are still demo bodies that establish the
//! layer). `preferences` is the second: it edits every open panel's skin
//! (`Preferences/Styles/*.ron`) through the same field protocol that the
//! styles derive, replacing the legacy window's reflection over every drawer's
//! style fields. The rest of the real panels are ported one at a time from
//! `prototypes/editor-ui/crates/editor-components` (project first, see
//! `docs/plan/editor-ui-architecture/panel-viewport-design.md` §6.2 P1).

mod about;
// Public because the Check for Updates and Publish dialogs are app-level UI:
// the app calls `panels::asset_libraries::update_dialog::show` and
// `panels::asset_libraries::publish_dialog::show` from its own pass.
pub mod asset_libraries;
mod console;
// Public because the Ask chooser is app-level UI: the app calls
// `panels::external_launchers::ask::show` from its own pass (the rest of the
// panels stay reached only through their declarations).
pub mod external_launchers;
mod game;
mod hierarchy;
mod inspector;
mod preferences;
mod profiler;
mod project;
mod scene;
mod tag_menu;

pub use about::ABOUT;
pub use asset_libraries::ASSET_LIBRARIES;
pub use console::CONSOLE;
// A panel's style type is part of its public surface: the app's tests build a
// whole value to hand back, the same way the Preferences page does.
pub use console::style::ConsoleStyle;
pub use external_launchers::EXTERNAL_LAUNCHERS;
pub use external_launchers::style::ExternalLaunchersPanelStyle;
pub use game::GAME;
pub use hierarchy::HIERARCHY;
pub use inspector::INSPECTOR;
pub use preferences::PREFERENCES;
// The form rows project this skin onto the inspector's row layout; the module
// itself stays private so panels are only reached through their declarations.
pub use preferences::style::PreferencesPanelStyle;
pub use profiler::PROFILER;
pub use project::PROJECT;
pub(crate) use project::style::ProjectStyle;
pub use scene::SCENE;

use crate::panel::PanelCatalog;

/// Every built-in panel, collected from the panel files themselves.
///
/// The submissions share a link-section table; `PanelCatalog::builtin` reads
/// it once and sorts by id, because link order is not source order. The app
/// passes this to `PanelHost::new`, and nothing is constructed until a panel
/// opens.
pub fn catalog() -> PanelCatalog {
    PanelCatalog::builtin()
}

/// `447.0 MB`, `59.8 MB`, `500 KB` — decimal units, matching the download
/// pages. Zero is a valid first frame of a task, so it says `0 B`.
fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1_000.0;
    const MB: f64 = 1_000_000.0;
    const GB: f64 = 1_000_000_000.0;
    let value = bytes as f64;
    if value >= GB {
        format!("{:.1} GB", value / GB)
    } else if value >= MB {
        format!("{:.1} MB", value / MB)
    } else if value >= KB {
        format!("{:.0} KB", value / KB)
    } else {
        format!("{bytes} B")
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::path::Path;

    use super::*;
    use crate::PanelId;

    /// `mod` is the one list inventory cannot replace: a file nothing declares
    /// is never compiled, so its `#[panel]` submission never runs. Compare the
    /// declarations with `src/panels/` so a forgotten module is a test failure
    /// rather than a panel that silently does not exist.
    #[test]
    fn every_panel_file_is_declared() {
        let declared: BTreeSet<String> = include_str!("panels.rs")
            .lines()
            .filter_map(|line| {
                let line = line.trim();
                // The Ask chooser makes one panel module public; the file/module
                // rule is the same whether or not the module is re-exported.
                line.strip_prefix("pub mod ")
                    .or_else(|| line.strip_prefix("mod "))
            })
            .filter_map(|line| line.strip_suffix(';'))
            .map(str::to_owned)
            .collect();
        let on_disk: BTreeSet<String> =
            std::fs::read_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("src/panels"))
                .expect("src/panels")
                .map(|entry| entry.expect("directory entry").path())
                .filter(|path| path.extension().is_some_and(|extension| extension == "rs"))
                .filter_map(|path| Some(path.file_stem()?.to_str()?.to_owned()))
                .collect();

        assert_eq!(
            on_disk, declared,
            "every src/panels/*.rs needs a `mod` line, and vice versa"
        );
    }

    #[test]
    fn every_builtin_panel_is_collected_once() {
        let catalog = catalog();
        assert_eq!(catalog.len(), 11);

        let mut kinds: Vec<PanelId> = catalog.kinds().collect();
        kinds.sort_unstable();
        let collected = kinds.len();
        kinds.dedup();
        assert_eq!(
            kinds.len(),
            collected,
            "two panel modules submitted the same PanelId"
        );
    }

    #[test]
    fn the_collection_is_sorted_by_id() {
        let kinds: Vec<PanelId> = catalog().kinds().collect();
        let mut sorted = kinds.clone();
        sorted.sort_unstable();
        assert_eq!(
            kinds, sorted,
            "link order is unspecified; the catalog must sort"
        );
    }
}
