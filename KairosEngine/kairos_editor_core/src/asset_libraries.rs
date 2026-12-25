//! Asset Libraries state slice: which libraries this project is bound to, and
//! the metadata snapshot each binding currently has.
//!
//! This slice is **editor-only**. A binding only says "this project knows this
//! library"; its snapshot is metadata (entries + diagnostics), never file
//! bytes, and never enters the project catalog or the runtime asset sources.
//! An imported asset — once imports exist — is an ordinary project asset.
//!
//! Like the project slice, the reducer owns the protocol: the UI asks for a
//! refresh, the reducer assigns a generation and returns a host [`Effect`], and
//! the app's local-folder service answers with a completion in the same inbox.
//! A completion whose generation is not the current one is discarded whole, so
//! a slow scan can never overwrite a newer snapshot. All file IO stays in
//! `kairos_editor_app::asset_library`.

use std::path::PathBuf;

use kairos_editor_asset_library::{
    BindingScope, LibraryBinding, LibraryId, LibrarySnapshot, LibrarySource,
};

use crate::{EditorState, Effect};

/// The Asset Libraries slice of [`EditorState`](crate::EditorState).
#[derive(Debug, Default)]
pub struct AssetLibrariesState {
    /// One state per valid binding, in binding order.
    pub libraries: Vec<LibraryBindingState>,
    /// Binding-file problems (unreadable files, duplicate ids, parse errors)
    /// shown by the manager; these bindings are not in `libraries`.
    pub problems: Vec<String>,
    /// The most recent host failure that is not attached to one library row
    /// (for example writing a binding file failed).
    pub notice: Option<String>,
    /// Monotonic scan generation. A completion carries the generation of the
    /// request it answers; the reducer ignores every other value.
    pub next_generation: u64,
}

impl AssetLibrariesState {
    /// The row for `library`, if this project has a valid binding for it.
    pub fn library(&self, library: LibraryId) -> Option<&LibraryBindingState> {
        self.libraries
            .iter()
            .find(|state| state.binding.id == library)
    }
}

/// The live state of one bound library.
#[derive(Debug)]
pub struct LibraryBindingState {
    /// The declaration as loaded from a binding file.
    pub binding: LibraryBinding,
    /// Which file the declaration came from (shared or machine-local).
    pub scope: BindingScope,
    /// The last **successful** snapshot (metadata only), if there is one.
    ///
    /// A transient refresh failure keeps this snapshot visible as "not
    /// updated". A manifest that now names another library drops it: an old
    /// snapshot must not stand in for a different library.
    pub snapshot: Option<LibrarySnapshot>,
    /// A scan request is in flight.
    pub scanning: bool,
    /// The latest failure, if any. With a snapshot present this is the "not
    /// updated" reason; without one it is the scan error.
    pub error: Option<String>,
    /// The generation of the latest scan request for this row.
    pub generation: u64,
}

impl LibraryBindingState {
    /// A short label for diagnostics when there is no snapshot yet.
    pub fn display_name(&self) -> String {
        match &self.snapshot {
            Some(snapshot) => snapshot.manifest.name.clone(),
            None => self.binding.id.to_string(),
        }
    }
}

/// Why a refresh did not produce a new snapshot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LibraryScanFailure {
    /// The manifest no longer names the bound `LibraryId` (or the scanned
    /// snapshot names another library). The previous snapshot is dropped: it
    /// may not continue to pose as this binding's current library.
    IdentityMismatch(String),
    /// The source could not be read right now (missing directory, permissions,
    /// malformed manifest, a temporary error). The last successful snapshot is
    /// kept and shown as "not updated".
    Unavailable(String),
}

