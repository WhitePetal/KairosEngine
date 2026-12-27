//! Import planning and execution for Asset Libraries.
//!
//! Planning reads only metadata and project facts. Execution recomputes the
//! plan first, so a stale dialog can never write against a changed project or
//! `.meta` provenance; it then fetches each closure file at the snapshot
//! revision, verifies its exact-byte digest, stages all bytes below `Library/`
//! with their Library origin, installs them with create-new writes and updates
//! the provenance of already-present same-library assets. Any failure restores
//! modified files and removes files and directories this operation created.

use std::collections::BTreeSet;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use kairos_editor_asset_library::{
    AssetGuid, AssetTypeContract, AssetTypeRegistry, ContentDigest, EntryDigest, FileDigest,
    ImportDestination, ImportDisposition, ImportFileRole, ImportPlan, LibraryBinding, LibraryFile,
    LibraryId, LibraryOrigin, LibraryPath, LibraryRevision, LibrarySnapshot, LibrarySource,
    ProjectAssetFacts, ProjectImportFacts, SourceFamilyDigest, plan_import,
};
use kairos_editor_core::{ImportFailure, ImportOutcome, ImportedAssetLocation};
use kairos_engine::asset::project::{
    AssetCatalog, LibraryProvenance, ProjectAsset, project_record_path,
};

use super::git::{self, GitCli};
use super::provenance;

const IMPORT_STAGING_DIR: &str = "Library/asset_libraries/import-staging";

/// Reads the Library origins stored in project `.meta` records into the rows
/// used by the Project panel to show an imported asset's source and to replace
/// its duplicate Library search hit. A missing or invalid catalog is treated as
/// "nothing known" rather than failing boot or hiding the project's own assets.
pub(crate) fn load_imported_locations(root: &Path) -> Vec<ImportedAssetLocation> {
    let Ok(catalog) = AssetCatalog::load(root) else {
        return Vec::new();
    };
    let mut locations = Vec::new();
    for asset in catalog.assets() {
        let Some(origin) = asset.library.as_ref() else {
            continue;
        };
        let Ok(library) = origin.library.parse::<LibraryId>() else {
            continue;
        };
        let Ok(path) = project_relative_path(root, &asset.path) else {
            continue;
        };
        locations.push(ImportedAssetLocation {
            library,
            library_name: origin.library_name.clone(),
            entry: origin.entry,
            path: path.as_str().to_owned(),
        });
    }

    locations.sort_by_key(|location| (location.library, location.entry));
    locations.dedup_by_key(|location| (location.library, location.entry));
    locations
}

/// Plans one import from `snapshot` against the project at `root`.
pub(crate) fn plan_import_for_project(
    root: &Path,
    snapshot: &LibrarySnapshot,
    selection: &[AssetGuid],
    destination: &ImportDestination,
    include_source_families: bool,
    contracts: &AssetTypeRegistry,
) -> Result<ImportPlan, String> {
    let catalog = AssetCatalog::load(root)
        .map_err(|error| format!("cannot read the project asset catalog: {error}"))?;
    let snapshot_guids: BTreeSet<AssetGuid> =
        snapshot.entries.iter().map(|entry| entry.guid).collect();
    let mut assets = Vec::new();
    for asset in catalog.assets() {
        let digest = if snapshot_guids.contains(&asset.guid) {
            Some(local_entry_digest(root, asset, contracts)?)
        } else {
            None
        };
        assets.push(ProjectAssetFacts {
            guid: asset.guid,
            asset_type: asset.asset_type.clone(),
            path: project_relative_path(root, &asset.path)?,
            digest,
            origin: library_origin(asset),
        });
    }
    let (existing_paths, existing_file_paths) = collect_project_paths(root)?;
    let facts = ProjectImportFacts {
        assets,
        existing_paths,
        existing_file_paths,
        case_insensitive: cfg!(any(windows, target_os = "macos")),
    };
    Ok(plan_import(
        snapshot,
        selection,
        destination,
        include_source_families,
        &facts,
    ))
}

/// Converts the provenance stored in an asset's `.meta` into the plan's origin
/// value. Missing or malformed provenance is treated as "no origin" rather than
/// silently attaching a Library to the asset.
pub(crate) fn library_origin(asset: &ProjectAsset) -> Option<LibraryOrigin> {
    let provenance = asset.library.as_ref()?;
    let library = provenance.library.parse::<LibraryId>().ok()?;
    let base = provenance.base.parse::<EntryDigest>().ok()?;
    if provenance.revision.is_empty() {
        return None;
    }
    let source_base = match provenance.source_base.as_deref() {
        Some(text) => Some(text.parse::<SourceFamilyDigest>().ok()?),
        None => None,
    };
    Some(LibraryOrigin {
        asset: asset.guid,
        library,
        source: provenance.entry,
        base,
        revision: LibraryRevision::new(provenance.revision.clone()),
        source_base,
    })
}

pub(crate) fn library_provenance(plan: &ImportPlan, origin: &LibraryOrigin) -> LibraryProvenance {
    LibraryProvenance {
        library: origin.library.to_string(),
        library_name: plan.library_name.clone(),
        entry: origin.source,
        base: origin.base.to_string(),
        revision: origin.revision.as_str().to_owned(),
        source_base: origin.source_base.map(|digest| digest.to_string()),
    }
}

