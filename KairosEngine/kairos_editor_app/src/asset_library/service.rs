//! The background service behind [`AssetLibrariesEffect`].
//!
//! Scans can hash a whole large library's content, so they never run on the UI
//! thread: the service starts one worker per request and the completion comes
//! back through a channel, exactly like the project scan. `RemoveBinding` only
//! rewrites a small TOML file and answers synchronously. `ChooseLocalFolder`
//! shows the native folder picker; a successful Add validates and scans the
//! directory *before* it writes the binding, so a failed add leaves no half
//! binding behind.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, TryRecvError};

use kairos_editor_asset_library::{
    AssetTypeRegistry, LIBRARY_INDEX_FILE, LIBRARY_MANIFEST_FILE, LibraryBinding, LibraryManifest,
    LibraryPath, LibrarySnapshot, LibrarySource,
};
use kairos_editor_core::{Action, AssetLibrariesAction, AssetLibrariesEffect, LibraryScanFailure};

use super::bindings;
use super::contracts::builtin_contracts;
use super::scan;

/// File name of the icon copied into every newly created local library. The
/// icon is library-owned content, so moving or copying the library carries its
/// avatar with it; the manifest points at this file relative to the library
/// root.
const DEFAULT_LIBRARY_ICON_FILE: &str = "icon.png";

/// The engine icon that seeds a new library, embedded so creation does not
/// depend on where the editor was launched from (and so tests get the same
/// bytes). The user may replace the copied `icon.png` later.
const ENGINE_ICON_PNG: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../Preferences/Textures/engine_icon.png"
));

/// Host side of the Asset Libraries slice.
pub(crate) struct AssetLibrariesService {
    contracts: AssetTypeRegistry,
    jobs: Vec<Job>,
}

struct Job {
    // Workers never send the whole editor `Action`: its skin variants are not
    // `Send`. They send this slice's action and the main thread wraps it.
    result: Receiver<AssetLibrariesAction>,
}

impl AssetLibrariesService {
    /// Builds the service and returns the action that installs the bindings
    /// read from both binding files. The reducer turns that action into one
    /// scan per local binding.
    pub(crate) fn boot(root: PathBuf) -> (Self, Vec<Action>) {
        let loaded = bindings::load_binding_files(&root);
        let action = AssetLibrariesAction::Loaded {
            bindings: loaded.bindings,
            problems: loaded.problems,
        };
        (
            Self {
                contracts: builtin_contracts(),
                jobs: Vec::new(),
            },
            vec![Action::AssetLibraries(action)],
        )
    }

    /// Completions from background workers since the last frame.
    pub(crate) fn poll(&mut self) -> Vec<Action> {
        let mut actions = Vec::new();
        let mut still_running = Vec::with_capacity(self.jobs.len());
        for job in self.jobs.drain(..) {
            match job.result.try_recv() {
                Ok(action) => actions.push(Action::AssetLibraries(action)),
                Err(TryRecvError::Empty) => still_running.push(job),
                Err(TryRecvError::Disconnected) => {
                    actions.push(Action::AssetLibraries(AssetLibrariesAction::Failed {
                        message: String::from(
                            "an Asset Library worker stopped without a result; refresh to retry",
                        ),
                    }))
                }
            }
        }
        self.jobs = still_running;
        actions
    }

    /// Runs one effect.
    pub(crate) fn execute(&mut self, effect: AssetLibrariesEffect) -> Vec<Action> {
        match effect {
            AssetLibrariesEffect::ChooseLocalFolder { root } => {
                if let Some(path) = pick_folder() {
                    self.spawn_add_local(root, path);
                }
                Vec::new()
            }
            AssetLibrariesEffect::CreateLocalLibrary { root, name } => {
                if let Some(path) = pick_create_folder() {
                    self.spawn_create_local(root, path, name);
                }
                Vec::new()
            }
            AssetLibrariesEffect::Scan {
                root,
                binding,
                generation,
            } => {
                self.spawn_scan(root, binding, generation);
                Vec::new()
            }
            AssetLibrariesEffect::RemoveBinding {
                root,
                library,
                scope,
            } => {
                let action = match bindings::remove_binding(&root, scope, library) {
                    Ok(_) => AssetLibrariesAction::Removed { library },
                    Err(message) => AssetLibrariesAction::Failed {
                        message: format!("Remove Asset Library: {message}"),
                    },
                };
                vec![Action::AssetLibraries(action)]
            }
        }
    }

