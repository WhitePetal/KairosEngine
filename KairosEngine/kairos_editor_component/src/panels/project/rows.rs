//! Pure projection from project state to the tree widget's rows.
//!
//! Nothing here touches egui, so the panel's mapping is unit-testable without a
//! context. Three pieces:
//!
//! * [`ProjectRows`] is the panel's visible-row cache: the result of
//!   `ProjectTree::visible_rows` plus the key it was built for. The cache lives in
//!   the panel, not in core (M2 定稿 N2): M6 adds the search query to the same key,
//!   and the query is panel view state, so core could not serve it.
//! * [`row`] maps one node to a [`TreeRow`]: label, kind, icon, suffix, selection
//!   and the system-directory separator.
//! * [`row`] draws a texture from the texture itself (the host's thumbnail
//!   cache); every other family uses the skin's type icon.
//! * [`display_name`] is what the row shows (and what the rename editor edits):
//!   the extension is not part of a file's name there, it is the right-aligned
//!   [`suffix`] column, so renaming cannot silently change a file's type.
//! * [`suffix`] is the file's own extension, read from its name. A family can
//!   answer to several extensions (`.ogg` and `.wav`), so the family does not
//!   carry one shared row label: the row shows the extension the file has.

use std::collections::BTreeSet;

use kairos_editor_core::project::{
    FileTypeRegistry, LibraryHit, NodeId, ProjectTree, ProjectView, RelPath, TagIndex,
};
use kairos_editor_widgets::content_grid::ContentGridItem;
use kairos_editor_widgets::tree::{Expander, TreeRow};

/// Icon file paths for one skin, borrowed from the panel's style.
///
/// The generic three are fixed files; the type icons are resolved by the panel
/// from the skin's type-icon root plus the type table's file name (M3/T16), so
/// this struct carries the already-resolved paths keyed by type id.
#[derive(Clone, Copy)]
pub(crate) struct Icons<'a> {
    pub folder: &'a str,
    pub folder_open: &'a str,
    pub file: &'a str,
    pub types: &'a [(&'static str, &'a str)],
    /// The host's thumbnail cache, when there is one. A resolver rather than a
    /// handle: the panel passes its host call, the widget gets only the resulting
    /// texture id, and tests/headless embedders pass [`None`] to keep the type
    /// icon for textures.
    pub thumbnails: Option<&'a dyn Fn(&str, &str) -> Option<egui::TextureId>>,
}

impl<'a> Icons<'a> {
    /// The icon of a registered type family, if this skin has artwork for it.
    ///
    /// The returned path borrows the skin, not the temporary copy of `self`: the
    /// row tuple stores the resolved `&'a str`, so the lifetime has to come from
    /// the slice element rather than from the borrow of this struct.
    pub(crate) fn type_icon(&self, id: &str) -> Option<&'a str> {
        self.types
            .iter()
            .find(|(key, _)| *key == id)
            .map(|(_, path)| *path)
    }
}

/// The panel's visible-row cache.
///
/// The key is exactly what `ProjectTree::visible_rows` reads: the tree's content
/// revision (a rescan rebuilds the table even when nothing is visible changed),
/// `show_hidden`, and the expanded set. M6 appends the search query and scope.
#[derive(Default)]
pub(crate) struct ProjectRows {
    rows: Vec<NodeId>,
    revision: u64,
    show_hidden: bool,
    expanded: BTreeSet<RelPath>,
    /// Distinguishes "not built yet" from "built, currently empty": a tree with
    /// only the root has revision 0 and no rows, which must not look like a miss.
    built: bool,
}

impl ProjectRows {
    /// This frame's rows, rebuilt only when the key changed.
    pub(crate) fn update(
        &mut self,
        tree: &ProjectTree,
        view: &ProjectView,
        types: &FileTypeRegistry,
    ) -> &[NodeId] {
        let stale = !self.built
            || self.revision != tree.revision()
            || self.show_hidden != view.show_hidden
            || self.expanded != view.expanded;
        if stale {
            self.rows = tree.visible_rows(view, types);
            self.revision = tree.revision();
            self.show_hidden = view.show_hidden;
            self.expanded = view.expanded.clone();
            self.built = true;
        }
        &self.rows
    }
}