/// Recomputes the reviewed plan and, if it still matches, executes it.
#[cfg(test)]
pub(crate) fn execute_import(
    root: &Path,
    binding: &LibraryBinding,
    snapshot: &LibrarySnapshot,
    confirmed: &ImportPlan,
    contracts: &AssetTypeRegistry,
    git: Option<&GitCli>,
) -> Result<ImportOutcome, ImportFailure> {
    execute_import_reporting(
        root,
        binding,
        snapshot,
        confirmed,
        contracts,
        git,
        &mut |_, _| {},
    )
}

/// Executes an import while reporting fetched/staged file counts for the UI
/// progress bar. The callback runs on the import worker thread.
pub(crate) fn execute_import_reporting(
    root: &Path,
    binding: &LibraryBinding,
    snapshot: &LibrarySnapshot,
    confirmed: &ImportPlan,
    contracts: &AssetTypeRegistry,
    git: Option<&GitCli>,
    progress: &mut dyn FnMut(usize, usize),
) -> Result<ImportOutcome, ImportFailure> {
    let current = plan_import_for_project(
        root,
        snapshot,
        &confirmed.selection,
        &confirmed.destination,
        confirmed.include_source_families,
        contracts,
    )
    .map_err(ImportFailure::Failed)?;
    if &current != confirmed {
        return Err(ImportFailure::PlanChanged(Box::new(current)));
    }
    if !current.can_import() {
        return Err(ImportFailure::Failed(String::from(
            "the import plan has blockers or nothing to do",
        )));
    }
    if binding.id != snapshot.manifest.id || confirmed.library != snapshot.manifest.id {
        return Err(ImportFailure::Failed(format!(
            "the import plan belongs to library {}, not the binding's {}",
            confirmed.library, binding.id
        )));
    }

    let staging = root.join(IMPORT_STAGING_DIR).join(unique_suffix("import"));
    if let Err(error) = fs::create_dir_all(&staging) {
        return Err(ImportFailure::Failed(format!(
            "cannot create the import staging directory {}: {error}",
            staging.display()
        )));
    }

    let staged = match stage_files(root, &staging, binding, snapshot, &current, git, progress) {
        Ok(staged) => staged,
        Err(message) => {
            let _ = fs::remove_dir_all(&staging);
            return Err(ImportFailure::Failed(message));
        }
    };

    let mut transaction = InstallTransaction::default();
    if let Err(message) = install_staged(root, &staged, &mut transaction) {
        let rollback = transaction.rollback();
        let _ = fs::remove_dir_all(&staging);
        return Err(ImportFailure::Failed(match rollback {
            Ok(()) => message,
            Err(rollback) => format!("{message}; rollback also failed: {rollback}"),
        }));
    }

    if let Err(message) = update_existing_provenance(root, &current, &mut transaction) {
        let rollback = transaction.rollback();
        let _ = fs::remove_dir_all(&staging);
        return Err(ImportFailure::Failed(match rollback {
            Ok(()) => message,
            Err(rollback) => format!("{message}; rollback also failed: {rollback}"),
        }));
    }
    if let Err(error) = fs::remove_dir_all(&staging) {
        kairos_log::warn!(
            target: "kairos_editor",
            "asset libraries: cannot remove import staging {}: {error}",
            staging.display()
        );
    }
    Ok(ImportOutcome {
        library: current.library,
        library_name: current.library_name.clone(),
        revision: current.revision.as_str().to_owned(),
        destination: current.destination.as_str().to_owned(),
        copied_entries: current.copy_entry_count(),
        copied_files: current.files.len(),
        already_present: current.already_present_count(),
        locations: current
            .entries
            .iter()
            .filter(|entry| entry.disposition == ImportDisposition::Copy)
            .map(|entry| ImportedAssetLocation {
                library: current.library,
                library_name: current.library_name.clone(),
                entry: entry.guid,
                path: entry.target_path.as_str().to_owned(),
            })
            .collect(),
    })
}

/// Local EntryDigest of one project asset, using the same contract and framing
/// the library scanner uses.
pub(crate) fn local_entry_digest(
    root: &Path,
    asset: &ProjectAsset,
    contracts: &AssetTypeRegistry,
) -> Result<EntryDigest, String> {
    let contract = contracts.get(&asset.asset_type).ok_or_else(|| {
        format!(
            "existing project asset {} has type {}, which has no Library contract; \
             import cannot compare it safely",
            asset.path.display(),
            asset.asset_type
        )
    })?;
    let asset_path = root.join(&asset.path);
    let meta_path = project_record_path(&asset_path);
    let value_bytes = fs::read(&asset_path).map_err(|error| {
        format!(
            "cannot read existing project asset {}: {error}",
            asset_path.display()
        )
    })?;
    let meta_bytes = fs::read(&meta_path).map_err(|error| {
        format!(
            "cannot read existing project record {}: {error}",
            meta_path.display()
        )
    })?;
    let definition = contract
        .definition(&meta_bytes)
        .map_err(|error| format!("{}: {error}", meta_path.display()))?;
    let content = content_digest(contract.as_ref(), &value_bytes)?;
    Ok(EntryDigest::v1(&asset.asset_type, content, &definition))
}

