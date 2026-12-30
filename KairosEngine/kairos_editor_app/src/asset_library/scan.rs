//! Local-folder Asset Library scan: the only code in this slice that reads a
//! library's files.
//!
//! The scan is **tolerant**: a malformed `.meta`, a duplicated GUID, a missing
//! dependency or an unknown asset type becomes a [`LibraryDiagnostic`] — it
//! never aborts the rest of the snapshot. It never calls `AssetCatalog::load`
//! (the project catalog stays fail-fast): the two share `.meta` parsing and
//! identity validation, not a scan.
//!
//! The result is a metadata-only [`LibrarySnapshot`]. Hashing a file's bytes is
//! needed for its digest, but no asset content is copied, cached or handed to
//! the runtime here. A checked-in `kairos.library.index` is rebuilt from disk
//! and compared; a mismatch makes the snapshot stale (and therefore
//! non-importable) without hiding it from browsing.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use kairos_editor_asset_library::{
    AssetTypeRegistry, DependencySpec, DiagnosticKind,
    DiagnosticKind::{IndexStale, InvalidIndex},
    FileDigest, IndexState, LIBRARY_INDEX_FILE, LIBRARY_INDEX_FORMAT_VERSION,
    LIBRARY_MANIFEST_FILE, LibraryDiagnostic, LibraryEntry, LibraryFile, LibraryId, LibraryIndex,
    LibraryManifest, LibraryPath, LibraryRevision, LibrarySnapshot, SourceFamily,
    SourceFamilyDigest,
};
use kairos_editor_core::project::TagPath;
use kairos_engine::asset::import::{AssetGuid, ImportRecord};
use kairos_engine::asset::meta::AssetMetaMinimal;

/// Scans `library_root` as a local Asset Library for the project at
/// `project_root`.
///
/// When `expected_library_id` is `Some`, the manifest must still name that
/// library. Every refresh re-checks it: a library whose manifest id changed is
/// rejected, and the old snapshot is never allowed to stand in for a different
/// library.
pub(crate) fn scan_local_library(
    project_root: &Path,
    library_root: &Path,
    expected_library_id: Option<LibraryId>,
    contracts: &AssetTypeRegistry,
) -> Result<LibrarySnapshot, String> {
    let canonical_project = canonical_dir(project_root, "project root")?;
    let canonical_library = canonical_dir(library_root, "library root")?;

    let manifest_path = canonical_library.join(LIBRARY_MANIFEST_FILE);
    let manifest_text = fs::read_to_string(&manifest_path)
        .map_err(|error| format!("cannot read {}: {error}", manifest_path.display()))?;
    let manifest = LibraryManifest::parse(&manifest_text)
        .map_err(|error| format!("{}: {error}", manifest_path.display()))?;

    if let Some(expected) = expected_library_id
        && manifest.id != expected
    {
        return Err(format!(
            "library id mismatch: the binding expects {expected}, but {} names {}",
            manifest_path.display(),
            manifest.id
        ));
    }

    scan_with_manifest(&canonical_project, &canonical_library, manifest, contracts)
}

/// Reuse the normal tolerant scan for an initialization preview without
/// placing any files in the proposed library. Both roots are canonical.
pub(super) fn scan_with_manifest(
    canonical_project: &Path,
    canonical_library: &Path,
    manifest: LibraryManifest,
    contracts: &AssetTypeRegistry,
) -> Result<LibrarySnapshot, String> {
    // The library's `.meta` records must never be scanned as project assets.
    // The design rejects a local library inside the project root for that
    // reason; the check is on canonical paths, not on what the text looks like.
    if canonical_library.starts_with(&canonical_project) {
        return Err(format!(
            "the local library {} is inside the current project root {}; \
             bind an independent library (or a Git cache under Library/) instead",
            canonical_library.display(),
            canonical_project.display()
        ));
    }

    let content_root = canonical_library.join(manifest.content_root.as_path());
    let canonical_content = canonical_dir(&content_root, "library content_root")?;
    if !canonical_content.starts_with(&canonical_library) {
        return Err(format!(
            "content_root {} resolves outside the library root {}",
            manifest.content_root,
            canonical_library.display()
        ));
    }
    if canonical_content.starts_with(&canonical_project) {
        return Err(format!(
            "content_root {} is inside the current project root",
            manifest.content_root
        ));
    }

    let mut diagnostics = Vec::new();
    let (files, directories) = walk_files(&canonical_content, &mut diagnostics);
    let mut entries = Vec::new();
    let mut source_records = Vec::new();
    let mut file_tags = BTreeMap::new();

    for (meta_path, _) in &files {
        if !meta_path.as_str().ends_with(".meta") {
            continue;
        }
        let meta_file = canonical_content.join(meta_path.as_path());
        let meta_bytes = match fs::read(&meta_file) {
            Ok(bytes) => bytes,
            Err(error) => {
                diagnostics.push(LibraryDiagnostic::new(
                    Some(meta_path.clone()),
                    DiagnosticKind::IoError,
                    format!("cannot read {}: {error}", meta_path),
                ));
                continue;
            }
        };
        let minimal = match AssetMetaMinimal::deserialize(&meta_bytes) {
            Ok(meta) => meta,
            Err(error) => {
                diagnostics.push(LibraryDiagnostic::new(
                    Some(meta_path.clone()),
                    DiagnosticKind::MalformedMeta,
                    format!("{meta_path}: invalid `.meta`: {error}"),
                ));
                continue;
            }
        };
        let asset_path_text = &meta_path.as_str()[..meta_path.as_str().len() - ".meta".len()];
        let asset_path = match LibraryPath::parse(asset_path_text) {
            Ok(path) => path,
            Err(error) => {
                diagnostics.push(LibraryDiagnostic::new(
                    Some(meta_path.clone()),
                    DiagnosticKind::InvalidPath,
                    format!("{meta_path}: {error}"),
                ));
                continue;
            }
        };
        // Tags are file-level metadata: a `.meta` describes the file next to
        // it, including a file that is not a project asset. Keep only valid,
        // de-duplicated spellings, and attach them only when that file exists.
        let tags = normalized_meta_tags(&minimal.tags);
        if !tags.is_empty() && files.contains_key(&asset_path) {
            file_tags.insert(asset_path.clone(), tags);
        }
        let Some(record) = minimal.project else {
            // Metadata-only and loader-only sidecars are not entries; their
            // tags above are still part of the browsing snapshot.
            continue;
        };
        if let Err(error) = record.validate() {
            diagnostics.push(LibraryDiagnostic::new(
                Some(meta_path.clone()),
                DiagnosticKind::InvalidRecord,
                format!("{meta_path}: {error}"),
            ));
            continue;
        }

        if let Some(import_record) = &record.import_record {
            source_records.push(SourceRecord {
                meta_path: meta_path.clone(),
                source_path: asset_path.clone(),
                record: import_record.clone(),
            });
        }

        let Some(identity) = record.asset else {
            // A source-only record is a family candidate, not an entry.
            continue;
        };
        if identity.asset_type.as_str().is_empty() {
            diagnostics.push(LibraryDiagnostic::new(
                Some(meta_path.clone()),
                DiagnosticKind::InvalidRecord,
                format!("{meta_path}: the asset record has an empty asset_type"),
            ));
            continue;
        }

        let entry = scan_entry(
            &canonical_content,
            &asset_path,
            &meta_path,
            &meta_bytes,
            identity.guid,
            identity.asset_type,
            &files,
            contracts,
            &mut diagnostics,
        );
        entries.push(entry);
    }

    mark_duplicate_guids(&mut entries, &mut diagnostics);
    let families = build_source_families(&source_records, &files, &mut entries, &mut diagnostics);
    evaluate_importability(&mut entries, &mut diagnostics);

    entries.sort_by(|left, right| left.path.cmp(&right.path));
    let mut families = families;
    families.sort_by(|left, right| left.source.cmp(&right.source));
    diagnostics.sort();

    let library_files = files
        .iter()
        .map(|(path, digest)| LibraryFile {
            path: path.clone(),
            digest: *digest,
            tags: file_tags.get(path).cloned().unwrap_or_default(),
        })
        .collect::<Vec<_>>();
    let index = LibraryIndex {
        format_version: LIBRARY_INDEX_FORMAT_VERSION,
        library: manifest.id,
        entries: entries.clone(),
        source_families: families.clone(),
        files: library_files.clone(),
        diagnostics: diagnostics.clone(),
    };

    let index_path = canonical_library.join(LIBRARY_INDEX_FILE);
    let index_state = match fs::read(&index_path) {
        Ok(bytes) => match LibraryIndex::parse(&bytes, manifest.id) {
            Ok(on_disk) if on_disk == index => IndexState::Fresh,
            Ok(_) => {
                diagnostics.push(LibraryDiagnostic::new(
                    None,
                    IndexStale,
                    format!(
                        "{LIBRARY_INDEX_FILE} differs from the content rebuilt from `.meta`; \
                         regenerate the index before importing"
                    ),
                ));
                IndexState::Stale
            }
            Err(error) => {
                diagnostics.push(LibraryDiagnostic::new(
                    None,
                    InvalidIndex,
                    format!("{LIBRARY_INDEX_FILE} is unusable: {error}"),
                ));
                IndexState::Stale
            }
        },
        Err(error) if error.kind() == io::ErrorKind::NotFound => IndexState::NotPresent,
        Err(error) => {
            diagnostics.push(LibraryDiagnostic::new(
                None,
                InvalidIndex,
                format!("cannot read {LIBRARY_INDEX_FILE}: {error}"),
            ));
            IndexState::Stale
        }
    };

    diagnostics.sort();
    let revision = LibraryRevision::local(&manifest, &library_files, &diagnostics);

    Ok(LibrarySnapshot::new(
        kairos_editor_asset_library::SnapshotData {
            resolved_icon: resolve_library_icon(&canonical_library, &manifest),
            manifest,
            revision,
            entries,
            source_families: families,
            files: library_files,
            directories,
            diagnostics,
            index_state,
        },
    ))
}