/// Widget props for one row, or `None` when the id is no longer in the tree.
#[cfg(test)]
pub(crate) fn row<'a>(
    tree: &'a ProjectTree,
    view: &ProjectView,
    types: &'a FileTypeRegistry,
    root: &'a str,
    icons: Icons<'a>,
    id: NodeId,
) -> Option<TreeRow<'a>> {
    row_with_tags(tree, view, types, root, icons, id, &TagIndex::default())
}

/// [`row`] with the file Tag index used for the optional hover detail.
#[cfg(test)]
pub(crate) fn row_with_tags<'a>(
    tree: &'a ProjectTree,
    view: &ProjectView,
    types: &'a FileTypeRegistry,
    root: &'a str,
    icons: Icons<'a>,
    id: NodeId,
    tags: &TagIndex,
) -> Option<TreeRow<'a>> {
    row_with_tags_and_library(tree, view, types, root, icons, id, tags, None)
}

/// [`row_with_tags`] plus the owning Library's display name. The Library is
/// shown in the hover tooltip of files (never folders), ahead of their Tags.
pub(crate) fn row_with_tags_and_library<'a>(
    tree: &'a ProjectTree,
    view: &ProjectView,
    types: &'a FileTypeRegistry,
    root: &'a str,
    icons: Icons<'a>,
    id: NodeId,
    tags: &TagIndex,
    library: Option<&str>,
) -> Option<TreeRow<'a>> {
    let node = tree.node(id)?;
    let path = &node.path;
    let name = node.name();
    let is_folder = node.is_folder();
    let expanded = view.expanded.contains(path);
    let folder_icon = if expanded {
        icons.folder_open
    } else {
        icons.folder
    };
    let (icon, thumbnail) = node_icon(types, icons, root, path, name, is_folder, folder_icon);
    Some(TreeRow {
        depth: depth(path),
        label: display_name(name, is_folder),
        detail: if is_folder {
            None
        } else {
            file_tooltip_detail(
                crate::panels::project::tag_menu::tooltip_detail(tags, path),
                library,
            )
        },
        suffix: if is_folder { None } else { suffix(name) },
        icon,
        thumbnail,
        // A folder with nothing under it has nothing to expand; drawing a
        // triangle anyway would promise rows that never appear (Unity does the
        // same: only non-empty folders show an arrow).
        expander: if is_folder && !node.children.is_empty() {
            Some(if expanded {
                Expander::Expanded
            } else {
                Expander::Collapsed
            })
        } else {
            None
        },
        selected: view.selection.contains(path),
        separator_above: tree.is_system_dir(path),
    })
}

/// Widget props for one item of the content pane's grid / list.
///
/// The same naming and icon rules as the tree: a file shows its stem and the
/// extension moves to the list's singleton suffix column; folders always draw
/// the closed folder icon (the content pane never expands folders in place).
/// A selected item is flagged from the shared [`ProjectView`] selection so tree
/// and grid always highlight the same set. Registered families add their icon;
/// a file no family claims still keeps the generic icon and its bare extension
/// suffix.
#[cfg(test)]
pub(crate) fn content_item<'a>(
    tree: &'a ProjectTree,
    view: &'a ProjectView,
    types: &'a FileTypeRegistry,
    root: &'a str,
    icons: Icons<'a>,
    id: NodeId,
) -> Option<ContentGridItem<'a>> {
    content_item_with_tags_and_library(
        tree,
        view,
        types,
        root,
        icons,
        id,
        &TagIndex::default(),
        None,
    )
}