/// Intents produced by the Asset Libraries manager and by its host work.
#[derive(Clone, Debug, PartialEq)]
pub enum AssetLibrariesAction {
    /// Both binding files were read by the host at boot.
    Loaded {
        bindings: Vec<(BindingScope, LibraryBinding)>,
        problems: Vec<String>,
    },
    /// The user asked to add a local folder; the host shows the native picker.
    AddLocalFolderRequested,
    /// The host picked, validated, scanned and saved a new local binding.
    AddLocalCompleted {
        binding: LibraryBinding,
        snapshot: LibrarySnapshot,
    },
    /// The user asked to create a new local library. The host picks a parent
    /// folder, creates a new folder named after the library (manifest, index,
    /// `res` and `scripts`) there, then binds it.
    CreateLocalLibraryRequested { name: String },
    /// The host created and bound a new local library.
    CreateLocalLibraryCompleted {
        binding: LibraryBinding,
        snapshot: LibrarySnapshot,
    },
    /// A host operation outside a single row failed (binding-file write, ...).
    Failed { message: String },
    /// The user asked to rescan one library from its source.
    RefreshRequested { library: LibraryId },
    /// A scan answered its request.
    Scanned {
        library: LibraryId,
        generation: u64,
        result: Result<LibrarySnapshot, LibraryScanFailure>,
    },
    /// The user asked to remove one binding.
    RemoveRequested { library: LibraryId },
    /// The host removed the declaration from its binding file.
    Removed { library: LibraryId },
}

/// Host work for the Asset Libraries slice.
#[derive(Clone, Debug, PartialEq)]
pub enum AssetLibrariesEffect {
    /// Open the native folder picker; on selection the host validates and scans
    /// the library before it writes a binding. Cancelling produces no action.
    ChooseLocalFolder { root: PathBuf },
    /// Open the native folder picker for the new library's parent. After a
    /// folder is chosen, the host creates `<parent>/<name>/` and binds it.
    CreateLocalLibrary { root: PathBuf, name: String },
    /// Scan one local binding's source for `generation`.
    Scan {
        root: PathBuf,
        binding: LibraryBinding,
        generation: u64,
    },
    /// Remove the declaration for `library` from its binding file.
    RemoveBinding {
        root: PathBuf,
        library: LibraryId,
        scope: BindingScope,
    },
}

/// Install a local binding's freshly scanned snapshot into the live state.
///
/// Add and Create produce the same row: a machine-local binding with one
/// successful snapshot and no in-flight scan. Replacing an existing row keeps
/// the "one binding per LibraryId" invariant the merge rule relies on.
fn install_local_snapshot(
    libraries: &mut AssetLibrariesState,
    binding: LibraryBinding,
    snapshot: LibrarySnapshot,
) {
    let generation = libraries.next_generation;
    let row = LibraryBindingState {
        binding: binding.clone(),
        scope: BindingScope::Local,
        snapshot: Some(snapshot),
        scanning: false,
        error: None,
        generation,
    };
    if let Some(existing) = libraries
        .libraries
        .iter_mut()
        .find(|state| state.binding.id == binding.id)
    {
        *existing = row;
    } else {
        libraries.libraries.push(row);
    }
}