pub(crate) fn content_digest(
    contract: &dyn AssetTypeContract,
    value_bytes: &[u8],
) -> Result<ContentDigest, String> {
    match contract.semantic_content_digest(value_bytes) {
        Ok(Some(digest)) => Ok(ContentDigest::Semantic(digest)),
        Ok(None) => Ok(ContentDigest::Bytes(
            *FileDigest::from_bytes(value_bytes).as_bytes(),
        )),
        Err(error) => Err(error.to_string()),
    }
}

pub(crate) fn project_relative_path(root: &Path, path: &Path) -> Result<LibraryPath, String> {
    let relative = if path.is_absolute() {
        path.strip_prefix(root).map_err(|_| {
            format!(
                "project asset path {} is outside the project root {}",
                path.display(),
                root.display()
            )
        })?
    } else {
        path
    };
    let mut text = String::new();
    for component in relative.components() {
        let Component::Normal(segment) = component else {
            return Err(format!(
                "project asset path {} is not a simple relative path",
                relative.display()
            ));
        };
        let segment = segment.to_str().ok_or_else(|| {
            format!(
                "project asset path {} is not valid UTF-8",
                relative.display()
            )
        })?;
        if !text.is_empty() {
            text.push('/');
        }
        text.push_str(segment);
    }
    LibraryPath::parse(&text).map_err(|error| format!("{}: {error}", relative.display()))
}

pub(crate) fn collect_project_paths(
    root: &Path,
) -> Result<(Vec<LibraryPath>, Vec<LibraryPath>), String> {
    let mut paths = Vec::new();
    let mut files = Vec::new();
    let mut pending = vec![PathBuf::new()];
    while let Some(relative_dir) = pending.pop() {
        let directory = root.join(&relative_dir);
        let entries = fs::read_dir(&directory)
            .map_err(|error| format!("cannot read {}: {error}", directory.display()))?;
        for entry in entries {
            let entry =
                entry.map_err(|error| format!("cannot read {}: {error}", directory.display()))?;
            let name = entry.file_name();
            let relative = relative_dir.join(&name);
            let is_top = relative.components().count() == 1;
            if is_top && (name == "Library" || name == "target" || name == ".git") {
                continue;
            }
            let path = project_relative_path(root, &relative)?;
            paths.push(path.clone());
            let file_type = entry
                .file_type()
                .map_err(|error| format!("cannot inspect {}: {error}", entry.path().display()))?;
            if file_type.is_dir() {
                pending.push(relative);
            } else {
                files.push(path);
            }
        }
    }
    paths.sort();
    files.sort();
    Ok((paths, files))
}

/// One file staged below `Library/asset_libraries/import-staging`.
struct StagedFile {
    target: LibraryPath,
    staged: PathBuf,
}

fn stage_files(
    root: &Path,
    staging: &Path,
    binding: &LibraryBinding,
    snapshot: &LibrarySnapshot,
    plan: &ImportPlan,
    git: Option<&GitCli>,
    progress: &mut dyn FnMut(usize, usize),
) -> Result<Vec<StagedFile>, String> {
    let mut staged = Vec::with_capacity(plan.files.len());
    let total = plan.files.len();
    progress(0, total);
    for file in &plan.files {
        let mut bytes = fetch_content(
            root,
            binding,
            snapshot,
            file.source.clone(),
            file.digest,
            git,
        )?;
        if file.role == ImportFileRole::Meta
            && let Some(entry_guid) = file.entry
        {
            let origin = plan
                .origins
                .iter()
                .find(|origin| origin.asset == entry_guid)
                .ok_or_else(|| {
                    format!(
                        "the metadata target {} belongs to no origin in the import plan",
                        file.target
                    )
                })?;
            bytes = provenance::with_library_provenance(&bytes, &library_provenance(plan, origin))
                .map_err(|error| format!("{}: {error}", file.source))?;
        }
        let staged_path = staging.join(file.target.as_str());
        if let Some(parent) = staged_path.parent() {
            fs::create_dir_all(parent)
                .map_err(|error| format!("cannot create {}: {error}", parent.display()))?;
        }
        fs::write(&staged_path, &bytes)
            .map_err(|error| format!("cannot write {}: {error}", staged_path.display()))?;
        staged.push(StagedFile {
            target: file.target.clone(),
            staged: staged_path,
        });
        progress(staged.len(), total);
    }
    Ok(staged)
}

pub(crate) fn fetch_content(
    root: &Path,
    binding: &LibraryBinding,
    snapshot: &LibrarySnapshot,
    source: LibraryPath,
    digest: FileDigest,
    git: Option<&GitCli>,
) -> Result<Vec<u8>, String> {
    let bytes = match &binding.source {
        LibrarySource::Local { path } => {
            let library_root = if path.is_absolute() {
                path.clone()
            } else {
                root.join(path)
            };
            let content_root = library_root.join(snapshot.manifest.content_root.as_path());
            let file_path = content_root.join(source.as_path());
            fs::read(&file_path).map_err(|error| {
                format!("cannot read library file {}: {error}", file_path.display())
            })?
        }
        LibrarySource::Git { .. } => {
            let git = git.ok_or_else(|| {
                String::from(
                    "Git was not found; install Git, add it to PATH, or set KAIROS_GIT to the git \
                     executable",
                )
            })?;
            let file = LibraryFile {
                path: source.clone(),
                digest,
                tags: Vec::new(),
            };
            git::fetch_file(
                root,
                binding.id,
                &snapshot.revision,
                &snapshot.manifest.content_root,
                &file,
                git,
            )?
        }
    };
    let actual = FileDigest::from_bytes(&bytes);
    if actual != digest {
        return Err(format!(
            "library content for {source} does not match the snapshot digest: expected {digest}, got {actual}"
        ));
    }
    Ok(bytes)
}

