//! Editor view of the file families declared by `kairos_file_family`.
//!
//! A family's id, extensions, icon, search aliases, delete/open policy,
//! role, optional project-asset type and Create entries are all declared
//! together with the type in `#[file_family]`. The link-section table is the
//! only source of truth; [`FileTypeRegistry::builtin`] collects and sorts it.
//! There is no second per-type table.
//!
//! Two tables, on purpose:
//!
//! * [`FileType`] is keyed by extension: one file's family decides its row
//!   suffix and icon, whether it hides, and whether it moves with a sidecar.
//! * [`CreateEntry`] is keyed by *intent*: the "Create" menu is a list of things
//!   a user makes ("Folder", "Document > Markdown"), which is not the same axis
//!   as the file format. A creatable entry names the extension it produces, so
//!   the created row's display still comes from [`FileType`]. Create entries
//!   are optional; a family may have none.
//!
//! A family declaration and a `ProjectAssetType` are different facts. The
//! file-family id and the durable asset-type id are not interchangeable: the
//! `.mesh` family is `mesh_asset` while its project asset type is `mesh`, and
//! `.glb` is a source family with no project asset type at all. When a
//! `project_asset` family uses the same id for both, its `asset_type` may be
//! omitted; the declaration macro fills it from the family id.

use std::fmt;
use std::sync::OnceLock;

use kairos_file_family::{
    CreateEntry, CreateKind, FileFamilyDef, FileFamilyRole, OpenDefault, OpenIntent,
};

/// One family of project files, keyed by extension.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FileType {
    /// Stable id: what a future open/edit handler switches on ("texture",
    /// "material", ...). The id is not a suffix: a family can own several
    /// extensions, and the row shows each file's own extension.
    pub id: &'static str,
    /// Every extension this family answers to, lower case.
    pub extensions: &'static [&'static str],
    /// Additional, user-facing names accepted by the `t:` search filter.
    ///
    /// [`Self::id`] and the extensions already match. This is
    /// for names a user naturally types for a *group* of related families that
    /// the raw id hides: `audio_source` answers to `audio`, so `t:audio` finds
    /// `.audio` assets and `.ogg`/`.wav` source clips alike, just as `t:mesh`
    /// finds both `.glb` sources and native `.mesh` assets. Search-only: row
    /// suffixes and icons stay the file's and family's own.
    pub search_aliases: &'static [&'static str],
    /// Row icon file name inside the skin's type-icon root, e.g. `texture.png`.
    ///
    /// The table never spells a full path: the root is appearance and lives in
    /// the panel skin (`ProjectStyle::type_icon_root`), so the dark and light
    /// skins can point at different folders without a second table. Empty means
    /// "the generic file icon": a family whose artwork has not been committed
    /// yet still draws.
    pub icon: &'static str,
    /// The durable project-asset type this family carries, when it is a
    /// `project_asset` family. Search uses it together with the family id,
    /// extensions and aliases so `t:` asks the same question on project files
    /// and on Asset Library entries.
    pub asset_type: Option<&'static str>,
    /// A sidecar of another file (`.meta`): kept out of the tree unless hidden
    /// files are shown, and moved/renamed/deleted with its owner.
    pub companion: bool,
    /// The row icon is the file's own content, decoded by the host, instead of
    /// the family's [`Self::icon`]. True for textures: an asset browser that
    /// shows a generic glyph for every image tells the user nothing, while the
    /// image itself is the one useful preview a tree row can carry.
    pub thumbnail: bool,
    /// Whether deleting this family asks for confirmation first (D5). Only an
    /// explicit false turns the dialog off; see [`FileTypeRegistry::delete_confirm`].
    pub delete_confirm: bool,
    /// What opens this family when the user has no override (M5).
    ///
    /// The policy is type data, not user settings: `Sniffed` means "the
    /// default detected script editor" (the user's chosen one, else the first
    /// detected script editor) and falls back when none is installed; `System`
    /// means the OS association or the editor's chooser; `Internal` reserves
    /// the editor's own view for a type task that has not landed yet.
    pub open: OpenDefault,
    /// Whether the host opens this family as a document or imports it into
    /// the editor it resolved to.
    ///
    /// Source families are importer inputs by definition: their bytes are not
    /// a document the target application can load as its own format. This is
    /// derived from the family's role, not another per-extension table.
    pub open_intent: OpenIntent,
}