    fn spawn_scan(&mut self, root: PathBuf, binding: LibraryBinding, generation: u64) {
        let contracts = self.contracts.clone();
        let library = binding.id;
        let (sender, receiver) = mpsc::channel();
        let spawned = std::thread::Builder::new()
            .name(String::from("asset-library-scan"))
            .spawn(move || {
                let result = scan_binding(&root, &binding, &contracts);
                let _ = sender.send(AssetLibrariesAction::Scanned {
                    library,
                    generation,
                    result,
                });
            });
        match spawned {
            Ok(_) => self.jobs.push(Job { result: receiver }),
            Err(error) => {
                // No sender exists: put the failure directly in the inbox via
                // the next poll slot. Store a disconnect-free channel result.
                let (sender, receiver) = mpsc::channel();
                let _ = sender.send(AssetLibrariesAction::Scanned {
                    library,
                    generation,
                    result: Err(LibraryScanFailure::Unavailable(format!(
                        "cannot start the Asset Library scan thread: {error}"
                    ))),
                });
                self.jobs.push(Job { result: receiver });
            }
        }
    }

    fn spawn_add_local(&mut self, root: PathBuf, path: PathBuf) {
        let contracts = self.contracts.clone();
        let (sender, receiver) = mpsc::channel();
        let spawned = std::thread::Builder::new()
            .name(String::from("asset-library-add"))
            .spawn(move || {
                let action = add_local_folder(&root, &path, &contracts);
                let _ = sender.send(action);
            });
        match spawned {
            Ok(_) => self.jobs.push(Job { result: receiver }),
            Err(error) => {
                let (sender, receiver) = mpsc::channel();
                let _ = sender.send(AssetLibrariesAction::Failed {
                    message: format!("cannot start the Asset Library add worker: {error}"),
                });
                self.jobs.push(Job { result: receiver });
            }
        }
    }

    fn spawn_create_local(&mut self, root: PathBuf, directory: PathBuf, name: String) {
        let contracts = self.contracts.clone();
        let (sender, receiver) = mpsc::channel();
        let spawned = std::thread::Builder::new()
            .name(String::from("asset-library-create"))
            .spawn(move || {
                let action = create_local_library(&root, &directory, &name, &contracts);
                let _ = sender.send(action);
            });
        match spawned {
            Ok(_) => self.jobs.push(Job { result: receiver }),
            Err(error) => {
                let (sender, receiver) = mpsc::channel();
                let _ = sender.send(AssetLibrariesAction::Failed {
                    message: format!("cannot start the Asset Library create worker: {error}"),
                });
                self.jobs.push(Job { result: receiver });
            }
        }
    }
}

#[cfg(not(test))]
fn pick_folder() -> Option<PathBuf> {
    rfd::FileDialog::new()
        .set_title("Add Local Asset Library")
        .pick_folder()
}

#[cfg(test)]
fn pick_folder() -> Option<PathBuf> {
    None
}

#[cfg(not(test))]
fn pick_create_folder() -> Option<PathBuf> {
    rfd::FileDialog::new()
        .set_title("Create Local Asset Library: Choose Where to Put It")
        .pick_folder()
}

#[cfg(test)]
fn pick_create_folder() -> Option<PathBuf> {
    None
}

