//! Asset files and the source-file → asset relationship.
//!
//! This is the storage side of ADR 0020. A source file (`.glb`, …) is not an
//! asset. It produces **assets**: each has its own file, its own durable
//! [`AssetGuid`] in that file's `.meta` record, and its own stable type.
//!
//! For a `.glb` source, the layout is:
//!
//! ```text
//! res/models/Ball.glb
//! res/models/Ball.glb.meta          project record + legacy processor settings
//! res/models/Ball.Sphere.mesh       the Mesh value (no identity inside)
//! res/models/Ball.Sphere.mesh.meta  the Mesh asset's project record and loader
//! ```
//!
//! The source's record carries **the relationship** — the `ImportRecord`, whose
//! entries reference an asset by [`AssetGuid`] and record its source locator
//! and last-synced fingerprint. It never carries the asset's value. The asset
//! file carries the value; its `.meta` record carries the identity. The two sides
//! point at the same guid, not at a path, so moving or renaming an asset file
//! leaves the relationship intact.
//!
//! Only Mesh is materialised in this first cut. The inventory/extraction of
//! other glTF kinds exists in `kairos_graphics`, but until the engine has an
//! asset type for them they do not become `ImportRecord` entries.
//!
//! The `AssetIndex` (guid → asset) is **derived**: it is rebuilt from the
//! shared [`AssetCatalog`] and is never written to disk. There is no central
//! ledger. Duplicate guids, missing asset files and malformed records are
//! catalog errors rather than first-file-wins.

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::Path;
use std::sync::atomic::AtomicBool;

use kairos_engine::asset::import::{
    AssetGuid, AssetKind, CandidateMatch, Fingerprint, ImportCandidate, ImportEntry, ImportRecord,
    MatchConflictReason, SourceLocator, SyncState, classify,
};
use kairos_engine::asset::meta::AssetMetaMinimal;
use kairos_engine::asset::project::{
    AssetCatalog, AssetTypeId, PROJECT_RECORD_SUFFIX, ProjectRecord, project_record_path,
};
use kairos_engine::asset::{AssetAction, AssetMeta, AssetMetaDyn, loader_name};
pub use kairos_engine::graphics::gltf_extract::AssetValue;
use kairos_engine::graphics::gltf_extract::{MeshEdit, export_meshes, extract_meshes};
use kairos_engine::graphics::gltf_source;
use kairos_engine::graphics::mesh::{MeshLoader, MeshProcessor};

/// The extension of a native Mesh asset file.
pub const MESH_EXTENSION: &str = "mesh";

/// The stable project-asset type of a native Mesh asset.
pub const MESH_ASSET_TYPE: &str = "mesh";

/// Fingerprints a source candidate or a local asset: its name and its value.
///
/// The name is part of the compared content because a source-side rename is a
/// source change. It is not part of an asset file's path — the file name is
/// only where the asset currently lives.
pub fn asset_fingerprint(name: &str, value: &AssetValue) -> Fingerprint {
    let bytes = serde_json::to_vec(&(name, value)).expect("an asset value is serializable");
    Fingerprint::new(&bytes)
}

/// One asset read from its asset file and project record.
///
/// This is a read model, not the on-disk format: the value lives in the asset
/// file, the guid in its `.meta`, and the path is where that file is now.
#[derive(Clone, Debug, PartialEq)]
pub struct Asset {
    /// The asset's persistent identity, read from its project record.
    pub guid: AssetGuid,
    /// Project-relative path of the asset file.
    pub path: String,
    /// The value read from the asset file.
    pub value: AssetValue,
}

impl Asset {
    /// What the asset is, semantically.
    #[allow(dead_code)]
    pub fn kind(&self) -> AssetKind {
        self.value.kind()
    }
}

/// Every asset file the project currently has.
///
/// The index is rebuilt from the filesystem on every load. It is a cache, not a
/// source of truth — the project records inside the `.meta` files are.
#[derive(Clone, Debug, Default)]
pub struct AssetIndex {
    assets: Vec<Asset>,
}

impl AssetIndex {
    /// Rebuilds the index from project asset records and their `.mesh` values.
    ///
    /// The shared [`AssetCatalog`] performs the identity/type checks before this
    /// index reads the mesh values. Duplicate guids and records whose asset file
    /// vanished are therefore errors, not a choice of the first file in scan
    /// order.
    pub fn load(root: &Path) -> Result<Self, String> {
        let catalog = AssetCatalog::load(root).map_err(|error| error.to_string())?;
        let mut assets = Vec::new();
        for project_asset in catalog.assets() {
            if project_asset.asset_type.as_str() != MESH_ASSET_TYPE {
                continue;
            }
            let path = project_asset
                .path
                .to_str()
                .ok_or_else(|| format!("{}: non-UTF-8 asset path", project_asset.path.display()))?;
            assets.push(read_asset(root, path)?);
        }
        assets.sort_by(|left, right| left.path.cmp(&right.path));
        Ok(Self { assets })
    }

    /// Every asset, in the scan's path order.
    #[allow(dead_code)]
    pub fn assets(&self) -> &[Asset] {
        &self.assets
    }

    /// The asset with this identity, wherever its file currently is.
    pub fn get(&self, guid: AssetGuid) -> Option<&Asset> {
        self.assets.iter().find(|asset| asset.guid == guid)
    }
}

/// The result of a first import: the asset files just written and the record
/// that links them to their source.
#[derive(Clone, Debug, PartialEq)]
pub struct ImportedSource {
    /// The assets this import created.
    pub assets: Vec<Asset>,
    /// The import record now in the source's `.meta` project record.
    pub record: ImportRecord,
}

/// One value extracted from a source file, before it gets an identity.
struct ExtractedSourceAsset {
    kind: AssetKind,
    name: String,
    locator: SourceLocator,
    value: AssetValue,
}

/// The kinds that become asset files in this cut: **Mesh only**.
///
/// The other glTF kinds are still recognised by `gltf_source` and can be
/// extracted, but the engine has no asset type for them yet, so they do not
/// enter the import record and produce no files.
fn extract_source_assets(bytes: &[u8]) -> Result<Vec<ExtractedSourceAsset>, String> {
    let meshes = extract_meshes(bytes).map_err(|error| error.to_string())?;
    Ok(meshes
        .into_iter()
        .map(|mesh| ExtractedSourceAsset {
            kind: AssetKind::Mesh,
            name: mesh.name,
            locator: SourceLocator::new(format!("mesh/{}", mesh.mesh)),
            value: AssetValue::Mesh(mesh.value),
        })
        .collect())
}

