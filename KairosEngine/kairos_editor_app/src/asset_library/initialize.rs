//! Turn an existing content tree into a library without rewriting its assets.
use super::{
    bindings, scan,
    write::{BatchError, WriteBatch, WriteTransaction},
};
use kairos_editor_asset_library::{
    AssetTypeRegistry, IndexState, LIBRARY_INDEX_FILE, LIBRARY_MANIFEST_FILE, LibraryBinding,
    LibraryManifest, LibrarySnapshot,
};
use kairos_editor_core::asset_libraries::InitializationPlan;
use std::{fs, path::Path};

/// Scan with the proposed manifest in memory. In particular, never create and
/// remove a temporary manifest in a directory selected for preview.
pub(super) fn preview(
    project: &Path,
    directory: &Path,
    manifest: LibraryManifest,
    contracts: &AssetTypeRegistry,
) -> Result<InitializationPlan, String> {
    manifest.validate().map_err(|e| e.to_string())?;
    let project =
        fs::canonicalize(project).map_err(|e| format!("Cannot resolve current project. {e}"))?;
    let directory =
        fs::canonicalize(directory).map_err(|e| format!("Cannot resolve library folder. {e}"))?;
    if !directory.is_dir() || directory.starts_with(&project) {
        return Err("Choose an existing directory outside the current project.".into());
    }
    for name in [LIBRARY_MANIFEST_FILE, LIBRARY_INDEX_FILE] {
        match fs::symlink_metadata(directory.join(name)) {
            Ok(_) => {
                return Err(format!(
                    "{name} already exists. Add the existing library or choose a different folder."
                ));
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("Cannot check {name}. {e}")),
        }
    }
    let content = directory.join(manifest.content_root.as_path());
    let resolved = fs::canonicalize(&content)
        .map_err(|e| format!("Cannot resolve {}. {e}", content.display()))?;
    if resolved != content || project.starts_with(&resolved) || resolved.starts_with(&project) {
        return Err(
            "Choose a content folder without links or overlap with the current project.".into(),
        );
    }
    let snapshot = scan::scan_with_manifest(&project, &directory, manifest, contracts)?;
    if snapshot.index_state != IndexState::NotPresent {
        return Err("An index appeared during preview. Review this directory again.".into());
    }
    Ok(InitializationPlan {
        directory,
        snapshot,
    })
}

