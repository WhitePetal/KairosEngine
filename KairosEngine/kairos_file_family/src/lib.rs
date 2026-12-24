//! File-family declarations: the single place every file-facing type says what
//! files it owns.
//!
//! A file family is not the same thing as an asset type. The mesh asset type
//! is `mesh` while its canonical file family is `mesh_asset` (`.mesh`), and a
//! `.glb` is a source file family with no project asset type at all. A runtime
//! asset type may also appear as more than one file family, and several
//! internal `Asset` values have no file family at all. The declaration below
//! records what is needed to tell those apart; display and open policy stay in
//! the editor.
//!
//! The declaration is deliberately a trait: `kairos_asset::Asset` requires it,
//! so a runtime asset type cannot exist without declaring at least the explicit
//! "internal, not a file family" choice. The macro is the only supported way to
//! implement it.
//!
//! Every non-internal declaration is submitted to the link-section table; the
//! editor collects those entries once to build its file-type view.
//! A `project_asset` declaration's optional `asset_type` also generates the
//! type's `ProjectAssetType` impl. It defaults to `id`; spell it only when the
//! family id and the durable type id differ (`.mesh` is `mesh_asset` -> `mesh`).

use std::fmt;

pub use kairos_file_family_macros::file_family;

/// How a declared file family participates in the engine.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileFamilyRole {
    /// A durable project asset type: files in this family can carry an asset
    /// identity and references.
    ProjectAsset,
    /// A document or source-code file whose content behaviour is not (yet)
    /// modelled as a project asset.
    Document,
    /// A source file an importer reads; it is not itself a project asset.
    Source,
    /// A sidecar owned by another file (`.meta`): hidden by default and kept
    /// with its owner.
    Companion,
}

impl fmt::Display for FileFamilyRole {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::ProjectAsset => "project_asset",
            Self::Document => "document",
            Self::Source => "source",
            Self::Companion => "companion",
        })
    }
}

/// Which detected-application group a file family follows when the user has
/// not chosen an override.
///
/// The group is declared in the same `#[file_family(...)]` attribute as the
/// type's extensions and icon, so a file type cannot silently miss a group
/// entry: a new `Image Editor` variant is picked up by the editor's
/// `EnumIter`-driven sections and Open With menus at once.
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, strum::EnumIter, strum::Display,
)]
pub enum DetectedAppKind {
    /// A code editor for source and text families.
    #[strum(to_string = "Script Editor")]
    ScriptEditor,
    /// A 3D content editor for art families (Blender, 3ds Max, Maya).
    #[strum(to_string = "3D Editor")]
    ArtEditor,
    /// A 2D image editor for painting and texture families (Krita).
    #[strum(to_string = "Image Editor")]
    ImageEditor,
    /// An audio editor for source and asset families (Audacity).
    #[strum(to_string = "Audio Editor")]
    AudioEditor,
}

impl DetectedAppKind {
    /// Stable key used only by the user settings DTO.
    ///
    /// Derived from the variant name rather than a hand-written table, so a
    /// newly added kind participates in settings round-trips without another
    /// match arm. The Debug name is not a display string; [`Display`] carries
    /// the UI label.
    pub fn settings_key(self) -> String {
        let mut key = String::new();
        for (index, character) in format!("{self:?}").chars().enumerate() {
            if character.is_ascii_uppercase() {
                if index > 0 {
                    key.push('_');
                }
                key.push(character.to_ascii_lowercase());
            } else {
                key.push(character);
            }
        }
        key
    }
}

/// The default opening policy of a file family.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OpenDefault {
    /// Use the default detected editor for `kind` (the user's choice, else
    /// the first detected one); `OpenFallback` answers when none is installed.
    ///
    /// The kind is part of the family's own `#[file_family]` declaration
    /// (`open = sniffed(ImageEditor, system_default)`), not a lookup table in
    /// the launcher. A new editor group therefore cannot forget an extension
    /// map: the type declaration is the map.
    Sniffed {
        kind: DetectedAppKind,
        fallback: OpenFallback,
    },
    /// The OS association, or the editor's own chooser.
    System(OpenFallback),
    /// An editor-internal view (Inspector/Preview), added per type task.
    Internal(InternalOpen),
}

/// How a file is handed to the program its [`OpenDefault`] resolves to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OpenIntent {
    /// Open the file as a document of the program (the ordinary path).
    Open,
    /// Import the file into a fresh document/scene.
    ///
    /// This is the meaning a source file already has in its
    /// [`FileFamilyRole::Source`] declaration: an importer reads it, so an
    /// editor's document loader must not mistake it for a native document
    /// (Blender treats a `.glb` as a `.blend` when it is passed as one).
    Import,
}

/// What a `Sniffed`/`System` family does when no program is available.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OpenFallback {
    /// Open with the OS association.
    SystemDefault,
    /// Show the editor's "open with" chooser.
    Ask,
}

/// Which editor-internal view opens a family.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InternalOpen {
    Inspector,
    Preview,
}