/// Resolve on each successful host scan. Neither the checked-in index nor
/// remote metadata can supply a device-local image path.
fn resolve_library_icon(
    canonical_root: &Path,
    manifest: &LibraryManifest,
) -> Option<std::path::PathBuf> {
    let relative = manifest.icon.as_ref()?;
    let icon = fs::canonicalize(canonical_root.join(relative.as_path())).ok()?;
    (icon.starts_with(canonical_root) && icon.is_file()).then_some(icon)
}

struct SourceRecord {
    meta_path: LibraryPath,
    source_path: LibraryPath,
    record: ImportRecord,
}

#[allow(clippy::too_many_arguments)]
fn scan_entry(
    content_root: &Path,
    asset_path: &LibraryPath,
    meta_path: &LibraryPath,
    meta_bytes: &[u8],
    guid: AssetGuid,
    asset_type: kairos_engine::asset::project::AssetTypeId,
    files: &BTreeMap<LibraryPath, FileDigest>,
    contracts: &AssetTypeRegistry,
    diagnostics: &mut Vec<LibraryDiagnostic>,
) -> LibraryEntry {
    let mut entry = LibraryEntry {
        guid,
        asset_type,
        path: asset_path.clone(),
        digest: None,
        dependencies: Vec::new(),
        source_family: None,
        importable: false,
    };

    let Some(file_digest) = files.get(asset_path) else {
        diagnostics.push(LibraryDiagnostic::new(
            Some(meta_path.clone()),
            DiagnosticKind::MissingAssetFile,
            format!("{meta_path}: names {asset_path}, but that file is missing"),
        ));
        return entry;
    };

    let Some(contract) = contracts.get(&entry.asset_type) else {
        diagnostics.push(LibraryDiagnostic::new(
            Some(meta_path.clone()),
            DiagnosticKind::NotLibrarySafe,
            format!(
                "{meta_path}: asset type {} has no editor-side library contract \
                 (not_library_safe)",
                entry.asset_type
            ),
        ));
        return entry;
    };

    let value_bytes = match fs::read(content_root.join(asset_path.as_path())) {
        Ok(bytes) => bytes,
        Err(error) => {
            diagnostics.push(LibraryDiagnostic::new(
                Some(meta_path.clone()),
                DiagnosticKind::IoError,
                format!("cannot read {asset_path}: {error}"),
            ));
            return entry;
        }
    };

    match super::contracts::entry_digest(contract.as_ref(), &value_bytes, meta_bytes, *file_digest)
    {
        Ok(digest) => entry.digest = Some(digest),
        Err(error) => {
            diagnostics.push(LibraryDiagnostic::new(
                Some(meta_path.clone()),
                DiagnosticKind::ContractError,
                format!("{meta_path}: {error}"),
            ));
            return entry;
        }
    }

    match contract.dependencies(&value_bytes, meta_bytes) {
        Ok(dependencies) => entry.dependencies = dependencies,
        Err(error) => {
            diagnostics.push(LibraryDiagnostic::new(
                Some(asset_path.clone()),
                DiagnosticKind::ContractError,
                format!("{asset_path}: {error}"),
            ));
            return entry;
        }
    }
    entry.importable = true;
    entry
}