impl FileType {
    fn matches(&self, extension: &str) -> bool {
        self.extensions
            .iter()
            .any(|known| known.eq_ignore_ascii_case(extension))
    }
}

/// The project's file-type table plus its create entries.
///
/// Cheap to copy (two static slices), so [`ProjectState`](super::ProjectState)
/// owns one by value and every pure function takes it by reference.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FileTypeRegistry {
    types: &'static [FileType],
    create: &'static [CreateEntry],
}

impl Default for FileTypeRegistry {
    fn default() -> Self {
        Self::builtin()
    }
}

impl FileTypeRegistry {
    /// The table this build ships: every collected file-family declaration.
    ///
    /// The declaration order is link order, so the collected definitions are
    /// sorted by id; tests and UI order must not depend on object-file layout.
    pub fn builtin() -> Self {
        static BUILTIN: OnceLock<FileTypeRegistry> = OnceLock::new();
        *BUILTIN.get_or_init(collect_builtin)
    }

    /// A registry from explicit tables: the M5 acceptance test registers a fake
    /// type this way and asserts no panel or tree code had to change.
    pub const fn new(types: &'static [FileType], create: &'static [CreateEntry]) -> Self {
        Self { types, create }
    }

    pub fn types(&self) -> impl Iterator<Item = &FileType> + '_ {
        self.types.iter()
    }

    /// The family a file name belongs to, if any.
    ///
    /// Matching is case-insensitive (a project moved between platforms must keep
    /// one meaning) and the **longest registered extension wins**, so a future
    /// [`tar.gz`] family beats a [`gz`] one. A leading dot is part of the name,
    /// not an extension: [`.gitignore`] has no family (the same rule the row
    /// suffix uses).
    pub fn lookup(&self, name: &str) -> Option<&FileType> {
        // Every dot starts one candidate suffix; the leftmost dot gives the
        // longest extension, which is what "longest wins" means.
        let bytes = name.as_bytes();
        for (index, byte) in bytes.iter().enumerate() {
            if *byte != b'.' || index == 0 || index + 1 >= bytes.len() {
                continue;
            }
            let suffix = &name[index + 1..];
            if let Some(found) = self.types.iter().find(|kind| kind.matches(suffix)) {
                return Some(found);
            }
        }
        None
    }

    /// The row icon file name for a file, or [`None`] for the panel's generic
    /// file icon. The caller joins it with its skin's type-icon root.
    pub fn icon(&self, name: &str) -> Option<&'static str> {
        self.lookup(name)
            .map(|kind| kind.icon)
            .filter(|icon| !icon.is_empty())
    }

    /// Whether the row icon for a file is its own decoded content rather than
    /// the family icon (textures today). The host's thumbnail cache answers the
    /// actual image; this is only the routing rule.
    pub fn thumbnail(&self, name: &str) -> bool {
        self.lookup(name).is_some_and(|kind| kind.thumbnail)
    }

    /// Whether the name is a sidecar of another file.
    pub fn is_companion(&self, name: &str) -> bool {
        self.lookup(name).is_some_and(|kind| kind.companion)
    }

    /// Whether deleting the file asks first. An unknown file type confirms: D5
    /// makes confirmation the default and only an explicit type rule relaxes it.
    pub fn delete_confirm(&self, name: &str) -> bool {
        self.lookup(name).is_none_or(|kind| kind.delete_confirm)
    }

    /// The extensions of companion sidecars ("meta"), in table order.
    ///
    /// The create/rename/move executor uses this to carry a file's sidecars with
    /// it (G2/G3): the rule is the type table's, so a future `.uid` sidecar is one
    /// row here and no host code changes.
    pub fn companion_extensions(&self) -> impl Iterator<Item = &'static str> + '_ {
        self.types
            .iter()
            .filter(|kind| kind.companion)
            .flat_map(|kind| kind.extensions.iter().copied())
    }

    /// Is [`name`] shown by default?
    pub fn is_hidden(&self, name: &str) -> bool {
        name.starts_with('.') || self.is_companion(name)
    }

    /// The "Create" menu, in display order.
    pub fn create_entries(&self) -> &'static [CreateEntry] {
        self.create
    }
}