/// Applies one Asset Libraries action to the state tree and returns host work.
pub(crate) fn reduce(state: &mut EditorState, action: AssetLibrariesAction) -> Vec<Effect> {
    let mut effects = Vec::new();
    let root = state.project.root.clone();
    let libraries = &mut state.asset_libraries;

    match action {
        AssetLibrariesAction::Loaded { bindings, problems } => {
            libraries.libraries.clear();
            libraries.problems = problems;
            libraries.notice = None;
            for (scope, binding) in bindings {
                match &binding.source {
                    LibrarySource::Local { .. } => {
                        libraries.next_generation += 1;
                        let generation = libraries.next_generation;
                        effects.push(Effect::AssetLibraries(AssetLibrariesEffect::Scan {
                            root: root.clone(),
                            binding: binding.clone(),
                            generation,
                        }));
                        libraries.libraries.push(LibraryBindingState {
                            binding,
                            scope,
                            snapshot: None,
                            scanning: true,
                            error: None,
                            generation,
                        });
                    }
                    LibrarySource::Git { .. } => {
                        libraries.libraries.push(LibraryBindingState {
                            binding,
                            scope,
                            snapshot: None,
                            scanning: false,
                            error: Some(String::from(
                                "Git library sources are not enabled yet (M5)",
                            )),
                            generation: 0,
                        });
                    }
                }
            }
        }
        AssetLibrariesAction::AddLocalFolderRequested => {
            libraries.notice = None;
            effects.push(Effect::AssetLibraries(
                AssetLibrariesEffect::ChooseLocalFolder { root },
            ));
        }
        AssetLibrariesAction::AddLocalCompleted { binding, snapshot } => {
            libraries.notice = None;
            if snapshot.manifest.id != binding.id {
                libraries.notice = Some(format!(
                    "the added library snapshot names {}, not the binding's {}",
                    snapshot.manifest.id, binding.id
                ));
                return effects;
            }
            install_local_snapshot(libraries, binding, snapshot);
        }
        AssetLibrariesAction::CreateLocalLibraryRequested { name } => {
            libraries.notice = None;
            effects.push(Effect::AssetLibraries(
                AssetLibrariesEffect::CreateLocalLibrary { root, name },
            ));
        }
        AssetLibrariesAction::CreateLocalLibraryCompleted { binding, snapshot } => {
            libraries.notice = None;
            if snapshot.manifest.id != binding.id {
                libraries.notice = Some(format!(
                    "the created library snapshot names {}, not the binding's {}",
                    snapshot.manifest.id, binding.id
                ));
                return effects;
            }
            install_local_snapshot(libraries, binding, snapshot);
        }
        AssetLibrariesAction::Failed { message } => {
            libraries.notice = Some(message);
        }
        AssetLibrariesAction::RefreshRequested { library } => {
            libraries.notice = None;
            let Some(index) = libraries
                .libraries
                .iter()
                .position(|state| state.binding.id == library)
            else {
                return effects;
            };
            let binding = libraries.libraries[index].binding.clone();
            match &binding.source {
                LibrarySource::Local { .. } => {
                    libraries.next_generation += 1;
                    let generation = libraries.next_generation;
                    libraries.libraries[index].generation = generation;
                    libraries.libraries[index].scanning = true;
                    libraries.libraries[index].error = None;
                    effects.push(Effect::AssetLibraries(AssetLibrariesEffect::Scan {
                        root,
                        binding,
                        generation,
                    }));
                }
                LibrarySource::Git { .. } => {
                    libraries.libraries[index].scanning = false;
                    libraries.libraries[index].error =
                        Some(String::from("Git library sources are not enabled yet (M5)"));
                }
            }
        }
        AssetLibrariesAction::Scanned {
            library,
            generation,
            result,
        } => {
            let Some(index) = libraries
                .libraries
                .iter()
                .position(|state| state.binding.id == library)
            else {
                return effects;
            };
            let row = &mut libraries.libraries[index];
            if row.generation != generation {
                return effects;
            }
            row.scanning = false;
            match result {
                Ok(snapshot) if snapshot.manifest.id == row.binding.id => {
                    row.snapshot = Some(snapshot);
                    row.error = None;
                }
                Ok(snapshot) => {
                    row.snapshot = None;
                    row.error = Some(format!(
                        "the scanned manifest names {}, not the bound library {}",
                        snapshot.manifest.id, row.binding.id
                    ));
                }
                Err(LibraryScanFailure::IdentityMismatch(message)) => {
                    row.snapshot = None;
                    row.error = Some(message);
                }
                Err(LibraryScanFailure::Unavailable(message)) => {
                    // Keep the last successful snapshot: shown as "not updated".
                    row.error = Some(message);
                }
            }
        }
        AssetLibrariesAction::RemoveRequested { library } => {
            libraries.notice = None;
            let Some(row) = libraries
                .libraries
                .iter()
                .find(|state| state.binding.id == library)
            else {
                return effects;
            };
            effects.push(Effect::AssetLibraries(
                AssetLibrariesEffect::RemoveBinding {
                    root,
                    library,
                    scope: row.scope,
                },
            ));
        }
        AssetLibrariesAction::Removed { library } => {
            libraries
                .libraries
                .retain(|state| state.binding.id != library);
        }
    }
    effects
}

