//! The Markdown document content asset.
//!
//! The content model and loader have not landed yet: this is the placeholder
//! `Asset` for the `document` file family (`.md`). Its *type* is the asset
//! identity; it is not a durable `ProjectAssetType` yet (no GUID/`AssetRef`).
//! Editor and runtime code can already name this type, and its file-family
//! declaration lives here rather than in an editor-owned table.

use kairos_asset::{Asset, VisitAssetDependencies};
use kairos_file_family::{CreateEntry, CreateKind};

/// A Markdown document. Empty until its content model and loader exist.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct MarkdownDocument;

impl VisitAssetDependencies for MarkdownDocument {}

#[kairos_file_family::file_family(
    id = "document",
    extensions = ["md"],
    search_aliases = [],
    icon = "document.png",
    thumbnail = false,
    delete_confirm = true,
    open = sniffed(ScriptEditor, ask),
    create = &[CreateEntry {
        menu: &["Document"],
        label: "Markdown",
        default_stem: "New Document",
        target: CreateKind::File {
            extension: "md",
            contents: "# ",
        },
    }],
    role = document
)]
impl Asset for MarkdownDocument {}