impl fmt::Display for FileTypeRegistry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} file types, {} create entries",
            self.types.len(),
            self.create.len()
        )
    }
}

/// The extension of a file name, or [`None`] when it has none.
///
/// The single definition of "extension" for the whole project slice: a leading
/// dot is part of the name ([`.gitignore`]) and the text after the last dot must
/// be non-empty for the stem to be non-empty.
pub fn extension(name: &str) -> Option<&str> {
    let (stem, extension) = name.rsplit_once('.')?;
    if stem.is_empty() || extension.is_empty() {
        return None;
    }
    Some(extension)
}

const SYSTEM_CREATE_ENTRIES: &[CreateEntry] = &[CreateEntry {
    menu: &[],
    label: "Folder",
    default_stem: "New Folder",
    target: CreateKind::Folder,
}];

fn file_type_from(def: &FileFamilyDef) -> FileType {
    FileType {
        id: def.id,
        extensions: def.extensions,
        search_aliases: def.search_aliases,
        icon: def.icon,
        asset_type: def.asset_type,
        companion: def.role == FileFamilyRole::Companion,
        thumbnail: def.thumbnail,
        delete_confirm: def.delete_confirm,
        open: def.open,
        open_intent: match def.role {
            FileFamilyRole::Source => OpenIntent::Import,
            _ => OpenIntent::Open,
        },
    }
}

fn collect_builtin() -> FileTypeRegistry {
    let mut defs: Vec<FileFamilyDef> = kairos_file_family::declared().copied().collect();
    defs.sort_by(|left, right| left.id.cmp(right.id));
    debug_assert!(
        defs.windows(2).all(|pair| pair[0].id != pair[1].id),
        "two file-family declarations submitted the same id"
    );

    let mut types: Vec<FileType> = Vec::with_capacity(defs.len());
    let mut create: Vec<CreateEntry> = SYSTEM_CREATE_ENTRIES.to_vec();
    for def in &defs {
        types.push(file_type_from(def));
        create.extend_from_slice(def.create);
    }

    // The registry stays Copy (two static slices) once it has been collected;
    // the one-time allocation lives for the process, like `PanelCatalog`'s.
    let types: &'static [FileType] = Vec::leak(types);
    let create: &'static [CreateEntry] = Vec::leak(create);
    FileTypeRegistry::new(types, create)
}

#[cfg(test)]
mod tests {
    use kairos_file_family::OpenFallback;

    use super::*;

    fn builtin() -> FileTypeRegistry {
        FileTypeRegistry::builtin()
    }

    #[test]
    fn extensions_match_case_insensitively() {
        let registry = builtin();
        assert_eq!(
            registry.lookup("Suzanne.PNG").map(|kind| kind.id),
            Some("texture")
        );
        assert_eq!(
            registry.lookup("readme.MD").map(|kind| kind.id),
            Some("document")
        );
        assert_eq!(
            registry.lookup("shader.WGSL").map(|kind| kind.id),
            Some("shader")
        );
    }

    #[test]
    fn source_families_are_imports_not_documents() {
        let registry = builtin();
        assert_eq!(
            registry
                .lookup("Suzanne.glb")
                .map(|family| family.open_intent),
            Some(OpenIntent::Import),
            "a source family is consumed by an importer"
        );
        for name in ["Suzanne.png", "main.rs", "material.mat", "readme.md"] {
            assert_eq!(
                registry.lookup(name).map(|family| family.open_intent),
                Some(OpenIntent::Open),
                "{name} is a document/asset, not an importer source"
            );
        }
    }

    #[test]
    fn mesh_assets_are_a_file_family_of_their_own() {
        let registry = builtin();
        assert_eq!(
            registry.lookup("Ball.Sphere.mesh").map(|kind| kind.id),
            Some("mesh_asset")
        );
        assert_eq!(registry.icon("Ball.Sphere.mesh"), Some("mesh_asset.png"));
        // The .glb source is its own family, with the model row icon.
        assert_eq!(
            registry.lookup("Ball.glb").map(|kind| kind.id),
            Some("model")
        );
        assert_eq!(registry.icon("Ball.glb"), Some("model.png"));
    }