fn scan_binding(
    root: &Path,
    binding: &LibraryBinding,
    contracts: &AssetTypeRegistry,
) -> Result<LibrarySnapshot, LibraryScanFailure> {
    match &binding.source {
        LibrarySource::Local { path } => {
            let library_root = if path.is_absolute() {
                path.clone()
            } else {
                root.join(path)
            };
            // Check the identity before the scan so a manifest that now names a
            // different library is an IdentityMismatch (drop the old snapshot),
            // not a transient "not updated".
            let manifest =
                scan::read_manifest(&library_root).map_err(LibraryScanFailure::Unavailable)?;
            if manifest.id != binding.id {
                return Err(LibraryScanFailure::IdentityMismatch(format!(
                    "library id mismatch: the binding expects {}, but the manifest names {}",
                    binding.id, manifest.id
                )));
            }
            scan::scan_local_library(root, &library_root, Some(binding.id), contracts).map_err(
                |message| {
                    if message.starts_with("library id mismatch") {
                        LibraryScanFailure::IdentityMismatch(message)
                    } else {
                        LibraryScanFailure::Unavailable(message)
                    }
                },
            )
        }
        LibrarySource::Git { .. } => Err(LibraryScanFailure::Unavailable(String::from(
            "Git library sources are not enabled yet (M5)",
        ))),
    }
}

/// The whole Add Local Folder transaction, off the UI thread: validate the
/// directory, read its manifest, scan it, and only if everything succeeded upsert
/// the machine-local declaration. A failure before the write leaves no binding.
pub(crate) fn add_local_folder(
    root: &Path,
    directory: &Path,
    contracts: &AssetTypeRegistry,
) -> AssetLibrariesAction {
    match try_add_local_folder(root, directory, contracts) {
        Ok((binding, snapshot)) => AssetLibrariesAction::AddLocalCompleted { binding, snapshot },
        Err(message) => AssetLibrariesAction::Failed {
            message: format!("Add Local Folder: {message}"),
        },
    }
}

fn try_add_local_folder(
    root: &Path,
    directory: &Path,
    contracts: &AssetTypeRegistry,
) -> Result<(LibraryBinding, LibrarySnapshot), String> {
    crate::asset_library::scan::validate_library_directory(root, directory)?;
    let canonical = fs::canonicalize(directory)
        .map_err(|error| format!("cannot resolve {}: {error}", directory.display()))?;
    let manifest = scan::read_manifest(&canonical)?;
    let loaded = bindings::load_binding_files(root);
    if loaded
        .bindings
        .iter()
        .any(|(_, bound)| bound.id == manifest.id)
    {
        return Err(format!(
            "LibraryId {} is already bound; remove that binding first",
            manifest.id
        ));
    }
    let snapshot = scan::scan_local_library(root, &canonical, None, contracts)?;
    let binding = LibraryBinding {
        id: snapshot.manifest.id,
        source: LibrarySource::Local {
            path: canonical.clone(),
        },
    };
    bindings::add_local_binding(root, binding.clone())?;
    Ok((binding, snapshot))
}

/// Creates a new local Asset Library as `<parent>/<name>/` and binds it to the
/// project.
///
/// The new folder holds the library manifest, a fresh (empty) index, the `res`
/// content root, a `scripts` folder and a copy of the engine icon as its
/// default `icon.png`. The manifest is written first, then the ordinary add
/// transaction validates, scans and writes the machine-local binding. Any
/// failure removes only the `<parent>/<name>/` folder this call created; the
/// chosen parent directory is never touched.
fn create_local_library(
    root: &Path,
    parent: &Path,
    name: &str,
    contracts: &AssetTypeRegistry,
) -> AssetLibrariesAction {
    match try_create_local_library(root, parent, name, contracts) {
        Ok((binding, snapshot)) => {
            AssetLibrariesAction::CreateLocalLibraryCompleted { binding, snapshot }
        }
        Err(message) => AssetLibrariesAction::Failed {
            message: format!("Create Local Library: {message}"),
        },
    }
}