/// The file suffix of the current asset kind (only Mesh is materialised).
fn asset_extension(kind: AssetKind) -> &'static str {
    match kind {
        AssetKind::Mesh => MESH_EXTENSION,
        _ => unreachable!("only Mesh is a materialised import kind in this cut"),
    }
}

/// Files below `root` whose relative path ends in `suffix`, using the project's
/// scan policy so `.kairosignore` and the `Library` system root are honoured.
fn scan_files(root: &Path, suffix: &str) -> Result<Vec<String>, String> {
    use kairos_editor_core::project::{NodeKind, ScanPolicy};
    let policy = ScanPolicy {
        ignore: crate::project::ignore::load_or_seed(root),
        ..ScanPolicy::default()
    };
    let cancel = AtomicBool::new(false);
    let scan = crate::project::scanner::scan(root, &policy, 0, &cancel);
    let mut files: Vec<String> = scan
        .entries
        .into_iter()
        .filter_map(|entry| match entry.kind {
            NodeKind::File if entry.path.as_str().ends_with(suffix) => {
                Some(entry.path.as_str().to_owned())
            }
            _ => None,
        })
        .collect();
    files.sort();
    Ok(files)
}

fn read_project_record(root: &Path, asset: &str) -> Result<Option<ProjectRecord>, String> {
    let path = root.join(project_record_path(asset));
    match fs::read(&path) {
        Ok(bytes) => AssetMetaMinimal::deserialize(&bytes)
            .map(|meta| meta.project)
            .map_err(|error| format!("{}: {error}", path.display())),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(format!("{}: {error}", path.display())),
    }
}

fn default_source_meta() -> AssetMeta<(), MeshProcessor> {
    // A source file is not an asset. New imports do not opt into the retired
    // path-based processor pipeline; old files that still carry Process remain
    // readable through the typed compatibility action.
    AssetMeta::new(AssetAction::Ignore)
}

fn read_source_meta(root: &Path, source: &str) -> Result<AssetMeta<(), MeshProcessor>, String> {
    let path = root.join(project_record_path(source));
    match fs::read(&path) {
        Ok(bytes) => AssetMeta::<(), MeshProcessor>::deserialize(&bytes)
            .map_err(|error| format!("{}: {error}", path.display())),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(default_source_meta()),
        Err(error) => Err(format!("{}: {error}", path.display())),
    }
}

fn write_source_meta(
    root: &Path,
    source: &str,
    meta: &AssetMeta<(), MeshProcessor>,
) -> Result<(), String> {
    write_atomic(
        &root.join(project_record_path(source)),
        &AssetMetaDyn::serialize(meta),
    )
}

/// The source's import record, or `None` before its first successful import.
pub fn read_import_record(root: &Path, source: &str) -> Result<Option<ImportRecord>, String> {
    Ok(read_project_record(root, source)?.and_then(|record| record.import_record))
}

fn save_import_record(root: &Path, source: &str, record: &ImportRecord) -> Result<(), String> {
    let mut meta = read_source_meta(root, source)?;
    let mut project_record;
    if let Some(existing) = meta.project.take() {
        project_record = existing;
    } else {
        project_record = ProjectRecord::for_source(record.clone());
    }
    project_record.import_record = Some(record.clone());
    meta.project = Some(project_record);
    write_source_meta(root, source, &meta)
}

/// Every source project record with an import record, keyed by the project-relative
/// source path. This is a projection of the project records, not an independent
/// ledger.
pub fn source_records(root: &Path) -> Result<BTreeMap<String, ImportRecord>, String> {
    let mut records = BTreeMap::new();
    for record_path in scan_files(root, PROJECT_RECORD_SUFFIX)? {
        if record_path.starts_with("Library/") {
            continue;
        }
        let Some(source) = record_path.strip_suffix(PROJECT_RECORD_SUFFIX) else {
            continue;
        };
        if let Some(record) =
            read_project_record(root, source)?.and_then(|record| record.import_record)
        {
            records.insert(source.to_owned(), record);
        }
    }
    Ok(records)
}

/// Reads the value of one asset file and the identity from its project record.
fn read_asset(root: &Path, relative: &str) -> Result<Asset, String> {
    let path = root.join(relative);
    let record = read_project_record(root, relative)?
        .ok_or_else(|| format!("{}: the asset has no project record", path.display()))?;
    let identity = record.asset.ok_or_else(|| {
        format!(
            "{}: the project record has no asset identity",
            path.display()
        )
    })?;
    if identity.asset_type.as_str() != MESH_ASSET_TYPE {
        return Err(format!(
            "{}: expected asset type `{MESH_ASSET_TYPE}`, found `{}`",
            path.display(),
            identity.asset_type
        ));
    }
    let guid = identity.guid;
    let text = fs::read_to_string(&path).map_err(|error| format!("{}: {error}", path.display()))?;
    let value: AssetValue =
        ron::from_str(&text).map_err(|error| format!("{}: {error}", path.display()))?;
    if value.kind() != AssetKind::Mesh {
        return Err(format!(
            "{}: only Mesh asset files are supported (found {:?})",
            path.display(),
            value.kind()
        ));
    }
    Ok(Asset {
        guid,
        path: relative.to_owned(),
        value,
    })
}

/// Writes one asset file and its project record.
fn write_asset_file(
    root: &Path,
    relative: &str,
    guid: AssetGuid,
    value: &AssetValue,
) -> Result<(), String> {
    let path = root.join(relative);
    let text = ron::ser::to_string_pretty(value, ron::ser::PrettyConfig::default())
        .map_err(|error| error.to_string())?;
    write_atomic(&path, text.as_bytes())?;

    let mut meta = AssetMeta::<MeshLoader, ()>::new(AssetAction::Load {
        loader: loader_name::<MeshLoader>().to_owned(),
        settings: (),
    });
    meta.project = Some(ProjectRecord::for_asset(
        guid,
        AssetTypeId::new(MESH_ASSET_TYPE),
    ));
    write_atomic(
        &root.join(project_record_path(relative)),
        &AssetMetaDyn::serialize(&meta),
    )
}