    #[test]
    fn one_family_answers_to_several_extensions() {
        let registry = builtin();
        for name in ["score.ogg", "sine.wav"] {
            assert_eq!(
                registry.lookup(name).map(|kind| kind.id),
                Some("audio_source"),
                "{name}"
            );
        }
        for name in ["Inter-Regular.otf", "SmileySans.ttf"] {
            assert_eq!(
                registry.lookup(name).map(|kind| kind.id),
                Some("font"),
                "{name}"
            );
        }
    }

    /// An `.audio` asset file and an `.ogg`/`.wav` source file are different
    /// families: they must not look like the same kind of row.
    #[test]
    fn audio_asset_files_and_audio_sources_have_distinct_icons() {
        let registry = builtin();
        assert_eq!(
            registry.lookup("blip.audio").map(|kind| kind.id),
            Some("audio")
        );
        assert_eq!(registry.icon("blip.audio"), Some("audio.png"));
        assert_eq!(
            registry.lookup("score.ogg").map(|kind| kind.id),
            Some("audio_source")
        );
        assert_eq!(registry.icon("score.ogg"), Some("audio_source.png"));
        assert_ne!(
            registry.icon("blip.audio"),
            registry.icon("score.ogg"),
            "the audio asset and its source file need two different icons"
        );
    }

    /// Search aliases are a separate, user-facing grouping layer: the two audio
    /// families share `audio`, and the native mesh asset shares `mesh` with the
    /// `.glb` source family. They must not change display labels or icons.
    #[test]
    fn audio_and_mesh_families_share_user_facing_search_aliases() {
        let registry = builtin();
        let by_id = |id: &str| {
            registry
                .types()
                .find(|kind| kind.id == id)
                .unwrap_or_else(|| panic!("missing family {id}"))
        };
        assert_eq!(by_id("audio_source").search_aliases, &["audio"]);
        assert_eq!(by_id("mesh_asset").search_aliases, &["mesh"]);
        assert!(by_id("audio").search_aliases.is_empty());
        assert_eq!(by_id("model").search_aliases, &["mesh"]);

        // The alias is search-only: the audio pair still has two labels/icons.
        assert_eq!(registry.icon("blip.audio"), Some("audio.png"));
        assert_eq!(registry.icon("score.ogg"), Some("audio_source.png"));
    }

    /// TOML is a first-class family again: the old editor's TOML assets had
    /// their own icon and the new Project panel must show one too. The icon is
    /// the old engine's gear-and-page artwork, stored at 64² with the other
    /// type icons.
    #[test]
    fn toml_files_are_a_first_class_family_with_their_old_engine_icon() {
        let registry = builtin();
        assert_eq!(
            registry.lookup("Cargo.toml").map(|kind| kind.id),
            Some("toml")
        );
        assert_eq!(
            registry.lookup("deny.TOML").map(|kind| kind.id),
            Some("toml")
        );
        assert_eq!(registry.icon("Cargo.toml"), Some("toml.png"));
        assert!(!registry.thumbnail("Cargo.toml"));
        assert!(!registry.is_companion("Cargo.toml"));
        assert!(
            registry.delete_confirm("Cargo.toml"),
            "an unknown-looking config still asks before deletion"
        );
    }

