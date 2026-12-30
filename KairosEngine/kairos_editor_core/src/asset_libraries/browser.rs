use super::*;

pub(super) fn file_operation_failed(
    libraries: &mut AssetLibrariesState,
    library: LibraryId,
    generation: u64,
    message: String,
) {
    if libraries.finish_scan(library, generation).is_none() {
        return;
    }
    libraries.notice = Some(message);
}

/// Absolute content root of a bound local library's current snapshot.
///
/// The binding's path is relative to the project unless absolute; the content
/// root is always relative to the library root. Returns `None` for Git sources
/// (not part of this slice) and for rows without a snapshot.
pub(crate) fn local_content_root(state: &EditorState, library: LibraryId) -> Option<PathBuf> {
    let row = state.asset_libraries.library(library)?;
    let snapshot = row.snapshot.as_ref()?;
    let LibrarySource::Local { path } = &row.binding.source else {
        return None;
    };
    let library_root = if path.is_absolute() {
        path.clone()
    } else {
        state.project.root.join(path)
    };
    Some(library_root.join(snapshot.manifest.content_root.as_path()))
}

/// Whether `path` names a file in the library's current snapshot.
pub(crate) fn snapshot_has_file(state: &EditorState, library: LibraryId, path: &RelPath) -> bool {
    local_content_root(state, library).is_some()
        && state
            .asset_libraries
            .library(library)
            .and_then(|row| row.snapshot.as_ref())
            .is_some_and(|snapshot| {
                snapshot
                    .files
                    .iter()
                    .any(|file| file.path.as_str() == path.as_str())
            })
}

/// Whether `path` names a file or directory in the library's current snapshot.
pub(crate) fn snapshot_has_entry(state: &EditorState, library: LibraryId, path: &RelPath) -> bool {
    local_content_root(state, library).is_some()
        && state
            .asset_libraries
            .library(library)
            .and_then(|row| row.snapshot.as_ref())
            .is_some_and(|snapshot| {
                snapshot
                    .files
                    .iter()
                    .any(|file| file.path.as_str() == path.as_str())
                    || snapshot
                        .directories
                        .iter()
                        .any(|directory| directory.as_str() == path.as_str())
                    || path.is_root()
            })
}

/// Move entries inside one library after planning against its current snapshot.
///
/// The browser already planned the drop for its highlight and dialog; this is
/// the reducer's own guard against stale state and the place that turns the
/// plan into [`LibraryFileOperation::Move`]. The [`Move`] type proves the
/// normalized source list and destination for the snapshot used here.
pub(super) fn move_entries_requested(
    libraries: &mut AssetLibrariesState,
    root: PathBuf,
    file_types: FileTypeRegistry,
    library: LibraryId,
    paths: Vec<RelPath>,
    target: RelPath,
) -> Vec<Effect> {
    libraries.notice = None;
    let Some(index) = libraries
        .libraries
        .iter()
        .position(|state| state.binding.id == library)
    else {
        libraries.notice = Some(format!("Asset Library {library} is no longer bound"));
        return Vec::new();
    };
    if libraries.busy(&libraries.libraries[index]) {
        libraries.notice = Some(String::from(
            "this Asset Library is already scanning or busy with another operation; wait for it to finish",
        ));
        return Vec::new();
    }
    if libraries.libraries[index].snapshot.is_none() {
        libraries.notice = Some(String::from(
            "this Asset Library has no snapshot to browse yet; refresh it first",
        ));
        return Vec::new();
    }
    if !matches!(
        libraries.libraries[index].binding.source,
        LibrarySource::Local { .. }
    ) {
        libraries.notice = Some(String::from(
            "only local Asset Libraries can be edited in this version",
        ));
        return Vec::new();
    }
    let plan = {
        let snapshot = libraries.libraries[index]
            .snapshot
            .as_ref()
            .expect("snapshot checked above");
        let tree = snapshot_tree(snapshot);
        plan_move(&tree, &paths, &target)
    };
    match plan {
        MovePlan::Ready(plan) => request_file_operation(
            libraries,
            root,
            file_types,
            library,
            LibraryFileOperation::Move(plan),
        ),
        MovePlan::NoChange => Vec::new(),
        MovePlan::Refused(MoveRefusal::IntoItself(path)) => {
            libraries.notice = Some(format!(
                "Asset Library file operation: \"{}\" cannot be moved into itself",
                path.name()
            ));
            Vec::new()
        }
        MovePlan::Refused(MoveRefusal::NameTaken(path)) => {
            let target_label = if target.is_root() {
                libraries.libraries[index]
                    .snapshot
                    .as_ref()
                    .map(|snapshot| snapshot.manifest.name.clone())
                    .unwrap_or_else(|| target.to_string())
            } else {
                target.to_string()
            };
            libraries.notice = Some(format!(
                "Asset Library file operation: \"{}\" already exists in {target_label}",
                path.name()
            ));
            Vec::new()
        }
    }
}