/// Rewrites only the value of an existing asset file; its record and loader
/// metadata stay put.
pub(crate) fn write_asset_value(
    root: &Path,
    relative: &str,
    value: &AssetValue,
) -> Result<(), String> {
    let text = ron::ser::to_string_pretty(value, ron::ser::PrettyConfig::default())
        .map_err(|error| error.to_string())?;
    write_atomic(&root.join(relative), text.as_bytes())
}

/// Copies one asset value and its metadata while assigning a fresh GUID.
///
/// This is the primitive a future "Duplicate asset" action should call.
/// Copying the two files by hand would carry the same GUID and make the
/// catalog reject the project; a copy has its own identity. Loader settings
/// remain untouched, the source import ledger is never copied (a copy is not
/// another output of the old source), and references in other files still
/// point at the original asset.
#[allow(dead_code)] // the primitive lands before the project-panel Duplicate command
pub fn duplicate_asset_file(
    root: &Path,
    source: &str,
    destination: &str,
) -> Result<AssetGuid, String> {
    if source == destination {
        return Err("cannot duplicate an asset onto itself".to_owned());
    }

    let source_path = root.join(source);
    if !source_path.is_file() {
        return Err(format!("{}: asset file not found", source_path.display()));
    }
    let destination_path = root.join(destination);
    let destination_meta = root.join(project_record_path(destination));
    if destination_path.exists() || destination_meta.exists() {
        return Err(format!(
            "{}: the copy target already exists",
            destination_path.display()
        ));
    }

    let source_meta_path = root.join(project_record_path(source));
    let bytes = fs::read(&source_meta_path)
        .map_err(|error| format!("{}: {error}", source_meta_path.display()))?;
    let minimal = AssetMetaMinimal::deserialize(&bytes)
        .map_err(|error| format!("{}: {error}", source_meta_path.display()))?;
    let project = minimal
        .project
        .ok_or_else(|| format!("{}: no project record", source_meta_path.display()))?;
    let identity = project
        .asset
        .as_ref()
        .ok_or_else(|| format!("{}: source file is not an asset", source_path.display()))?;
    if project.import_record.is_some() {
        return Err(format!(
            "{}: a source ledger cannot be copied with an asset",
            source_meta_path.display()
        ));
    }

    let catalog = AssetCatalog::load(root).map_err(|error| error.to_string())?;
    let mut new_guid = AssetGuid::new();
    while catalog.get(new_guid).is_some() {
        new_guid = AssetGuid::new();
    }

    let text = std::str::from_utf8(&bytes)
        .map_err(|error| format!("{}: {error}", source_meta_path.display()))?;
    let old_guid = identity.guid;
    let needle = format!("guid: \"{old_guid}\"");
    if text.matches(&needle).count() != 1 {
        return Err(format!(
            "{}: expected exactly one asset guid field to rewrite",
            source_meta_path.display()
        ));
    }
    let updated = text.replacen(&needle, &format!("guid: \"{new_guid}\""), 1);
    let reparsed = AssetMetaMinimal::deserialize(updated.as_bytes())
        .map_err(|error| format!("{}: {error}", source_meta_path.display()))?;
    let new_identity = reparsed
        .project
        .and_then(|record| record.asset)
        .ok_or_else(|| "the copied metadata lost its asset identity".to_owned())?;
    if new_identity.guid != new_guid || new_identity.asset_type != identity.asset_type {
        return Err(format!(
            "{}: could not rewrite the asset identity",
            source_meta_path.display()
        ));
    }

    fs::copy(&source_path, &destination_path)
        .map_err(|error| format!("{}: {error}", destination_path.display()))?;
    if let Err(error) = write_atomic(&destination_meta, updated.as_bytes()) {
        let _ = fs::remove_file(&destination_path);
        return Err(error);
    }

    Ok(new_guid)
}

/// Makes a source-side entity name safe to use as one file name.
fn safe_file_part(name: &str) -> String {
    let mut cleaned = String::with_capacity(name.len());
    for character in name.chars() {
        if character.is_control()
            || matches!(
                character,
                '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|'
            )
        {
            cleaned.push('_');
        } else {
            cleaned.push(character);
        }
    }
    let trimmed = cleaned.trim().trim_end_matches('.').trim();
    if trimmed.is_empty() {
        "Mesh".to_owned()
    } else {
        trimmed.to_owned()
    }
}

/// A fresh path next to the source for a newly materialised asset.
///
/// The name is `source-stem.asset-name.<kind>` (for example
/// `Ball.Sphere.mesh`), with a numeric suffix if that path already exists.
fn new_asset_path(root: &Path, source: &str, name: &str, kind: AssetKind) -> String {
    let source_path = Path::new(source);
    let directory = source_path
        .parent()
        .map(|parent| parent.to_string_lossy().replace('\\', "/"))
        .unwrap_or_default();
    let stem = source_path
        .file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .unwrap_or_else(|| "Asset".to_owned());
    let base = format!("{stem}.{}", safe_file_part(name));
    let extension = asset_extension(kind);
    let mut suffix = 0u32;
    loop {
        let file = if suffix == 0 {
            format!("{base}.{extension}")
        } else {
            format!("{base}.{suffix}.{extension}")
        };
        let relative = if directory.is_empty() && !source.starts_with('/') {
            file
        } else if directory == "." {
            file
        } else {
            format!("{directory}/{file}")
        };
        let absolute = root.join(&relative);
        if !absolute.exists() && !root.join(project_record_path(&relative)).exists() {
            return relative;
        }
        suffix += 1;
    }
}