/// Widget props for a project-shaped content item, with its file Tag index and
/// an optional owning Library display name for the hover detail.
pub(crate) fn content_item_with_tags_and_library<'a>(
    tree: &'a ProjectTree,
    view: &'a ProjectView,
    types: &'a FileTypeRegistry,
    root: &'a str,
    icons: Icons<'a>,
    id: NodeId,
    tags: &TagIndex,
    library: Option<&str>,
) -> Option<ContentGridItem<'a>> {
    let node = tree.node(id)?;
    let path = &node.path;
    let name = node.name();
    let is_folder = node.is_folder();
    let (icon, thumbnail) = node_icon(types, icons, root, path, name, is_folder, icons.folder);
    // The content pane and the tree agree on every name: the label is the
    // stem, and every file carries its extension in the list's suffix column.
    // Unknown extensions therefore look exactly like they do in the tree
    // (`Cargo.lock` is "Cargo" + "lock"), instead of only some families
    // dropping the extension in the grid.
    let label = display_name(name, is_folder);
    Some(ContentGridItem {
        label,
        // The grid tooltip always names the element in full, even though the
        // file's visible label drops the extension (the list's suffix column
        // carries it only in list mode).
        tooltip: Some(name),
        detail: if is_folder {
            None
        } else {
            file_tooltip_detail(
                crate::panels::project::tag_menu::tooltip_detail(tags, path),
                library,
            )
        },
        suffix: if is_folder { None } else { suffix(name) },
        icon,
        thumbnail,
        selected: view.selection.contains(path),
        badge: None,
    })
}

/// Widget props for one cross-library search hit in the Project panel's
/// content grid/list.
///
/// The path is relative to the Library's content root, the icon follows the
/// same file-family table as a project row, and the Library's display name is
/// the badge so results from different Libraries stay distinguishable.
pub(crate) fn library_content_item<'a>(
    hit: &'a LibraryHit,
    types: &FileTypeRegistry,
    icons: Icons<'a>,
    selected: bool,
) -> ContentGridItem<'a> {
    let path = hit.entry.path.as_str();
    let name = path.rsplit('/').next().unwrap_or(path);
    let icon = types
        .lookup(name)
        .and_then(|kind| icons.type_icon(kind.id))
        .unwrap_or(icons.file);
    let mut detail = format!("Library: {}", hit.library_name);
    if let Some(tags) = crate::panels::project::tag_menu::tooltip_detail_from_tags(&hit.tags) {
        detail.push_str("\n\n");
        detail.push_str(&tags);
    }
    ContentGridItem {
        label: display_name(name, false),
        tooltip: Some(path),
        detail: Some(detail),
        suffix: suffix(name),
        icon: Some(icon),
        thumbnail: None,
        selected,
        badge: Some(hit.library_name.as_str()),
    }
}

/// The hover detail of a file: optional owning Library first, then the Tags
/// section, separated by a blank line so both stay readable.
fn file_tooltip_detail(tags: Option<String>, library: Option<&str>) -> Option<String> {
    let library = library.map(|name| format!("Library: {name}"));
    match (library, tags) {
        (Some(library), Some(tags)) => Some(format!("{library}\n\n{tags}")),
        (Some(library), None) => Some(library),
        (None, Some(tags)) => Some(tags),
        (None, None) => None,
    }
}

/// The icon one node draws: a folder's chosen glyph, a registered file family's
/// icon, a texture's host thumbnail (when one has decoded), else the generic
/// file icon. Shared by tree rows and content cells so the two panes can never
/// disagree about what a file looks like.
fn node_icon<'a>(
    types: &'a FileTypeRegistry,
    icons: Icons<'a>,
    root: &str,
    path: &RelPath,
    name: &str,
    is_folder: bool,
    folder_icon: &'a str,
) -> (Option<&'a str>, Option<egui::TextureId>) {
    if is_folder {
        return (Some(folder_icon), None);
    }
    let mut thumbnail = None;
    let mut type_icon = None;
    if let Some(kind) = types.lookup(name) {
        if kind.thumbnail
            && let Some(resolve) = icons.thumbnails
        {
            thumbnail = resolve(root, path.as_str());
        }
        if thumbnail.is_none() {
            type_icon = icons.type_icon(kind.id);
        }
    }
    if thumbnail.is_some() {
        (None, thumbnail)
    } else {
        // A family without artwork (or one still decoding) falls back to the
        // generic file icon: the table adds families, not panel code.
        (Some(type_icon.unwrap_or(icons.file)), None)
    }
}

