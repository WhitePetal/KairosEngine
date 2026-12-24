//! The TOML document content asset.
//!
//! The content model and loader have not landed yet: this is the placeholder
//! `Asset` for the `toml` file family (`.toml`). Its *type* is the asset
//! identity; it is not a durable `ProjectAssetType` yet (no GUID/`AssetRef`).

use kairos_asset::{Asset, VisitAssetDependencies};

/// A TOML document. Empty until its content model and loader exist.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TomlDocument;

impl VisitAssetDependencies for TomlDocument {}

#[kairos_file_family::file_family(
    id = "toml",
    extensions = ["toml"],
    search_aliases = [],
    icon = "toml.png",
    thumbnail = false,
    delete_confirm = true,
    open = sniffed(ScriptEditor, ask),
    create = &[],
    role = document
)]
impl Asset for TomlDocument {}