/// First-imports a glTF source's Mesh assets as real asset files.
///
/// Each mesh becomes one `.mesh` file next to the source plus one
/// `.mesh.meta` carrying its identity. The source's `.glb.meta` receives the
/// [`ImportRecord`] that references those guids. Everything else the loader can
/// extract stays out of this first cut.
pub fn import_source(root: &Path, source: &str, bytes: &[u8]) -> Result<ImportedSource, String> {
    if read_import_record(root, source)?.is_some() {
        return Err(format!(
            "`{source}` already has an import record; use reimport instead"
        ));
    }

    let inventory = gltf_source::inventory(bytes).map_err(|error| error.to_string())?;
    let extracted = extract_source_assets(bytes)?;
    if extracted.is_empty() {
        return Err(format!("`{source}` produces no Mesh assets"));
    }

    let mut assets = Vec::with_capacity(extracted.len());
    let mut entries = Vec::with_capacity(extracted.len());
    for asset in extracted {
        let hinted = inventory
            .iter()
            .find(|entry| entry.kind == asset.kind && entry.locator == asset.locator)
            .and_then(|entry| entry.guid);
        let guid = hinted.unwrap_or_else(AssetGuid::new);
        let path = new_asset_path(root, source, &asset.name, asset.kind);
        write_asset_file(root, &path, guid, &asset.value)?;
        let base = asset_fingerprint(&asset.name, &asset.value);
        entries.push(ImportEntry {
            guid,
            kind: asset.kind,
            name: asset.name.clone(),
            locator: asset.locator,
            base,
            source_lost: false,
        });
        assets.push(Asset {
            guid,
            path,
            value: asset.value,
        });
    }

    let record = ImportRecord {
        source_fingerprint: Fingerprint::new(bytes),
        entries,
    };
    save_import_record(root, source, &record)?;

    Ok(ImportedSource { assets, record })
}

/// One planned reimport: what today's source, the asset and the base say about
/// one imported asset.
#[derive(Clone, Debug, PartialEq)]
pub struct ReimportItem {
    /// The existing asset identity, when there is one. A `New` candidate only
    /// has whatever guid hint the source carried.
    pub guid: Option<AssetGuid>,
    /// The asset's semantic kind.
    pub kind: AssetKind,
    /// The current source-side (or, for `Missing`, recorded) display name.
    pub name: String,
    /// The source slot the item occupies (or used to occupy).
    pub locator: SourceLocator,
    /// What the comparison decided.
    pub disposition: ReimportDisposition,
}

/// The outcome of comparing one asset's base, its current source value and its
/// local asset file.
#[derive(Clone, Debug, PartialEq)]
pub enum ReimportDisposition {
    /// Source, local and base all agree.
    Unchanged,
    /// Only the source changed: re-reading the source can update this asset.
    SourceChanged,
    /// Only the local asset changed: reimport must leave it alone (it needs an
    /// export).
    LocalChanged,
    /// Both sides reached the same value; only the base needs rebasing.
    Converged,
    /// Both sides changed differently: show the three values and ask the user.
    Conflict {
        /// Fingerprint at the last successful sync.
        base: Fingerprint,
        /// The value the source now offers.
        source: Fingerprint,
        /// The current local asset's value.
        local: Fingerprint,
    },
    /// The source offers an asset with no recorded identity: a new asset.
    New,
    /// A recorded asset the source no longer offers: keep the asset, mark the
    /// source link lost.
    Missing,
    /// The source's identity claims disagree with the record — never guess.
    IdentityConflict(MatchConflictReason),
    /// The record names an asset whose `.mesh` file is gone.
    LocalMissing,
}

/// A reimport plan: a pure comparison of a fresh source file against its
/// import record and the current asset files. It mutates nothing.
#[derive(Clone, Debug, PartialEq)]
pub struct ReimportPlan {
    /// Project-relative source path.
    pub source: String,
    /// Fingerprint of the source bytes the plan was computed from.
    pub source_fingerprint: Fingerprint,
    /// Whether the source bytes differ from the record's last synced source.
    pub source_changed: bool,
    /// One item per candidate the source offers plus one per missing record
    /// entry, in source order then missing order.
    pub items: Vec<ReimportItem>,
}

impl ReimportPlan {
    /// Whether any item needs the user before anything may be applied.
    pub fn has_blocking_issues(&self) -> bool {
        self.items.iter().any(|item| {
            matches!(
                item.disposition,
                ReimportDisposition::Conflict { .. }
                    | ReimportDisposition::IdentityConflict(_)
                    | ReimportDisposition::LocalMissing
            )
        })
    }
}

/// Compares a fresh glTF source file with its import record and the local asset
/// files (looked up by guid in `assets`).
pub fn plan_reimport(
    assets: &AssetIndex,
    record: &ImportRecord,
    source: &str,
    bytes: &[u8],
) -> Result<ReimportPlan, String> {
    let inventory = gltf_source::inventory(bytes).map_err(|error| error.to_string())?;
    let extracted = extract_source_assets(bytes)?;

    let mut candidates = Vec::with_capacity(extracted.len());
    let mut source_fingerprints = Vec::with_capacity(extracted.len());
    for asset in &extracted {
        let entry = inventory
            .iter()
            .find(|entry| entry.kind == asset.kind && entry.locator == asset.locator);
        candidates.push(ImportCandidate {
            kind: asset.kind,
            name: asset.name.clone(),
            locator: asset.locator.clone(),
            guid: entry.and_then(|entry| entry.guid),
        });
        source_fingerprints.push(asset_fingerprint(&asset.name, &asset.value));
    }

    let matched = record.match_candidates(&candidates);
    let mut items = Vec::with_capacity(matched.candidates.len() + matched.missing.len());

    for (index, outcome) in matched.candidates.iter().enumerate() {
        let candidate = &candidates[index];
        let source_fingerprint = source_fingerprints[index];
        let mut item = ReimportItem {
            guid: None,
            kind: candidate.kind,
            name: candidate.name.clone(),
            locator: candidate.locator.clone(),
            disposition: ReimportDisposition::New,
        };
        match outcome {
            CandidateMatch::Existing(guid) => {
                item.guid = Some(*guid);
                let entry = record
                    .entry(*guid)
                    .expect("a matched candidate always has a record entry");
                let local = assets
                    .get(*guid)
                    .map(|asset| asset_fingerprint(&entry.name, &asset.value));
                item.disposition = match local {
                    None => ReimportDisposition::LocalMissing,
                    Some(local) => match classify(entry.base, source_fingerprint, local) {
                        SyncState::Synced => ReimportDisposition::Unchanged,
                        SyncState::SourceChanged => ReimportDisposition::SourceChanged,
                        SyncState::LocalChanged => ReimportDisposition::LocalChanged,
                        SyncState::Converged => ReimportDisposition::Converged,
                        SyncState::Conflict => ReimportDisposition::Conflict {
                            base: entry.base,
                            source: source_fingerprint,
                            local,
                        },
                    },
                };
            }
            CandidateMatch::New => {
                item.guid = candidate.guid;
            }
            CandidateMatch::Conflict(reason) => {
                item.disposition = ReimportDisposition::IdentityConflict(reason.reason.clone());
            }
        }
        items.push(item);
    }

    for guid in &matched.missing {
        let entry = record
            .entry(*guid)
            .expect("a missing guid always has a record entry");
        items.push(ReimportItem {
            guid: Some(*guid),
            kind: entry.kind,
            name: entry.name.clone(),
            locator: entry.locator.clone(),
            disposition: ReimportDisposition::Missing,
        });
    }

    Ok(ReimportPlan {
        source: source.to_owned(),
        source_fingerprint: Fingerprint::new(bytes),
        source_changed: Fingerprint::new(bytes) != record.source_fingerprint,
        items,
    })
}