#[cfg(test)]
mod tests {
    use super::*;
    use kairos_editor_asset_library::{
        DiagnosticKind, IndexState, LibraryDiagnostic, LibraryManifest, LibraryPath,
        LibraryRevision,
    };

    fn state(root: &str) -> EditorState {
        let mut state = EditorState::new();
        state.project.root = PathBuf::from(root);
        state
    }

    fn snapshot(id: LibraryId, name: &str) -> LibrarySnapshot {
        LibrarySnapshot {
            manifest: LibraryManifest {
                format_version: 1,
                id,
                name: name.to_owned(),
                icon: None,
                description: None,
                content_root: LibraryPath::parse("assets").unwrap(),
                authors: vec![],
                license: None,
            },
            revision: LibraryRevision::new("rev"),
            entries: vec![],
            source_families: vec![],
            files: vec![],
            diagnostics: vec![LibraryDiagnostic::new(
                None,
                DiagnosticKind::IndexStale,
                "stale",
            )],
            index_state: IndexState::Stale,
        }
    }

    fn local_binding(id: LibraryId) -> LibraryBinding {
        LibraryBinding::local(id, "/tmp/harbor-kit")
    }

    #[test]
    fn loaded_local_bindings_start_a_scan_and_receive_their_snapshot() {
        let mut state = state("/project");
        let id = LibraryId::new();
        let effects = reduce(
            &mut state,
            AssetLibrariesAction::Loaded {
                bindings: vec![(BindingScope::Local, local_binding(id))],
                problems: vec!["a problem".into()],
            },
        );
        assert_eq!(state.asset_libraries.libraries.len(), 1);
        assert!(state.asset_libraries.libraries[0].scanning);
        assert_eq!(state.asset_libraries.problems, vec!["a problem"]);
        let Effect::AssetLibraries(AssetLibrariesEffect::Scan {
            root, generation, ..
        }) = &effects[0]
        else {
            panic!("expected a scan effect");
        };
        assert_eq!(root, &PathBuf::from("/project"));
        let generation = *generation;

        reduce(
            &mut state,
            AssetLibrariesAction::Scanned {
                library: id,
                generation,
                result: Ok(snapshot(id, "Harbor Kit")),
            },
        );
        assert!(matches!(
            &state.asset_libraries.libraries[0].snapshot,
            Some(snapshot) if snapshot.manifest.name == "Harbor Kit"
        ));

        // A stale completion is discarded.
        reduce(
            &mut state,
            AssetLibrariesAction::Scanned {
                library: id,
                generation: generation - 1,
                result: Err(LibraryScanFailure::Unavailable("old error".into())),
            },
        );
        assert!(state.asset_libraries.libraries[0].snapshot.is_some());
    }

    #[test]
    fn refresh_drops_the_old_snapshot_while_scanning_and_a_failure_does_not_restore_it() {
        let mut state = state("/project");
        let id = LibraryId::new();
        reduce(
            &mut state,
            AssetLibrariesAction::AddLocalCompleted {
                binding: local_binding(id),
                snapshot: snapshot(id, "Harbor Kit"),
            },
        );
        let effects = reduce(
            &mut state,
            AssetLibrariesAction::RefreshRequested { library: id },
        );
        let Effect::AssetLibraries(AssetLibrariesEffect::Scan { generation, .. }) = &effects[0]
        else {
            panic!("expected scan");
        };
        assert!(state.asset_libraries.libraries[0].scanning);
        reduce(
            &mut state,
            AssetLibrariesAction::Scanned {
                library: id,
                generation: *generation,
                result: Err(LibraryScanFailure::IdentityMismatch(
                    "library id mismatch".into(),
                )),
            },
        );
        assert!(state.asset_libraries.libraries[0].snapshot.is_none());
        assert!(
            state.asset_libraries.libraries[0]
                .error
                .as_deref()
                .is_some_and(|message| message.contains("mismatch"))
        );
    }