pub(super) fn install(
    root: &Path,
    confirmed: &InitializationPlan,
    contracts: &AssetTypeRegistry,
) -> Result<(LibraryBinding, LibrarySnapshot), String> {
    if !confirmed.can_install() {
        return Err("Resolve the initialization blockers before continuing.".into());
    }
    let directory = &confirmed.directory;
    let snapshot = &confirmed.snapshot;
    let fresh = preview(root, directory, snapshot.manifest.clone(), contracts)?;
    if &fresh != confirmed {
        return Err("Library contents changed after preview. Preview again.".into());
    }
    let mut batch = WriteBatch::library(directory);
    batch.stage(
        directory.join(LIBRARY_MANIFEST_FILE),
        None,
        snapshot.manifest.to_toml().as_bytes(),
    )?;
    batch.stage(
        directory.join(LIBRARY_INDEX_FILE),
        None,
        snapshot.to_index().serialize().as_bytes(),
    )?;
    WriteTransaction::run(|journal| {
        batch.install(journal)?;
        let binding = LibraryBinding::local(snapshot.manifest.id, directory);
        let installed = scan::scan_local_library(root, directory, Some(binding.id), contracts)?;
        if installed.index_state != IndexState::Fresh
            || installed.revision != snapshot.revision
            || installed.manifest != snapshot.manifest
        {
            return Err(BatchError::Failed(
                "Library changed during initialization. Preview again.".into(),
            ));
        }
        // Binding is the last fallible step. A failure unwinds both files.
        bindings::add_local_binding(root, binding.clone())?;
        Ok((binding, installed))
    })
    .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::super::{contracts::builtin_contracts, service::tests::write_mini_library};
    use super::*;
    use kairos_editor_asset_library::{DiagnosticKind, LibraryId, LibraryPath};
    use tempfile::{TempDir, tempdir};

    fn fixture() -> (TempDir, TempDir, LibraryManifest) {
        let project = tempdir().unwrap();
        let dir = tempdir().unwrap();
        write_mini_library(dir.path());
        fs::remove_file(dir.path().join(LIBRARY_MANIFEST_FILE)).unwrap();
        fs::rename(dir.path().join("assets"), dir.path().join("res")).unwrap();
        let manifest = LibraryManifest {
            format_version: 1,
            id: LibraryId::new(),
            name: "Existing".into(),
            content_root: LibraryPath::parse("res").unwrap(),
            icon: None,
            description: None,
            authors: vec![],
            license: None,
        };
        (project, dir, manifest)
    }

    #[test]
    fn preview_and_initialization_never_modify_existing_assets_or_sidecars() {
        let (project, dir, manifest) = fixture();
        let contracts = builtin_contracts();
        let root = project.path();
        let folder = dir.path();
        let files = || {
            [
                "materials/brick.mat",
                "materials/brick.mat.meta",
                "shaders/light.wgsl",
                "shaders/light.wgsl.meta",
            ]
            .map(|path| fs::read(folder.join("res").join(path)).unwrap())
        };
        let before = files();
        let plan = preview(root, folder, manifest, &contracts).unwrap();
        assert_eq!(plan.snapshot.importable_count(), 2);
        assert_eq!(fs::read_dir(folder).unwrap().count(), 1);
        assert_eq!(fs::read_dir(root).unwrap().count(), 0);
        let (binding, installed) = install(root, &plan, &contracts).unwrap();
        assert_eq!(installed.index_state, IndexState::Fresh);
        assert_eq!(installed.to_index(), plan.snapshot.to_index());
        assert_eq!(binding.id, installed.manifest.id);
        assert_eq!(bindings::load_binding_files(root).bindings[0].1, binding);
        assert_eq!(before, files());
        assert_eq!(fs::read_dir(folder).unwrap().count(), 3);
        assert!(preview(root, folder, plan.snapshot.manifest.clone(), &contracts).is_err());
    }

    #[test]
    fn init_rejects_current_project_overlap_and_never_overwrites_an_index_or_late_manifest() {
        let (project, dir, manifest) = fixture();
        let contracts = builtin_contracts();
        let root = project.path();
        let folder = dir.path();
        assert!(preview(folder, folder, manifest.clone(), &contracts).is_err());
        assert!(
            preview(
                &folder.join("res/materials"),
                folder,
                manifest.clone(),
                &contracts
            )
            .is_err()
        );
        for name in [LIBRARY_INDEX_FILE, LIBRARY_MANIFEST_FILE] {
            let plan = preview(root, folder, manifest.clone(), &contracts).unwrap();
            fs::write(folder.join(name), b"existing").unwrap();
            assert!(install(root, &plan, &contracts).is_err());
            assert_eq!(fs::read(folder.join(name)).unwrap(), b"existing");
            assert_eq!(fs::read_dir(folder).unwrap().count(), 2);
            fs::remove_file(folder.join(name)).unwrap();
        }
        assert!(bindings::load_binding_files(root).bindings.is_empty());
    }

    #[test]
    fn init_reports_duplicate_paths_and_rechecks_the_reviewed_bytes() {
        let (project, dir, manifest) = fixture();
        let contracts = builtin_contracts();
        let root = project.path();
        let folder = dir.path();
        let plan = preview(root, folder, manifest.clone(), &contracts).unwrap();
        let shaders = folder.join("res/shaders");
        fs::write(shaders.join("light.wgsl"), "// edited").unwrap();
        assert!(install(root, &plan, &contracts).is_err());
        for ext in ["wgsl", "wgsl.meta"] {
            fs::copy(
                shaders.join(format!("light.{ext}")),
                shaders.join(format!("other.{ext}")),
            )
            .unwrap();
        }
        let broken = preview(root, folder, manifest, &contracts).unwrap();
        let duplicate = broken
            .snapshot
            .diagnostics
            .iter()
            .find(|d| d.kind == DiagnosticKind::DuplicateGuid)
            .unwrap();
        assert!(
            duplicate.message.contains("light.wgsl") && duplicate.message.contains("other.wgsl")
        );
        assert!(!broken.can_install());
        assert!(install(root, &broken, &contracts).is_err());
        assert_eq!(fs::read_dir(folder).unwrap().count(), 1);
    }

    #[test]
    fn initialization_keeps_unknown_types_visible_but_unavailable() {
        let (project, dir, manifest) = fixture();
        let contracts = builtin_contracts();
        let path = dir.path().join("res/shaders/light.wgsl.meta");
        let text = fs::read_to_string(&path)
            .unwrap()
            .replace("asset_type: \"shader\"", "asset_type: \"unsupported\"");
        fs::write(&path, &text).unwrap();
        let plan = preview(project.path(), dir.path(), manifest, &contracts).unwrap();
        assert!(
            plan.snapshot
                .diagnostics
                .iter()
                .any(|d| d.kind == DiagnosticKind::NotLibrarySafe)
        );
        assert!(plan.can_install());
        let (_, snapshot) = install(project.path(), &plan, &contracts).unwrap();
        assert_eq!(snapshot.entries.len(), 2);
        assert_eq!(snapshot.importable_count(), 0);
        assert_eq!(text, fs::read_to_string(path).unwrap());
    }

    #[test]
    fn init_rolls_back_both_new_files_when_binding_fails() {
        let (project, dir, manifest) = fixture();
        let contracts = builtin_contracts();
        let root = project.path();
        let folder = dir.path();
        let plan = preview(root, folder, manifest, &contracts).unwrap();
        fs::create_dir_all(root.join("Library")).unwrap();
        let path = root.join("Library/asset_libraries.toml");
        fs::write(&path, b"invalid [").unwrap();
        assert!(install(root, &plan, &contracts).is_err());
        assert_eq!(fs::read_dir(folder).unwrap().count(), 1);
        assert_eq!(fs::read(path).unwrap(), b"invalid [");
    }
}