    /// "Longest registered extension wins": a fake tar.gz family beats gz, which
    /// is what lets a format request a compound extension later without touching
    /// the lookup.
    #[test]
    fn the_longest_registered_extension_wins() {
        static FAKE: [FileType; 2] = [
            FileType {
                id: "archive",
                extensions: &["gz"],
                search_aliases: &[],
                icon: "",
                asset_type: None,
                companion: false,
                thumbnail: false,
                delete_confirm: true,
                open: OpenDefault::System(OpenFallback::SystemDefault),
                open_intent: OpenIntent::Open,
            },
            FileType {
                id: "bundle",
                extensions: &["tar.gz"],
                search_aliases: &[],
                icon: "",
                asset_type: None,
                companion: false,
                thumbnail: false,
                delete_confirm: true,
                open: OpenDefault::System(OpenFallback::SystemDefault),
                open_intent: OpenIntent::Open,
            },
        ];
        static NONE: [CreateEntry; 0] = [];
        let registry = FileTypeRegistry::new(&FAKE, &NONE);
        assert_eq!(
            registry.lookup("bundle.tar.gz").map(|kind| kind.id),
            Some("bundle")
        );
        assert_eq!(
            registry.lookup("plain.gz").map(|kind| kind.id),
            Some("archive")
        );
    }

    #[test]
    fn a_leading_dot_is_part_of_the_name() {
        assert_eq!(extension(".gitignore"), None);
        assert_eq!(extension("archive.tar.gz"), Some("gz"));
        assert_eq!(extension("no-extension"), None);
        assert_eq!(extension("trailing."), None);
        assert_eq!(builtin().lookup(".gitignore"), None);
    }

    #[test]
    fn companions_are_recognised_and_hidden() {
        let registry = builtin();
        assert!(registry.is_companion("Suzanne.glb.meta"));
        assert!(registry.is_companion("material.mat.meta"));
        assert!(!registry.is_companion("material.mat"));
        assert!(registry.is_hidden(".git"));
        assert!(registry.is_hidden("Suzanne.glb.meta"));
        assert!(!registry.is_hidden("Suzanne.glb"));
    }

    #[test]
    fn unknown_files_fall_back_to_the_generic_row() {
        let registry = builtin();
        assert_eq!(registry.lookup("notes.xyz"), None);
        assert_eq!(registry.icon("notes.xyz"), None);
        assert!(
            registry.delete_confirm("notes.xyz"),
            "D5: an unknown type confirms by default"
        );
    }

    /// The table names files, not paths: the skin owns the folder (dark and
    /// light type icons live in different directories).
    #[test]
    fn icons_are_file_names_resolved_by_the_skin() {
        let registry = builtin();
        for kind in registry.types().filter(|kind| !kind.icon.is_empty()) {
            assert!(
                !kind.icon.contains('/'),
                "{} icon {} must be a file name, not a path",
                kind.id,
                kind.icon
            );
            assert!(kind.icon.ends_with(".png"), "{} icon", kind.id);
        }
        assert_eq!(registry.icon("Suzanne.png"), Some("texture.png"));
        assert_eq!(
            registry.icon("Suzanne.glb.meta"),
            None,
            "companions draw no icon"
        );
    }

    /// Textures draw their own content; every other family keeps its glyph (and
    /// an unknown file is not a texture just because it might be an image).
    #[test]
    fn only_the_texture_family_draws_its_own_thumbnail() {
        let registry = builtin();
        assert!(registry.thumbnail("Suzanne.png"));
        assert!(registry.thumbnail("UPPER.PNG"));
        assert!(!registry.thumbnail("Suzanne.glb"));
        assert!(!registry.thumbnail("readme.md"));
        assert!(
            !registry.thumbnail("notes.xyz"),
            "an unknown extension has no thumbnail to decode"
        );
        assert!(
            !registry.thumbnail("Suzanne.png.meta"),
            "a sidecar of a texture is a text file, not an image"
        );
    }

    #[test]
    fn the_create_menu_is_folder_then_the_markdown_template() {
        let registry = builtin();
        let entries = registry.create_entries();
        assert_eq!(entries.len(), 2);

        assert_eq!(entries[0].label, "Folder");
        assert!(
            entries[0].menu.is_empty(),
            "the folder sits directly under Create"
        );
        assert_eq!(entries[0].target, CreateKind::Folder);
        assert_eq!(entries[0].default_stem, "New Folder");

        assert_eq!(entries[1].menu, ["Document"]);
        assert_eq!(entries[1].label, "Markdown");
        assert_eq!(
            entries[1].target,
            CreateKind::File {
                extension: "md",
                contents: "# "
            }
        );
        assert_eq!(
            registry.lookup("New Document.md").map(|kind| kind.id),
            Some("document"),
            "the created file's row display comes back from the type table"
        );
    }