    #[test]
    fn removing_waits_for_the_host_to_remove_the_declaration() {
        let mut state = state("/project");
        let id = LibraryId::new();
        reduce(
            &mut state,
            AssetLibrariesAction::AddLocalCompleted {
                binding: local_binding(id),
                snapshot: snapshot(id, "Harbor Kit"),
            },
        );
        let effects = reduce(
            &mut state,
            AssetLibrariesAction::RemoveRequested { library: id },
        );
        assert_eq!(state.asset_libraries.libraries.len(), 1);
        assert!(matches!(
            &effects[0],
            Effect::AssetLibraries(AssetLibrariesEffect::RemoveBinding { scope, .. })
                if *scope == BindingScope::Local
        ));
        reduce(&mut state, AssetLibrariesAction::Removed { library: id });
        assert!(state.asset_libraries.libraries.is_empty());
    }

    #[test]
    fn a_transient_refresh_failure_keeps_the_last_snapshot_as_not_updated() {
        let mut state = state("/project");
        let id = LibraryId::new();
        reduce(
            &mut state,
            AssetLibrariesAction::AddLocalCompleted {
                binding: local_binding(id),
                snapshot: snapshot(id, "Harbor Kit"),
            },
        );
        let effects = reduce(
            &mut state,
            AssetLibrariesAction::RefreshRequested { library: id },
        );
        let Effect::AssetLibraries(AssetLibrariesEffect::Scan { generation, .. }) = &effects[0]
        else {
            panic!("expected scan");
        };
        reduce(
            &mut state,
            AssetLibrariesAction::Scanned {
                library: id,
                generation: *generation,
                result: Err(LibraryScanFailure::Unavailable("disk offline".into())),
            },
        );
        let row = &state.asset_libraries.libraries[0];
        assert!(row.snapshot.is_some(), "the last snapshot stays visible");
        assert_eq!(row.error.as_deref(), Some("disk offline"));
        assert!(!row.scanning);
    }

    #[test]
    fn create_local_library_asks_the_host_and_installs_the_completed_binding() {
        let mut state = state("/project");
        let effects = reduce(
            &mut state,
            AssetLibrariesAction::CreateLocalLibraryRequested {
                name: "Harbor Kit".into(),
            },
        );
        let Effect::AssetLibraries(AssetLibrariesEffect::CreateLocalLibrary { root, name }) =
            &effects[0]
        else {
            panic!("expected a create effect: {effects:?}");
        };
        assert_eq!(root, &PathBuf::from("/project"));
        assert_eq!(name, "Harbor Kit");
        assert!(state.asset_libraries.libraries.is_empty());

        let id = LibraryId::new();
        reduce(
            &mut state,
            AssetLibrariesAction::CreateLocalLibraryCompleted {
                binding: local_binding(id),
                snapshot: snapshot(id, "Harbor Kit"),
            },
        );
        assert_eq!(state.asset_libraries.libraries.len(), 1);
        assert_eq!(
            state.asset_libraries.libraries[0].scope,
            BindingScope::Local
        );
        assert_eq!(
            state.asset_libraries.libraries[0].display_name(),
            "Harbor Kit"
        );
        assert!(!state.asset_libraries.libraries[0].scanning);
    }

    #[test]
    fn a_git_binding_is_visible_but_reports_that_its_source_is_not_enabled() {
        let mut state = state("/project");
        let id = LibraryId::new();
        let binding = LibraryBinding {
            id,
            source: LibrarySource::Git {
                url: "https://example.com/kit.git".into(),
                reference: None,
            },
        };
        let effects = reduce(
            &mut state,
            AssetLibrariesAction::Loaded {
                bindings: vec![(BindingScope::Shared, binding)],
                problems: vec![],
            },
        );
        assert!(
            effects.is_empty(),
            "no local scan is requested for Git in M1"
        );
        assert!(state.asset_libraries.libraries[0].snapshot.is_none());
        assert!(
            state.asset_libraries.libraries[0]
                .error
                .as_deref()
                .is_some_and(|message| message.contains("M5"))
        );
    }
}