/// A plain tree over the snapshot so the panel and reducer plan moves with the
/// same `plan_move` rules the Project panel uses.
fn snapshot_tree(snapshot: &LibrarySnapshot) -> ProjectTree {
    let mut directories = BTreeSet::new();
    let mut entries = Vec::new();
    let mut add_ancestors = |path: &RelPath| {
        let mut cursor = Some(path.clone());
        while let Some(path) = cursor {
            if path.is_root() {
                break;
            }
            if !directories.insert(path.clone()) {
                break;
            }
            cursor = path.parent();
        }
    };
    for path in &snapshot.directories {
        if let Ok(path) = RelPath::parse(path.as_str()) {
            add_ancestors(&path);
        }
    }
    for file in &snapshot.files {
        if let Ok(path) = RelPath::parse(file.path.as_str()) {
            if let Some(parent) = path.parent() {
                add_ancestors(&parent);
            }
            entries.push(ScanEntry {
                path,
                kind: NodeKind::File,
            });
        }
    }
    entries.extend(directories.into_iter().map(|path| ScanEntry {
        path,
        kind: NodeKind::Folder,
    }));
    let mut tree = ProjectTree::default();
    tree.assemble(&entries, &[], false);
    tree
}

/// Validate one browser-originated file operation against the snapshot the UI
/// was looking at. The UI already chose only visible rows; this is the core's
/// own guard against stale or forged paths, not a second opinion about names
/// (those are already [`FileName`]s).
fn validate_file_operation(
    snapshot: &LibrarySnapshot,
    operation: &LibraryFileOperation,
) -> Result<(), String> {
    match operation {
        LibraryFileOperation::Create { parent, name, .. } => {
            if !parent.is_root()
                && !snapshot
                    .directories
                    .iter()
                    .any(|path| path.as_str() == parent.as_str())
            {
                return Err(format!(
                    "cannot create inside \"{parent}\": that folder is not in the current library snapshot"
                ));
            }
            if has_library_sister(snapshot, parent, name, None) {
                return Err(format!("\"{name}\" already exists in this folder"));
            }
        }
        LibraryFileOperation::Rename { path, name } => {
            if !library_path_exists(snapshot, path) {
                return Err(format!("\"{path}\" is not in the current library snapshot"));
            }
            let Some(parent) = path.parent() else {
                return Err(String::from("the library content root cannot be renamed"));
            };
            if has_library_sister(snapshot, &parent, name, Some(path.name())) {
                return Err(format!("\"{name}\" already exists in this folder"));
            }
        }
        LibraryFileOperation::Delete { paths } => {
            if paths.is_empty() {
                return Err(String::from("there is nothing selected to delete"));
            }
            for path in paths {
                if path.is_root() {
                    return Err(String::from("the library content root cannot be deleted"));
                }
                if !library_path_exists(snapshot, path) {
                    return Err(format!("\"{path}\" is not in the current library snapshot"));
                }
            }
        }
        // Every `Move` comes from `plan_move` over a tree built from this same
        // snapshot, so the normalized paths, destination and collision rules
        // were already checked. Rebuilding the plan here would add nothing.
        LibraryFileOperation::Move(_) => {}
        LibraryFileOperation::SetTag { paths, .. } => {
            if paths.is_empty() {
                return Err(String::from("there is nothing selected to tag"));
            }
            for path in paths {
                if !snapshot
                    .files
                    .iter()
                    .any(|file| file.path.as_str() == path.as_str())
                {
                    return Err(format!(
                        "\"{path}\" is not a file in the current library snapshot"
                    ));
                }
            }
        }
    }
    Ok(())
}

