//! The Rust script content asset.
//!
//! The content model and loader have not landed yet: this is the placeholder
//! `Asset` for the `script` file family (`.rs`). Its *type* is the asset
//! identity; it is not a durable `ProjectAssetType` yet (no GUID/`AssetRef`).

use kairos_asset::{Asset, VisitAssetDependencies};

/// A Rust script. Empty until its content model and loader exist.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ScriptDocument;

impl VisitAssetDependencies for ScriptDocument {}

#[kairos_file_family::file_family(
    id = "script",
    extensions = ["rs"],
    search_aliases = [],
    icon = "script.png",
    thumbnail = false,
    delete_confirm = true,
    open = sniffed(ScriptEditor, ask),
    create = &[],
    role = document
)]
impl Asset for ScriptDocument {}