/// What a clean reimport applied.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ReimportApplied {
    /// Assets whose value was taken from the source and whose base moved to
    /// the new value.
    pub updated: Vec<AssetGuid>,
    /// Assets created for source entries that were new.
    pub added: Vec<AssetGuid>,
    /// Assets the source no longer offers; kept, marked source-lost.
    pub missing: Vec<AssetGuid>,
    /// Assets whose local file changed only; left alone for export.
    pub local_changed: Vec<AssetGuid>,
    /// Assets that already agreed with the source.
    pub unchanged: usize,
}

/// Applies a reimport when the plan has no blocking issue.
pub fn apply_reimport(
    root: &Path,
    assets: &AssetIndex,
    source: &str,
    bytes: &[u8],
) -> Result<ReimportApplied, String> {
    let record = read_import_record(root, source)?
        .ok_or_else(|| format!("`{source}` has no import record"))?;
    let plan = plan_reimport(assets, &record, source, bytes)?;
    if plan.has_blocking_issues() {
        return Err(format!(
            "`{source}` needs a decision before reimport can apply"
        ));
    }

    let extracted = extract_source_assets(bytes)?;
    let by_locator: HashMap<String, &ExtractedSourceAsset> = extracted
        .iter()
        .map(|asset| (asset.locator.as_str().to_owned(), asset))
        .collect();

    let mut record = record;
    let old_record = record.clone();
    let mut applied = ReimportApplied::default();
    let mut staged_updates: Vec<(String, AssetValue)> = Vec::new();
    let mut staged_files: Vec<(String, AssetGuid, AssetValue)> = Vec::new();
    let mut rollback_values: Vec<(String, AssetValue)> = Vec::new();
    let mut created_paths: Vec<String> = Vec::new();

    for item in &plan.items {
        if item.disposition == ReimportDisposition::New {
            let asset = by_locator.get(item.locator.as_str()).ok_or_else(|| {
                format!(
                    "`{source}` planned a new asset at `{}` that extraction did not find",
                    item.locator
                )
            })?;
            let new_guid = item.guid.unwrap_or_else(AssetGuid::new);
            if record.entry(new_guid).is_some() || assets.get(new_guid).is_some() {
                return Err(format!("asset guid {new_guid} is already in use"));
            }
            let path = new_asset_path(root, source, &asset.name, asset.kind);
            record.entries.push(ImportEntry {
                guid: new_guid,
                kind: asset.kind,
                name: asset.name.clone(),
                locator: item.locator.clone(),
                base: asset_fingerprint(&asset.name, &asset.value),
                source_lost: false,
            });
            created_paths.push(path.clone());
            staged_files.push((path, new_guid, asset.value.clone()));
            applied.added.push(new_guid);
            continue;
        }
        let Some(guid) = item.guid else {
            continue;
        };

        match &item.disposition {
            ReimportDisposition::Unchanged => {
                applied.unchanged += 1;
                if let Some(entry) = record.entries.iter_mut().find(|entry| entry.guid == guid) {
                    entry.source_lost = false;
                }
            }
            ReimportDisposition::LocalChanged => {
                applied.local_changed.push(guid);
            }
            ReimportDisposition::SourceChanged | ReimportDisposition::Converged => {
                let asset = by_locator.get(item.locator.as_str()).ok_or_else(|| {
                    format!(
                        "`{source}` planned a changed asset at `{}` that extraction did not find",
                        item.locator
                    )
                })?;
                let local = assets
                    .get(guid)
                    .ok_or_else(|| format!("asset {guid} has no asset file"))?;
                rollback_values.push((local.path.clone(), local.value.clone()));
                staged_updates.push((local.path.clone(), asset.value.clone()));

                if let Some(entry) = record.entries.iter_mut().find(|entry| entry.guid == guid) {
                    entry.name = asset.name.clone();
                    entry.base = asset_fingerprint(&asset.name, &asset.value);
                    entry.source_lost = false;
                }
                applied.updated.push(guid);
            }
            ReimportDisposition::Missing => {
                if let Some(entry) = record.entries.iter_mut().find(|entry| entry.guid == guid) {
                    entry.source_lost = true;
                }
                applied.missing.push(guid);
            }
            ReimportDisposition::New
            | ReimportDisposition::Conflict { .. }
            | ReimportDisposition::IdentityConflict(_)
            | ReimportDisposition::LocalMissing => {
                unreachable!("a blocking disposition was rejected above")
            }
        }
    }

    record.source_fingerprint = plan.source_fingerprint;

    let commit = (|| -> Result<(), String> {
        for (path, value) in &staged_updates {
            write_asset_value(root, path, value)?;
        }
        for (path, guid, value) in &staged_files {
            write_asset_file(root, path, *guid, value)?;
        }
        save_import_record(root, source, &record)
    })();
    if let Err(error) = commit {
        for (path, value) in &rollback_values {
            let _ = write_asset_value(root, path, value);
        }
        for path in &created_paths {
            let abs = root.join(path);
            let _ = fs::remove_file(&abs);
            let _ = fs::remove_file(root.join(project_record_path(path)));
        }
        let _ = save_import_record(root, source, &old_record);
        return Err(error);
    }

    Ok(applied)
}