/// Normalises the Tag strings stored in a `.meta` sidecar exactly as the
/// library scan does: valid Tag paths only, de-duplicated by key and ordered
/// case-insensitively. Publish uses the same rule when it rebuilds a Git
/// library's index from the files it just wrote.
pub(crate) fn normalized_meta_tags(raw: &[String]) -> Vec<String> {
    let mut seen = BTreeSet::new();
    let mut tags = raw
        .iter()
        .filter_map(|raw| TagPath::parse(raw).ok())
        .filter(|tag| seen.insert(tag.key()))
        .collect::<Vec<_>>();
    tags.sort_by(|left, right| {
        left.as_str()
            .to_lowercase()
            .cmp(&right.as_str().to_lowercase())
            .then_with(|| left.as_str().cmp(right.as_str()))
    });
    tags.iter().map(|tag| tag.as_str().to_owned()).collect()
}

fn mark_duplicate_guids(entries: &mut [LibraryEntry], diagnostics: &mut Vec<LibraryDiagnostic>) {
    let mut by_guid: BTreeMap<AssetGuid, Vec<usize>> = BTreeMap::new();
    for (index, entry) in entries.iter().enumerate() {
        by_guid.entry(entry.guid).or_default().push(index);
    }
    for (guid, indices) in by_guid {
        if indices.len() < 2 {
            continue;
        }
        let paths: Vec<String> = indices
            .iter()
            .map(|index| entries[*index].path.to_string())
            .collect();
        diagnostics.push(LibraryDiagnostic::new(
            Some(entries[indices[0]].path.clone()),
            DiagnosticKind::DuplicateGuid,
            format!(
                "GUID {guid} is claimed by {} entries ({}); all of them are invalid",
                indices.len(),
                paths.join(", ")
            ),
        ));
        for index in indices {
            entries[index].importable = false;
        }
    }
}

fn build_source_families(
    records: &[SourceRecord],
    files: &BTreeMap<LibraryPath, FileDigest>,
    entries: &mut [LibraryEntry],
    diagnostics: &mut Vec<LibraryDiagnostic>,
) -> Vec<SourceFamily> {
    let mut families = Vec::new();
    let mut member_counts: BTreeMap<AssetGuid, usize> = BTreeMap::new();

    for record in records {
        let Some(source_digest) = files.get(&record.source_path) else {
            diagnostics.push(LibraryDiagnostic::new(
                Some(record.meta_path.clone()),
                DiagnosticKind::MissingAssetFile,
                format!(
                    "{}: source family names {}, but that file is missing",
                    record.meta_path, record.source_path
                ),
            ));
            continue;
        };

        let mut members: Vec<AssetGuid> = record
            .record
            .entries
            .iter()
            .map(|entry| entry.guid)
            .collect();
        members.sort();
        members.dedup();

        let missing: Vec<String> = members
            .iter()
            .filter(|guid| entries.iter().all(|entry| entry.guid != **guid))
            .map(AssetGuid::to_string)
            .collect();
        if !missing.is_empty() {
            diagnostics.push(LibraryDiagnostic::new(
                Some(record.meta_path.clone()),
                DiagnosticKind::SourceFamilyConflict,
                format!(
                    "{}: source family members are not entries in this snapshot: {}",
                    record.meta_path,
                    missing.join(", ")
                ),
            ));
            continue;
        }

        for guid in &members {
            let count = entries.iter().filter(|entry| entry.guid == *guid).count();
            if count != 1 {
                diagnostics.push(LibraryDiagnostic::new(
                    Some(record.meta_path.clone()),
                    DiagnosticKind::SourceFamilyConflict,
                    format!(
                        "{}: source family member {guid} is ambiguous",
                        record.meta_path
                    ),
                ));
                continue;
            }
            *member_counts.entry(*guid).or_default() += 1;
        }

        families.push(SourceFamily {
            source: record.source_path.clone(),
            digest: SourceFamilyDigest::v1(source_digest, &record.record),
            members,
        });
    }

    for family in &families {
        for guid in &family.members {
            if member_counts.get(guid).copied().unwrap_or(0) == 1 {
                for entry in entries.iter_mut() {
                    if entry.guid == *guid {
                        entry.source_family = Some(family.digest);
                    }
                }
            }
        }
    }

    for (guid, count) in &member_counts {
        if *count > 1 {
            diagnostics.push(LibraryDiagnostic::new(
                None,
                DiagnosticKind::SourceFamilyConflict,
                format!("{guid} is claimed by more than one source family"),
            ));
        }
    }

    families
}

/// Computes `importable` for every entry: a declared type with a digest, every
/// edge resolving to one entry of the expected type, and a complete transitive
/// hard closure. Cycles are fine (visited set); one invalid member blocks every
/// entry whose closure reaches it. Diagnostics are emitted for the direct
/// faults only.
fn evaluate_importability(entries: &mut [LibraryEntry], diagnostics: &mut Vec<LibraryDiagnostic>) {
    let mut by_guid: BTreeMap<AssetGuid, Vec<usize>> = BTreeMap::new();
    for (index, entry) in entries.iter().enumerate() {
        by_guid.entry(entry.guid).or_default().push(index);
    }
    let mut direct_ok: Vec<bool> = entries
        .iter()
        .map(|entry| entry.importable && entry.digest.is_some())
        .collect();

    for index in 0..entries.len() {
        if !direct_ok[index] {
            continue;
        }
        for dependency in &entries[index].dependencies {
            match dependency {
                DependencySpec::Unsupported => {
                    diagnostics.push(LibraryDiagnostic::new(
                        Some(entries[index].path.clone()),
                        DiagnosticKind::UnsupportedDependency,
                        format!(
                            "{}: an unknown dependency kind cannot be checked; refusing to \
                             treat it as no dependency",
                            entries[index].path
                        ),
                    ));
                    direct_ok[index] = false;
                }
                DependencySpec::Asset {
                    guid,
                    expected_type,
                } => match by_guid.get(guid) {
                    None => {
                        diagnostics.push(LibraryDiagnostic::new(
                            Some(entries[index].path.clone()),
                            DiagnosticKind::MissingDependency,
                            format!("{}: missing dependency {guid}", entries[index].path),
                        ));
                        direct_ok[index] = false;
                    }
                    Some(targets) if targets.len() != 1 => {
                        // mark_duplicate_guids already reported the duplicate.
                        direct_ok[index] = false;
                    }
                    Some(targets) => {
                        let target = &entries[targets[0]];
                        if &target.asset_type != expected_type {
                            diagnostics.push(LibraryDiagnostic::new(
                                Some(entries[index].path.clone()),
                                DiagnosticKind::DependencyTypeMismatch,
                                format!(
                                    "{}: dependency {guid} is {}, expected {expected_type}",
                                    entries[index].path, target.asset_type
                                ),
                            ));
                            direct_ok[index] = false;
                        }
                    }
                },
            }
        }
    }

    for index in 0..entries.len() {
        if !direct_ok[index] {
            entries[index].importable = false;
            continue;
        }
        let mut seen: BTreeSet<usize> = BTreeSet::new();
        let mut stack = vec![index];
        let mut complete = true;
        while let Some(current) = stack.pop() {
            if !direct_ok[current] {
                complete = false;
                break;
            }
            if !seen.insert(current) {
                continue;
            }
            for dependency in &entries[current].dependencies {
                if let DependencySpec::Asset { guid, .. } = dependency
                    && let Some(targets) = by_guid.get(guid)
                    && targets.len() == 1
                {
                    stack.push(targets[0]);
                }
            }
        }
        entries[index].importable = complete;
    }
}