    #[test]
    fn a_fake_registry_serves_the_same_questions() {
        static FAKE: [FileType; 1] = [FileType {
            id: "fake",
            extensions: &["foo"],
            search_aliases: &[],
            icon: "",
            asset_type: None,
            companion: false,
            thumbnail: false,
            delete_confirm: false,
            open: OpenDefault::System(OpenFallback::SystemDefault),
            open_intent: OpenIntent::Open,
        }];
        static CREATE: [CreateEntry; 1] = [CreateEntry {
            menu: &["Test"],
            label: "Fake",
            default_stem: "New Fake",
            target: CreateKind::File {
                extension: "foo",
                contents: "",
            },
        }];
        let registry = FileTypeRegistry::new(&FAKE, &CREATE);
        assert_eq!(
            registry.lookup("thing.foo").map(|kind| kind.id),
            Some("fake")
        );
        assert!(
            !registry.delete_confirm("thing.foo"),
            "the type turned confirmation off"
        );
        assert_eq!(registry.create_entries(), CREATE.as_slice());
    }

    #[test]
    fn every_declared_file_family_reaches_the_builtin_view() {
        let registry = builtin();
        let declared: Vec<_> = kairos_file_family::declared().copied().collect();
        assert!(
            !declared.is_empty(),
            "the runtime families must be linked in"
        );
        assert_eq!(
            registry.types().count(),
            declared.len(),
            "every declaration appears once and no row is hand-written"
        );
        for def in &declared {
            let probe = format!("probe.{}", def.extensions[0]);
            let row = registry
                .lookup(&probe)
                .unwrap_or_else(|| panic!("declared family {} has no editor row", def.id));
            assert_eq!(row.id, def.id);
            assert_eq!(row.extensions, def.extensions);
            assert_eq!(row.search_aliases, def.search_aliases);
            assert_eq!(row.asset_type, def.asset_type);
            assert_eq!(row.icon, def.icon);
            assert_eq!(row.companion, def.role == FileFamilyRole::Companion);
            assert_eq!(row.thumbnail, def.thumbnail);
            assert_eq!(row.delete_confirm, def.delete_confirm);
            assert_eq!(row.open, def.open);
        }
    }

    #[test]
    fn the_empty_document_families_are_declared_too() {
        let registry = builtin();
        for (id, extension) in [
            ("document", "md"),
            ("script", "rs"),
            ("toml", "toml"),
            ("companion", "meta"),
        ] {
            assert!(
                registry.types().any(|kind| kind.id == id),
                "the empty family {id} is missing"
            );
            assert_eq!(
                registry
                    .lookup(&format!("probe.{extension}"))
                    .map(|kind| kind.id),
                Some(id)
            );
        }
        assert!(registry.is_companion("thing.meta"));
        assert!(registry.is_hidden("thing.meta"));
    }

    #[test]
    fn a_file_family_id_and_a_project_asset_type_id_are_not_the_same_field() {
        let declared: Vec<_> = kairos_file_family::declared().copied().collect();
        let family = |id: &str| {
            *declared
                .iter()
                .find(|def| def.id == id)
                .unwrap_or_else(|| panic!("missing declared family {id}"))
        };
        assert_eq!(family("mesh_asset").asset_type, Some("mesh"));
        assert_eq!(family("model").role, FileFamilyRole::Source);
        assert_eq!(family("model").asset_type, None);
        assert_eq!(family("texture").asset_type, Some("texture"));
        assert_eq!(family("audio_source").asset_type, Some("audio_source"));
        assert_eq!(family("document").role, FileFamilyRole::Document);
        assert_eq!(family("document").asset_type, None);
        assert_eq!(family("companion").role, FileFamilyRole::Companion);
        assert_eq!(family("companion").asset_type, None);
    }

    #[test]
    fn declared_extensions_do_not_overlap() {
        let mut seen = std::collections::BTreeSet::new();
        for def in kairos_file_family::declared() {
            for extension in def.extensions {
                assert!(
                    seen.insert(*extension),
                    "extension {extension} is claimed by more than one family"
                );
            }
        }
    }
}