/// The user's answer to a content conflict: take the source's value, or keep
/// the local value (which leaves a local-only change for export).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConflictDecision {
    /// Adopt the source's value and move the base to it.
    UseSource,
    /// Keep the local value. Move the base to the source value, so the next
    /// plan sees a `LocalChanged` item that an export can push.
    KeepLocal,
}

/// Resolves one `Conflict` item in a reimport plan according to the user's
/// decision.
pub fn resolve_conflict(
    root: &Path,
    assets: &AssetIndex,
    source: &str,
    bytes: &[u8],
    guid: AssetGuid,
    decision: ConflictDecision,
) -> Result<(), String> {
    let mut record = read_import_record(root, source)?
        .ok_or_else(|| format!("`{source}` has no import record"))?;
    let plan = plan_reimport(assets, &record, source, bytes)?;
    let item = plan
        .items
        .iter()
        .find(|item| item.guid == Some(guid))
        .ok_or_else(|| format!("`{source}` has no plan item for asset {guid}"))?;
    if !matches!(item.disposition, ReimportDisposition::Conflict { .. }) {
        return Err(format!(
            "asset {guid} is not a content conflict (it is {:?})",
            item.disposition
        ));
    }

    let extracted = extract_source_assets(bytes)?;
    let asset = extracted
        .iter()
        .find(|asset| asset.locator == item.locator)
        .ok_or_else(|| format!("source no longer has the value at `{}`", item.locator))?;
    let entry = record
        .entries
        .iter_mut()
        .find(|entry| entry.guid == guid)
        .ok_or_else(|| format!("`{source}` has no record entry for asset {guid}"))?;

    match decision {
        ConflictDecision::UseSource => {
            let local = assets
                .get(guid)
                .ok_or_else(|| format!("asset {guid} has no asset file"))?;
            write_asset_value(root, &local.path, &asset.value)?;
            entry.name = asset.name.clone();
            entry.base = asset_fingerprint(&asset.name, &asset.value);
            entry.source_lost = false;
        }
        ConflictDecision::KeepLocal => {
            entry.base = asset_fingerprint(&asset.name, &asset.value);
        }
    }
    record.source_fingerprint = plan.source_fingerprint;
    save_import_record(root, source, &record)?;
    Ok(())
}

/// The result of a successful export: the new source bytes and the assets whose
/// base moved.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExportedSource {
    /// The rewritten GLB.
    pub bytes: Vec<u8>,
    /// The assets that were written back.
    pub exported: Vec<AssetGuid>,
}

/// Exports local-only changes of a glTF source's meshes back into the GLB.
pub fn export_source_meshes(
    root: &Path,
    assets: &AssetIndex,
    source: &str,
    bytes: &[u8],
) -> Result<ExportedSource, String> {
    let mut record = read_import_record(root, source)?
        .ok_or_else(|| format!("`{source}` has no import record"))?;
    let plan = plan_reimport(assets, &record, source, bytes)?;
    if plan.has_blocking_issues() {
        return Err(format!(
            "`{source}` needs a decision before export can apply"
        ));
    }

    let mut pending: Vec<(AssetGuid, usize, &Asset)> = Vec::new();
    for item in &plan.items {
        match item.disposition {
            ReimportDisposition::Unchanged => {}
            ReimportDisposition::LocalChanged => {
                let guid = item
                    .guid
                    .ok_or_else(|| format!("`{source}` has a local change without a guid"))?;
                let mesh = item
                    .locator
                    .as_str()
                    .strip_prefix("mesh/")
                    .and_then(|index| index.parse::<usize>().ok())
                    .ok_or_else(|| {
                        format!(
                            "`{source}` has a non-mesh local change at `{}`",
                            item.locator
                        )
                    })?;
                let local = assets
                    .get(guid)
                    .ok_or_else(|| format!("asset {guid} has no asset file"))?;
                pending.push((guid, mesh, local));
            }
            _ => {
                return Err(format!(
                    "`{source}` has an unresolved source-side change before export"
                ));
            }
        }
    }

    if pending.is_empty() {
        return Ok(ExportedSource {
            bytes: bytes.to_vec(),
            exported: Vec::new(),
        });
    }

    let mut edits = Vec::with_capacity(pending.len());
    for (guid, mesh, asset) in &pending {
        let AssetValue::Mesh(value) = &asset.value else {
            return Err(format!(
                "export of a non-mesh asset is not implemented (asset {guid})"
            ));
        };
        let name = record
            .entry(*guid)
            .map(|entry| entry.name.as_str())
            .unwrap_or_default();
        edits.push(MeshEdit {
            mesh: *mesh,
            name,
            value,
            guid: Some(*guid),
        });
    }
    let new_bytes = export_meshes(bytes, &edits).map_err(|error| error.to_string())?;

    for (guid, _, asset) in &pending {
        if let Some(entry) = record.entries.iter_mut().find(|entry| entry.guid == *guid) {
            let base = asset_fingerprint(&entry.name, &asset.value);
            entry.base = base;
            entry.source_lost = false;
        }
    }
    record.source_fingerprint = Fingerprint::new(&new_bytes);
    save_import_record(root, source, &record)?;

    Ok(ExportedSource {
        bytes: new_bytes,
        exported: pending.into_iter().map(|(guid, _, _)| guid).collect(),
    })
}

fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let parent = path
        .parent()
        .ok_or_else(|| format!("{} has no parent directory", path.display()))?;
    fs::create_dir_all(parent).map_err(|error| format!("{}: {error}", parent.display()))?;
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| format!("{} has no file name", path.display()))?;
    let temp = path.with_file_name(format!(".{name}.tmp-{}", std::process::id()));
    fs::write(&temp, bytes).map_err(|error| format!("{}: {error}", temp.display()))?;
    fs::rename(&temp, path).map_err(|error| {
        let _ = fs::remove_file(&temp);
        format!("{}: {error}", path.display())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(name: &str) -> Vec<u8> {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../res/models")
            .join(name);
        fs::read(&path).unwrap_or_else(|error| panic!("read {}: {error}", path.display()))
    }

    fn root() -> tempfile::TempDir {
        tempfile::tempdir().unwrap()
    }

    fn import(root: &Path, source: &str, bytes: &[u8]) -> ImportedSource {
        import_source(root, source, bytes).unwrap()
    }

    fn index(root: &Path) -> AssetIndex {
        AssetIndex::load(root).unwrap()
    }

    #[test]
    fn checked_in_project_records_build_a_valid_catalog() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .expect("the workspace root is the project root");
        let catalog = AssetCatalog::load(root).unwrap();
        assert!(
            catalog
                .assets()
                .any(|asset| asset.asset_type.as_str() == "texture")
        );
        assert!(
            catalog
                .assets()
                .any(|asset| asset.asset_type.as_str() == "material")
        );
        assert!(
            catalog
                .assets()
                .any(|asset| asset.asset_type.as_str() == "shader")
        );
        assert!(
            catalog
                .assets()
                .any(|asset| asset.asset_type.as_str() == "mesh")
        );
        assert!(
            catalog
                .assets()
                .any(|asset| asset.asset_type.as_str() == "audio")
        );
    }

    #[test]
    fn first_import_writes_one_mesh_file_with_its_meta_and_the_source_record() {
        let dir = root();
        let root = dir.path();
        let bytes = sample("Ball.glb");
        let imported = import(root, "res/models/Ball.glb", &bytes);

        assert_eq!(imported.assets.len(), 1);
        assert_eq!(imported.record.entries.len(), 1);
        let asset = &imported.assets[0];
        assert_eq!(asset.kind(), AssetKind::Mesh);
        assert_eq!(asset.path, "res/models/Ball.Sphere.mesh");
        assert!(root.join(&asset.path).is_file());
        assert!(root.join("res/models/Ball.Sphere.mesh.meta").is_file());
        assert!(root.join("res/models/Ball.glb.meta").is_file());

        // The asset file has the value only; identity is in its project record.
        let text = fs::read_to_string(root.join(&asset.path)).unwrap();
        assert!(text.contains("primitives"));
        assert!(!text.contains(&asset.guid.to_string()));

        // The asset record carries the guid; the source record references it.
        let meta = AssetMetaMinimal::deserialize(
            &fs::read(root.join("res/models/Ball.Sphere.mesh.meta")).unwrap(),
        )
        .unwrap();
        assert_eq!(meta.project.unwrap().asset.unwrap().guid, asset.guid);
        let record = read_import_record(root, "res/models/Ball.glb")
            .unwrap()
            .unwrap();
        assert_eq!(record.entries[0].guid, asset.guid);
        assert_eq!(record.entries[0].locator.as_str(), "mesh/0");
        assert_eq!(
            record.entries[0].base,
            asset_fingerprint(&record.entries[0].name, &asset.value)
        );

        // No Model entry/file in this cut.
        assert!(
            record
                .entries
                .iter()
                .all(|entry| entry.kind == AssetKind::Mesh)
        );
        assert!(!root.join("res/models/Ball.Scene.model").exists());
    }

    #[test]
    fn duplicating_an_asset_assigns_a_new_guid_and_keeps_loader_settings() {
        let dir = root();
        let root = dir.path();
        let imported = import(root, "res/models/Ball.glb", &sample("Ball.glb"));
        let original = &imported.assets[0];
        let copy_path = "res/models/Ball.Sphere.copy.mesh";

        let copy_guid = duplicate_asset_file(root, &original.path, copy_path).unwrap();
        assert_ne!(copy_guid, original.guid);

        let catalog = AssetCatalog::load(root).unwrap();
        assert_eq!(catalog.len(), 2);
        assert_eq!(catalog.get(copy_guid).unwrap().asset_type.as_str(), "mesh");
        assert_eq!(catalog.get(original.guid).unwrap().path, original.path);

        let copy_meta = AssetMetaMinimal::deserialize(
            &fs::read(root.join(project_record_path(copy_path))).unwrap(),
        )
        .unwrap();
        let copy_identity = copy_meta.project.unwrap().asset.unwrap();
        assert_eq!(copy_identity.guid, copy_guid);
        assert_eq!(copy_identity.asset_type.as_str(), "mesh");
        assert!(
            fs::read_to_string(root.join(project_record_path(copy_path)))
                .unwrap()
                .contains("kairos_graphics::mesh::MeshLoader"),
            "the copy must keep the loader action"
        );

        let record = read_import_record(root, "res/models/Ball.glb")
            .unwrap()
            .unwrap();
        assert_eq!(record.entries.len(), 1);
        assert_eq!(record.entries[0].guid, original.guid);
        assert!(
            duplicate_asset_file(root, "res/models/Ball.glb", "res/models/Ball.copy.glb").is_err(),
            "a source-only file is not an asset and cannot be identity-copied"
        );
    }

    #[test]
    fn the_index_reads_the_value_from_the_asset_file_and_the_guid_from_its_meta() {
        let dir = root();
        let root = dir.path();
        let imported = import(root, "res/models/Ball.glb", &sample("Ball.glb"));

        let index = index(root);
        assert_eq!(index.assets().len(), 1);
        let asset = index.get(imported.assets[0].guid).unwrap();
        assert_eq!(asset.path, imported.assets[0].path);
        assert_eq!(asset.value, imported.assets[0].value);
    }

    #[test]
    fn a_second_first_import_of_the_same_source_is_refused() {
        let dir = root();
        let root = dir.path();
        let bytes = sample("Ball.glb");
        import(root, "res/models/Ball.glb", &bytes);
        assert!(import_source(root, "res/models/Ball.glb", &bytes).is_err());
    }

    #[test]
    fn source_records_are_projected_from_source_sidecars() {
        let dir = root();
        let root = dir.path();
        let imported = import(root, "res/models/Ball.glb", &sample("Ball.glb"));
        let records = source_records(root).unwrap();
        assert_eq!(records.len(), 1);
        assert_eq!(records["res/models/Ball.glb"], imported.record);
    }

    #[test]
    fn an_unchanged_source_plans_the_asset_as_unchanged() {
        let dir = root();
        let root = dir.path();
        let bytes = sample("Ball.glb");
        let imported = import(root, "res/models/Ball.glb", &bytes);
        let plan = plan_reimport(
            &index(root),
            &imported.record,
            "res/models/Ball.glb",
            &bytes,
        )
        .unwrap();
        assert_eq!(plan.items[0].disposition, ReimportDisposition::Unchanged);
    }

    #[test]
    fn a_local_file_edit_alone_is_local_changed() {
        let dir = root();
        let root = dir.path();
        let bytes = sample("Ball.glb");
        let imported = import(root, "res/models/Ball.glb", &bytes);
        let path = &imported.assets[0].path;
        let text = fs::read_to_string(root.join(path)).unwrap();
        let mut value: AssetValue = ron::from_str(&text).unwrap();
        let AssetValue::Mesh(mesh) = &mut value else {
            panic!("mesh")
        };
        mesh.primitives[0].mesh.vertices[0].position[0] += 0.25;
        write_asset_value(root, path, &value).unwrap();

        let plan = plan_reimport(
            &index(root),
            &imported.record,
            "res/models/Ball.glb",
            &bytes,
        )
        .unwrap();
        assert_eq!(plan.items[0].disposition, ReimportDisposition::LocalChanged);
    }

    #[test]
    fn a_source_value_edit_alone_is_source_changed_and_apply_rewrites_the_asset() {
        let dir = root();
        let root = dir.path();
        let bytes = sample("Ball.glb");
        let imported = import(root, "res/models/Ball.glb", &bytes);
        // Rename the mesh in the source: a source-side name change.
        let changed = rename_mesh(&bytes, "From Source");
        planted_source(root, "res/models/Ball.glb", &changed);

        let plan = plan_reimport(
            &index(root),
            &imported.record,
            "res/models/Ball.glb",
            &changed,
        )
        .unwrap();
        assert_eq!(
            plan.items[0].disposition,
            ReimportDisposition::SourceChanged
        );
        let applied = apply_reimport(root, &index(root), "res/models/Ball.glb", &changed).unwrap();
        assert_eq!(applied.updated.len(), 1);
        let record = read_import_record(root, "res/models/Ball.glb")
            .unwrap()
            .unwrap();
        assert_eq!(record.entries[0].name, "From Source");
    }

    #[test]
    fn editing_both_sides_differently_is_a_conflict_and_use_source_resolves_it() {
        let dir = root();
        let root = dir.path();
        let bytes = sample("Ball.glb");
        let imported = import(root, "res/models/Ball.glb", &bytes);
        let path = &imported.assets[0].path;
        let text = fs::read_to_string(root.join(path)).unwrap();
        let mut value: AssetValue = ron::from_str(&text).unwrap();
        let AssetValue::Mesh(mesh) = &mut value else {
            panic!("mesh")
        };
        mesh.primitives[0].mesh.vertices[0].position[0] += 0.25;
        write_asset_value(root, path, &value).unwrap();

        let changed = rename_mesh(&bytes, "From Source");
        planted_source(root, "res/models/Ball.glb", &changed);
        let plan = plan_reimport(
            &index(root),
            &imported.record,
            "res/models/Ball.glb",
            &changed,
        )
        .unwrap();
        assert!(matches!(
            plan.items[0].disposition,
            ReimportDisposition::Conflict { .. }
        ));
        resolve_conflict(
            root,
            &index(root),
            "res/models/Ball.glb",
            &changed,
            imported.assets[0].guid,
            ConflictDecision::UseSource,
        )
        .unwrap();
        let after = index(root);
        assert_eq!(
            after.get(imported.assets[0].guid).unwrap().value,
            AssetValue::Mesh(extract_meshes(&changed).unwrap()[0].value.clone()),
        );
    }

    #[test]
    fn export_writes_a_local_mesh_edit_back_into_the_source() {
        let dir = root();
        let root = dir.path();
        let bytes = sample("Ball.glb");
        let imported = import(root, "res/models/Ball.glb", &bytes);
        let path = &imported.assets[0].path;
        let text = fs::read_to_string(root.join(path)).unwrap();
        let mut value: AssetValue = ron::from_str(&text).unwrap();
        let AssetValue::Mesh(mesh) = &mut value else {
            panic!("mesh")
        };
        mesh.primitives[0].mesh.vertices[0].position[0] += 0.25;
        write_asset_value(root, path, &value).unwrap();

        let exported =
            export_source_meshes(root, &index(root), "res/models/Ball.glb", &bytes).unwrap();
        assert_eq!(exported.exported, vec![imported.assets[0].guid]);
        assert_ne!(exported.bytes, bytes);
        let after = plan_reimport(
            &index(root),
            &read_import_record(root, "res/models/Ball.glb")
                .unwrap()
                .unwrap(),
            "res/models/Ball.glb",
            &exported.bytes,
        )
        .unwrap();
        assert_eq!(after.items[0].disposition, ReimportDisposition::Unchanged);
    }

    /// Rewrite the glTF JSON `meshes[0].name`, keeping the binary chunk.
    fn rename_mesh(bytes: &[u8], name: &str) -> Vec<u8> {
        let json_len = u32::from_le_bytes(bytes[12..16].try_into().unwrap()) as usize;
        let mut document: serde_json::Value =
            serde_json::from_slice(&bytes[20..20 + json_len]).unwrap();
        let bin_start = 20 + json_len;
        let bin_len =
            u32::from_le_bytes(bytes[bin_start..bin_start + 4].try_into().unwrap()) as usize;
        let bin = &bytes[bin_start + 8..bin_start + 8 + bin_len];
        document["meshes"][0]["name"] = serde_json::Value::from(name);
        let json = serde_json::to_vec(&document).unwrap();
        let padded_json = json.len().div_ceil(4) * 4;
        let padded_bin = bin.len().div_ceil(4) * 4;
        let total = 12 + 8 + padded_json + 8 + padded_bin;
        let mut out = Vec::with_capacity(total);
        out.extend_from_slice(b"glTF");
        out.extend_from_slice(&2u32.to_le_bytes());
        out.extend_from_slice(&(total as u32).to_le_bytes());
        out.extend_from_slice(&(padded_json as u32).to_le_bytes());
        out.extend_from_slice(&0x4E4F_534Au32.to_le_bytes());
        out.extend_from_slice(&json);
        out.resize(12 + 8 + padded_json, b' ');
        out.extend_from_slice(&(padded_bin as u32).to_le_bytes());
        out.extend_from_slice(&0x004E_4942u32.to_le_bytes());
        out.extend_from_slice(bin);
        out.resize(total, 0);
        out
    }

    fn planted_source(root: &Path, source: &str, bytes: &[u8]) {
        let path = root.join(source);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, bytes).unwrap();
    }
}