fn canonical_dir(path: &Path, what: &str) -> Result<PathBuf, String> {
    let canonical = fs::canonicalize(path)
        .map_err(|error| format!("cannot resolve {what} {}: {error}", path.display()))?;
    if !canonical.is_dir() {
        return Err(format!("{what} {} is not a directory", canonical.display()));
    }
    Ok(canonical)
}

/// Walks the content root without following links and returns every regular
/// file's path → exact-byte digest plus every directory's path (the content
/// root itself excluded, empty directories included). Any link is refused: a
/// symlink could name bytes outside the library content root. Directory order
/// is sorted so the diagnostic order is deterministic.
fn walk_files(
    content_root: &Path,
    diagnostics: &mut Vec<LibraryDiagnostic>,
) -> (BTreeMap<LibraryPath, FileDigest>, Vec<LibraryPath>) {
    let mut files = BTreeMap::new();
    let mut directories = Vec::new();
    walk_directory(content_root, "", &mut files, &mut directories, diagnostics);
    directories.sort();
    (files, directories)
}

fn walk_directory(
    directory: &Path,
    prefix: &str,
    files: &mut BTreeMap<LibraryPath, FileDigest>,
    directories: &mut Vec<LibraryPath>,
    diagnostics: &mut Vec<LibraryDiagnostic>,
) {
    let read_dir = match fs::read_dir(directory) {
        Ok(read_dir) => read_dir,
        Err(error) => {
            let path = LibraryPath::parse(prefix).ok();
            diagnostics.push(LibraryDiagnostic::new(
                path,
                DiagnosticKind::IoError,
                format!("cannot read directory {directory:?}: {error}"),
            ));
            return;
        }
    };
    let mut children: Vec<_> = read_dir.collect();
    children.sort_by_key(|child| {
        child
            .as_ref()
            .map(|entry| entry.file_name())
            .unwrap_or_default()
    });

    for child in children {
        let child = match child {
            Ok(child) => child,
            Err(error) => {
                diagnostics.push(LibraryDiagnostic::new(
                    LibraryPath::parse(prefix).ok(),
                    DiagnosticKind::IoError,
                    format!("cannot list {directory:?}: {error}"),
                ));
                continue;
            }
        };
        let Some(name) = child.file_name().to_str().map(str::to_owned) else {
            diagnostics.push(LibraryDiagnostic::new(
                None,
                DiagnosticKind::InvalidPath,
                format!("a name under {directory:?} is not UTF-8 and cannot enter the index"),
            ));
            continue;
        };
        if is_operating_system_metadata(&name) {
            // Finder, Explorer and thumbnailers write these beside content.
            // They differ per machine and must not change the library index.
            continue;
        }
        let relative = if prefix.is_empty() {
            name.clone()
        } else {
            format!("{prefix}/{name}")
        };
        let file_type = match child.file_type() {
            Ok(file_type) => file_type,
            Err(error) => {
                diagnostics.push(LibraryDiagnostic::new(
                    LibraryPath::parse(&relative).ok(),
                    DiagnosticKind::IoError,
                    format!("cannot stat {relative}: {error}"),
                ));
                continue;
            }
        };
        if file_type.is_symlink() {
            diagnostics.push(LibraryDiagnostic::new(
                LibraryPath::parse(&relative).ok(),
                DiagnosticKind::Symlink,
                format!("{relative}: symlinks are not allowed inside a library content root"),
            ));
            continue;
        }
        if file_type.is_dir() {
            if let Ok(path) = LibraryPath::parse(&relative) {
                directories.push(path);
            }
            walk_directory(&child.path(), &relative, files, directories, diagnostics);
            continue;
        }
        if !file_type.is_file() {
            diagnostics.push(LibraryDiagnostic::new(
                LibraryPath::parse(&relative).ok(),
                DiagnosticKind::InvalidPath,
                format!("{relative}: not a regular file"),
            ));
            continue;
        }
        let path = match LibraryPath::parse(&relative) {
            Ok(path) => path,
            Err(error) => {
                diagnostics.push(LibraryDiagnostic::new(
                    None,
                    DiagnosticKind::InvalidPath,
                    format!("{relative}: {error}"),
                ));
                continue;
            }
        };
        match hash_file(&child.path()) {
            Ok(digest) => {
                files.insert(path, digest);
            }
            Err(error) => diagnostics.push(LibraryDiagnostic::new(
                Some(path),
                DiagnosticKind::IoError,
                format!("cannot hash {relative}: {error}"),
            )),
        }
    }
}

/// Names generated by macOS or Windows for folder presentation, not content.
fn is_operating_system_metadata(name: &str) -> bool {
    name.eq_ignore_ascii_case(".DS_Store")
        || name.eq_ignore_ascii_case("Thumbs.db")
        || name.eq_ignore_ascii_case("desktop.ini")
}

fn hash_file(path: &Path) -> io::Result<FileDigest> {
    let mut file = fs::File::open(path)?;
    let mut hasher = blake3::Hasher::new();
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(FileDigest::from_digest(*hasher.finalize().as_bytes()))
}

/// The manifest of a local library directory: the cheap read used before a
/// binding exists. Returns the manifest text's validated form.
pub(crate) fn read_manifest(library_root: &Path) -> Result<LibraryManifest, String> {
    let path = library_root.join(LIBRARY_MANIFEST_FILE);
    let text = fs::read_to_string(&path)
        .map_err(|error| format!("cannot read {}: {error}", path.display()))?;
    LibraryManifest::parse(&text).map_err(|error| format!("{}: {error}", path.display()))
}

