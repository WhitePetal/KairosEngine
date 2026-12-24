//! Host side of source-asset import and conflict prompts.
//!
//! The pure source-file → asset logic lives in `kairos_engine::asset::import`.
//! This
//! module is the bridge the reducer talks to: it finds unrecorded source files
//! whose extension a known format owns, imports them, reads the per-source
//! import records and turns a blocking plan into the dialog data core owns.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::sync::atomic::AtomicBool;

use kairos_editor_core::project::{NodeKind, ProjectAction, ScanPolicy, ScanReason};
use kairos_editor_core::{
    Action, SourceConflict, SourceConflictDetail, SourceSyncAction, SourceSyncChoice,
    SourceSyncDialog,
};
use kairos_editor_paths::LIBRARY_DIR;
use kairos_engine::asset::import::{
    ConflictDecision, ImportRecord, LocalAssetIndex, MatchConflictReason, ReimportDisposition,
    ReimportPlan, SourceFormat, apply_reimport, export_source, import_source, plan_reimport,
    read_import_record, resolve_conflict,
};
use kairos_engine::asset::project::PROJECT_RECORD_SUFFIX;
use kairos_engine::graphics::gltf_import::GltfFormat;

/// The source format this editor build imports.
const GLTF: GltfFormat = GltfFormat;

/// Every file below `root` according to the project's scan policy, sorted.
/// `.kairosignore` and the `Library` system root are honoured by that scan.
fn project_files(root: &Path) -> Vec<String> {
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
            NodeKind::File => Some(entry.path.as_str().to_owned()),
            _ => None,
        })
        .collect();
    files.sort();
    files
}

/// The source files below `root` whose extension a known format owns.
fn source_files(root: &Path) -> Vec<String> {
    project_files(root)
        .into_iter()
        .filter(|path| {
            !path.starts_with("Library/")
                && Path::new(path)
                    .extension()
                    .and_then(|extension| extension.to_str())
                    .is_some_and(|extension| {
                        GLTF.extensions()
                            .iter()
                            .any(|known| known.eq_ignore_ascii_case(extension))
                    })
        })
        .collect()
}

/// Every source project record with an import record, keyed by the project-relative
/// source path. This is a projection of the project records, not an independent
/// ledger.
pub(crate) fn source_records(root: &Path) -> Result<BTreeMap<String, ImportRecord>, String> {
    let mut records = BTreeMap::new();
    for record_path in project_files(root) {
        if Path::new(record_path.as_str()).starts_with(LIBRARY_DIR) {
            continue;
        }
        let Some(source) = record_path.strip_suffix(PROJECT_RECORD_SUFFIX) else {
            continue;
        };
        if let Some(record) = read_import_record(root, source)? {
            records.insert(source.to_owned(), record);
        }
    }
    Ok(records)
}

/// First import: every source file without an import record gets its asset files
/// and record now. There is no separate "first import" UI step.
///
/// Returns whether anything was imported, so the caller can ask for a project
/// rescan: the new asset files are ordinary project files.
fn ensure_imported(root: &Path) -> Result<bool, String> {
    let mut imported = false;
    for source in source_files(root) {
        if read_import_record(root, &source)?.is_some() {
            continue;
        }
        let bytes = fs::read(root.join(&source))
            .map_err(|error| format!("{source}: reading the source failed: {error}"))?;
        let result = import_source(&GLTF, root, &source, &bytes)?;
        kairos_log::info!(
            target: "kairos_editor",
            "source import: {source} -> {} assets",
            result.assets.len()
        );
        imported = true;
    }
    Ok(imported)
}

/// After an import created files under the project root, the Project Tree must
/// scan again to show them. This is a normal filesystem rescan, not a tree hook:
/// the new asset files are ordinary files.
fn rescan_after_import(imported: bool, mut actions: Vec<Action>) -> Vec<Action> {
    if imported {
        actions.push(Action::Project(ProjectAction::ScanRequested {
            reason: ScanReason::Manual,
            focus: None,
        }));
    }
    actions
}

/// Compares every recorded source. The first one whose plan has a blocking
/// item becomes the dialog the user sees; `[]` when there is nothing to ask.
pub(crate) fn check(root: &Path) -> Vec<Action> {
    match ensure_imported(root) {
        Ok(imported) => rescan_after_import(imported, check_inner(root)),
        Err(error) => failed(error),
    }
}

