//! Reading and writing the two Asset Library binding files.
//!
//! `kairos.libraries.toml` (shared, committed) and
//! `Library/asset_libraries.toml` (machine-local, disposable) use the same
//! document shape. Both are read at boot; an id declared in both files is a
//! conflict and neither declaration is used (the manager shows the problem).
//! This module only does the IO; the document type and the merge rule live in
//! `kairos_editor_asset_library::binding`.

use std::fs;
use std::path::Path;

use kairos_editor_asset_library::{
    BindingScope, BindingsFile, LibraryBinding, LibraryId, merge_bindings,
};

/// The merged declarations a boot load produced.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct LoadedBindings {
    /// Valid, unique declarations in shared-then-local order.
    pub bindings: Vec<(BindingScope, LibraryBinding)>,
    /// Unreadable files, parse failures and duplicate-id conflicts.
    pub problems: Vec<String>,
}

/// Reads both binding files under `project_root`. A missing file is simply
/// empty; a malformed file is a visible problem and does not abort the other.
pub(crate) fn load_binding_files(project_root: &Path) -> LoadedBindings {
    let mut loaded = LoadedBindings::default();
    let shared = read_one(project_root, BindingScope::Shared, &mut loaded.problems);
    let local = read_one(project_root, BindingScope::Local, &mut loaded.problems);
    let merged = merge_bindings(&shared, &local);
    for conflict in merged.conflicts {
        loaded.problems.push(format!(
            "LibraryId {} is declared in both {} and {}; the declarations are ignored until \
             one is removed",
            conflict.id,
            BindingScope::Shared.file(),
            BindingScope::Local.file()
        ));
    }
    loaded.bindings = merged.bindings;
    loaded
}

fn read_one(project_root: &Path, scope: BindingScope, problems: &mut Vec<String>) -> BindingsFile {
    let path = project_root.join(scope.file());
    match fs::read_to_string(&path) {
        Ok(text) => match BindingsFile::parse(&text) {
            Ok(file) => file,
            Err(error) => {
                problems.push(format!("{}: {error}", scope.file()));
                BindingsFile::default()
            }
        },
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => BindingsFile::default(),
        Err(error) => {
            problems.push(format!("{}: cannot read: {error}", scope.file()));
            BindingsFile::default()
        }
    }
}