fn library_path_exists(snapshot: &LibrarySnapshot, path: &RelPath) -> bool {
    snapshot
        .files
        .iter()
        .any(|file| file.path.as_str() == path.as_str())
        || snapshot
            .directories
            .iter()
            .any(|directory| directory.as_str() == path.as_str())
}

fn has_library_sister(
    snapshot: &LibrarySnapshot,
    parent: &RelPath,
    name: &FileName,
    except: Option<&str>,
) -> bool {
    snapshot
        .files
        .iter()
        .map(|file| file.path.as_str())
        .chain(snapshot.directories.iter().map(|path| path.as_str()))
        .filter_map(|path| RelPath::parse(path).ok())
        .filter(|path| path.parent().as_ref() == Some(parent))
        .filter(|path| except != Some(path.name()))
        .any(|path| name.collides_with(std::iter::once(path.name()), None))
}

/// Start one file operation against a local library and allocate the generation
/// its completion scan answers. The host applies the operation, rescans, and
/// rewrites the checked-in index before sending [`AssetLibrariesAction::Scanned`].
pub(super) fn request_file_operation(
    libraries: &mut AssetLibrariesState,
    root: PathBuf,
    file_types: FileTypeRegistry,
    library: LibraryId,
    operation: LibraryFileOperation,
) -> Vec<Effect> {
    let mut effects = Vec::new();
    libraries.notice = None;

    let Some(index) = libraries
        .libraries
        .iter()
        .position(|state| state.binding.id == library)
    else {
        libraries.notice = Some(format!("Asset Library {library} is no longer bound"));
        return effects;
    };
    // One local library has one in-flight request at a time. A file operation
    // is followed by a scan that rewrites `kairos.library.index`; letting a
    // second operation or a Refresh start while that work is in flight would
    // put two host workers on the same content root and index. The later
    // generation would keep the state result, but the file system and index
    // writes would already have raced. The caller sees a normal notice and can
    // retry once the current scan lands.
    if libraries.busy(&libraries.libraries[index]) {
        libraries.notice = Some(String::from(
            "this Asset Library is already scanning or busy with another operation; wait for it to finish",
        ));
        return effects;
    }
    let row = &libraries.libraries[index];
    let Some(snapshot) = row.snapshot.as_ref() else {
        libraries.notice = Some(String::from(
            "this Asset Library has no snapshot to browse yet; refresh it first",
        ));
        return effects;
    };
    let content_root = snapshot.manifest.content_root.clone();
    if let Err(message) = validate_file_operation(snapshot, &operation) {
        libraries.notice = Some(format!("Asset Library file operation: {message}"));
        return effects;
    }
    if !matches!(row.binding.source, LibrarySource::Local { .. }) {
        libraries.notice = Some(String::from(
            "only local Asset Libraries can be edited in this version",
        ));
        return effects;
    }

    libraries.next_generation += 1;
    let generation = libraries.next_generation;
    let row = &mut libraries.libraries[index];
    row.generation = generation;
    row.scanning = true;
    row.error = None;
    effects.push(Effect::AssetLibraries(
        AssetLibrariesEffect::ApplyFileOperation {
            root,
            binding: row.binding.clone(),
            generation,
            content_root,
            operation,
            companions: file_types.companion_extensions().collect(),
        },
    ));
    effects
}