fn check_inner(root: &Path) -> Vec<Action> {
    let records = match source_records(root) {
        Ok(records) => records,
        Err(error) => return failed(error),
    };
    let index = match LocalAssetIndex::load(&GLTF, root) {
        Ok(index) => index,
        Err(error) => return failed(error),
    };

    for (source, record) in &records {
        let bytes = match fs::read(root.join(source)) {
            Ok(bytes) => bytes,
            Err(error) => return failed(format!("{source}: reading the source failed: {error}")),
        };
        match plan_reimport(&GLTF, &index, record, source, &bytes) {
            Ok(plan) if plan.has_blocking_issues() => {
                return vec![Action::SourceSync(SourceSyncAction::Prompt(dialog_for(
                    &plan,
                )))];
            }
            Ok(_) => {}
            Err(error) => return failed(error),
        }
    }
    Vec::new()
}

/// The explicit "reimport sources" action: every recorded source whose plan is
/// clean is applied; the first blocking source becomes a prompt instead.
pub(crate) fn reimport_all(root: &Path) -> Vec<Action> {
    match ensure_imported(root) {
        Ok(imported) => rescan_after_import(imported, reimport_all_inner(root)),
        Err(error) => failed(error),
    }
}

fn reimport_all_inner(root: &Path) -> Vec<Action> {
    let records = match source_records(root) {
        Ok(records) => records,
        Err(error) => return failed(error),
    };
    for (source, record) in &records {
        let bytes = match fs::read(root.join(source)) {
            Ok(bytes) => bytes,
            Err(error) => return failed(format!("{source}: reading the source failed: {error}")),
        };
        let index = match LocalAssetIndex::load(&GLTF, root) {
            Ok(index) => index,
            Err(error) => return failed(error),
        };
        let plan = match plan_reimport(&GLTF, &index, record, source, &bytes) {
            Ok(plan) => plan,
            Err(error) => return failed(error),
        };
        if plan.has_blocking_issues() {
            return vec![Action::SourceSync(SourceSyncAction::Prompt(dialog_for(
                &plan,
            )))];
        }
        if let Err(error) = apply_reimport(&GLTF, root, &index, source, &bytes) {
            return failed(error);
        }
    }
    Vec::new()
}

/// The explicit "export changes" action: every source with local-only changes
/// is written back to its file. A blocking plan becomes the conflict dialog
/// instead; an export the value cannot represent becomes a failure prompt.
pub(crate) fn export_all(root: &Path) -> Vec<Action> {
    export_all_inner(root)
}

fn export_all_inner(root: &Path) -> Vec<Action> {
    let records = match source_records(root) {
        Ok(records) => records,
        Err(error) => return failed(error),
    };
    for (source, record) in &records {
        let path = root.join(source);
        let bytes = match fs::read(&path) {
            Ok(bytes) => bytes,
            Err(error) => return failed(format!("{source}: reading the source failed: {error}")),
        };
        let index = match LocalAssetIndex::load(&GLTF, root) {
            Ok(index) => index,
            Err(error) => return failed(error),
        };
        let plan = match plan_reimport(&GLTF, &index, record, source, &bytes) {
            Ok(plan) => plan,
            Err(error) => return failed(error),
        };
        if plan.has_blocking_issues() {
            return vec![Action::SourceSync(SourceSyncAction::Prompt(dialog_for(
                &plan,
            )))];
        }
        if !plan
            .items
            .iter()
            .any(|item| item.disposition == ReimportDisposition::LocalChanged)
        {
            continue;
        }
        let exported = match export_source(&GLTF, root, &index, source, &bytes) {
            Ok(exported) => exported,
            Err(error) => return failed(error),
        };
        if exported.exported.is_empty() {
            continue;
        }
        if let Err(error) = write_atomic(&path, &exported.bytes) {
            return failed(error);
        }
    }
    Vec::new()
}

fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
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

/// Applies one user answer to every content conflict of `source`, then asks
/// the host to continue with the next source (or reports a still-blocked plan
/// by prompting again).
pub(crate) fn resolve(root: &Path, source: &str, choice: SourceSyncChoice) -> Vec<Action> {
    resolve_inner(root, source, choice)
}