/// Loads one binding file for an add/remove write. A missing file is empty.
pub(crate) fn read_bindings_for_write(
    project_root: &Path,
    scope: BindingScope,
) -> Result<BindingsFile, String> {
    let path = project_root.join(scope.file());
    match fs::read_to_string(&path) {
        Ok(text) => {
            BindingsFile::parse(&text).map_err(|error| format!("{}: {error}", scope.file()))
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(BindingsFile::default()),
        Err(error) => Err(format!("{}: cannot read: {error}", scope.file())),
    }
}

/// Writes a binding file (creating `Library/` when needed) atomically enough:
/// write a sibling temp file, then rename it over the old file.
pub(crate) fn write_bindings(
    project_root: &Path,
    scope: BindingScope,
    file: &BindingsFile,
) -> Result<(), String> {
    file.validate()
        .map_err(|error| format!("{}: {error}", scope.file()))?;
    let path = project_root.join(scope.file());
    let parent = path.parent().expect("a binding path has a parent");
    fs::create_dir_all(parent)
        .map_err(|error| format!("cannot create {}: {error}", parent.display()))?;
    let temp = path.with_file_name(format!(
        ".{}.tmp",
        path.file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("bindings")
    ));
    fs::write(&temp, file.to_toml())
        .map_err(|error| format!("cannot write {}: {error}", temp.display()))?;
    if let Err(first) = fs::rename(&temp, &path) {
        // Windows refuses to rename over an existing file. Fall back to a
        // direct write and remove the temp; either way the error is reported.
        let _ = fs::remove_file(&temp);
        fs::write(&path, file.to_toml())
            .map_err(|error| format!("cannot write {}: {error} ({first})", path.display()))?;
    }
    Ok(())
}

/// Adds a local binding to the machine-local file, refusing an id already
/// declared in either file. The manifest scan has already succeeded by the
/// time this runs, so a failure here leaves the declaration untouched.
pub(crate) fn add_local_binding(
    project_root: &Path,
    binding: LibraryBinding,
) -> Result<(), String> {
    add_binding(project_root, BindingScope::Local, binding)
}

/// Adds a Git binding to the shared, committed file. Git sources are shared by
/// default so every checkout of the project sees the same repository URL and
/// reference; the cache and any credentials stay outside the declaration.
pub(crate) fn add_shared_binding(
    project_root: &Path,
    binding: LibraryBinding,
) -> Result<(), String> {
    add_binding(project_root, BindingScope::Shared, binding)
}

fn add_binding(
    project_root: &Path,
    scope: BindingScope,
    binding: LibraryBinding,
) -> Result<(), String> {
    // Check both raw files, not only merged valid bindings: an id already
    // declared in both files is a conflict, and adding a third copy must not
    // quietly turn it into a "successful" add.
    for checked_scope in [BindingScope::Shared, BindingScope::Local] {
        // An unreadable *other* file is already reported at boot and must not
        // block writing this file; the target file's own error is still
        // returned by the read below.
        let Ok(existing) = read_bindings_for_write(project_root, checked_scope) else {
            continue;
        };
        if existing
            .libraries
            .iter()
            .any(|existing| existing.id == binding.id)
        {
            return Err(format!(
                "LibraryId {} is already bound; remove that binding before adding it again",
                binding.id
            ));
        }
    }
    let mut file = read_bindings_for_write(project_root, scope)?;
    file.upsert(binding);
    write_bindings(project_root, scope, &file)
}

/// Removes one declaration from the given file. Returns whether it was there.
pub(crate) fn remove_binding(
    project_root: &Path,
    scope: BindingScope,
    id: LibraryId,
) -> Result<bool, String> {
    let mut file = read_bindings_for_write(project_root, scope)?;
    if !file.remove(id) {
        return Ok(false);
    }
    write_bindings(project_root, scope, &file)?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use kairos_editor_asset_library::{
        BindingsFile as File, LOCAL_BINDINGS_FILE, SHARED_BINDINGS_FILE,
    };

    fn root() -> tempfile::TempDir {
        tempfile::tempdir().unwrap()
    }

    #[test]
    fn missing_binding_files_mean_no_libraries() {
        let dir = root();
        let loaded = load_binding_files(dir.path());
        assert!(loaded.bindings.is_empty());
        assert!(loaded.problems.is_empty());
    }

    #[test]
    fn add_writes_the_local_file_and_remove_takes_it_back_out() {
        let dir = root();
        let id = LibraryId::new();
        add_local_binding(dir.path(), LibraryBinding::local(id, "/tmp/harbor")).unwrap();
        let loaded = load_binding_files(dir.path());
        assert_eq!(loaded.bindings.len(), 1);
        assert_eq!(loaded.bindings[0].0, BindingScope::Local);
        assert!(dir.path().join(LOCAL_BINDINGS_FILE).exists());
        assert!(remove_binding(dir.path(), BindingScope::Local, id).unwrap());
        assert!(load_binding_files(dir.path()).bindings.is_empty());
    }

    #[test]
    fn add_refuses_an_id_already_bound_elsewhere() {
        let dir = root();
        let id = LibraryId::new();
        let shared = File {
            version: 1,
            libraries: vec![LibraryBinding::local(id, "libs/harbor")],
        };
        write_bindings(dir.path(), BindingScope::Shared, &shared).unwrap();
        let error = add_local_binding(dir.path(), LibraryBinding::local(id, "/tmp/x")).unwrap_err();
        assert!(error.contains("already bound"), "{error}");
        assert!(!dir.path().join(LOCAL_BINDINGS_FILE).exists());
    }

    #[test]
    fn shared_git_binding_round_trips_in_the_project_file_and_refuses_duplicates() {
        let dir = root();
        let id = LibraryId::new();
        let binding = LibraryBinding {
            id,
            source: kairos_editor_asset_library::LibrarySource::Git {
                url: "https://github.com/WhitePetal/Kairos-Harbor-Kit.git".into(),
                reference: Some("main".into()),
            },
        };
        add_shared_binding(dir.path(), binding.clone()).unwrap();
        assert!(dir.path().join(SHARED_BINDINGS_FILE).is_file());
        assert!(!dir.path().join(LOCAL_BINDINGS_FILE).exists());
        let loaded = load_binding_files(dir.path());
        assert_eq!(loaded.bindings, vec![(BindingScope::Shared, binding)]);
        let error = add_local_binding(dir.path(), LibraryBinding::local(id, "/tmp/x")).unwrap_err();
        assert!(error.contains("already bound"), "{error}");
    }

    #[test]
    fn bad_file_is_reported_and_the_other_file_still_loads() {
        let dir = root();
        fs::create_dir_all(dir.path().join("Library")).unwrap();
        fs::write(
            dir.path().join(SHARED_BINDINGS_FILE),
            "this is not toml = [",
        )
        .unwrap();
        let id = LibraryId::new();
        add_local_binding(dir.path(), LibraryBinding::local(id, "/tmp/harbor")).unwrap();
        let loaded = load_binding_files(dir.path());
        assert_eq!(loaded.bindings.len(), 1);
        assert_eq!(loaded.problems.len(), 1);
    }
}