fn try_create_local_library(
    root: &Path,
    parent: &Path,
    name: &str,
    contracts: &AssetTypeRegistry,
) -> Result<(LibraryBinding, LibrarySnapshot), String> {
    let name = name.trim();
    // The directory and the manifest display name are the same text, so the
    // editor's one file-name rule table applies (separators, reserved names,
    // trailing dots and so on).
    let folder =
        kairos_editor_core::project::FileName::parse(name).map_err(|error| error.message())?;

    let parent = fs::canonicalize(parent)
        .map_err(|error| format!("cannot resolve {}: {error}", parent.display()))?;
    if !parent.is_dir() {
        return Err(format!("{} is not a directory", parent.display()));
    }
    let project = fs::canonicalize(root)
        .map_err(|error| format!("cannot resolve {}: {error}", root.display()))?;
    if parent.starts_with(&project) {
        return Err(format!(
            "the new library would be inside the current project root ({})",
            parent.display()
        ));
    }

    let directory = parent.join(folder.as_str());
    match fs::create_dir(&directory) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
            return Err(format!(
                "{} already exists; choose another folder or name",
                directory.display()
            ));
        }
        Err(error) => {
            return Err(format!("cannot create {}: {error}", directory.display()));
        }
    }

    let manifest = LibraryManifest {
        format_version: 1,
        id: kairos_editor_asset_library::LibraryId::new(),
        name: name.to_owned(),
        icon: Some(
            LibraryPath::parse(DEFAULT_LIBRARY_ICON_FILE)
                .expect("the default icon file name is a valid library path"),
        ),
        description: None,
        content_root: LibraryPath::parse("res").expect("res is a valid content root"),
        authors: Vec::new(),
        license: None,
    };
    let manifest_path = directory.join(LIBRARY_MANIFEST_FILE);
    let index_path = directory.join(LIBRARY_INDEX_FILE);

    let result = (|| -> Result<(LibraryBinding, LibrarySnapshot), String> {
        for folder in ["res", "scripts"] {
            let path = directory.join(folder);
            fs::create_dir(&path)
                .map_err(|error| format!("cannot create {}: {error}", path.display()))?;
        }
        let icon_path = directory.join(DEFAULT_LIBRARY_ICON_FILE);
        fs::write(&icon_path, ENGINE_ICON_PNG)
            .map_err(|error| format!("cannot write {}: {error}", icon_path.display()))?;
        fs::write(&manifest_path, manifest.to_toml())
            .map_err(|error| format!("cannot write {}: {error}", manifest_path.display()))?;
        let snapshot = scan::scan_local_library(root, &directory, None, contracts)?;
        fs::write(&index_path, snapshot.to_index().serialize())
            .map_err(|error| format!("cannot write {}: {error}", index_path.display()))?;
        try_add_local_folder(root, &directory, contracts)
    })();

    if result.is_err() {
        let _ = fs::remove_dir_all(&directory);
    }
    result
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use kairos_editor_asset_library::LibraryId;
    use kairos_engine::asset::import::AssetGuid;

    /// A small complete local library: one material with a shader dependency,
    /// plus a manifest. Returns the library root.
    pub(crate) fn write_mini_library(root: &Path) -> LibraryId {
        let id = LibraryId::new();
        let assets = root.join("assets");
        fs::create_dir_all(assets.join("materials")).unwrap();
        fs::create_dir_all(assets.join("shaders")).unwrap();
        let manifest = format!(
            "format_version = 1\nid = \"{id}\"\nname = \"Mini\"\ncontent_root = \"assets\"\n"
        );
        fs::write(root.join("kairos.library.toml"), manifest).unwrap();

        let shader_guid = AssetGuid::new();
        let material_guid = AssetGuid::new();
        fs::write(assets.join("shaders/light.wgsl"), "// light shader").unwrap();
        for (path, guid, ty, loader) in [
            (
                "shaders/light.wgsl.meta",
                shader_guid,
                "shader",
                "kairos_graphics::shader::ShaderLoader",
            ),
            (
                "materials/brick.mat.meta",
                material_guid,
                "material",
                "kairos_graphics::material::MaterialLoader",
            ),
        ] {
            let meta = format!(
                "(\n    meta_format_version: \"1.0\",\n    project: Some((\n        format_version: 1,\n        asset: Some((\n            guid: \"{guid}\",\n            asset_type: \"{ty}\",\n        )),\n    )),\n    asset: Load(\n        loader: \"{loader}\",\n        settings: (),\n    ),\n)\n"
            );
            fs::write(assets.join(path), meta).unwrap();
        }
        fs::write(
            assets.join("materials/brick.mat"),
            format!(
                "shader = \"{shader_guid}\"\n\n[render_state]\ndepth_test = \"LessEqual\"\ndepth_write = true\ncull_mod = \"Back\"\ntopology = \"TriangleList\"\n"
            ),
        )
        .unwrap();
        id
    }

    #[test]
    fn add_local_folder_scans_then_writes_a_local_binding() {
        let project = tempfile::tempdir().unwrap();
        let library_dir = tempfile::tempdir().unwrap();
        let id = write_mini_library(library_dir.path());
        let action = add_local_folder(project.path(), library_dir.path(), &builtin_contracts());
        let AssetLibrariesAction::AddLocalCompleted { binding, snapshot } = action else {
            panic!("add should complete: {action:?}");
        };
        assert_eq!(binding.id, id);
        assert_eq!(snapshot.manifest.id, id);
        assert_eq!(snapshot.entries.len(), 2);
        assert_eq!(snapshot.importable_count(), 2);
        let loaded = bindings::load_binding_files(project.path());
        assert_eq!(loaded.bindings.len(), 1);
        assert_eq!(
            loaded.bindings[0].0,
            kairos_editor_asset_library::BindingScope::Local
        );
    }

    #[test]
    fn add_local_folder_refuses_a_directory_without_a_manifest_and_writes_nothing() {
        let project = tempfile::tempdir().unwrap();
        let library_dir = tempfile::tempdir().unwrap();
        let action = add_local_folder(project.path(), library_dir.path(), &builtin_contracts());
        assert!(matches!(action, AssetLibrariesAction::Failed { .. }));
        assert!(!project.path().join("Library/asset_libraries.toml").exists());
    }

    #[test]
    fn add_local_folder_refuses_a_directory_inside_the_project() {
        let project = tempfile::tempdir().unwrap();
        let library_dir = tempfile::tempdir_in(project.path()).unwrap();
        write_mini_library(library_dir.path());
        let action = add_local_folder(project.path(), library_dir.path(), &builtin_contracts());
        assert!(
            matches!(action, AssetLibrariesAction::Failed { message } if message.contains("inside the current project root"))
        );
        assert!(!project.path().join("Library/asset_libraries.toml").exists());
    }

    #[test]
    fn a_second_add_of_the_same_id_is_refused() {
        let project = tempfile::tempdir().unwrap();
        let library_dir = tempfile::tempdir().unwrap();
        write_mini_library(library_dir.path());
        let first = add_local_folder(project.path(), library_dir.path(), &builtin_contracts());
        assert!(matches!(
            first,
            AssetLibrariesAction::AddLocalCompleted { .. }
        ));
        let second = add_local_folder(project.path(), library_dir.path(), &builtin_contracts());
        assert!(
            matches!(second, AssetLibrariesAction::Failed { message } if message.contains("already bound"))
        );
    }

    #[test]
    fn create_local_library_writes_the_named_folder_manifest_index_and_binding() {
        let project = tempfile::tempdir().unwrap();
        let parent = tempfile::tempdir().unwrap();
        // The chosen parent is an ordinary folder; its existing files are not
        // touched. The new library is a child named after the library.
        fs::write(parent.path().join("notes.txt"), "hello").unwrap();
        let action = create_local_library(
            project.path(),
            parent.path(),
            "  Harbor Kit  ",
            &builtin_contracts(),
        );
        let AssetLibrariesAction::CreateLocalLibraryCompleted { binding, snapshot } = action else {
            panic!("create should complete: {action:?}");
        };
        let directory = parent.path().join("Harbor Kit");
        assert_eq!(snapshot.manifest.name, "Harbor Kit");
        assert_eq!(snapshot.manifest.id, binding.id);
        assert_eq!(snapshot.manifest.content_root.as_str(), "res");
        assert_eq!(
            snapshot.manifest.icon.as_ref().map(|icon| icon.as_str()),
            Some("icon.png"),
            "a new library gets the engine icon by default"
        );
        assert_eq!(
            snapshot.index_state,
            kairos_editor_asset_library::IndexState::Fresh,
            "a new library has a generated index that matches its empty content"
        );
        assert!(snapshot.entries.is_empty());
        assert!(directory.join("kairos.library.toml").is_file());
        assert!(directory.join("kairos.library.index").is_file());
        assert!(directory.join("res").is_dir());
        assert!(directory.join("scripts").is_dir());
        assert_eq!(
            fs::read(directory.join(DEFAULT_LIBRARY_ICON_FILE)).unwrap(),
            ENGINE_ICON_PNG,
            "the default icon is a library-owned copy, not a reference to the editor install"
        );
        assert_eq!(
            fs::read_to_string(parent.path().join("notes.txt")).unwrap(),
            "hello",
            "the chosen parent's existing content is untouched"
        );
        let loaded = bindings::load_binding_files(project.path());
        assert_eq!(loaded.bindings.len(), 1);
        assert_eq!(loaded.bindings[0].1.id, binding.id);
    }

    #[test]
    fn create_local_library_refuses_an_existing_name_and_a_parent_inside_the_project() {
        let project = tempfile::tempdir().unwrap();
        let parent = tempfile::tempdir().unwrap();
        let first = create_local_library(
            project.path(),
            parent.path(),
            "Harbor Kit",
            &builtin_contracts(),
        );
        assert!(matches!(
            first,
            AssetLibrariesAction::CreateLocalLibraryCompleted { .. }
        ));
        let manifest = fs::read_to_string(parent.path().join("Harbor Kit/kairos.library.toml"))
            .expect("the first manifest");
        let second = create_local_library(
            project.path(),
            parent.path(),
            "Harbor Kit",
            &builtin_contracts(),
        );
        assert!(
            matches!(second, AssetLibrariesAction::Failed { message } if message.contains("already exists"))
        );
        assert_eq!(
            fs::read_to_string(parent.path().join("Harbor Kit/kairos.library.toml")).unwrap(),
            manifest,
            "refusing an existing name leaves the existing library untouched"
        );

        let inside = tempfile::tempdir_in(project.path()).unwrap();
        let action = create_local_library(
            project.path(),
            inside.path(),
            "Inside",
            &builtin_contracts(),
        );
        assert!(
            matches!(action, AssetLibrariesAction::Failed { message } if message.contains("inside the current project root"))
        );
        assert!(!inside.path().join("Inside").exists());
    }

    #[test]
    fn create_local_library_rejects_an_empty_or_unsafe_name_without_touching_the_parent() {
        let project = tempfile::tempdir().unwrap();
        let parent = tempfile::tempdir().unwrap();
        let empty =
            create_local_library(project.path(), parent.path(), "   ", &builtin_contracts());
        assert!(
            matches!(empty, AssetLibrariesAction::Failed { message } if message.contains("cannot be empty"))
        );
        let unsafe_name = create_local_library(
            project.path(),
            parent.path(),
            "../Outside",
            &builtin_contracts(),
        );
        assert!(
            matches!(unsafe_name, AssetLibrariesAction::Failed { message } if message.contains("cannot contain"))
        );
        assert!(fs::read_dir(parent.path()).unwrap().next().is_none());
        assert!(!project.path().join("Library/asset_libraries.toml").exists());
    }
}