/// What a create action makes.
///
/// The template text rides in the request because the created file's first
/// bytes are part of what the user asked for, not something the executor
/// invents.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CreateKind {
    /// A directory in the parent directory.
    Folder,
    /// One file with the given initial text. The extension is the template's,
    /// so the created row's display comes back from the family table.
    File {
        extension: &'static str,
        contents: &'static str,
    },
}

/// One entry of the Project panel's "Create" menu.
///
/// `menu` is the display path under "Create": empty draws the entry directly
/// below it ("Create > Folder"), a path draws nested submenus
/// ("Create > Document > Markdown"). Create entries are optional, and a family
/// may declare more than one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CreateEntry {
    pub menu: &'static [&'static str],
    pub label: &'static str,
    /// Initial name for the new entry; the panel starts an inline rename on it.
    pub default_stem: &'static str,
    pub target: CreateKind,
}

/// One declared file family.
///
/// `id` is the editor-facing family id (the key settings, search and open
/// policy use); it is deliberately separate from [`Self::asset_type`], which
/// is the durable project-asset type recorded in `.meta`. They differ for
/// `.mesh`: the family is `mesh_asset`, the project asset type is `mesh`.
/// A `project_asset` declaration may omit `asset_type` when its type id is
/// the family id; the macro fills that from `id` rather than storing a second
/// literal that can drift.
///
/// The display and workflow fields live here too, in the same declaration:
/// there is no second table keyed by id. A family that needs a different icon
/// or a Create entry declares it where the family is declared.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FileFamilyDef {
    /// Stable id of the file family.
    pub id: &'static str,
    /// Every extension this family answers to, lower case and without a dot.
    pub extensions: &'static [&'static str],
    /// Additional, user-facing names accepted by the `t:` search filter.
    pub search_aliases: &'static [&'static str],
    /// Row icon file name inside the skin's type-icon root; empty means the
    /// generic file icon.
    pub icon: &'static str,
    /// Draw the file's own decoded content (a thumbnail) instead of `icon`.
    pub thumbnail: bool,
    /// Whether deleting a file of this family asks for confirmation first.
    pub delete_confirm: bool,
    /// What opens this family when the user has no override.
    pub open: OpenDefault,
    /// The Create-menu entries for this family, in menu order.
    pub create: &'static [CreateEntry],
    /// What kind of thing this file family is.
    pub role: FileFamilyRole,
    /// The durable project-asset type this family carries, when it is one.
    /// The declaration macro also uses this literal for the type's
    /// `ProjectAssetType::PROJECT_ASSET_TYPE`.
    pub asset_type: Option<&'static str>,
}

#[doc(hidden)]
pub mod __sealed {
    /// The seal behind the declaration macro.
    ///
    /// The macro expands in the crates that declare assets, so this module has
    /// to stay reachable from them: unlike the editor's crate-private panel
    /// seal, it is a `#[doc(hidden)]` convention rather than an access
    /// barrier. The compiler note on the missing impl points back to the
    /// attribute.
    #[diagnostic::on_unimplemented(
        message = "`{Self}` is not declared with the `#[file_family]` attribute",
        label = "`#[file_family]` also generates the seal this impl is missing",
        note = "remove the manual `impl Sealed`; put `#[file_family(...)]` on `impl FileFamily for {Self}` or `impl Asset for {Self}` (`#[file_family(internal)]` for a runtime-only asset)"
    )]
    pub trait Sealed {}
}

/// A type that declares the file families it appears as.
///
/// Every `Asset` implements this trait. `FAMILIES` is empty for a runtime
/// value that is not a file family (a loaded folder, an edit buffer, and so
/// on); the `internal` declaration exists so that even that answer is explicit.
#[diagnostic::on_unimplemented(
    message = "`{Self}` has no `#[file_family]` declaration",
    label = "declare this type with `#[file_family(...)]`",
    note = "put `#[file_family(...)]` on `impl FileFamily for {Self}` or `impl Asset for {Self}`; use `#[file_family(internal)]` for a runtime-only asset"
)]
pub trait FileFamily: __sealed::Sealed + 'static {
    /// Every file family this type declares.
    const FAMILIES: &'static [FileFamilyDef];
}

// `()` is the meta format's "no loader / no processor" placeholder. It cannot
// be annotated with an attribute (the orphan rules put the impl here), so its
// internal declaration lives in the trait's own crate.
impl __sealed::Sealed for () {}
impl FileFamily for () {
    const FAMILIES: &'static [FileFamilyDef] = &[];
}

inventory::collect!(FileFamilyDef);

/// Every declaration submitted by the linked crates.
///
/// Link order is not declaration order; callers that display or compare lists
/// must sort by [`FileFamilyDef::id`].
pub fn declared() -> impl Iterator<Item = &'static FileFamilyDef> {
    inventory::iter::<FileFamilyDef>.into_iter()
}

/// Paths the declaration macro expands to. Not part of the public API.
#[doc(hidden)]
pub mod __macro {
    pub use crate::{
        CreateEntry, CreateKind, DetectedAppKind, FileFamily, FileFamilyDef, FileFamilyRole,
        InternalOpen, OpenDefault, OpenFallback,
    };
    pub use inventory;
}