fn resolve_inner(root: &Path, source: &str, choice: SourceSyncChoice) -> Vec<Action> {
    let bytes = match fs::read(root.join(source)) {
        Ok(bytes) => bytes,
        Err(error) => return failed(format!("{source}: reading the source failed: {error}")),
    };
    let record = match read_import_record(root, source) {
        Ok(Some(record)) => record,
        Ok(None) => return failed(format!("`{source}` has no import record")),
        Err(error) => return failed(error),
    };
    let index = match LocalAssetIndex::load(&GLTF, root) {
        Ok(index) => index,
        Err(error) => return failed(error),
    };
    let plan = match plan_reimport(&GLTF, &index, &record, source, &bytes) {
        Ok(plan) => plan,
        Err(error) => return failed(error),
    };

    let decision = match choice {
        SourceSyncChoice::UseSource => ConflictDecision::UseSource,
        SourceSyncChoice::KeepLocal => ConflictDecision::KeepLocal,
    };
    for item in &plan.items {
        if matches!(item.disposition, ReimportDisposition::Conflict { .. }) {
            if let Some(guid) = item.guid {
                // `resolve_conflict` re-plans and writes, so re-read the index
                // after each answer rather than reusing an already-stale one.
                let index = match LocalAssetIndex::load(&GLTF, root) {
                    Ok(index) => index,
                    Err(error) => return failed(error),
                };
                if let Err(error) =
                    resolve_conflict(&GLTF, root, &index, source, &bytes, guid, decision)
                {
                    return failed(error);
                }
            }
        }
    }

    let index = match LocalAssetIndex::load(&GLTF, root) {
        Ok(index) => index,
        Err(error) => return failed(error),
    };
    let record = match read_import_record(root, source) {
        Ok(Some(record)) => record,
        Ok(None) => return failed(format!("`{source}` has no import record")),
        Err(error) => return failed(error),
    };
    let plan = match plan_reimport(&GLTF, &index, &record, source, &bytes) {
        Ok(plan) => plan,
        Err(error) => return failed(error),
    };
    if plan.has_blocking_issues() {
        return vec![Action::SourceSync(SourceSyncAction::Prompt(dialog_for(
            &plan,
        )))];
    }
    if let Err(error) = apply_reimport(&GLTF, root, &index, source, &bytes) {
        return failed(error);
    }
    check_inner(root)
}

fn failed(message: impl Into<String>) -> Vec<Action> {
    let message = message.into();
    kairos_log::warn!(target: "kairos_editor", "source sync: {message}");
    vec![Action::SourceSync(SourceSyncAction::Failed(message))]
}

/// Turns a blocking plan into the dialog data the core slice owns.
fn dialog_for(plan: &ReimportPlan) -> SourceSyncDialog {
    let conflicts: Vec<SourceConflict> = plan
        .items
        .iter()
        .filter_map(|item| {
            let detail = match &item.disposition {
                ReimportDisposition::Conflict {
                    base,
                    source,
                    local,
                } => SourceConflictDetail::Content {
                    base: base.to_string(),
                    source: source.to_string(),
                    local: local.to_string(),
                },
                ReimportDisposition::IdentityConflict(reason) => {
                    SourceConflictDetail::Identity(identity_reason(reason))
                }
                ReimportDisposition::LocalMissing => SourceConflictDetail::LocalMissing,
                _ => return None,
            };
            Some(SourceConflict {
                guid: item.guid.map(|guid| guid.to_string()).unwrap_or_default(),
                kind: item.kind.as_str().to_owned(),
                name: item.name.clone(),
                detail,
            })
        })
        .collect();
    let all_content = conflicts
        .iter()
        .all(|conflict| matches!(conflict.detail, SourceConflictDetail::Content { .. }));
    SourceSyncDialog {
        source: plan.source.clone(),
        conflicts,
        all_content,
    }
}