#[derive(Default)]
struct InstallTransaction {
    created_files: Vec<PathBuf>,
    created_dirs: Vec<PathBuf>,
    modified_files: Vec<(PathBuf, Vec<u8>)>,
}

impl InstallTransaction {
    fn rollback(&mut self) -> Result<(), String> {
        let mut failures = Vec::new();
        for (path, original) in self.modified_files.iter().rev() {
            if let Err(error) = fs::write(path, original) {
                failures.push(format!("cannot restore {}: {error}", path.display()));
            }
        }
        for path in self.created_files.iter().rev() {
            if let Err(error) = fs::remove_file(path)
                && error.kind() != std::io::ErrorKind::NotFound
            {
                failures.push(format!("cannot remove {}: {error}", path.display()));
            }
        }
        for path in self.created_dirs.iter().rev() {
            if let Err(error) = fs::remove_dir(path)
                && error.kind() != std::io::ErrorKind::NotFound
            {
                failures.push(format!("cannot remove {}: {error}", path.display()));
            }
        }
        if failures.is_empty() {
            Ok(())
        } else {
            Err(failures.join("; "))
        }
    }

    fn modify_existing(&mut self, path: &Path, bytes: &[u8]) -> Result<(), String> {
        let metadata = fs::symlink_metadata(path)
            .map_err(|error| format!("cannot inspect {}: {error}", path.display()))?;
        if metadata.file_type().is_symlink() {
            return Err(format!(
                "import target {} is a symbolic link; refusing to rewrite it",
                path.display()
            ));
        }
        let original =
            fs::read(path).map_err(|error| format!("cannot read {}: {error}", path.display()))?;
        if original == bytes {
            return Ok(());
        }
        self.modified_files.push((path.to_path_buf(), original));
        fs::write(path, bytes).map_err(|error| format!("cannot write {}: {error}", path.display()))
    }
}

fn install_staged(
    root: &Path,
    staged: &[StagedFile],
    transaction: &mut InstallTransaction,
) -> Result<(), String> {
    for file in staged {
        let target = root.join(file.target.as_str());
        if let Some(parent) = target.parent() {
            create_dirs_tracking(root, parent, transaction)?;
        }
        if fs::symlink_metadata(&target).is_ok() {
            return Err(format!(
                "import target {} appeared after the preview; nothing was overwritten",
                file.target
            ));
        }
        let bytes = fs::read(&file.staged)
            .map_err(|error| format!("cannot read staged {}: {error}", file.staged.display()))?;
        let mut output = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&target)
            .map_err(|error| format!("cannot create {}: {error}", target.display()))?;
        transaction.created_files.push(target.clone());
        output
            .write_all(&bytes)
            .map_err(|error| format!("cannot write {}: {error}", target.display()))?;
    }
    Ok(())
}

fn create_dirs_tracking(
    root: &Path,
    directory: &Path,
    transaction: &mut InstallTransaction,
) -> Result<(), String> {
    let relative = directory.strip_prefix(root).map_err(|_| {
        format!(
            "import target directory {} is outside the project root {}",
            directory.display(),
            root.display()
        )
    })?;
    let mut current = root.to_path_buf();
    for component in relative.components() {
        let Component::Normal(segment) = component else {
            return Err(format!(
                "import target directory {} is not a simple relative path",
                directory.display()
            ));
        };
        current.push(segment);
        match fs::symlink_metadata(&current) {
            Ok(metadata) if metadata.file_type().is_symlink() => {
                return Err(format!(
                    "import target directory {} is a symbolic link; refusing to write through it",
                    current.display()
                ));
            }
            Ok(metadata) if metadata.is_dir() => {}
            Ok(_) => {
                return Err(format!(
                    "import target parent {} is not a directory",
                    current.display()
                ));
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                fs::create_dir(&current)
                    .map_err(|error| format!("cannot create {}: {error}", current.display()))?;
                transaction.created_dirs.push(current.clone());
            }
            Err(error) => {
                return Err(format!("cannot inspect {}: {error}", current.display()));
            }
        }
    }
    Ok(())
}

fn update_existing_provenance(
    root: &Path,
    plan: &ImportPlan,
    transaction: &mut InstallTransaction,
) -> Result<(), String> {
    let catalog = AssetCatalog::load(root)
        .map_err(|error| format!("cannot read the project asset catalog: {error}"))?;
    for entry in &plan.entries {
        if entry.disposition != ImportDisposition::AlreadyPresentFromLibrary {
            continue;
        }
        let origin = plan
            .origins
            .iter()
            .find(|origin| origin.asset == entry.guid)
            .ok_or_else(|| {
                format!(
                    "the already-present asset {} has no origin in the import plan",
                    entry.guid
                )
            })?;
        let asset = catalog.get(entry.guid).ok_or_else(|| {
            format!(
                "the already-present asset {} is no longer in the project catalog",
                entry.guid
            )
        })?;
        let meta_path = project_record_path(root.join(&asset.path));
        let bytes = fs::read(&meta_path)
            .map_err(|error| format!("cannot read {}: {error}", meta_path.display()))?;
        let updated =
            provenance::with_library_provenance(&bytes, &library_provenance(plan, origin))
                .map_err(|error| format!("{}: {error}", meta_path.display()))?;
        transaction.modify_existing(&meta_path, &updated)?;
    }
    Ok(())
}