/// A blank row, for a node id the tree no longer has.
///
/// The widget's callback must return a row for every id it is handed; the rows
/// come from the same snapshot, so this is unreachable in practice and exists so
/// a stale id degrades to an empty row instead of a panic.
pub(crate) fn missing_row<'a>() -> TreeRow<'a> {
    TreeRow {
        depth: 0,
        label: "",
        detail: None,
        suffix: None,
        icon: None,
        thumbnail: None,
        expander: None,
        selected: false,
        separator_above: false,
    }
}

/// Nesting depth of a relative path: the number of `/` separators.
pub(crate) fn depth(path: &RelPath) -> u16 {
    u16::try_from(path.as_str().bytes().filter(|byte| *byte == b'/').count()).unwrap_or(u16::MAX)
}

/// What a row shows and the rename editor edits: folders keep their whole name,
/// files keep their stem.
///
/// The extension of a file is the right-aligned [`suffix`] column, not part of
/// its name. That is the Unity/Tuanjie read, and it is also why a rename cannot
/// change a file's type by accident.
pub(crate) fn display_name(name: &str, is_folder: bool) -> &str {
    if is_folder { name } else { stem(name) }
}

/// The name without its extension: everything before the last interior dot.
///
/// A leading dot is part of the name, not an extension (`.gitignore` has none),
/// and so is a trailing one (`"name."` is the whole name, not an empty
/// extension): both keep the full text.
fn stem(name: &str) -> &str {
    match name.rsplit_once('.') {
        Some((stem, extension)) if !stem.is_empty() && !extension.is_empty() => stem,
        _ => name,
    }
}

/// The type label at the end of a file row: the extension, when the name has one.
///
/// A leading dot is part of the name, not an extension (`.gitignore` has no
/// suffix), which is also how Unity labels hidden files.
pub(crate) fn suffix(name: &str) -> Option<&str> {
    let (stem, extension) = name.rsplit_once('.')?;
    if stem.is_empty() || extension.is_empty() {
        return None;
    }
    Some(extension)
}

#[cfg(test)]
mod tests {
    use super::*;
    use kairos_editor_core::project::{FileTypeRegistry, NodeKind, ProjectState, ScanEntry};

    /// A canonical test path; `parse` is the only public constructor.
    fn rel(path: impl AsRef<str>) -> RelPath {
        RelPath::parse(path.as_ref()).expect("test path is canonical")
    }

    const ROOT: &str = "D:/project";