fn identity_reason(reason: &MatchConflictReason) -> String {
    match reason {
        MatchConflictReason::KindChanged {
            recorded, source, ..
        } => format!(
            "the source changed the kind from {} to {}",
            recorded.label(),
            source.label()
        ),
        MatchConflictReason::DisagreeingHints { .. } => {
            "the source's guid and locator point at different assets".to_owned()
        }
        MatchConflictReason::UnknownGuidAtKnownLocator { locator } => {
            format!("the source names another asset at `{locator}`")
        }
        MatchConflictReason::DuplicateClaim { .. } => {
            "two source entries claim one asset".to_owned()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kairos_editor_core::SourceSyncAction;
    use kairos_engine::asset::import::{
        AssetGuid, AssetKind, ReimportDisposition, import_source, plan_reimport,
    };
    use kairos_engine::graphics::gltf_extract::{GltfAssetValue, extract_meshes};

    const SOURCE: &str = "res/models/Ball.glb";

    fn sample() -> Vec<u8> {
        std::fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join("../res/models/Ball.glb")).unwrap()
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

    fn make_root() -> tempfile::TempDir {
        tempfile::tempdir().unwrap()
    }

    fn write_source(root: &Path, bytes: &[u8]) {
        let path = root.join(SOURCE);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, bytes).unwrap();
    }

    /// Change the first vertex of the one local Mesh asset (a local value edit).
    fn edit_local_vertex(root: &Path, guid: AssetGuid) {
        let index = LocalAssetIndex::load(&GLTF, root).unwrap();
        let asset = index.get(guid).unwrap();
        let text = std::fs::read_to_string(root.join(&asset.path)).unwrap();
        let mut value: GltfAssetValue = ron::from_str(&text).unwrap();
        let GltfAssetValue::Mesh(mesh) = &mut value else {
            panic!("mesh")
        };
        mesh.primitives[0].mesh.vertices[0].position[0] += 0.25;
        kairos_engine::asset::import::write_asset_value(root, &asset.path, &value).unwrap();
    }

    /// A project whose only source has a content conflict: the source mesh was
    /// renamed "From Source", the local Mesh file was edited.
    fn conflicted() -> (tempfile::TempDir, AssetGuid) {
        let dir = make_root();
        let root = dir.path();
        write_source(root, &sample());
        let imported = import_source(&GLTF, root, SOURCE, &sample()).unwrap();
        let guid = imported.assets[0].guid;
        edit_local_vertex(root, guid);
        write_source(root, &rename_mesh(&sample(), "From Source"));
        (dir, guid)
    }

    #[test]
    fn check_turns_a_content_conflict_into_a_dialog() {
        let (dir, guid) = conflicted();
        let actions = check(dir.path());
        let [Action::SourceSync(SourceSyncAction::Prompt(dialog))] = actions.as_slice() else {
            panic!("expected one prompt, got {actions:?}");
        };
        assert_eq!(dialog.source, SOURCE);
        assert!(dialog.all_content);
        assert_eq!(dialog.conflicts.len(), 1);
        assert_eq!(dialog.conflicts[0].guid, guid.to_string());
        assert_eq!(dialog.conflicts[0].kind, "mesh");
        assert!(matches!(
            dialog.conflicts[0].detail,
            SourceConflictDetail::Content { .. }
        ));
    }

    #[test]
    fn a_conflict_resolved_with_source_reapplies_and_settles() {
        let (dir, guid) = conflicted();
        let actions = resolve(dir.path(), SOURCE, SourceSyncChoice::UseSource);
        assert!(
            actions.is_empty(),
            "no further prompt expected: {actions:?}"
        );
        let index = LocalAssetIndex::load(&GLTF, dir.path()).unwrap();
        let asset = index.get(guid).unwrap();
        let source = extract_meshes(&sample()).unwrap();
        assert_eq!(asset.value, GltfAssetValue::Mesh(source[0].value.clone()));
    }

    #[test]
    fn a_conflict_kept_local_becomes_an_exportable_change() {
        let (dir, _guid) = conflicted();
        let actions = resolve(dir.path(), SOURCE, SourceSyncChoice::KeepLocal);
        assert!(
            actions.is_empty(),
            "no further prompt expected: {actions:?}"
        );
        let index = LocalAssetIndex::load(&GLTF, dir.path()).unwrap();
        let record = read_import_record(dir.path(), SOURCE).unwrap().unwrap();
        let bytes = std::fs::read(dir.path().join(SOURCE)).unwrap();
        let plan = plan_reimport(&GLTF, &index, &record, SOURCE, &bytes).unwrap();
        assert_eq!(plan.items[0].disposition, ReimportDisposition::LocalChanged);
        assert_eq!(extract_meshes(&bytes).unwrap().len(), 1);
    }

    #[test]
    fn check_reports_a_missing_source_as_a_failure_prompt() {
        let (dir, _) = conflicted();
        std::fs::remove_file(dir.path().join(SOURCE)).unwrap();
        let actions = check(dir.path());
        assert!(matches!(
            actions.as_slice(),
            [Action::SourceSync(SourceSyncAction::Failed(_))]
        ));
    }

    #[test]
    fn export_all_writes_back_a_local_value_change() {
        let dir = make_root();
        let root = dir.path();
        let bytes = sample();
        write_source(root, &bytes);
        let imported = import_source(&GLTF, root, SOURCE, &bytes).unwrap();
        let guid = imported.assets[0].guid;
        edit_local_vertex(root, guid);

        let actions = export_all(root);
        assert!(actions.is_empty(), "export reported: {actions:?}");
        let written = std::fs::read(root.join(SOURCE)).unwrap();
        assert_ne!(written, bytes);
        let index = LocalAssetIndex::load(&GLTF, root).unwrap();
        let record = read_import_record(root, SOURCE).unwrap().unwrap();
        let after = plan_reimport(&GLTF, &index, &record, SOURCE, &written).unwrap();
        assert!(
            after
                .items
                .iter()
                .all(|item| item.disposition == ReimportDisposition::Unchanged)
        );
    }

    #[test]
    fn first_check_imports_an_unrecorded_glb_and_asks_for_a_rescan() {
        let dir = make_root();
        let root = dir.path();
        write_source(root, &sample());

        let actions = check(root);
        assert!(actions.iter().any(|action| matches!(
            action,
            Action::Project(ProjectAction::ScanRequested {
                reason: ScanReason::Manual,
                ..
            })
        )));
        assert!(read_import_record(root, SOURCE).unwrap().is_some());
        assert!(root.join("res/models/Ball.Sphere.mesh").is_file());
        assert!(root.join("res/models/Ball.Sphere.mesh.meta").is_file());
    }

    fn clean_change() -> (tempfile::TempDir, AssetGuid) {
        let dir = make_root();
        let root = dir.path();
        let bytes = sample();
        write_source(root, &bytes);
        let imported = import_source(&GLTF, root, SOURCE, &bytes).unwrap();
        let guid = imported.assets[0].guid;
        write_source(root, &rename_mesh(&bytes, "From Source"));
        (dir, guid)
    }

    #[test]
    fn explicit_reimport_applies_a_clean_source_change() {
        let (dir, guid) = clean_change();
        let actions = reimport_all(dir.path());
        assert!(actions.is_empty(), "a clean source is applied: {actions:?}");
        let index = LocalAssetIndex::load(&GLTF, dir.path()).unwrap();
        let record = read_import_record(dir.path(), SOURCE).unwrap().unwrap();
        assert_eq!(record.entry(guid).unwrap().name, "From Source");
        assert_eq!(index.get(guid).unwrap().kind(), AssetKind::Mesh);
    }

    #[test]
    fn explicit_reimport_prompts_on_a_conflict_without_overwriting() {
        let (dir, guid) = conflicted();
        let actions = reimport_all(dir.path());
        assert!(matches!(
            actions.as_slice(),
            [Action::SourceSync(SourceSyncAction::Prompt(_))]
        ));
        let index = LocalAssetIndex::load(&GLTF, dir.path()).unwrap();
        assert!(index.get(guid).is_some());
    }

    /// Run once by hand to materialise this checkout's `.mesh` asset files:
    /// `cargo test -p kairos_editor_app --bins seed_this_repository -- --ignored`.
    #[test]
    #[ignore = "writes .mesh assets and import records into this checkout"]
    fn seed_this_repository() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .expect("the crate sits below the workspace root");
        let actions = check(root);
        assert!(
            !actions
                .iter()
                .any(|action| matches!(action, Action::SourceSync(SourceSyncAction::Failed(_)))),
            "{actions:?}"
        );
    }
}