fn unique_suffix(prefix: &str) -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    format!(
        "{prefix}-{}-{nanos}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    )
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::asset_library::contracts::builtin_contracts;
    use crate::asset_library::scan;
    use kairos_editor_asset_library::{
        ImportDisposition, ImportFileRole, LIBRARY_INDEX_FILE, LIBRARY_MANIFEST_FILE, LibraryId,
    };
    use kairos_engine::asset::import::AssetGuid;

    pub(crate) struct Fixture {
        pub(crate) _temp: tempfile::TempDir,
        pub(crate) project: PathBuf,
        pub(crate) library: PathBuf,
        pub(crate) snapshot: LibrarySnapshot,
        pub(crate) material_guid: AssetGuid,
        pub(crate) shader_guid: AssetGuid,
        pub(crate) texture_guid: AssetGuid,
    }

    pub(crate) fn meta(guid: AssetGuid, ty: &str, loader: &str) -> String {
        format!(
            "(\n    meta_format_version: \"1.0\",\n    project: Some((\n        format_version: 1,\n        asset: Some((\n            guid: \"{guid}\",\n            asset_type: \"{ty}\",\n        )),\n    )),\n    asset: Load(\n        loader: \"{loader}\",\n        settings: (),\n    ),\n)\n"
        )
    }

    impl Fixture {
        pub(crate) fn new() -> Self {
            let temp = tempfile::tempdir().unwrap();
            let project = temp.path().join("project");
            let library = temp.path().join("library");
            fs::create_dir_all(project.join("res")).unwrap();
            fs::create_dir_all(library.join("content/materials")).unwrap();
            fs::create_dir_all(library.join("content/shaders")).unwrap();
            fs::create_dir_all(library.join("content/textures")).unwrap();
            let id = LibraryId::new();
            fs::write(
                library.join(LIBRARY_MANIFEST_FILE),
                format!(
                    "format_version = 1\nid = \"{id}\"\nname = \"Harbor Kit\"\ncontent_root = \"content\"\n"
                ),
            )
            .unwrap();
            let material_guid = AssetGuid::new();
            let shader_guid = AssetGuid::new();
            let texture_guid = AssetGuid::new();
            fs::write(library.join("content/shaders/light.wgsl"), "// light").unwrap();
            fs::write(
                library.join("content/shaders/light.wgsl.meta"),
                meta(
                    shader_guid,
                    "shader",
                    "kairos_graphics::shader::ShaderLoader",
                ),
            )
            .unwrap();
            fs::write(
                library.join("content/textures/brick.png"),
                b"\x89PNG\r\n\x1a\nbrick",
            )
            .unwrap();
            fs::write(
                library.join("content/textures/brick.png.meta"),
                format!(
                    "(\n    meta_format_version: \"1.0\",\n    project: Some((\n        format_version: 1,\n        asset: Some((\n            guid: \"{texture_guid}\",\n            asset_type: \"texture\",\n        )),\n    )),\n    asset: Load(\n        loader: \"kairos_graphics::texture::TextureAssetLoader\",\n        settings: (\n            width: 2,\n            height: 2,\n            format: Rgba8Unorm,\n            sampler: (\n                filter_mode: Linear,\n                address_mode_u: Repeat,\n                address_mode_v: Repeat,\n                address_mode_w: Repeat,\n                mipmap: Some((\n                    filter: Linear,\n                    anisotropy_clamp: 2,\n                    lod_min_clamp: 0.0,\n                    lod_max_clamp: 1.0,\n                )),\n                compare: None,\n                border_color: None,\n            ),\n        ),\n    ),\n)\n"
                ),
            )
            .unwrap();
            fs::write(
                library.join("content/materials/brick.mat"),
                format!(
                    "shader = \"{shader_guid}\"\ntexture = \"{texture_guid}\"\n\n[render_state]\ndepth_test = \"LessEqual\"\ndepth_write = true\ncull_mod = \"Back\"\ntopology = \"TriangleList\"\n"
                ),
            )
            .unwrap();
            fs::write(
                library.join("content/materials/brick.mat.meta"),
                meta(
                    material_guid,
                    "material",
                    "kairos_graphics::material::MaterialLoader",
                ),
            )
            .unwrap();
            let contracts = builtin_contracts();
            let snapshot =
                scan::scan_local_library(&project, &library, Some(id), &contracts).unwrap();
            fs::write(
                library.join(LIBRARY_INDEX_FILE),
                snapshot.to_index().serialize(),
            )
            .unwrap();
            let snapshot =
                scan::scan_local_library(&project, &library, Some(id), &contracts).unwrap();
            assert!(!snapshot.is_stale(), "{:?}", snapshot.diagnostics);
            Self {
                _temp: temp,
                project,
                library,
                snapshot,
                material_guid,
                shader_guid,
                texture_guid,
            }
        }

        pub(crate) fn binding(&self) -> LibraryBinding {
            LibraryBinding::local(self.snapshot.manifest.id, &self.library)
        }
    }

    #[test]
    fn plan_and_execute_copy_closure_write_meta_provenance_and_survive_library_removal() {
        let fixture = Fixture::new();
        let contracts = builtin_contracts();
        let destination = ImportDestination::parse("res/env").unwrap();
        let plan = plan_import_for_project(
            &fixture.project,
            &fixture.snapshot,
            &[fixture.material_guid],
            &destination,
            true,
            &contracts,
        )
        .unwrap();
        assert!(!plan.is_blocked(), "{:?}", plan.blockers);
        assert_eq!(plan.entries.len(), 3);
        assert_eq!(plan.files.len(), 6);
        assert!(
            plan.files
                .iter()
                .all(|file| { matches!(file.role, ImportFileRole::Asset | ImportFileRole::Meta) })
        );

        let outcome = execute_import(
            &fixture.project,
            &fixture.binding(),
            &fixture.snapshot,
            &plan,
            &contracts,
            None,
        )
        .unwrap();
        assert_eq!(outcome.copied_entries, 3);
        assert_eq!(outcome.copied_files, 6);
        for relative in [
            "res/env/materials/brick.mat",
            "res/env/materials/brick.mat.meta",
            "res/env/shaders/light.wgsl",
            "res/env/shaders/light.wgsl.meta",
            "res/env/textures/brick.png",
            "res/env/textures/brick.png.meta",
        ] {
            assert!(
                fixture.project.join(relative).is_file(),
                "{relative} was copied"
            );
        }
        assert!(
            !fixture.project.join("kairos.library-imports.toml").exists(),
            "import no longer creates an editor-side ledger file"
        );
        let locations = load_imported_locations(&fixture.project);
        assert!(locations.iter().any(|location| {
            location.library == fixture.snapshot.manifest.id
                && location.entry == fixture.material_guid
                && location.path == "res/env/materials/brick.mat"
        }));
        let catalog = AssetCatalog::load(&fixture.project).unwrap();
        let material = catalog.get(fixture.material_guid).unwrap();
        let provenance = material
            .library
            .as_ref()
            .expect("the imported asset's own .meta records its Library origin");
        assert_eq!(provenance.library, fixture.snapshot.manifest.id.to_string());
        assert_eq!(provenance.library_name, "Harbor Kit");
        assert_eq!(provenance.entry, fixture.material_guid);
        assert_eq!(
            provenance.base,
            plan.entries
                .iter()
                .find(|entry| entry.guid == fixture.material_guid)
                .unwrap()
                .digest
                .to_string()
        );
        assert_eq!(provenance.revision, fixture.snapshot.revision.as_str());
        assert_eq!(provenance.source_base, None);
        for guid in [
            fixture.material_guid,
            fixture.shader_guid,
            fixture.texture_guid,
        ] {
            let origin = catalog
                .get(guid)
                .and_then(|asset| asset.library.as_ref())
                .unwrap_or_else(|| panic!("{guid} has an origin record in its .meta"));
            assert_eq!(origin.library, fixture.snapshot.manifest.id.to_string());
            assert_eq!(origin.revision, fixture.snapshot.revision.as_str());
            assert_eq!(origin.entry, guid);
        }
        assert!(
            !fixture.project.join(IMPORT_STAGING_DIR).exists() || {
                fs::read_dir(fixture.project.join(IMPORT_STAGING_DIR))
                    .unwrap()
                    .next()
                    .is_none()
            }
        );

        fs::remove_dir_all(&fixture.library).unwrap();
        assert!(
            fixture
                .project
                .join("res/env/materials/brick.mat")
                .is_file()
        );
        let catalog = AssetCatalog::load(&fixture.project).unwrap();
        assert!(catalog.get(fixture.material_guid).is_some());
        assert!(catalog.get(fixture.shader_guid).is_some());
        assert!(catalog.get(fixture.texture_guid).is_some());
    }

    #[test]
    fn execute_import_reports_progress_for_every_staged_file() {
        let fixture = Fixture::new();
        let contracts = builtin_contracts();
        let destination = ImportDestination::parse("res/env").unwrap();
        let plan = plan_import_for_project(
            &fixture.project,
            &fixture.snapshot,
            &[fixture.material_guid],
            &destination,
            true,
            &contracts,
        )
        .unwrap();
        let mut steps = Vec::new();
        execute_import_reporting(
            &fixture.project,
            &fixture.binding(),
            &fixture.snapshot,
            &plan,
            &contracts,
            None,
            &mut |completed, total| steps.push((completed, total)),
        )
        .unwrap();
        assert_eq!(steps.first(), Some(&(0, plan.files.len())));
        assert_eq!(steps.last(), Some(&(plan.files.len(), plan.files.len())));
        assert_eq!(
            steps.len(),
            plan.files.len() + 1,
            "one progress report per fetched file plus the initial 0 / N"
        );
    }

    #[test]
    fn a_changed_project_between_preview_and_confirm_returns_a_fresh_plan() {
        let fixture = Fixture::new();
        let contracts = builtin_contracts();
        let destination = ImportDestination::parse("res/env").unwrap();
        let plan = plan_import_for_project(
            &fixture.project,
            &fixture.snapshot,
            &[fixture.material_guid],
            &destination,
            true,
            &contracts,
        )
        .unwrap();

        fs::create_dir_all(fixture.project.join("res/env/materials")).unwrap();
        fs::write(
            fixture.project.join("res/env/materials/brick.mat"),
            b"someone else's file",
        )
        .unwrap();
        let error = execute_import(
            &fixture.project,
            &fixture.binding(),
            &fixture.snapshot,
            &plan,
            &contracts,
            None,
        )
        .unwrap_err();
        let ImportFailure::PlanChanged(fresh) = error else {
            panic!("a changed project must produce a fresh plan");
        };
        assert!(fresh.blockers.is_empty(), "{:?}", fresh.blockers);
        assert_eq!(
            fresh
                .entries
                .iter()
                .find(|entry| entry.guid == fixture.material_guid)
                .unwrap()
                .target_path
                .as_str(),
            "res/env/materials/brick 1.mat",
            "the fresh plan resolves the new path conflict with Unity-style numbering"
        );
        assert_eq!(
            fs::read(fixture.project.join("res/env/materials/brick.mat")).unwrap(),
            b"someone else's file"
        );
        assert!(
            !fixture
                .project
                .join("res/env/materials/brick.mat.meta")
                .exists(),
            "the changed plan never wrote into the conflicting target"
        );
        assert!(
            !fixture
                .project
                .join("res/env/materials/brick 1.mat")
                .exists(),
            "a stale plan never executes the fresh renamed target"
        );
    }

    #[test]
    fn a_failed_install_rolls_back_every_installed_file() {
        let fixture = Fixture::new();
        let staging = fixture.project.join("Library/staging-test");
        fs::create_dir_all(&staging).unwrap();
        fs::create_dir_all(fixture.project.join("res/env")).unwrap();
        fs::write(fixture.project.join("res/env/textures"), b"not a directory").unwrap();
        let mut staged = Vec::new();
        for (name, target) in [
            ("a.mat", "res/env/materials/a.mat"),
            ("b.wgsl", "res/env/shaders/b.wgsl"),
            ("c.png", "res/env/textures/c.png"),
        ] {
            let file = staging.join(name);
            fs::write(&file, name.as_bytes()).unwrap();
            staged.push(StagedFile {
                target: LibraryPath::parse(target).unwrap(),
                staged: file,
            });
        }
        let mut transaction = InstallTransaction::default();
        let error = install_staged(&fixture.project, &staged, &mut transaction).unwrap_err();
        assert!(error.contains("not a directory"), "{error}");
        transaction.rollback().unwrap();
        for relative in ["res/env/materials/a.mat", "res/env/shaders/b.wgsl"] {
            assert!(
                !fixture.project.join(relative).exists(),
                "{relative} must be rolled back"
            );
        }
        assert!(fixture.project.join("res/env").is_dir());
        assert!(
            !fixture.project.join("res/env/materials").exists(),
            "directories created by the failed import are removed"
        );
        assert!(!fixture.project.join("res/env/shaders").exists());
    }

    #[test]
    fn reimporting_the_same_plan_is_already_satisfied_and_copies_nothing() {
        let fixture = Fixture::new();
        let contracts = builtin_contracts();
        let destination = ImportDestination::parse("res/env").unwrap();
        let first = plan_import_for_project(
            &fixture.project,
            &fixture.snapshot,
            &[fixture.material_guid],
            &destination,
            true,
            &contracts,
        )
        .unwrap();
        execute_import(
            &fixture.project,
            &fixture.binding(),
            &fixture.snapshot,
            &first,
            &contracts,
            None,
        )
        .unwrap();
        let second = plan_import_for_project(
            &fixture.project,
            &fixture.snapshot,
            &[fixture.material_guid],
            &destination,
            true,
            &contracts,
        )
        .unwrap();
        assert!(!second.is_blocked(), "{:?}", second.blockers);
        assert!(second.files.is_empty());
        assert!(
            second
                .entries
                .iter()
                .all(|entry| entry.disposition == ImportDisposition::AlreadyPresentFromLibrary)
        );
        assert!(!second.can_import(), "nothing left to copy or advance");
    }

    #[test]
    fn rename_and_import_writes_only_the_renamed_project_copy() {
        let fixture = Fixture::new();
        let contracts = builtin_contracts();
        let destination = ImportDestination::parse("res/env").unwrap();
        fs::create_dir_all(fixture.project.join("res/env/materials")).unwrap();
        fs::write(
            fixture.project.join("res/env/materials/brick.mat"),
            b"existing different asset",
        )
        .unwrap();
        let plan = plan_import_for_project(
            &fixture.project,
            &fixture.snapshot,
            &[fixture.material_guid],
            &destination,
            true,
            &contracts,
        )
        .unwrap();
        assert!(plan.blockers.is_empty(), "{:?}", plan.blockers);
        let original = fs::read(fixture.project.join("res/env/materials/brick.mat")).unwrap();

        execute_import(
            &fixture.project,
            &fixture.binding(),
            &fixture.snapshot,
            &plan,
            &contracts,
            None,
        )
        .unwrap();
        assert_eq!(
            fs::read(fixture.project.join("res/env/materials/brick.mat")).unwrap(),
            original,
            "the conflicting project file is never overwritten"
        );
        assert!(
            fixture
                .project
                .join("res/env/materials/brick 1.mat")
                .is_file()
        );
        assert!(
            fixture
                .project
                .join("res/env/materials/brick 1.mat.meta")
                .is_file()
        );
        let catalog = AssetCatalog::load(&fixture.project).unwrap();
        assert_eq!(
            catalog.get(fixture.material_guid).unwrap().path,
            PathBuf::from("res/env/materials/brick 1.mat")
        );
        assert!(
            !fs::read_to_string(fixture.library.join("content/materials/brick.mat.meta"))
                .unwrap()
                .contains("library: Some(("),
            "renaming the imported copy never mutates the Library source"
        );
    }

    #[test]
    fn already_present_same_library_asset_advances_its_meta_baseline_without_copying() {
        let fixture = Fixture::new();
        let contracts = builtin_contracts();
        let destination = ImportDestination::parse("res/env").unwrap();
        let first = plan_import_for_project(
            &fixture.project,
            &fixture.snapshot,
            &[fixture.material_guid],
            &destination,
            true,
            &contracts,
        )
        .unwrap();
        execute_import(
            &fixture.project,
            &fixture.binding(),
            &fixture.snapshot,
            &first,
            &contracts,
            None,
        )
        .unwrap();

        let material_meta = fixture.project.join("res/env/materials/brick.mat.meta");
        let catalog = AssetCatalog::load(&fixture.project).unwrap();
        let mut stale = catalog
            .get(fixture.material_guid)
            .unwrap()
            .library
            .clone()
            .unwrap();
        stale.base = first
            .origins
            .iter()
            .find(|origin| origin.asset == fixture.shader_guid)
            .unwrap()
            .base
            .to_string();
        stale.revision = String::from("rev-old");
        let bytes = fs::read(&material_meta).unwrap();
        fs::write(
            &material_meta,
            provenance::with_library_provenance(&bytes, &stale).unwrap(),
        )
        .unwrap();

        let second = plan_import_for_project(
            &fixture.project,
            &fixture.snapshot,
            &[fixture.material_guid],
            &destination,
            true,
            &contracts,
        )
        .unwrap();
        assert!(second.files.is_empty());
        assert!(second.provenance_changed);
        assert!(second.can_import(), "{:?}", second.blockers);
        let outcome = execute_import(
            &fixture.project,
            &fixture.binding(),
            &fixture.snapshot,
            &second,
            &contracts,
            None,
        )
        .unwrap();
        assert_eq!(outcome.copied_entries, 0);
        assert_eq!(outcome.copied_files, 0);
        let catalog = AssetCatalog::load(&fixture.project).unwrap();
        let updated = catalog
            .get(fixture.material_guid)
            .unwrap()
            .library
            .as_ref()
            .unwrap();
        assert_eq!(updated.revision, fixture.snapshot.revision.as_str());
        assert_eq!(
            updated.base,
            second
                .origins
                .iter()
                .find(|origin| origin.asset == fixture.material_guid)
                .unwrap()
                .base
                .to_string()
        );
    }

    #[test]
    fn a_git_import_fetches_only_the_closure_at_the_pinned_revision_and_verifies_it() {
        let Some(git) = GitCli::discover().ok() else {
            return;
        };
        let project = tempfile::tempdir().unwrap();
        let remote = tempfile::tempdir().unwrap();
        let id = crate::asset_library::service::tests::init_git_mini_library(
            project.path(),
            remote.path(),
            &git,
        );
        let url = remote.path().to_string_lossy().into_owned();
        let contracts = builtin_contracts();
        let cache = git::cache_dir(project.path(), id);
        let snapshot =
            git::fetch_snapshot_at(&cache, Some(id), &url, Some("main"), &contracts, &git).unwrap();
        let material = snapshot
            .entries
            .iter()
            .find(|entry| entry.path.as_str() == "materials/brick.mat")
            .expect("the git library has a material")
            .guid;
        let destination = ImportDestination::parse("res/env").unwrap();
        let plan = plan_import_for_project(
            project.path(),
            &snapshot,
            &[material],
            &destination,
            true,
            &contracts,
        )
        .unwrap();
        assert!(!plan.is_blocked(), "{:?}", plan.blockers);
        assert_eq!(plan.entries.len(), 2);
        assert_eq!(plan.files.len(), 4);

        let binding = LibraryBinding::git(id, &url, Some(String::from("main"))).unwrap();
        let outcome = execute_import(
            project.path(),
            &binding,
            &snapshot,
            &plan,
            &contracts,
            Some(&git),
        )
        .unwrap();
        assert_eq!(outcome.copied_entries, 2);
        assert_eq!(outcome.copied_files, 4);
        for relative in [
            "res/env/materials/brick.mat",
            "res/env/materials/brick.mat.meta",
            "res/env/shaders/light.wgsl",
            "res/env/shaders/light.wgsl.meta",
        ] {
            assert!(project.path().join(relative).is_file(), "{relative}");
        }
        let catalog = AssetCatalog::load(project.path()).unwrap();
        assert_eq!(catalog.len(), 2);
        assert!(catalog.assets().all(|asset| {
            asset
                .library
                .as_ref()
                .is_some_and(|origin| origin.revision == snapshot.revision.as_str())
        }));
    }
}