    const ICONS: Icons<'static> = Icons {
        folder: "folder.png",
        folder_open: "folder_open.png",
        file: "file.png",
        types: &[],
        thumbnails: None,
    };

    /// The same three generic files plus one resolved type icon, for the tests
    /// that care which family drawn.
    const TYPE_ICONS: Icons<'static> = Icons {
        types: &[("texture", "types/texture.png"), ("toml", "types/toml.png")],
        ..ICONS
    };

    fn entry(path: &str, kind: NodeKind) -> ScanEntry {
        ScanEntry {
            path: rel(path),
            kind,
        }
    }

    fn project() -> ProjectState {
        let mut project = ProjectState::at("D:/project");
        project.tree.assemble(
            &[
                entry("res", NodeKind::Folder),
                entry("res/models", NodeKind::Folder),
                entry("res/models/Suzanne.png", NodeKind::File),
                entry("res/readme.md", NodeKind::File),
                entry("Library", NodeKind::Folder),
                entry("Library/Logs", NodeKind::Folder),
                entry(".git", NodeKind::Folder),
                entry(".git/HEAD", NodeKind::File),
                entry("target", NodeKind::Folder),
                entry("res/.hidden.png", NodeKind::File),
            ],
            &[String::from("Library")],
            false,
        );
        project
    }

    fn ids(project: &ProjectState) -> Vec<NodeId> {
        project
            .tree
            .visible_rows(&project.view, &project.file_types)
    }

    #[test]
    fn rows_are_rebuilt_when_the_expanded_set_changes() {
        let project = project();
        let mut cache = ProjectRows::default();
        let collapsed = cache
            .update(&project.tree, &project.view, &project.file_types)
            .len();
        assert!(collapsed > 0);
        assert!(
            !cache
                .update(&project.tree, &project.view, &project.file_types)
                .iter()
                .any(|id| project
                    .tree
                    .node(*id)
                    .is_some_and(|node| node.path.as_str() == "res/models/Suzanne.png")),
            "a collapsed res hides its children"
        );

        let mut view = project.view.clone();
        view.expanded.insert(rel("res"));
        view.expanded.insert(rel("res/models"));
        let expanded = cache
            .update(&project.tree, &view, &project.file_types)
            .len();
        assert!(expanded > collapsed, "expanding must reveal rows");
        assert!(
            cache
                .update(&project.tree, &view, &project.file_types)
                .iter()
                .any(|id| project
                    .tree
                    .node(*id)
                    .is_some_and(|node| node.path.as_str() == "res/models/Suzanne.png")),
            "the expanded set must reach the cache key"
        );
    }

    #[test]
    fn the_cache_key_includes_show_hidden() {
        let project = project();
        let mut cache = ProjectRows::default();
        let hidden = cache
            .update(&project.tree, &project.view, &project.file_types)
            .len();

        let mut view = project.view.clone();
        view.show_hidden = true;
        let shown = cache
            .update(&project.tree, &view, &project.file_types)
            .len();
        assert!(shown > hidden, "showing hidden names must reveal rows");
    }

    #[test]
    fn folders_use_the_open_icon_when_expanded() {
        let project = project();
        let mut view = project.view.clone();
        view.expanded.insert(rel("res"));
        let id = project
            .tree
            .find(&rel("res"))
            .expect("res is in the snapshot");
        let collapsed = row(
            &project.tree,
            &project.view,
            &project.file_types,
            ROOT,
            ICONS,
            id,
        )
        .expect("row");
        let opened = row(&project.tree, &view, &project.file_types, ROOT, ICONS, id).expect("row");
        assert_eq!(collapsed.icon, Some("folder.png"));
        assert_eq!(opened.icon, Some("folder_open.png"));
        assert_eq!(collapsed.expander, Some(Expander::Collapsed));
        assert_eq!(opened.expander, Some(Expander::Expanded));
        assert_eq!(collapsed.label, "res");
    }

    #[test]
    fn files_carry_their_extension_as_suffix() {
        let project = project();
        let id = project
            .tree
            .find(&rel("res/readme.md"))
            .expect("readme is in the snapshot");
        let file = row(
            &project.tree,
            &project.view,
            &project.file_types,
            ROOT,
            ICONS,
            id,
        )
        .expect("row");
        assert_eq!(file.suffix, Some("md"));
        assert_eq!(file.icon, Some("file.png"));
        assert_eq!(file.expander, None);
    }

    #[test]
    fn dot_names_have_no_suffix() {
        assert_eq!(suffix("readme.md"), Some("md"));
        assert_eq!(suffix(".gitignore"), None);
        assert_eq!(suffix("no-extension"), None);
        assert_eq!(suffix("archive.tar.gz"), Some("gz"));
    }

    /// A file row shows its stem; the extension is the suffix column. A folder
    /// keeps its whole name, dots included ("v1.2" is not a document).
    #[test]
    fn display_names_hide_the_extension_and_only_for_files() {
        assert_eq!(display_name("readme.md", false), "readme");
        assert_eq!(display_name("archive.tar.gz", false), "archive.tar");
        assert_eq!(display_name(".gitignore", false), ".gitignore");
        assert_eq!(display_name("no-extension", false), "no-extension");
        assert_eq!(display_name("name.", false), "name.");
        assert_eq!(display_name("v1.2", true), "v1.2");
    }

    #[test]
    fn system_directories_get_a_separator_above_them() {
        let project = project();
        let library = project
            .tree
            .find(&rel("Library"))
            .expect("Library is in the snapshot");
        let res = project
            .tree
            .find(&rel("res"))
            .expect("res is in the snapshot");
        assert!(
            row(
                &project.tree,
                &project.view,
                &project.file_types,
                ROOT,
                ICONS,
                library
            )
            .expect("row")
            .separator_above
        );
        assert!(
            !row(
                &project.tree,
                &project.view,
                &project.file_types,
                ROOT,
                ICONS,
                res
            )
            .expect("row")
            .separator_above
        );
    }

    #[test]
    fn depth_counts_separators() {
        assert_eq!(depth(&rel("res")), 0);
        assert_eq!(depth(&rel("res/models")), 1);
        assert_eq!(depth(&rel("res/models/Suzanne.png")), 2);
    }

    #[test]
    fn selected_rows_are_flagged() {
        let project = project();
        let mut view = project.view.clone();
        view.selection.insert(rel("res/readme.md"));
        let id = project.tree.find(&rel("res/readme.md")).expect("readme");
        assert!(
            row(&project.tree, &view, &project.file_types, ROOT, ICONS, id)
                .expect("row")
                .selected
        );
    }

    #[test]
    fn a_vanished_id_has_no_row() {
        // Ids are table indices, so a valid id from another tree is an id the
        // empty tree does not have — exactly the stale-id case.
        let project = project();
        let stale = project.tree.find(&rel("res/readme.md")).expect("readme");
        let empty = ProjectTree::default();
        assert!(
            row(
                &empty,
                &project.view,
                &FileTypeRegistry::builtin(),
                ROOT,
                ICONS,
                stale
            )
            .is_none()
        );
    }

    /// A registered family draws its resolved icon; a family without artwork in
    /// this fixture keeps the generic file icon (M5 adds families, not rows).
    #[test]
    fn registered_types_draw_their_own_icon() {
        let project = project();
        let image = project
            .tree
            .find(&rel("res/models/Suzanne.png"))
            .expect("Suzanne");
        let textured = row(
            &project.tree,
            &project.view,
            &project.file_types,
            ROOT,
            TYPE_ICONS,
            image,
        )
        .expect("row");
        assert_eq!(textured.icon, Some("types/texture.png"));

        let readme = project.tree.find(&rel("res/readme.md")).expect("readme");
        let document = row(
            &project.tree,
            &project.view,
            &project.file_types,
            ROOT,
            TYPE_ICONS,
            readme,
        )
        .expect("row");
        assert_eq!(
            document.icon,
            Some("file.png"),
            "a family without artwork falls back to the generic file icon"
        );
    }

    /// A texture row draws the texture itself: the panel hands the row projection
    /// the host's resolver, and a resolved preview replaces the family glyph. While
    /// the host is still decoding (or has no preview), the family icon stands in.
    #[test]
    fn a_texture_row_draws_its_own_preview_when_the_host_has_one() {
        let project = project();
        let image = project
            .tree
            .find(&rel("res/models/Suzanne.png"))
            .expect("Suzanne");
        let texture = egui::TextureId::Managed(7);
        let ready = |root: &str, relative: &str| {
            (root == ROOT && relative == "res/models/Suzanne.png").then_some(texture)
        };
        let icons = Icons {
            thumbnails: Some(&ready),
            ..TYPE_ICONS
        };
        let drawn = row(
            &project.tree,
            &project.view,
            &project.file_types,
            ROOT,
            icons,
            image,
        )
        .expect("row");
        assert_eq!(drawn.thumbnail, Some(texture));
        assert_eq!(
            drawn.icon, None,
            "the preview replaces the family glyph instead of painting both"
        );

        let pending = |_root: &str, _relative: &str| None;
        let icons = Icons {
            thumbnails: Some(&pending),
            ..TYPE_ICONS
        };
        let fallback = row(
            &project.tree,
            &project.view,
            &project.file_types,
            ROOT,
            icons,
            image,
        )
        .expect("row");
        assert_eq!(fallback.thumbnail, None);
        assert_eq!(fallback.icon, Some("types/texture.png"));
    }

    #[test]
    fn the_row_count_matches_visible_rows() {
        let project = project();
        let expected = ids(&project);
        let mut cache = ProjectRows::default();
        assert_eq!(
            cache.update(&project.tree, &project.view, &project.file_types),
            expected.as_slice()
        );
    }

    /// The content grid uses the same name, suffix, icon and selection projection
    /// as the tree: known and unknown files alike show their stem in the grid
    /// and their extension in the list's suffix column, and a TOML file draws
    /// the family's own icon rather than the generic file.
    #[test]
    fn content_cells_follow_the_trees_stem_and_suffix_naming() {
        let mut project = ProjectState::at("D:/project");
        project.tree.assemble(
            &[
                entry("Cargo.toml", NodeKind::File),
                entry("Cargo.lock", NodeKind::File),
                entry("readme.md", NodeKind::File),
                entry("res", NodeKind::Folder),
                entry("res/Suzanne.png", NodeKind::File),
            ],
            &[],
            false,
        );
        project.view.selection.insert(rel("res"));
        let cell = |path: &str| {
            let id = project.tree.find(&rel(path)).expect("fixture node");
            content_item(
                &project.tree,
                &project.view,
                &project.file_types,
                ROOT,
                TYPE_ICONS,
                id,
            )
            .expect("content cell")
        };

        assert_eq!(cell("Cargo.toml").label, "Cargo");
        assert_eq!(cell("Cargo.lock").label, "Cargo");
        assert_eq!(
            cell("Cargo.toml").tooltip,
            Some("Cargo.toml"),
            "the grid tooltip carries the complete file name, extension included"
        );
        assert_eq!(cell("res").tooltip, Some("res"));
        assert_eq!(cell("Cargo.lock").suffix, Some("lock"));
        assert_eq!(
            cell("Cargo.toml").suffix,
            Some("toml"),
            "a file's extension moves to the list suffix, like the tree's"
        );
        assert_eq!(cell("Cargo.toml").icon, Some("types/toml.png"));
        assert_eq!(
            cell("Cargo.lock").icon,
            Some("file.png"),
            "an unknown extension still keeps the generic file icon"
        );
        assert_eq!(cell("readme.md").label, "readme");
        assert_eq!(cell("readme.md").suffix, Some("md"));
        assert_eq!(
            cell("res").icon,
            Some("folder.png"),
            "a content folder always draws the closed glyph"
        );
        assert_eq!(cell("res").label, "res");
        assert!(cell("res").selected);
        assert!(!cell("Cargo.toml").selected);
        assert_eq!(cell("res/Suzanne.png").icon, Some("types/texture.png"));
    }

    #[test]
    fn library_file_tooltips_prefix_the_library_and_keep_tags() {
        let project = project();
        let id = project.tree.find(&rel("res/readme.md")).expect("fixture");
        let tags = TagIndex::from_records(
            vec![(
                rel("res/readme.md"),
                vec![String::from("CombatSystem/Buffer")],
            )],
            1,
        );
        let expected = "Library: Harbor Kit\n\nTags\nCombatSystem / Buffer";
        let row = row_with_tags_and_library(
            &project.tree,
            &project.view,
            &project.file_types,
            ROOT,
            ICONS,
            id,
            &tags,
            Some("Harbor Kit"),
        )
        .expect("tree row");
        assert_eq!(row.detail.as_deref(), Some(expected));

        let cell = content_item_with_tags_and_library(
            &project.tree,
            &project.view,
            &project.file_types,
            ROOT,
            ICONS,
            id,
            &tags,
            Some("Harbor Kit"),
        )
        .expect("content cell");
        assert_eq!(cell.detail.as_deref(), Some(expected));
        assert_eq!(
            cell.tooltip,
            Some("readme.md"),
            "the grid tooltip still starts with the complete file name"
        );

        let folder = project.tree.find(&rel("res")).expect("fixture folder");
        let folder_row = row_with_tags_and_library(
            &project.tree,
            &project.view,
            &project.file_types,
            ROOT,
            ICONS,
            folder,
            &tags,
            Some("Harbor Kit"),
        )
        .expect("folder row");
        assert_eq!(folder_row.detail, None, "folders do not name a Library");

        assert_eq!(
            file_tooltip_detail(
                Some(String::from("Tags\nCombatSystem / Buffer")),
                Some("Harbor Kit")
            )
            .as_deref(),
            Some(expected)
        );
        assert_eq!(
            file_tooltip_detail(None, Some("Harbor Kit")).as_deref(),
            Some("Library: Harbor Kit")
        );
        assert_eq!(
            file_tooltip_detail(Some(String::from("Tags\nA")), None).as_deref(),
            Some("Tags\nA")
        );
        assert_eq!(file_tooltip_detail(None, None), None);
    }
}