// Add-flow helper used by the service: a manifest-bearing directory with a
// content root that is safe to scan. `scan_local_library` repeats the path
// checks; this exists so Add can fail before writing anything.
pub(crate) fn validate_library_directory(
    project_root: &Path,
    library_root: &Path,
) -> Result<(), String> {
    let project = canonical_dir(project_root, "project root")?;
    let library = canonical_dir(library_root, "library root")?;
    if library.starts_with(&project) {
        return Err(format!(
            "the local library {} is inside the current project root",
            library.display()
        ));
    }
    read_manifest(&library)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use kairos_editor_asset_library::{DiagnosticKind, IndexState, LibraryId, LibrarySnapshot};
    use kairos_engine::asset::import::{
        AssetGuid, AssetKind, Fingerprint, ImportEntry, ImportRecord, SourceLocator,
    };
    use kairos_engine::asset::meta::{AssetActionMinimal, AssetMetaMinimal};
    use kairos_engine::asset::project::ProjectRecord;

    const SHADER_LOADER: &str = "kairos_graphics::shader::ShaderLoader";
    const MATERIAL_LOADER: &str = "kairos_graphics::material::MaterialLoader";

    fn contracts() -> AssetTypeRegistry {
        crate::asset_library::contracts::builtin_contracts()
    }

    struct Fixture {
        project: tempfile::TempDir,
        library: tempfile::TempDir,
        id: LibraryId,
    }

    impl Fixture {
        fn new() -> Self {
            let project = tempfile::tempdir().unwrap();
            let library = tempfile::tempdir().unwrap();
            let id = LibraryId::new();
            let manifest = format!(
                "format_version = 1\nid = \"{id}\"\nname = \"Fixture\"\ncontent_root = \"assets\"\n"
            );
            fs::write(library.path().join(LIBRARY_MANIFEST_FILE), manifest).unwrap();
            fs::create_dir_all(library.path().join("assets")).unwrap();
            Self {
                project,
                library,
                id,
            }
        }

        fn content(&self) -> PathBuf {
            self.library.path().join("assets")
        }

        fn write(&self, relative: &str, bytes: impl AsRef<[u8]>) {
            let path = self.content().join(relative);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, bytes).unwrap();
        }

        fn meta(&self, guid: AssetGuid, asset_type: &str, loader: &str) -> String {
            format!(
                "(\n meta_format_version: \"1.0\",\n project: Some((format_version: 1, asset: Some((guid: \"{guid}\", asset_type: \"{asset_type}\")))),\n asset: Load(loader: \"{loader}\", settings: ()),\n)"
            )
        }

        fn add_shader(&self, guid: AssetGuid, name: &str) -> String {
            let path = format!("shaders/{name}");
            self.write(&path, b"// shader");
            self.write(
                &format!("{path}.meta"),
                self.meta(guid, "shader", SHADER_LOADER),
            );
            path
        }

        fn add_material(&self, guid: AssetGuid, shader: AssetGuid, name: &str) {
            let path = format!("materials/{name}");
            self.write(
                &path,
                format!(
                    "shader = \"{shader}\"\n\n[render_state]\ndepth_test = \"LessEqual\"\ndepth_write = true\ncull_mod = \"Back\"\ntopology = \"TriangleList\"\n"
                ),
            );
            self.write(
                &format!("{path}.meta"),
                self.meta(guid, "material", MATERIAL_LOADER),
            );
        }

        fn scan(&self) -> Result<LibrarySnapshot, String> {
            scan_local_library(
                self.project.path(),
                self.library.path(),
                Some(self.id),
                &contracts(),
            )
        }
    }

    #[test]
    fn library_icon_resolution_refreshes_and_rejects_missing_or_outside_files() {
        let fixture = Fixture::new();
        let root = fixture.library.path();
        let manifest = root.join(LIBRARY_MANIFEST_FILE);
        let text = fs::read_to_string(&manifest).unwrap();
        fs::write(&manifest, format!("{text}icon = \"icon.png\"\n")).unwrap();
        let icon = root.join("icon.png");
        assert!(fixture.scan().unwrap().resolved_icon.is_none());
        fs::write(&icon, b"icon").unwrap();
        let loaded = fixture.scan().unwrap();
        assert_eq!(loaded.resolved_icon, Some(fs::canonicalize(&icon).unwrap()));
        fs::remove_file(&icon).unwrap();
        assert!(fixture.scan().unwrap().resolved_icon.is_none());
        #[cfg(unix)]
        {
            let outside = fixture.project.path().join("outside.png");
            fs::write(&outside, b"outside").unwrap();
            std::os::unix::fs::symlink(outside, &icon).unwrap();
            assert!(fixture.scan().unwrap().resolved_icon.is_none());
        }
    }

    #[test]
    fn a_complete_material_closure_is_importable_and_entries_are_sorted_by_path() {
        let fixture = Fixture::new();
        let shader = AssetGuid::new();
        let material = AssetGuid::new();
        fixture.add_shader(shader, "light.wgsl");
        fixture.add_material(material, shader, "brick.mat");
        let snapshot = fixture.scan().unwrap();

        assert_eq!(snapshot.manifest.id, fixture.id);
        assert_eq!(snapshot.entries.len(), 2);
        assert_eq!(snapshot.entries[0].path.as_str(), "materials/brick.mat");
        assert_eq!(snapshot.entries[1].path.as_str(), "shaders/light.wgsl");
        assert_eq!(snapshot.importable_count(), 2);
        assert!(
            snapshot.diagnostics.is_empty(),
            "{:?}",
            snapshot.diagnostics
        );
        assert_eq!(snapshot.index_state, IndexState::NotPresent);
        assert!(snapshot.entries[0].digest.is_some());
        assert_eq!(snapshot.entries[0].dependencies.len(), 1);
        assert!(
            snapshot
                .file(&LibraryPath::parse("materials/brick.mat").unwrap())
                .is_some()
        );
        assert!(
            snapshot
                .file(&LibraryPath::parse("materials/brick.mat.meta").unwrap())
                .is_some()
        );
    }

    #[test]
    fn the_snapshot_lists_directories_including_empty_ones_but_not_the_content_root() {
        let fixture = Fixture::new();
        fs::create_dir_all(fixture.content().join("models/empty")).unwrap();

        let snapshot = fixture.scan().unwrap();

        assert_eq!(
            snapshot.directories,
            vec![
                LibraryPath::parse("models").unwrap(),
                LibraryPath::parse("models/empty").unwrap(),
            ],
            "the browser needs empty folders too; the content root is implicit"
        );
        assert!(snapshot.files.is_empty());
        assert!(snapshot.entries.is_empty());
    }

    #[test]
    fn operating_system_metadata_does_not_make_a_library_stale() {
        let fixture = Fixture::new();
        fixture.add_shader(AssetGuid::new(), "light.wgsl");
        let baseline = fixture.scan().unwrap();
        fs::write(
            fixture.library.path().join(LIBRARY_INDEX_FILE),
            baseline.to_index().serialize(),
        )
        .unwrap();

        fixture.write(".DS_Store", b"macOS folder metadata");
        fixture.write("shaders/Thumbs.db", b"Windows thumbnail cache");
        fixture.write("desktop.ini", b"Windows folder settings");

        let snapshot = fixture.scan().unwrap();
        assert_eq!(
            snapshot.index_state,
            IndexState::Fresh,
            "{:?}",
            snapshot.diagnostics
        );
        assert!(
            snapshot.diagnostics.is_empty(),
            "{:?}",
            snapshot.diagnostics
        );
        for metadata in [".DS_Store", "shaders/Thumbs.db", "desktop.ini"] {
            assert!(
                snapshot
                    .file(&LibraryPath::parse(metadata).unwrap())
                    .is_none(),
                "{metadata} should not enter the library snapshot"
            );
        }
    }

    #[test]
    fn a_missing_dependency_blocks_only_its_closure() {
        let fixture = Fixture::new();
        let shader = AssetGuid::new();
        let material = AssetGuid::new();
        fixture.add_shader(shader, "light.wgsl");
        fixture.add_material(material, shader, "brick.mat");
        // Remove the shader file/meta after the material names its GUID.
        fs::remove_file(fixture.content().join("shaders/light.wgsl")).unwrap();
        fs::remove_file(fixture.content().join("shaders/light.wgsl.meta")).unwrap();
        let snapshot = fixture.scan().unwrap();
        assert_eq!(snapshot.entries.len(), 1);
        assert!(!snapshot.entries[0].importable);
        assert_eq!(snapshot.importable_count(), 0);
        assert!(
            snapshot
                .diagnostics
                .iter()
                .any(|diagnostic| diagnostic.kind == DiagnosticKind::MissingDependency)
        );
    }

    #[test]
    fn duplicate_guids_invalidate_every_copy_and_their_dependents() {
        let fixture = Fixture::new();
        let shared = AssetGuid::new();
        fixture.add_shader(shared, "a.wgsl");
        fixture.add_shader(shared, "b.wgsl");
        let material = AssetGuid::new();
        fixture.add_material(material, shared, "brick.mat");
        let snapshot = fixture.scan().unwrap();
        assert_eq!(snapshot.entries.len(), 3);
        assert!(snapshot.entries.iter().all(|entry| !entry.importable));
        assert_eq!(snapshot.importable_count(), 0);
        assert_eq!(
            snapshot
                .diagnostics
                .iter()
                .filter(|diagnostic| diagnostic.kind == DiagnosticKind::DuplicateGuid)
                .count(),
            1
        );
        // No arbitrary winner: looking up the duplicated guid is ambiguous.
        assert!(snapshot.entry(shared).is_none());
    }

    #[test]
    fn a_malformed_meta_is_a_diagnostic_and_does_not_abort_the_scan() {
        let fixture = Fixture::new();
        let shader = AssetGuid::new();
        fixture.add_shader(shader, "light.wgsl");
        fixture.write("broken.meta", b"this is not ron");
        let snapshot = fixture.scan().unwrap();
        assert_eq!(snapshot.entries.len(), 1);
        assert_eq!(snapshot.importable_count(), 1);
        assert!(
            snapshot
                .diagnostics
                .iter()
                .any(|diagnostic| diagnostic.kind == DiagnosticKind::MalformedMeta)
        );
    }

    #[test]
    fn an_undeclared_asset_type_is_visible_but_not_library_safe() {
        let fixture = Fixture::new();
        let guid = AssetGuid::new();
        fixture.write("mystery.bin", b"bytes");
        fixture.write(
            "mystery.bin.meta",
            format!(
                "( meta_format_version: \"1.0\", project: Some((format_version: 1, asset: Some((guid: \"{guid}\", asset_type: \"mystery\")))), asset: Load(loader: \"x\", settings: ()), )"
            ),
        );
        let snapshot = fixture.scan().unwrap();
        assert_eq!(snapshot.entries.len(), 1);
        assert!(!snapshot.entries[0].importable);
        assert!(snapshot.entries[0].digest.is_none());
        assert!(
            snapshot
                .diagnostics
                .iter()
                .any(|diagnostic| diagnostic.kind == DiagnosticKind::NotLibrarySafe)
        );
    }

    #[test]
    fn a_checked_in_index_is_compared_and_a_stale_one_disables_importability() {
        let fixture = Fixture::new();
        let shader = AssetGuid::new();
        fixture.add_shader(shader, "light.wgsl");
        let snapshot = fixture.scan().unwrap();
        let index_path = fixture.library.path().join(LIBRARY_INDEX_FILE);
        fs::write(&index_path, snapshot.to_index().serialize()).unwrap();
        let fresh = fixture.scan().unwrap();
        assert_eq!(fresh.index_state, IndexState::Fresh);
        assert_eq!(fresh.importable_count(), 1);

        let mut index = fresh.to_index();
        index.files[0].digest = FileDigest::from_digest([9; 32]);
        fs::write(&index_path, index.serialize()).unwrap();
        let stale = fixture.scan().unwrap();
        assert_eq!(stale.index_state, IndexState::Stale);
        assert_eq!(stale.importable_count(), 0);
        assert!(
            stale
                .diagnostics
                .iter()
                .any(|diagnostic| diagnostic.kind == DiagnosticKind::IndexStale)
        );

        assert_eq!(stale.to_index(), fresh.to_index());

        fs::write(&index_path, b"not an index").unwrap();
        let invalid = fixture.scan().unwrap();
        assert_eq!(invalid.index_state, IndexState::Stale);
        assert_eq!(invalid.to_index(), fresh.to_index());
        assert!(
            invalid
                .diagnostics
                .iter()
                .any(|diagnostic| diagnostic.kind == DiagnosticKind::InvalidIndex)
        );
    }

    #[test]
    fn a_manifest_id_change_is_refused_by_refresh() {
        let fixture = Fixture::new();
        let other = LibraryId::new();
        fs::write(
            fixture.library.path().join(LIBRARY_MANIFEST_FILE),
            format!("format_version = 1\nid = \"{other}\"\nname = \"Other\"\ncontent_root = \"assets\"\n"),
        )
        .unwrap();
        let error = fixture
            .scan()
            .expect_err("a manifest id change must not replace the snapshot");
        assert!(error.contains("library id mismatch"), "{error}");
    }

    #[test]
    fn a_local_library_inside_the_project_is_refused() {
        let project = tempfile::tempdir().unwrap();
        let inside = tempfile::tempdir_in(project.path()).unwrap();
        fs::write(
            inside.path().join(LIBRARY_MANIFEST_FILE),
            format!(
                "format_version = 1\nid = \"{}\"\nname = \"Inside\"\ncontent_root = \"assets\"\n",
                LibraryId::new()
            ),
        )
        .unwrap();
        fs::create_dir_all(inside.path().join("assets")).unwrap();
        let error = scan_local_library(project.path(), inside.path(), None, &contracts())
            .expect_err("a library inside the project is refused");
        assert!(error.contains("inside the current project root"), "{error}");
    }

    #[test]
    fn a_rename_and_meta_reformat_do_not_change_the_entry_digest_but_content_does() {
        let one = Fixture::new();
        let shader = AssetGuid::new();
        let material = AssetGuid::new();
        one.add_shader(shader, "light.wgsl");
        one.add_material(material, shader, "brick.mat");
        let before = one.scan().unwrap();
        let before_digest = before
            .entries
            .iter()
            .find(|entry| entry.guid == material)
            .unwrap()
            .digest;

        let two = Fixture::new();
        two.add_shader(shader, "renamed.wgsl");
        two.add_material(material, shader, "renamed.mat");
        // Reserialise the material meta with other field order and whitespace.
        let meta_path = two.content().join("materials/renamed.mat.meta");
        let text = fs::read_to_string(&meta_path).unwrap();
        let reformatted = text
            .replace("meta_format_version: \"1.0\",", "")
            .replace(
                "asset: Load(loader: \"kairos_graphics::material::MaterialLoader\", settings: ()),",
                "asset: Load( loader : \"kairos_graphics::material::MaterialLoader\" , settings : () ),\n meta_format_version: \"1.0\",",
            );
        fs::write(&meta_path, reformatted).unwrap();
        let after = two.scan().unwrap();
        let after_digest = after
            .entries
            .iter()
            .find(|entry| entry.guid == material)
            .unwrap()
            .digest;
        assert_eq!(after_digest, before_digest, "rename/format is not an edit");
        assert_eq!(after.importable_count(), 2);

        two.write(
            "materials/renamed.mat",
            "shader = \"".to_owned() + &shader.to_string() + "\"\n\n[render_state]\ndepth_test = \"Greater\"\ndepth_write = true\ncull_mod = \"Back\"\ntopology = \"TriangleList\"\n",
        );
        let changed = two.scan().unwrap();
        assert_ne!(
            changed
                .entries
                .iter()
                .find(|entry| entry.guid == material)
                .unwrap()
                .digest,
            before_digest,
            "content is part of the digest"
        );
    }

    #[test]
    fn unloadable_shader_actions_block_the_shader_and_its_material() {
        let fixture = Fixture::new();
        let shader = AssetGuid::new();
        let material = AssetGuid::new();
        let path = fixture.add_shader(shader, "light.wgsl");
        fixture.add_material(material, shader, "brick.mat");
        let meta = fixture.meta(shader, "shader", SHADER_LOADER);
        let action = format!(r#"Load(loader: "{SHADER_LOADER}", settings: ())"#);
        for replacement in ["Ignore", r#"Load(loader: "other::Loader", settings: ())"#] {
            fixture.write(&format!("{path}.meta"), meta.replace(&action, replacement));
            let snapshot = fixture.scan().unwrap();
            assert!(!snapshot.entry(shader).unwrap().importable, "{replacement}");
            assert!(!snapshot.entry(material).unwrap().importable);
            assert!(
                snapshot
                    .diagnostics
                    .iter()
                    .any(|diagnostic| diagnostic.kind == DiagnosticKind::ContractError)
            );
        }
    }

    #[test]
    fn a_source_family_is_an_atomic_optional_block_with_its_own_digest() {
        let fixture = Fixture::new();
        let mesh = AssetGuid::new();
        fixture.write("models/lantern.glb", b"glb bytes");
        let mut record = ImportRecord::new(Fingerprint::new(b"glb semantic"));
        record.entries.push(ImportEntry {
            guid: mesh,
            kind: AssetKind::Mesh,
            name: "Lantern".into(),
            locator: SourceLocator::new("mesh/0"),
            base: Fingerprint::new(b"mesh"),
            source_lost: false,
        });
        let meta = AssetMetaMinimal {
            project: Some(ProjectRecord::for_source(record)),
            tags: Vec::new(),
            asset: Some(AssetActionMinimal::Ignore),
        };
        fixture.write("models/lantern.glb.meta", ron::to_string(&meta).unwrap());
        fixture.write("models/lantern.mesh", b"mesh bytes");
        fixture.write(
            "models/lantern.mesh.meta",
            fixture.meta(mesh, "mesh", "kairos_graphics::mesh::MeshLoader"),
        );
        let snapshot = fixture.scan().unwrap();
        assert_eq!(
            snapshot.source_families.len(),
            1,
            "{:?}",
            snapshot.diagnostics
        );
        let family = &snapshot.source_families[0];
        assert_eq!(family.source.as_str(), "models/lantern.glb");
        assert_eq!(family.members, vec![mesh]);
        assert_eq!(snapshot.entries[0].source_family, Some(family.digest));
        assert_eq!(snapshot.importable_count(), 1);
    }

    #[cfg(unix)]
    #[test]
    fn a_symlink_inside_the_content_root_is_refused() {
        let fixture = Fixture::new();
        let outside = tempfile::tempdir().unwrap();
        let target = outside.path().join("outside.txt");
        fs::write(&target, b"outside").unwrap();
        std::os::unix::fs::symlink(&target, fixture.content().join("link.txt")).unwrap();
        let snapshot = fixture.scan().unwrap();
        assert!(
            snapshot
                .files
                .iter()
                .all(|file| file.path.as_str() != "link.txt")
        );
        assert!(
            snapshot
                .diagnostics
                .iter()
                .any(|diagnostic| diagnostic.kind == DiagnosticKind::Symlink)
        );
    }

    // The checked-in Harbor Kit example lives beside the Rust workspace, at
    // the repository root: it must be outside the editor project root to be
    // bindable at all. These tests keep the sample honest as the library
    // format evolves.
    fn example_library_root() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../asset-libraries/harbor-kit")
    }

    fn example_project_root() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("..")
    }

    #[test]
    fn the_checked_in_example_library_is_fresh_and_fully_importable() {
        let snapshot = scan_local_library(
            &example_project_root(),
            &example_library_root(),
            None,
            &contracts(),
        )
        .expect("scan the checked-in Harbor Kit example");
        assert_eq!(snapshot.manifest.name, "Harbor Kit");
        assert_eq!(
            snapshot.index_state,
            IndexState::Fresh,
            "{:#?}",
            snapshot.diagnostics
        );
        assert!(
            snapshot.diagnostics.is_empty(),
            "{:#?}",
            snapshot.diagnostics
        );
        assert_eq!(snapshot.entries.len(), 11);
        assert_eq!(snapshot.importable_count(), snapshot.entries.len());

        let brick = snapshot
            .entries
            .iter()
            .find(|entry| entry.path.as_str() == "materials/brick.mat")
            .expect("brick material");
        assert_eq!(brick.asset_type.as_str(), "material");
        assert_eq!(brick.dependencies.len(), 2, "shader + texture");
        assert!(brick.digest.is_some());
        let iron = snapshot
            .entries
            .iter()
            .find(|entry| entry.path.as_str() == "materials/iron.mat")
            .expect("iron material");
        assert_eq!(iron.dependencies.len(), 1, "shader only");
        let bell = snapshot
            .entries
            .iter()
            .find(|entry| entry.path.as_str() == "audio/bell.audio")
            .expect("bell audio");
        assert_eq!(bell.dependencies.len(), 1, "audio_source");

        assert_eq!(snapshot.source_families.len(), 1);
        let family = &snapshot.source_families[0];
        assert_eq!(family.source.as_str(), "models/crate.glb");
        let mesh = snapshot
            .entries
            .iter()
            .find(|entry| entry.path.as_str() == "models/crate.mesh")
            .expect("crate mesh");
        assert_eq!(family.members, vec![mesh.guid]);
        assert_eq!(mesh.source_family, Some(family.digest.clone()));
    }

    #[test]
    fn the_example_library_is_wired_through_the_shared_binding_file() {
        use kairos_editor_asset_library::{BindingScope, LibrarySource};

        let project = example_project_root();
        let loaded = crate::asset_library::bindings::load_binding_files(&project);
        assert!(loaded.problems.is_empty(), "{:?}", loaded.problems);
        let snapshot =
            scan_local_library(&project, &example_library_root(), None, &contracts()).unwrap();
        let (scope, binding) = loaded
            .bindings
            .iter()
            .find(|(_, binding)| binding.id == snapshot.manifest.id)
            .expect("the shared binding for Harbor Kit");
        assert_eq!(*scope, BindingScope::Shared);
        match &binding.source {
            LibrarySource::Local { path } => {
                assert!(!path.is_absolute(), "the shared binding stays portable");
                assert_eq!(
                    fs::canonicalize(project.join(path)).unwrap(),
                    fs::canonicalize(example_library_root()).unwrap()
                );
            }
            other => panic!("Harbor Kit should be a local binding, got {other:?}"),
        }
    }

    #[test]
    fn tags_come_from_every_valid_sidecar_including_metadata_only_files() {
        let fixture = Fixture::new();
        let shader = AssetGuid::new();
        let material = AssetGuid::new();
        fixture.add_shader(shader, "light.wgsl");
        fixture.add_material(material, shader, "brick.mat");

        let meta_path = fixture.content().join("materials/brick.mat.meta");
        let meta = fs::read_to_string(&meta_path).unwrap();
        let action = meta.rfind("asset:").unwrap();
        let meta = format!(
            "{}tags: [\"CombatSystem/Buffer\", \"CombatSystem/Buffer\", \"bad tag\"],\n {}",
            &meta[..action],
            &meta[action..]
        );
        fs::write(&meta_path, meta).unwrap();
        fixture.write("scripts/fight.rs", b"fn tick() {}");
        fixture.write(
            "scripts/fight.rs.meta",
            b"(meta_format_version: \"1.0\", tags: [\"CombatSystem/Cooldown\", \"CombatSystem\"],)",
        );

        let snapshot = fixture.scan().unwrap();
        let material = snapshot
            .file(&LibraryPath::parse("materials/brick.mat").unwrap())
            .unwrap();
        assert_eq!(
            material.tags,
            vec!["CombatSystem/Buffer".to_string()],
            "valid tags are de-duplicated and invalid paths are ignored"
        );
        let script = snapshot
            .file(&LibraryPath::parse("scripts/fight.rs").unwrap())
            .unwrap();
        assert_eq!(
            script.tags,
            vec![
                "CombatSystem".to_string(),
                "CombatSystem/Cooldown".to_string()
            ]
        );
        assert_eq!(
            snapshot.entries.len(),
            2,
            "tag-only metadata is not an entry"
        );

        let round_trip =
            LibraryIndex::parse(snapshot.to_index().serialize().as_bytes(), fixture.id).unwrap();
        assert_eq!(round_trip, snapshot.to_index());
    }

    /// Rebuilds Harbor Kit's checked-in index from its `.meta` files and file
    /// bytes. Ignored by default because it writes a repository file; run it
    /// explicitly after editing the sample:
    ///
    /// `cargo test -p kairos_editor_app --bins regenerate_example_library_index -- --ignored`
    #[test]
    #[ignore = "writes asset-libraries/harbor-kit/kairos.library.index"]
    fn regenerate_example_library_index() {
        let root = example_library_root();
        let project = example_project_root();
        let index_path = root.join(LIBRARY_INDEX_FILE);
        // A stale index adds its own IndexStale diagnostic to the scan. Remove
        // it before the scan so that diagnostic is not written back into the
        // regenerated index.
        match fs::remove_file(&index_path) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => panic!("cannot remove {}: {error}", index_path.display()),
        }
        let snapshot =
            scan_local_library(&project, &root, None, &contracts()).expect("scan Harbor Kit");
        assert!(
            snapshot.diagnostics.is_empty(),
            "{:#?}",
            snapshot.diagnostics
        );
        fs::write(&index_path, snapshot.to_index().serialize()).expect("write library index");
        let fresh =
            scan_local_library(&project, &root, None, &contracts()).expect("rescan Harbor Kit");
        assert_eq!(
            fresh.index_state,
            IndexState::Fresh,
            "{:#?}",
            fresh.diagnostics
        );
        assert_eq!(fresh.importable_count(), fresh.entries.len());
    }
}
