use super::*;
use crate::asset_database::AssetAction;
use kairos_editor_asset_library::{
    DiagnosticKind, FileDigest, IndexState, LibraryDiagnostic, LibraryFile, LibraryManifest,
    LibraryPath, LibraryRevision,
};

fn state(root: &str) -> EditorState {
    let mut state = EditorState::new();
    state.project.root = PathBuf::from(root);
    state
}

fn snapshot(id: LibraryId, name: &str) -> LibrarySnapshot {
    LibrarySnapshot::new(kairos_editor_asset_library::SnapshotData {
        resolved_icon: None,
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
        directories: vec![],
        diagnostics: vec![LibraryDiagnostic::new(
            None,
            DiagnosticKind::IndexStale,
            "stale",
        )],
        index_state: IndexState::Stale,
    })
}

fn local_binding(id: LibraryId) -> LibraryBinding {
    LibraryBinding::local(id, "/tmp/harbor-kit")
}

fn snapshot_with_material(id: LibraryId) -> LibrarySnapshot {
    let mut snapshot = snapshot(id, "Harbor Kit");
    snapshot
        .directories
        .push(LibraryPath::parse("materials").unwrap());
    snapshot.files.push(LibraryFile {
        path: LibraryPath::parse("materials/brick.mat").unwrap(),
        digest: FileDigest::from_digest([7; 32]),
        tags: Vec::new(),
    });
    snapshot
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
    let Effect::AssetLibraries(AssetLibrariesEffect::Scan { generation, .. }) = &effects[0] else {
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
fn a_scan_in_flight_keeps_refreshes_and_file_operations_out_of_the_host() {
    let mut state = state("/project");
    let id = LibraryId::new();
    reduce(
        &mut state,
        AssetLibrariesAction::AddLocalCompleted {
            binding: local_binding(id),
            snapshot: snapshot_with_material(id),
        },
    );
    let effects = reduce(
        &mut state,
        AssetLibrariesAction::RefreshRequested { library: id },
    );
    let Effect::AssetLibraries(AssetLibrariesEffect::Scan { generation, .. }) = &effects[0] else {
        panic!("expected scan");
    };
    let generation = *generation;

    // Neither a second Refresh nor an edit may start another worker: the
    // refresh's scan is still reading the same snapshot the edit validated
    // against, and the edit's follow-up would write the shared index.
    let effects = reduce(
        &mut state,
        AssetLibrariesAction::RefreshRequested { library: id },
    );
    assert!(effects.is_empty(), "the scan is already in flight");
    assert!(
        state
            .asset_libraries
            .notice
            .as_deref()
            .is_some_and(|message| message.contains("already scanning")),
        "the refusal is visible: {:?}",
        state.asset_libraries.notice
    );
    let before = state.asset_libraries.libraries[0].generation;
    let effects = reduce(
        &mut state,
        AssetLibrariesAction::CreateEntryRequested {
            library: id,
            parent: RelPath::parse("materials").unwrap(),
            name: FileName::parse("New Folder").unwrap(),
            kind: CreateKind::Folder,
        },
    );
    assert!(effects.is_empty(), "an edit cannot start during scanning");
    let row = &state.asset_libraries.libraries[0];
    assert!(row.scanning);
    assert_eq!(row.generation, before, "the refused request takes no id");
    assert!(row.generation == generation);

    // The scan landing releases the row; the next request is accepted.
    reduce(
        &mut state,
        AssetLibrariesAction::Scanned {
            library: id,
            generation,
            result: Ok(snapshot_with_material(id)),
        },
    );
    assert!(!state.asset_libraries.libraries[0].scanning);
    let effects = reduce(
        &mut state,
        AssetLibrariesAction::CreateEntryRequested {
            library: id,
            parent: RelPath::parse("materials").unwrap(),
            name: FileName::parse("New Folder").unwrap(),
            kind: CreateKind::Folder,
        },
    );
    assert!(
        matches!(
            &effects[0],
            Effect::AssetLibraries(AssetLibrariesEffect::ApplyFileOperation { .. })
        ),
        "the completed scan unlocks editing: {effects:?}"
    );
}

#[test]
fn a_busy_library_does_not_block_an_operation_on_another_library() {
    let mut state = state("/project");
    let first = LibraryId::new();
    let second = LibraryId::new();
    for id in [first, second] {
        reduce(
            &mut state,
            AssetLibrariesAction::AddLocalCompleted {
                binding: local_binding(id),
                snapshot: snapshot_with_material(id),
            },
        );
    }
    let effects = reduce(
        &mut state,
        AssetLibrariesAction::RefreshRequested { library: first },
    );
    assert!(matches!(
        &effects[0],
        Effect::AssetLibraries(AssetLibrariesEffect::Scan { .. })
    ));
    let effects = reduce(
        &mut state,
        AssetLibrariesAction::CreateEntryRequested {
            library: second,
            parent: RelPath::parse("materials").unwrap(),
            name: FileName::parse("New Folder").unwrap(),
            kind: CreateKind::Folder,
        },
    );
    assert!(
        matches!(
            &effects[0],
            Effect::AssetLibraries(AssetLibrariesEffect::ApplyFileOperation { .. })
        ),
        "the guard is per library, not global: {effects:?}"
    );
}

#[test]
fn repairing_a_stale_index_reserves_the_library_until_its_fresh_scan_lands() {
    let mut state = state("/project");
    let id = LibraryId::new();
    reduce(
        &mut state,
        AssetLibrariesAction::AddLocalCompleted {
            binding: local_binding(id),
            snapshot: snapshot(id, "Harbor Kit"),
        },
    );
    assert!(
        state.asset_libraries.libraries[0]
            .snapshot
            .as_ref()
            .unwrap()
            .is_stale()
    );
    let generation_before = state.asset_libraries.libraries[0].generation;

    let effects = reduce(
        &mut state,
        AssetLibrariesAction::RepairIndexRequested { library: id },
    );
    let Effect::AssetLibraries(AssetLibrariesEffect::RepairIndex {
        root,
        binding,
        generation,
    }) = &effects[0]
    else {
        panic!("repairing a stale index must ask the host to rebuild it: {effects:?}");
    };
    assert_eq!(root, &PathBuf::from("/project"));
    assert_eq!(binding.id, id);
    assert!(*generation > generation_before);
    let row = &state.asset_libraries.libraries[0];
    assert!(
        row.scanning,
        "a repair owns the library's host serialization gate"
    );
    assert_eq!(row.generation, *generation);

    // It is a host request like any other scan: nothing else may start on
    // the same library while the replacement index is being written.
    let effects = reduce(
        &mut state,
        AssetLibrariesAction::RefreshRequested { library: id },
    );
    assert!(effects.is_empty());
    let effects = reduce(
        &mut state,
        AssetLibrariesAction::RepairIndexRequested { library: id },
    );
    assert!(effects.is_empty());
    assert_eq!(state.asset_libraries.libraries[0].generation, *generation);

    let mut fresh = snapshot(id, "Harbor Kit");
    fresh.index_state = IndexState::Fresh;
    fresh
        .diagnostics
        .retain(|diagnostic| diagnostic.kind != DiagnosticKind::IndexStale);
    reduce(
        &mut state,
        AssetLibrariesAction::Scanned {
            library: id,
            generation: *generation,
            result: Ok(fresh),
        },
    );
    let row = &state.asset_libraries.libraries[0];
    assert!(!row.scanning);
    assert!(!row.snapshot.as_ref().unwrap().is_stale());

    // A fresh index has nothing to rewrite, and a refused request never
    // consumes a generation or reaches the host.
    let generation_before = row.generation;
    let effects = reduce(
        &mut state,
        AssetLibrariesAction::RepairIndexRequested { library: id },
    );
    assert!(effects.is_empty());
    assert_eq!(
        state.asset_libraries.libraries[0].generation,
        generation_before
    );
    assert!(
        state
            .asset_libraries
            .notice
            .as_deref()
            .is_some_and(|message| message.contains("already fresh"))
    );
}

#[test]
fn removing_and_readding_a_library_cannot_revive_an_older_scan() {
    let mut state = state("/project");
    let id = LibraryId::new();
    reduce(
        &mut state,
        AssetLibrariesAction::AddLocalCompleted {
            binding: local_binding(id),
            snapshot: snapshot_with_material(id),
        },
    );
    let effects = reduce(
        &mut state,
        AssetLibrariesAction::RefreshRequested { library: id },
    );
    let Effect::AssetLibraries(AssetLibrariesEffect::Scan { generation, .. }) = &effects[0] else {
        panic!("expected scan");
    };
    let old_generation = *generation;

    // Removing is part of the same per-library serialization: dropping the
    // row while its worker runs would let a re-add start a second worker on
    // the same content root before the first one is gone.
    let effects = reduce(
        &mut state,
        AssetLibrariesAction::RemoveRequested { library: id },
    );
    assert!(effects.is_empty());
    assert!(state.asset_libraries.libraries[0].scanning);
    reduce(
        &mut state,
        AssetLibrariesAction::Scanned {
            library: id,
            generation: old_generation,
            result: Ok(snapshot_with_material(id)),
        },
    );
    let effects = reduce(
        &mut state,
        AssetLibrariesAction::RemoveRequested { library: id },
    );
    assert!(matches!(
        &effects[0],
        Effect::AssetLibraries(AssetLibrariesEffect::RemoveBinding { .. })
    ));
    let generation = state.asset_libraries.next_generation;
    reduce(
        &mut state,
        A::RemovalCompleted {
            library: id,
            generation,
            result: Ok(()),
        },
    );
    assert!(state.asset_libraries.libraries.is_empty());

    reduce(
        &mut state,
        AssetLibrariesAction::AddLocalCompleted {
            binding: local_binding(id),
            snapshot: snapshot_with_material(id),
        },
    );
    let row = &state.asset_libraries.libraries[0];
    assert!(!row.scanning);
    assert!(
        row.generation > old_generation,
        "a new binding for the same LibraryId gets a fresh generation"
    );
    let fresh_generation = row.generation;
    reduce(
        &mut state,
        AssetLibrariesAction::Scanned {
            library: id,
            generation: old_generation,
            result: Ok(snapshot(id, "Stale answer")),
        },
    );
    assert_eq!(
        state.asset_libraries.libraries[0]
            .snapshot
            .as_ref()
            .unwrap()
            .manifest
            .name,
        "Harbor Kit",
        "the old worker's completion cannot replace the new binding's snapshot"
    );
    assert_eq!(
        state.asset_libraries.libraries[0].generation,
        fresh_generation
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
    let generation = state.asset_libraries.next_generation;
    reduce(
        &mut state,
        A::RemovalCompleted {
            library: id,
            generation,
            result: Ok(()),
        },
    );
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
    let Effect::AssetLibraries(AssetLibrariesEffect::Scan { generation, .. }) = &effects[0] else {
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

fn git_binding(id: LibraryId) -> LibraryBinding {
    LibraryBinding {
        id,
        source: LibrarySource::Git {
            url: "https://example.com/kit.git".into(),
            reference: Some("main".into()),
        },
    }
}

#[test]
fn a_loaded_git_binding_starts_a_fetch_and_installs_its_remote_snapshot() {
    let mut state = state("/project");
    let id = LibraryId::new();
    let binding = git_binding(id);
    let effects = reduce(
        &mut state,
        AssetLibrariesAction::Loaded {
            bindings: vec![(BindingScope::Shared, binding.clone())],
            problems: vec![],
        },
    );
    let Effect::AssetLibraries(AssetLibrariesEffect::Scan {
        binding: scanned,
        generation,
        ..
    }) = &effects[0]
    else {
        panic!("a Git binding asks the host for its metadata: {effects:?}");
    };
    assert_eq!(scanned, &binding);
    assert!(state.asset_libraries.libraries[0].snapshot.is_none());
    assert!(state.asset_libraries.libraries[0].scanning);
    let generation = *generation;
    reduce(
        &mut state,
        AssetLibrariesAction::Scanned {
            library: id,
            generation,
            result: Ok(snapshot_with_material(id)),
        },
    );
    let row = &state.asset_libraries.libraries[0];
    assert_eq!(row.scope, BindingScope::Shared);
    assert!(row.snapshot.is_some());
    assert!(!row.scanning);
    assert!(row.error.is_none());
}

#[test]
fn adding_a_git_repository_requests_the_host_and_installs_a_shared_binding() {
    let mut state = state("/project");
    let effects = reduce(
        &mut state,
        AssetLibrariesAction::AddGitRepositoryRequested {
            url: "https://github.com/WhitePetal/Kairos-Harbor-Kit.git".into(),
            reference: Some("main".into()),
        },
    );
    let Effect::AssetLibraries(AssetLibrariesEffect::AddGitRepository {
        request,
        root,
        url,
        reference,
    }) = &effects[0]
    else {
        panic!("expected a host Add Git effect: {effects:?}");
    };
    assert_eq!(root, &PathBuf::from("/project"));
    assert_eq!(url, "https://github.com/WhitePetal/Kairos-Harbor-Kit.git");
    assert_eq!(reference.as_deref(), Some("main"));
    let request = *request;
    assert_eq!(state.asset_libraries.pending_git_adds.len(), 1);
    assert_eq!(state.asset_libraries.pending_git_adds[0].request, request);
    assert_eq!(
        state.asset_libraries.pending_git_adds[0].url,
        "https://github.com/WhitePetal/Kairos-Harbor-Kit.git"
    );

    let id = LibraryId::new();
    reduce(
        &mut state,
        AssetLibrariesAction::AddGitCompleted {
            request,
            binding: git_binding(id),
            snapshot: snapshot(id, "Harbor Kit"),
        },
    );
    assert!(state.asset_libraries.pending_git_adds.is_empty());
    let row = &state.asset_libraries.libraries[0];
    assert_eq!(row.scope, BindingScope::Shared);
    assert_eq!(row.display_name(), "Harbor Kit");
    assert!(!row.scanning);
}

#[test]
fn an_add_git_failure_removes_only_its_own_pending_row_and_reports_why() {
    let mut state = state("/project");
    let first = reduce(
        &mut state,
        AssetLibrariesAction::AddGitRepositoryRequested {
            url: "https://example.com/first.git".into(),
            reference: Some("main".into()),
        },
    );
    let Effect::AssetLibraries(AssetLibrariesEffect::AddGitRepository { request, .. }) = &first[0]
    else {
        panic!("expected the first Add Git effect");
    };
    let first_request = *request;
    let second = reduce(
        &mut state,
        AssetLibrariesAction::AddGitRepositoryRequested {
            url: "https://example.com/second.git".into(),
            reference: Some("dev".into()),
        },
    );
    let Effect::AssetLibraries(AssetLibrariesEffect::AddGitRepository { request, .. }) = &second[0]
    else {
        panic!("expected the second Add Git effect");
    };
    let second_request = *request;
    assert_ne!(first_request, second_request);
    assert_eq!(state.asset_libraries.pending_git_adds.len(), 2);

    reduce(
        &mut state,
        AssetLibrariesAction::AddGitFailed {
            request: first_request,
            message: "first remote is unreachable".into(),
        },
    );
    assert_eq!(state.asset_libraries.pending_git_adds.len(), 1);
    assert_eq!(
        state.asset_libraries.pending_git_adds[0].request,
        second_request
    );
    assert_eq!(
        state.asset_libraries.notice.as_deref(),
        Some("first remote is unreachable")
    );
    assert!(state.asset_libraries.libraries.is_empty());
}

#[test]
fn a_branch_probe_moves_from_loading_to_branches_and_ignores_a_stale_url() {
    let mut state = state("/project");
    let first_url = String::from("https://example.com/first.git");
    let effects = reduce(
        &mut state,
        AssetLibrariesAction::ListGitBranchesRequested {
            url: first_url.clone(),
        },
    );
    let Effect::AssetLibraries(AssetLibrariesEffect::FetchGitBranches { request, url }) =
        &effects[0]
    else {
        panic!("expected a branch lookup effect: {effects:?}");
    };
    assert_eq!(url, &first_url);
    let probe = state.asset_libraries.git_branches.as_ref().unwrap();
    assert!(probe.loading);
    assert_eq!(probe.url, first_url);

    reduce(
        &mut state,
        AssetLibrariesAction::GitBranchesLoaded {
            request: *request,
            url: first_url.clone(),
            branches: vec!["dev".into(), "main".into()],
            default_branch: Some("main".into()),
        },
    );
    let probe = state.asset_libraries.git_branches.as_ref().unwrap();
    assert!(!probe.loading);
    assert_eq!(probe.branches, vec!["dev", "main"]);
    assert_eq!(probe.default_branch.as_deref(), Some("main"));
    assert!(probe.error.is_none());

    let second_url = String::from("https://example.com/second.git");
    reduce(
        &mut state,
        AssetLibrariesAction::ListGitBranchesRequested {
            url: second_url.clone(),
        },
    );
    reduce(
        &mut state,
        AssetLibrariesAction::GitBranchesLoaded {
            request: *request,
            url: first_url,
            branches: vec!["stale".into()],
            default_branch: None,
        },
    );
    let probe = state.asset_libraries.git_branches.as_ref().unwrap();
    assert_eq!(probe.url, second_url);
    assert!(probe.loading, "a response for the previous URL is ignored");
    assert!(probe.branches.is_empty());

    let second_request = probe.request;
    reduce(
        &mut state,
        AssetLibrariesAction::GitBranchesFailed {
            request: second_request,
            url: second_url.clone(),
            message: "permission denied".into(),
        },
    );
    let probe = state.asset_libraries.git_branches.as_ref().unwrap();
    assert!(!probe.loading);
    assert_eq!(probe.error.as_deref(), Some("permission denied"));
}

#[test]
fn refreshing_a_git_binding_fetches_a_new_snapshot_and_keeps_it_when_unavailable() {
    let mut state = state("/project");
    let id = LibraryId::new();
    reduce(
        &mut state,
        A::AddGitRepositoryRequested {
            url: "example".into(),
            reference: None,
        },
    );
    reduce(
        &mut state,
        AssetLibrariesAction::AddGitCompleted {
            request: 1,
            binding: git_binding(id),
            snapshot: snapshot(id, "Harbor Kit"),
        },
    );
    let effects = reduce(
        &mut state,
        AssetLibrariesAction::RefreshRequested { library: id },
    );
    let Effect::AssetLibraries(AssetLibrariesEffect::Scan {
        binding,
        generation,
        ..
    }) = &effects[0]
    else {
        panic!("Git Refresh must fetch through the host: {effects:?}");
    };
    assert!(matches!(binding.source, LibrarySource::Git { .. }));
    let cached = snapshot_with_material(id);
    let message = String::from("offline");
    reduce(
        &mut state,
        AssetLibrariesAction::Scanned {
            library: id,
            generation: *generation,
            result: Err(LibraryScanFailure::UnavailableWithSnapshot {
                message: message.clone(),
                snapshot: Box::new(cached.clone()),
            }),
        },
    );
    let row = &state.asset_libraries.libraries[0];
    assert_eq!(row.error.as_deref(), Some(message.as_str()));
    assert_eq!(row.snapshot.as_ref(), Some(&cached));
    assert!(!row.scanning);
}

#[test]
fn a_git_library_cannot_rebuild_its_checked_in_index() {
    let mut state = state("/project");
    let id = LibraryId::new();
    reduce(
        &mut state,
        A::AddGitRepositoryRequested {
            url: "example".into(),
            reference: None,
        },
    );
    reduce(
        &mut state,
        AssetLibrariesAction::AddGitCompleted {
            request: 1,
            binding: git_binding(id),
            snapshot: snapshot(id, "Harbor Kit"),
        },
    );
    let effects = reduce(
        &mut state,
        AssetLibrariesAction::RepairIndexRequested { library: id },
    );
    assert!(effects.is_empty());
    assert!(
        state
            .asset_libraries
            .notice
            .as_deref()
            .is_some_and(|message| message.contains("only local Asset Libraries")),
        "{:?}",
        state.asset_libraries.notice
    );
}

#[test]
fn creating_an_entry_requests_a_host_operation_in_the_library_content_root() {
    let mut state = state("/project");
    let id = LibraryId::new();
    reduce(
        &mut state,
        AssetLibrariesAction::AddLocalCompleted {
            binding: local_binding(id),
            snapshot: snapshot_with_material(id),
        },
    );

    let name = FileName::parse("New Folder").unwrap();
    let effects = reduce(
        &mut state,
        AssetLibrariesAction::CreateEntryRequested {
            library: id,
            parent: RelPath::parse("materials").unwrap(),
            name: name.clone(),
            kind: CreateKind::Folder,
        },
    );

    let Effect::AssetLibraries(AssetLibrariesEffect::ApplyFileOperation {
        root,
        binding,
        generation,
        content_root,
        operation,
        companions,
    }) = &effects[0]
    else {
        panic!("expected a file operation effect: {effects:?}");
    };
    assert_eq!(root, &PathBuf::from("/project"));
    assert_eq!(binding.id, id);
    assert_eq!(content_root.as_str(), "assets");
    assert_eq!(
        operation,
        &LibraryFileOperation::Create {
            parent: RelPath::parse("materials").unwrap(),
            name,
            kind: CreateKind::Folder,
        }
    );
    assert!(
        companions.contains(&"meta"),
        "the file-type table's sidecar rule is passed to the host: {companions:?}"
    );
    let row = &state.asset_libraries.libraries[0];
    assert!(row.scanning);
    assert_eq!(row.generation, *generation);
}

#[test]
fn setting_a_library_tag_uses_the_same_snapshot_and_scanning_gate() {
    let mut state = state("/project");
    let id = LibraryId::new();
    reduce(
        &mut state,
        AssetLibrariesAction::AddLocalCompleted {
            binding: local_binding(id),
            snapshot: snapshot_with_material(id),
        },
    );
    let tag = TagPath::parse("CombatSystem/Buffer").unwrap();
    let effects = reduce(
        &mut state,
        AssetLibrariesAction::SetTagRequested {
            library: id,
            paths: vec![RelPath::parse("materials/brick.mat").unwrap()],
            tag: tag.clone(),
            attach: true,
        },
    );
    let Effect::AssetLibraries(AssetLibrariesEffect::ApplyFileOperation {
        operation,
        generation,
        ..
    }) = &effects[0]
    else {
        panic!("expected a file operation effect: {effects:?}");
    };
    assert_eq!(
        operation,
        &LibraryFileOperation::SetTag {
            paths: vec![RelPath::parse("materials/brick.mat").unwrap()],
            tag,
            attach: true,
        }
    );
    assert!(state.asset_libraries.libraries[0].scanning);
    assert_eq!(state.asset_libraries.libraries[0].generation, *generation);

    // A second request while that operation is scanning is refused.
    let effects = reduce(
        &mut state,
        AssetLibrariesAction::SetTagRequested {
            library: id,
            paths: vec![RelPath::parse("materials").unwrap()],
            tag: TagPath::parse("CombatSystem/Buffer").unwrap(),
            attach: true,
        },
    );
    assert!(effects.is_empty());
    assert!(state.asset_libraries.notice.is_some());
}

#[test]
fn rename_and_delete_are_guarded_by_the_current_library_snapshot() {
    let mut state = state("/project");
    let id = LibraryId::new();
    reduce(
        &mut state,
        AssetLibrariesAction::AddLocalCompleted {
            binding: local_binding(id),
            snapshot: snapshot_with_material(id),
        },
    );
    let old = RelPath::parse("materials/brick.mat").unwrap();
    let new = FileName::parse("iron.mat").unwrap();

    let effects = reduce(
        &mut state,
        AssetLibrariesAction::RenameEntryRequested {
            library: id,
            path: old.clone(),
            name: new.clone(),
        },
    );
    let Effect::AssetLibraries(AssetLibrariesEffect::ApplyFileOperation {
        generation,
        operation: LibraryFileOperation::Rename { path, name },
        ..
    }) = &effects[0]
    else {
        panic!("expected a rename effect");
    };
    assert_eq!(*path, old);
    assert_eq!(*name, new);
    // The row is busy until its operation's scan lands; the next edit is
    // only legal once that completion is accepted.
    let generation = *generation;
    reduce(
        &mut state,
        AssetLibrariesAction::Scanned {
            library: id,
            generation,
            result: Ok(snapshot_with_material(id)),
        },
    );

    let effects = reduce(
        &mut state,
        AssetLibrariesAction::DeleteEntriesRequested {
            library: id,
            paths: vec![old.clone()],
        },
    );
    let Effect::AssetLibraries(AssetLibrariesEffect::ApplyFileOperation {
        generation,
        operation: LibraryFileOperation::Delete { paths },
        ..
    }) = &effects[0]
    else {
        panic!("expected a delete effect");
    };
    assert_eq!(paths, &vec![old.clone()]);
    let generation = *generation;
    reduce(
        &mut state,
        AssetLibrariesAction::Scanned {
            library: id,
            generation,
            result: Ok(snapshot_with_material(id)),
        },
    );

    // A path the snapshot does not contain never reaches the host.
    let effects = reduce(
        &mut state,
        AssetLibrariesAction::DeleteEntriesRequested {
            library: id,
            paths: vec![RelPath::parse("materials/missing.mat").unwrap()],
        },
    );
    assert!(effects.is_empty());
    assert!(
        state.asset_libraries.notice.is_some(),
        "a refused path is visible to the manager's error alert"
    );

    let effects = reduce(
        &mut state,
        AssetLibrariesAction::DeleteEntriesRequested {
            library: id,
            paths: vec![RelPath::default()],
        },
    );
    assert!(effects.is_empty(), "the content root cannot be deleted");
}

#[test]
fn a_file_operation_failure_ends_the_operation_and_is_reported() {
    let mut state = state("/project");
    let id = LibraryId::new();
    reduce(
        &mut state,
        AssetLibrariesAction::AddLocalCompleted {
            binding: local_binding(id),
            snapshot: snapshot_with_material(id),
        },
    );
    let effects = reduce(
        &mut state,
        AssetLibrariesAction::DeleteEntriesRequested {
            library: id,
            paths: vec![RelPath::parse("materials/brick.mat").unwrap()],
        },
    );
    let Effect::AssetLibraries(AssetLibrariesEffect::ApplyFileOperation { generation, .. }) =
        &effects[0]
    else {
        panic!("expected a file operation effect");
    };
    assert!(state.asset_libraries.libraries[0].scanning);

    reduce(
        &mut state,
        AssetLibrariesAction::FileOperationFailed {
            library: id,
            generation: *generation,
            message: "cannot move file to the recycle bin".into(),
        },
    );

    let row = &state.asset_libraries.libraries[0];
    assert!(!row.scanning);
    assert!(row.snapshot.is_some(), "the old snapshot stays visible");
    assert_eq!(
        state.asset_libraries.notice.as_deref(),
        Some("cannot move file to the recycle bin")
    );
}

fn state_with_relative_library() -> (EditorState, LibraryId, PathBuf) {
    let mut state = state("/project");
    let id = LibraryId::new();
    reduce(
        &mut state,
        AssetLibrariesAction::AddLocalCompleted {
            binding: LibraryBinding::local(id, "libraries/harbor-kit"),
            snapshot: snapshot_with_material(id),
        },
    );
    let content_root = PathBuf::from("/project")
        .join("libraries/harbor-kit")
        .join("assets");
    (state, id, content_root)
}

fn snapshot_with_extra_file(id: LibraryId, path: &str) -> LibrarySnapshot {
    let mut snapshot = snapshot_with_material(id);
    snapshot.files.push(LibraryFile {
        path: LibraryPath::parse(path).unwrap(),
        digest: FileDigest::from_digest([9; 32]),
        tags: Vec::new(),
    });
    snapshot
}

#[test]
fn opening_a_library_file_uses_its_content_root_and_launcher_policy() {
    let (mut state, id, content_root) = state_with_relative_library();
    let path = RelPath::parse("materials/brick.mat").unwrap();

    let effects = reduce(
        &mut state,
        AssetLibrariesAction::OpenRequested {
            library: id,
            path: path.clone(),
        },
    );
    assert_eq!(
        effects,
        vec![Effect::AssetLibraries(AssetLibrariesEffect::Open {
            content_root: content_root.clone(),
            path,
            target: ResolvedTarget::SystemDefault,
            intent: OpenIntent::Open,
        })]
    );

    let program = crate::LauncherProgram::new("My Editor", "/opt/editor");
    let effects = reduce(
        &mut state,
        AssetLibrariesAction::OpenWithRequested {
            library: id,
            path: RelPath::parse("materials/brick.mat").unwrap(),
            target: ResolvedTarget::Program(program.clone()),
        },
    );
    assert_eq!(
        effects,
        vec![Effect::AssetLibraries(AssetLibrariesEffect::Open {
            content_root,
            path: RelPath::parse("materials/brick.mat").unwrap(),
            target: ResolvedTarget::Program(program),
            intent: OpenIntent::Open,
        })]
    );
}

#[test]
fn a_library_ask_queues_and_resolves_to_the_library_open_effect() {
    let (mut state, id, content_root) = state_with_relative_library();
    let path = RelPath::parse("notes.xyz").unwrap();
    reduce(&mut state, A::RefreshRequested { library: id });
    let generation = state.asset_libraries.libraries[0].generation;
    reduce(
        &mut state,
        AssetLibrariesAction::Scanned {
            library: id,
            generation,
            result: Ok(snapshot_with_extra_file(id, "notes.xyz")),
        },
    );

    let effects = reduce(
        &mut state,
        AssetLibrariesAction::OpenRequested {
            library: id,
            path: path.clone(),
        },
    );
    assert!(effects.is_empty(), "the chooser answers the open");
    assert_eq!(
        state
            .external_launchers
            .pending_ask
            .as_ref()
            .map(|pending| &pending.file),
        Some(&OpenFileRef::Library {
            library: id,
            path: path.clone(),
        })
    );

    let effects = crate::reduce::reduce(
        &mut state,
        crate::Action::ExternalLaunchers(crate::ExternalLaunchersAction::AskResolved {
            target: ResolvedTarget::SystemDefault,
        }),
    );
    assert_eq!(
        effects,
        vec![Effect::AssetLibraries(AssetLibrariesEffect::Open {
            content_root,
            path,
            target: ResolvedTarget::SystemDefault,
            intent: OpenIntent::Open,
        })]
    );
    assert_eq!(state.external_launchers.pending_ask, None);
}

#[test]
fn library_open_with_browse_and_picker_completion_share_the_file_ref() {
    let (mut state, id, content_root) = state_with_relative_library();
    let path = RelPath::parse("materials/brick.mat").unwrap();
    let file = OpenFileRef::Library {
        library: id,
        path: path.clone(),
    };

    let effects = reduce(
        &mut state,
        AssetLibrariesAction::OpenWithBrowseRequested {
            library: id,
            path: path.clone(),
        },
    );
    assert_eq!(
        effects,
        vec![Effect::ExternalLaunchers(ExternalLaunchersEffect::Browse {
            target: BrowseTarget::OpenWith(file.clone()),
        })]
    );

    let program = crate::LauncherProgram::new("My Editor", "/opt/editor");
    let effects = crate::reduce::reduce(
        &mut state,
        crate::Action::ExternalLaunchers(crate::ExternalLaunchersAction::OpenWithBrowseCompleted {
            file,
            program: program.clone(),
        }),
    );
    assert_eq!(
        effects,
        vec![Effect::AssetLibraries(AssetLibrariesEffect::Open {
            content_root,
            path,
            target: ResolvedTarget::Program(program),
            intent: OpenIntent::Open,
        })]
    );

    // Folders and missing paths never reach the picker/open effect.
    let effects = reduce(
        &mut state,
        AssetLibrariesAction::OpenWithBrowseRequested {
            library: id,
            path: RelPath::parse("materials").unwrap(),
        },
    );
    assert!(effects.is_empty());
    let effects = reduce(
        &mut state,
        AssetLibrariesAction::OpenRequested {
            library: id,
            path: RelPath::parse("materials/missing.mat").unwrap(),
        },
    );
    assert!(effects.is_empty());
}

#[test]
fn revealing_a_library_entry_targets_its_content_root() {
    let (mut state, id, content_root) = state_with_relative_library();

    let effects = reduce(
        &mut state,
        AssetLibrariesAction::RevealRequested {
            library: id,
            path: RelPath::parse("materials/brick.mat").unwrap(),
        },
    );
    assert_eq!(
        effects,
        vec![Effect::AssetLibraries(AssetLibrariesEffect::Reveal {
            content_root: content_root.clone(),
            path: RelPath::parse("materials/brick.mat").unwrap(),
        })]
    );

    let effects = reduce(
        &mut state,
        AssetLibrariesAction::RevealRequested {
            library: id,
            path: RelPath::parse("materials").unwrap(),
        },
    );
    assert_eq!(
        effects,
        vec![Effect::AssetLibraries(AssetLibrariesEffect::Reveal {
            content_root,
            path: RelPath::parse("materials").unwrap(),
        })],
        "a directory row is revealable too"
    );

    let effects = reduce(
        &mut state,
        AssetLibrariesAction::RevealRequested {
            library: id,
            path: RelPath::parse("materials/missing.mat").unwrap(),
        },
    );
    assert!(effects.is_empty(), "a stale path never reaches the host");
}

#[test]
fn moving_a_library_entry_plans_against_the_snapshot_and_uses_the_edit_gate() {
    let (mut state, id, _) = state_with_relative_library();
    let path = RelPath::parse("materials/brick.mat").unwrap();
    let effects = reduce(
        &mut state,
        AssetLibrariesAction::MoveEntriesRequested {
            library: id,
            paths: vec![path.clone()],
            target: RelPath::default(),
        },
    );
    let Effect::AssetLibraries(AssetLibrariesEffect::ApplyFileOperation {
        operation: LibraryFileOperation::Move(plan),
        generation,
        ..
    }) = &effects[0]
    else {
        panic!("expected a library move effect: {effects:?}");
    };
    assert_eq!(plan.from(), &[path]);
    assert_eq!(plan.to(), &RelPath::default());
    assert!(state.asset_libraries.libraries[0].scanning);
    assert_eq!(state.asset_libraries.libraries[0].generation, *generation);

    // While the move's scan is in flight a second move is refused.
    let effects = reduce(
        &mut state,
        AssetLibrariesAction::MoveEntriesRequested {
            library: id,
            paths: vec![RelPath::parse("materials/brick.mat").unwrap()],
            target: RelPath::default(),
        },
    );
    assert!(effects.is_empty());
    assert!(state.asset_libraries.notice.is_some());
}

#[test]
fn a_library_move_with_a_taken_name_is_refused_before_the_host() {
    let (mut state, id, _) = state_with_relative_library();
    reduce(&mut state, A::RefreshRequested { library: id });
    let generation = state.asset_libraries.libraries[0].generation;
    reduce(
        &mut state,
        AssetLibrariesAction::Scanned {
            library: id,
            generation,
            result: Ok(snapshot_with_extra_file(id, "brick.mat")),
        },
    );
    let effects = reduce(
        &mut state,
        AssetLibrariesAction::MoveEntriesRequested {
            library: id,
            paths: vec![RelPath::parse("materials/brick.mat").unwrap()],
            target: RelPath::default(),
        },
    );
    assert!(effects.is_empty());
    assert!(
        state
            .asset_libraries
            .notice
            .as_deref()
            .is_some_and(|notice| notice.contains("already exists")),
        "{:?}",
        state.asset_libraries.notice
    );
    assert!(!state.asset_libraries.libraries[0].scanning);
}

#[test]
fn dragging_library_entries_out_resolves_real_paths_under_the_content_root() {
    let (mut state, id, content_root) = state_with_relative_library();
    let valid = RelPath::parse("materials/brick.mat").unwrap();
    let preview = PathBuf::from("icon.png");
    let effects = reduce(
        &mut state,
        AssetLibrariesAction::DragOutRequested {
            library: id,
            paths: vec![
                valid.clone(),
                RelPath::parse("materials/missing.mat").unwrap(),
            ],
            preview_icon: Some(preview.clone()),
        },
    );
    assert_eq!(
        effects,
        vec![Effect::AssetLibraries(AssetLibrariesEffect::DragOut {
            content_root,
            paths: vec![valid],
            preview_icon: Some(preview),
        })]
    );

    let effects = reduce(
        &mut state,
        AssetLibrariesAction::DragOutRequested {
            library: id,
            paths: vec![RelPath::parse("materials/missing.mat").unwrap()],
            preview_icon: None,
        },
    );
    assert!(effects.is_empty(), "a stale payload never reaches the host");
}

fn fake_import_plan(
    library: LibraryId,
    name: &str,
    revision: &str,
    destination: &str,
    guids: Vec<AssetGuid>,
) -> ImportPlan {
    ImportPlan {
        mode: Default::default(),
        conflicts: Default::default(),
        local_copies: Default::default(),
        overwrites: Default::default(),
        library,
        library_name: name.to_owned(),
        revision: LibraryRevision::new(revision),
        selection: guids,
        destination: ImportDestination::parse(destination).unwrap(),
        include_source_families: true,
        entries: Vec::new(),
        files: Vec::new(),
        origins: Vec::new(),
        provenance_changed: true,
        blockers: Vec::new(),
    }
}

#[test]
fn import_dialog_previews_then_chooses_a_folder_and_auto_executes() {
    let mut state = state("/project");
    let id = LibraryId::new();
    reduce(
        &mut state,
        AssetLibrariesAction::AddLocalCompleted {
            binding: local_binding(id),
            snapshot: snapshot_with_material(id),
        },
    );
    let guid = AssetGuid::new();
    let effects = reduce(
        &mut state,
        AssetLibrariesAction::ImportDialogRequested {
            library: id,
            guids: vec![guid],
            destination: String::from("res/env"),
        },
    );
    let Effect::AssetLibraries(AssetLibrariesEffect::PlanImport {
        request,
        destination,
        include_source_families,
        ..
    }) = &effects[0]
    else {
        panic!("expected an import plan effect: {effects:?}");
    };
    assert_eq!(destination.as_str(), "res/env");
    assert!(*include_source_families);
    let request = *request;
    let plan = fake_import_plan(id, "Harbor Kit", "rev", "res/env", vec![guid]);
    reduce(
        &mut state,
        AssetLibrariesAction::ImportPlanLoaded {
            request,
            result: Ok(plan.clone()),
        },
    );
    assert!(
        !state
            .asset_libraries
            .import_dialog
            .as_ref()
            .unwrap()
            .phase
            .planning()
    );

    // Clicking Import opens the destination picker, not the import itself.
    let effects = reduce(&mut state, AssetLibrariesAction::ImportConfirmRequested);
    assert!(
        matches!(
            &effects[0],
            Effect::AssetLibraries(AssetLibrariesEffect::ChooseImportDestination { request: picker, default_directory, .. })
                if *picker != request && default_directory == "res/env"
        ),
        "{effects:?}"
    );
    assert!(
        state
            .asset_libraries
            .import_dialog
            .as_ref()
            .unwrap()
            .phase
            .choosing_destination()
    );

    let request = state.asset_libraries.next_import_request;
    // Cancelling the picker returns to the same preview.
    reduce(
        &mut state,
        AssetLibrariesAction::ImportDestinationChosen {
            request,
            result: Ok(None),
        },
    );
    assert!(
        !state
            .asset_libraries
            .import_dialog
            .as_ref()
            .unwrap()
            .phase
            .choosing_destination()
    );
    assert!(reduce(&mut state, AssetLibrariesAction::ImportConfirmRequested).len() == 1);
    let request = state.asset_libraries.next_import_request;
    reduce(
        &mut state,
        AssetLibrariesAction::ImportDestinationChosen {
            request,
            result: Ok(Some(String::from("res/env"))),
        },
    );
    let dialog = state.asset_libraries.import_dialog.as_ref().unwrap();
    assert!(matches!(dialog.phase, DialogPhase::PlanningDestination(_)));
    assert!(dialog.phase.planning());
    assert!(dialog.plan.is_none());
    let execute_request = dialog.phase.request();

    let effects = reduce(
        &mut state,
        AssetLibrariesAction::ImportPlanLoaded {
            request: execute_request,
            result: Ok(plan),
        },
    );
    assert!(
        matches!(
            &effects[0],
            Effect::AssetLibraries(AssetLibrariesEffect::ExecuteImport { request: execute, .. })
                if *execute == state.asset_libraries.import_dialog.as_ref().unwrap().phase.request()
        ),
        "a clean destination plan executes immediately: {effects:?}"
    );
    let request = state
        .asset_libraries
        .import_dialog
        .as_ref()
        .unwrap()
        .phase
        .request();
    assert!(
        state
            .asset_libraries
            .import_dialog
            .as_ref()
            .unwrap()
            .phase
            .executing()
    );
    let outcome = ImportOutcome {
        library: id,
        library_name: String::from("Harbor Kit"),
        revision: String::from("rev"),
        destination: String::from("res/env"),
        copied_entries: 1,
        copied_files: 2,
        already_present: 0,
        locations: vec![ImportedAssetLocation {
            library: id,
            library_name: String::from("Harbor Kit"),
            entry: guid,
            path: String::from("res/env/materials/brick.mat"),
        }],
    };
    reduce(
        &mut state,
        AssetLibrariesAction::ImportCompleted {
            request,
            result: Ok(outcome),
        },
    );
    assert!(state.asset_libraries.import_dialog.is_none());
    assert_eq!(
        state.asset_libraries.imported_path(id, guid).as_deref(),
        Some("res/env/materials/brick.mat")
    );
    assert!(
        state
            .asset_libraries
            .notice
            .as_deref()
            .is_some_and(|notice| notice.contains("Imported 1 asset(s) (2 file(s))")),
        "{:?}",
        state.asset_libraries.notice
    );
}

#[test]
fn selection_changes_replan_and_destination_conflicts_keep_the_preview_open() {
    let mut state = state("/project");
    let id = LibraryId::new();
    reduce(
        &mut state,
        AssetLibrariesAction::AddLocalCompleted {
            binding: local_binding(id),
            snapshot: snapshot_with_material(id),
        },
    );
    let guid = AssetGuid::new();
    let effects = reduce(
        &mut state,
        AssetLibrariesAction::ImportDialogRequested {
            library: id,
            guids: vec![guid],
            destination: String::from("res"),
        },
    );
    let Effect::AssetLibraries(AssetLibrariesEffect::PlanImport { request, .. }) = &effects[0]
    else {
        panic!("expected plan");
    };
    let first_request = *request;
    let plan = fake_import_plan(id, "Harbor Kit", "rev", "res", vec![guid]);
    reduce(
        &mut state,
        AssetLibrariesAction::ImportPlanLoaded {
            request: first_request,
            result: Ok(plan),
        },
    );

    let effects = reduce(
        &mut state,
        AssetLibrariesAction::ImportReplanRequested {
            guids: vec![guid],
            include_source_families: false,
        },
    );
    let Effect::AssetLibraries(AssetLibrariesEffect::PlanImport {
        request,
        destination,
        include_source_families,
        ..
    }) = &effects[0]
    else {
        panic!("expected replan: {effects:?}");
    };
    assert_ne!(*request, first_request);
    assert_eq!(destination.as_str(), "res");
    assert!(!include_source_families);
    let mut fresh = fake_import_plan(id, "Harbor Kit", "rev", "res", vec![guid]);
    fresh.include_source_families = false;
    reduce(
        &mut state,
        AssetLibrariesAction::ImportPlanLoaded {
            request: *request,
            result: Ok(fresh),
        },
    );
    assert!(reduce(&mut state, AssetLibrariesAction::ImportConfirmRequested).len() == 1);
    let request = state.asset_libraries.next_import_request;
    reduce(
        &mut state,
        AssetLibrariesAction::ImportDestinationChosen {
            request,
            result: Ok(Some(String::from("res/env"))),
        },
    );
    let destination_request = state
        .asset_libraries
        .import_dialog
        .as_ref()
        .unwrap()
        .phase
        .request();

    // The chosen folder has a path conflict: the fresh plan stays open and
    // does not execute; Import can be pressed again to pick another folder.
    let mut blocked = fake_import_plan(id, "Harbor Kit", "rev", "res/env", vec![guid]);
    blocked.include_source_families = false;
    blocked.blockers.push(
        kairos_editor_asset_library::ImportBlocker::TargetPathConflict {
            path: LibraryPath::parse("res/env/materials/brick.mat").unwrap(),
            existing_guid: None,
        },
    );
    let effects = reduce(
        &mut state,
        AssetLibrariesAction::ImportPlanLoaded {
            request: destination_request,
            result: Ok(blocked),
        },
    );
    assert!(
        effects.is_empty(),
        "a conflicting destination does not execute"
    );
    let dialog = state.asset_libraries.import_dialog.as_ref().unwrap();
    assert!(!matches!(dialog.phase, DialogPhase::PlanningDestination(_)));
    assert!(!dialog.phase.executing());
    assert!(dialog.plan.as_ref().is_some_and(ImportPlan::is_blocked));
    let effects = reduce(&mut state, AssetLibrariesAction::ImportConfirmRequested);
    assert!(matches!(
        &effects[0],
        Effect::AssetLibraries(AssetLibrariesEffect::ChooseImportDestination { .. })
    ));
    let confirm_request = state.asset_libraries.next_import_request;
    reduce(
        &mut state,
        AssetLibrariesAction::ImportDestinationChosen {
            request: confirm_request,
            result: Ok(None),
        },
    );
    let mut clean = fake_import_plan(id, "Harbor Kit", "rev", "res/env", vec![guid]);
    clean.include_source_families = false;
    assert!(reduce(&mut state, AssetLibrariesAction::ImportConfirmRequested).len() == 1);
    let request = state.asset_libraries.next_import_request;
    reduce(
        &mut state,
        AssetLibrariesAction::ImportDestinationChosen {
            request,
            result: Ok(Some(String::from("res/env"))),
        },
    );
    let execute_request = state
        .asset_libraries
        .import_dialog
        .as_ref()
        .unwrap()
        .phase
        .request();
    reduce(
        &mut state,
        AssetLibrariesAction::ImportPlanLoaded {
            request: execute_request,
            result: Ok(clean),
        },
    );
    let mut changed = fake_import_plan(id, "Harbor Kit", "rev-2", "res/env", vec![guid]);
    changed.include_source_families = false;
    reduce(
        &mut state,
        AssetLibrariesAction::ImportCompleted {
            request: execute_request,
            result: Err(ImportFailure::PlanChanged(Box::new(changed))),
        },
    );
    let dialog = state.asset_libraries.import_dialog.as_ref().unwrap();
    assert!(!dialog.phase.executing());
    assert_eq!(
        dialog.plan.as_ref().map(|plan| plan.revision.as_str()),
        Some("rev-2")
    );
    assert!(
        dialog
            .error
            .as_deref()
            .is_some_and(|error| error.contains("review the updated plan"))
    );
}

#[test]
fn default_destination_matches_content_root_or_existing_folder_structure() {
    use kairos_asset::project::AssetTypeId;
    use kairos_editor_asset_library::LibraryEntry;

    let id = LibraryId::new();
    let mut snapshot = snapshot_with_material(id);
    let guid = AssetGuid::new();
    snapshot.entries.push(LibraryEntry {
        guid,
        asset_type: AssetTypeId::new("material"),
        path: LibraryPath::parse("materials/brick.mat").unwrap(),
        digest: None,
        dependencies: Vec::new(),
        source_family: None,
        importable: true,
    });
    let mut tree = ProjectTree::default();
    tree.assemble(
        &[
            ScanEntry {
                path: RelPath::parse("res").unwrap(),
                kind: NodeKind::Folder,
            },
            ScanEntry {
                path: RelPath::parse("res/materials").unwrap(),
                kind: NodeKind::Folder,
            },
        ],
        &[],
        false,
    );
    assert_eq!(
        default_import_destination(&tree, &snapshot, &[guid], "res/env"),
        "res",
        "the existing materials folder under res matches the closure"
    );
    tree.assemble(
        &[
            ScanEntry {
                path: RelPath::parse("assets").unwrap(),
                kind: NodeKind::Folder,
            },
            ScanEntry {
                path: RelPath::parse("assets/materials").unwrap(),
                kind: NodeKind::Folder,
            },
        ],
        &[],
        false,
    );
    assert_eq!(
        default_import_destination(&tree, &snapshot, &[guid], "res/env"),
        "assets",
        "the exact content_root directory wins"
    );
    assert_eq!(
        default_import_destination(&ProjectTree::default(), &snapshot, &[guid], "res/env"),
        "res/env",
        "no matching directory keeps the caller's fallback"
    );
}

#[test]
fn imported_locations_loaded_are_replaced_and_deduplicated() {
    let mut state = state("/project");
    let id = LibraryId::new();
    let guid = AssetGuid::new();
    reduce(
        &mut state,
        AssetLibrariesAction::ImportLocationsLoaded {
            imports: vec![
                ImportedAssetLocation {
                    library: id,
                    library_name: String::from("Harbor Kit"),
                    entry: guid,
                    path: String::from("res/materials/brick.mat"),
                },
                ImportedAssetLocation {
                    library: id,
                    library_name: String::from("Harbor Kit"),
                    entry: guid,
                    path: String::from("res/materials/brick.mat"),
                },
            ],
        },
    );
    assert_eq!(state.asset_libraries.imported_assets.len(), 1);
    assert_eq!(
        state.asset_libraries.imported_path(id, guid),
        Some("res/materials/brick.mat")
    );
}

#[test]
fn a_project_move_keeps_imported_asset_paths_current() {
    let mut state = state("/project");
    let id = LibraryId::new();
    let entry = AssetGuid::new();
    state
        .asset_libraries
        .imported_assets
        .push(ImportedAssetLocation {
            library: id,
            library_name: String::from("Harbor Kit"),
            entry,
            path: String::from("res/materials/brick.mat"),
        });
    let _ = crate::reduce(
        &mut state,
        crate::Action::Assets(AssetAction::FsCompleted {
            op: crate::project::FsOpId(1),
            result: Ok(crate::project::FsOutcome::Moved(vec![(
                RelPath::parse("res/materials").unwrap(),
                RelPath::parse("res/env/materials").unwrap(),
            )])),
        }),
    );
    assert_eq!(
        state.asset_libraries.imported_path(id, entry),
        Some("res/env/materials/brick.mat"),
        "the path cache follows a moved folder; the source stays in .meta"
    );
}

#[test]
fn import_progress_updates_only_the_matching_in_flight_dialog() {
    let mut state = state("/project");
    let id = LibraryId::new();
    state.asset_libraries.import_dialog = Some(ImportDialog {
        mode: Default::default(),
        phase: DialogPhase::Executing(7),
        library: id,
        guids: Vec::new(),
        destination: String::from("res"),
        include_source_families: true,
        plan: None,
        progress_done: 0,
        progress_total: 0,
        error: None,
    });
    let _ = reduce(
        &mut state,
        AssetLibrariesAction::ImportProgress {
            request: 7,
            completed: 2,
            total: 5,
        },
    );
    let dialog = state.asset_libraries.import_dialog.as_ref().unwrap();
    assert_eq!((dialog.progress_done, dialog.progress_total), (2, 5));

    let _ = reduce(
        &mut state,
        AssetLibrariesAction::ImportProgress {
            request: 8,
            completed: 4,
            total: 5,
        },
    );
    let dialog = state.asset_libraries.import_dialog.as_ref().unwrap();
    assert_eq!(
        (dialog.progress_done, dialog.progress_total),
        (2, 5),
        "a stale progress report is ignored"
    );
}

fn fresh_snapshot(mut snapshot: LibrarySnapshot) -> LibrarySnapshot {
    snapshot
        .diagnostics
        .retain(|diagnostic| !matches!(diagnostic.kind, DiagnosticKind::IndexStale));
    snapshot.index_state = IndexState::Fresh;
    snapshot
}

fn state_with_update_conflict() -> (EditorState, LibraryId, AssetGuid) {
    use kairos_editor_asset_library::{
        ContentDigest, EntryDigest, LibraryOrigin, LibraryPath, UpdateEntryPlan, UpdatePlan,
        UpdateVerdict,
    };
    use kairos_engine::asset::project::AssetTypeId;

    let mut state = state("/project");
    let id = LibraryId::new();
    reduce(
        &mut state,
        AssetLibrariesAction::AddLocalCompleted {
            binding: local_binding(id),
            snapshot: fresh_snapshot(snapshot_with_material(id)),
        },
    );
    let effects = reduce(
        &mut state,
        AssetLibrariesAction::CheckForUpdatesRequested { library: id },
    );
    let Effect::AssetLibraries(AssetLibrariesEffect::PlanUpdate { request, .. }) = &effects[0]
    else {
        panic!("expected an update plan effect: {effects:?}");
    };
    let request = *request;
    let guid = AssetGuid::new();
    let digest = EntryDigest::v1(
        &AssetTypeId::new("material"),
        ContentDigest::Bytes([1; 32]),
        b"definition",
    );
    let entry = UpdateEntryPlan {
        local_files: None,
        guid,
        asset_type: AssetTypeId::new("material"),
        path: LibraryPath::parse("res/env/materials/brick.mat").unwrap(),
        library_path: Some(LibraryPath::parse("materials/brick.mat").unwrap()),
        conflicting_paths: Vec::new(),
        local: Some(digest),
        current: Some(digest),
        base: digest,
        revision: LibraryRevision::new("rev"),
        origin: LibraryOrigin {
            asset: guid,
            library: id,
            source: guid,
            base: digest,
            revision: LibraryRevision::new("rev"),
            source_base: None,
        },
        verdict: UpdateVerdict::Conflict,
        structure_changed: false,
        library_entry_usable: true,
        files: Vec::new(),
    };
    let plan = UpdatePlan {
        scope: Default::default(),
        library: id,
        library_name: String::from("Harbor Kit"),
        revision: LibraryRevision::new("rev"),
        entries: vec![entry],
        blockers: Vec::new(),
    };
    reduce(
        &mut state,
        AssetLibrariesAction::UpdatePlanLoaded {
            request,
            result: Ok(plan),
        },
    );
    (state, id, guid)
}

#[test]
fn restore_choice_only_toggles_on_a_repairable_row() {
    use kairos_editor_asset_library::{FileDigest, UpdateLocalFiles, UpdateVerdict};
    let (mut state, _, guid) = state_with_update_conflict();
    let choose = |state: &mut EditorState, choice| {
        reduce(
            state,
            AssetLibrariesAction::UpdateChoiceChanged {
                entry: guid,
                choice,
            },
        );
        state
            .asset_libraries
            .update_dialog
            .as_ref()
            .unwrap()
            .choices
            .get(&guid)
            .copied()
    };
    let restore = Some(UpdateChoice::RestoreMissing);
    assert_eq!(choose(&mut state, restore), None);
    let row = &mut state
        .asset_libraries
        .update_dialog
        .as_mut()
        .unwrap()
        .plan
        .as_mut()
        .unwrap()
        .entries[0];
    row.verdict = UpdateVerdict::LocalMissing;
    row.local = None;
    row.local_files = Some(UpdateLocalFiles {
        value: None,
        meta: FileDigest::from_bytes(b"meta"),
    });
    assert_eq!(choose(&mut state, Some(UpdateChoice::KeepLocal)), None);
    assert_eq!(choose(&mut state, restore), restore);
    assert_eq!(choose(&mut state, None), None);
}

#[test]
fn changed_update_facts_require_a_new_choice_after_preview_or_execution() {
    use kairos_editor_asset_library::{ContentDigest, EntryDigest};
    for executing in [false, true] {
        let (mut state, id, guid) = state_with_update_conflict();
        reduce(
            &mut state,
            AssetLibrariesAction::UpdateChoiceChanged {
                entry: guid,
                choice: Some(UpdateChoice::TakeLibrary),
            },
        );
        if executing {
            let effects = reduce(&mut state, AssetLibrariesAction::UpdateApplyRequested);
            assert!(matches!(
                effects.as_slice(),
                [Effect::AssetLibraries(
                    AssetLibrariesEffect::ExecuteUpdate { .. }
                )]
            ));
        }
        let dialog = state.asset_libraries.update_dialog.as_ref().unwrap();
        let request = dialog.phase.request();
        let mut plan = dialog.plan.clone().unwrap();
        plan.entries[0].local = Some(EntryDigest::v1(
            &plan.entries[0].asset_type,
            ContentDigest::Bytes([9; 32]),
            b"new local edit",
        ));
        let action = if executing {
            AssetLibrariesAction::UpdateCompleted {
                request,
                result: Err(UpdateFailure::PlanChanged {
                    plan: Box::new(plan),
                    snapshot: Box::new(fresh_snapshot(snapshot_with_material(id))),
                }),
            }
        } else {
            // A refresh of the reviewed snapshot starts a new preview request.
            state.asset_libraries.libraries[0]
                .snapshot
                .as_mut()
                .unwrap()
                .revision = LibraryRevision::new("new");
            let effects = reduce(&mut state, A::UpdateApplyRequested);
            let [Effect::AssetLibraries(AssetLibrariesEffect::PlanUpdate { request, .. })] =
                effects.as_slice()
            else {
                panic!("{effects:?}")
            };
            AssetLibrariesAction::UpdatePlanLoaded {
                request: *request,
                result: Ok(plan),
            }
        };
        reduce(&mut state, action);
        let dialog = state.asset_libraries.update_dialog.as_ref().unwrap();
        assert!(dialog.choices.is_empty(), "old Take Library must expire");
        assert!(reduce(&mut state, AssetLibrariesAction::UpdateApplyRequested).is_empty());
    }
}

#[test]
fn update_dialog_records_a_conflict_choice_then_executes_it() {
    let (mut state, id, guid) = state_with_update_conflict();
    let dialog = state.asset_libraries.update_dialog.as_ref().unwrap();
    assert!(dialog.plan.is_some());
    let effects = reduce(&mut state, AssetLibrariesAction::UpdateApplyRequested);
    assert!(effects.is_empty(), "a conflict needs an explicit choice");
    assert!(
        state
            .asset_libraries
            .update_dialog
            .as_ref()
            .unwrap()
            .error
            .is_some()
    );

    reduce(
        &mut state,
        AssetLibrariesAction::UpdateChoiceChanged {
            entry: guid,
            choice: Some(UpdateChoice::KeepLocal),
        },
    );
    let effects = reduce(&mut state, AssetLibrariesAction::UpdateApplyRequested);
    let Effect::AssetLibraries(AssetLibrariesEffect::ExecuteUpdate {
        request, choices, ..
    }) = &effects[0]
    else {
        panic!("expected an update execution: {effects:?}");
    };
    assert_eq!(choices, &vec![(guid, UpdateChoice::KeepLocal)]);
    let request = *request;
    assert!(
        state
            .asset_libraries
            .update_dialog
            .as_ref()
            .unwrap()
            .phase
            .executing()
    );
    reduce(
        &mut state,
        AssetLibrariesAction::UpdateCompleted {
            request,
            result: Ok(UpdateOutcome {
                library: id,
                library_name: String::from("Harbor Kit"),
                revision: String::from("rev"),
                taken: 0,
                advanced: 1,
                saved_copies: Vec::new(),
                cleared_origins: 0,
                locations: vec![ImportedAssetLocation {
                    library: id,
                    library_name: String::from("Harbor Kit"),
                    entry: guid,
                    path: String::from("res/env/materials/brick.mat"),
                }],
                project_changed: true,
            }),
        },
    );
    assert!(state.asset_libraries.update_dialog.is_none());
    assert!(
        state
            .asset_libraries
            .notice
            .as_deref()
            .unwrap()
            .contains("Updated from")
    );
    assert_eq!(state.asset_libraries.imported_assets.len(), 1);
}

#[test]
fn pushed_revision_closes_publish_and_only_retries_the_local_phase() {
    let mut state = state("/project");
    let id = LibraryId::new();
    let snapshot = fresh_snapshot(snapshot_with_material(id));
    let revision = snapshot.revision.as_str().to_owned();
    reduce(
        &mut state,
        AssetLibrariesAction::AddLocalCompleted {
            binding: git_binding(id),
            snapshot: snapshot.clone(),
        },
    );
    state.asset_libraries.publish_dialog = Some(PublishDialog {
        phase: DialogPhase::Executing(1),
        library: Some(id),
        paths: vec![],
        destination: String::new(),
        plan: None,
        commit_message: String::new(),
        error: None,
    });
    reduce(
        &mut state,
        AssetLibrariesAction::PublishCompleted {
            request: 1,
            result: Err(PublishFailure::Pushed {
                snapshot: Box::new(snapshot),
                message: "read-only".into(),
            }),
        },
    );
    assert!(state.asset_libraries.publish_dialog.is_none());
    assert!(reduce(&mut state, AssetLibrariesAction::PublishConfirmRequested).is_empty());
    let recover = AssetLibrariesAction::RecoverPublishRequested { library: id };
    let effects = reduce(&mut state, recover.clone());
    let [
        Effect::AssetLibraries(AssetLibrariesEffect::RecoverPublish {
            generation,
            revision: actual,
            ..
        }),
    ] = effects.as_slice()
    else {
        panic!("{effects:?}")
    };
    assert_eq!(*actual, revision);
    assert!(reduce(&mut state, recover.clone()).is_empty());
    let finish = |generation, result| AssetLibrariesAction::PublishRecoveryCompleted {
        library: id,
        generation,
        result,
    };
    reduce(
        &mut state,
        finish(*generation, Err("origin changed".into())),
    );
    assert_eq!(state.asset_libraries.pending_publishes[&id], revision);
    let second = reduce(&mut state, recover);
    let [
        Effect::AssetLibraries(AssetLibrariesEffect::RecoverPublish {
            generation: next, ..
        }),
    ] = second.as_slice()
    else {
        panic!("{second:?}")
    };
    reduce(&mut state, finish(*generation, Ok(vec![])));
    assert!(state.asset_libraries.library(id).unwrap().scanning);
    reduce(&mut state, finish(*next, Ok(vec![])));
    assert!(!state.asset_libraries.library(id).unwrap().scanning);
    assert!(state.asset_libraries.pending_publishes.is_empty());
}

#[test]
fn publish_dialog_previews_confirms_and_installs_the_fresh_snapshot() {
    use kairos_editor_asset_library::{
        ContentDigest, EntryDigest, ImportFileRole, ImportRole, LibraryPath, PublishDisposition,
        PublishEntryPlan, PublishFilePlan, PublishPlan,
    };
    use kairos_engine::asset::project::AssetTypeId;

    let mut state = state("/project");
    let id = LibraryId::new();
    reduce(
        &mut state,
        AssetLibrariesAction::AddLocalCompleted {
            binding: local_binding(id),
            snapshot: fresh_snapshot(snapshot_with_material(id)),
        },
    );
    let effects = reduce(
        &mut state,
        AssetLibrariesAction::PublishDialogRequested {
            paths: vec![RelPath::parse("res/env/materials/brick.mat").unwrap()],
        },
    );
    let Effect::AssetLibraries(AssetLibrariesEffect::PlanPublish {
        request,
        destination,
        ..
    }) = &effects[0]
    else {
        panic!("expected a publish plan effect: {effects:?}");
    };
    let request = *request;
    assert_eq!(destination.as_str(), "");
    let guid = AssetGuid::new();
    let digest = EntryDigest::v1(
        &AssetTypeId::new("material"),
        ContentDigest::Bytes([2; 32]),
        b"definition",
    );
    let plan = PublishPlan {
        library: id,
        library_name: String::from("Harbor Kit"),
        revision: LibraryRevision::new("rev"),
        destination: ImportDestination::parse("").unwrap(),
        selection: vec![guid],
        source_base: String::from("res/env/materials"),
        entries: vec![PublishEntryPlan {
            origin: kairos_editor_asset_library::PublishOrigin::Attach,
            guid,
            asset_type: AssetTypeId::new("material"),
            project_path: LibraryPath::parse("res/env/materials/brick.mat").unwrap(),
            target_path: LibraryPath::parse("materials/brick.mat").unwrap(),
            digest,
            role: ImportRole::Requested,
            disposition: PublishDisposition::New,
            source_family: None,
        }],
        files: vec![PublishFilePlan {
            project_path: LibraryPath::parse("res/env/materials/brick.mat").unwrap(),
            target: LibraryPath::parse("materials/brick.mat").unwrap(),
            role: ImportFileRole::Asset,
            entry: Some(guid),
            family: None,
        }],
        blockers: Vec::new(),
    };
    reduce(
        &mut state,
        AssetLibrariesAction::PublishPlanLoaded {
            request,
            result: Ok(plan),
        },
    );
    assert!(
        state
            .asset_libraries
            .publish_dialog
            .as_ref()
            .unwrap()
            .plan
            .is_some()
    );
    let effects = reduce(&mut state, AssetLibrariesAction::PublishConfirmRequested);
    let Effect::AssetLibraries(AssetLibrariesEffect::ExecutePublish { request, .. }) = &effects[0]
    else {
        panic!("expected a publish execution: {effects:?}");
    };
    let request = *request;
    let _ = reduce(&mut state, AssetLibrariesAction::PublishCancelRequested);
    assert!(
        state.asset_libraries.publish_dialog.is_some(),
        "an in-flight publish cannot be cancelled"
    );
    state
        .asset_libraries
        .imported_assets
        .push(ImportedAssetLocation {
            library: LibraryId::new(),
            library_name: String::from("Stale origin"),
            entry: guid,
            path: String::from("res/old/brick.mat"),
        });
    let mut updated = fresh_snapshot(snapshot_with_material(id));
    updated.revision = LibraryRevision::new("rev-2");
    reduce(
        &mut state,
        AssetLibrariesAction::PublishCompleted {
            request,
            result: Ok(PublishOutcome {
                library: id,
                library_name: String::from("Harbor Kit"),
                revision: String::from("rev-2"),
                added: 1,
                updated: 0,
                unchanged: 0,
                files_written: 1,
                snapshot: Box::new(updated),
                locations: vec![ImportedAssetLocation {
                    library: id,
                    library_name: String::from("Harbor Kit"),
                    entry: guid,
                    path: String::from("res/env/materials/brick.mat"),
                }],
                project_changed: true,
            }),
        },
    );
    assert!(state.asset_libraries.publish_dialog.is_none());
    assert_eq!(
        state
            .asset_libraries
            .library(id)
            .unwrap()
            .snapshot
            .as_ref()
            .unwrap()
            .revision
            .as_str(),
        "rev-2"
    );
    assert_eq!(state.asset_libraries.imported_assets.len(), 1);
    assert_eq!(state.asset_libraries.imported_assets[0].library, id);
    assert!(
        state
            .asset_libraries
            .notice
            .as_deref()
            .unwrap()
            .contains("Published to Harbor Kit")
    );
}

#[test]
fn a_git_library_can_check_for_updates_and_apply_a_reviewed_plan() {
    use kairos_editor_asset_library::{
        ContentDigest, EntryDigest, LibraryOrigin, LibraryPath, UpdateEntryPlan, UpdatePlan,
        UpdateVerdict,
    };
    use kairos_engine::asset::project::AssetTypeId;

    let mut state = state("/project");
    let id = LibraryId::new();
    reduce(
        &mut state,
        A::AddGitRepositoryRequested {
            url: "example".into(),
            reference: None,
        },
    );
    reduce(
        &mut state,
        AssetLibrariesAction::AddGitCompleted {
            request: 1,
            binding: git_binding(id),
            snapshot: fresh_snapshot(snapshot_with_material(id)),
        },
    );
    let effects = reduce(
        &mut state,
        AssetLibrariesAction::CheckForUpdatesRequested { library: id },
    );
    let Effect::AssetLibraries(AssetLibrariesEffect::PlanUpdate {
        request, binding, ..
    }) = &effects[0]
    else {
        panic!("a Git library must check for updates through the host: {effects:?}");
    };
    assert!(matches!(binding.source, LibrarySource::Git { .. }));
    let request = *request;

    let guid = AssetGuid::new();
    let digest = EntryDigest::v1(
        &AssetTypeId::new("material"),
        ContentDigest::Bytes([3; 32]),
        b"definition",
    );
    let entry = UpdateEntryPlan {
        local_files: None,
        guid,
        asset_type: AssetTypeId::new("material"),
        path: LibraryPath::parse("res/env/materials/brick.mat").unwrap(),
        library_path: Some(LibraryPath::parse("materials/brick.mat").unwrap()),
        conflicting_paths: Vec::new(),
        local: Some(digest.clone()),
        current: Some(digest.clone()),
        base: digest.clone(),
        revision: LibraryRevision::new("rev"),
        origin: LibraryOrigin {
            asset: guid,
            library: id,
            source: guid,
            base: digest,
            revision: LibraryRevision::new("rev"),
            source_base: None,
        },
        verdict: UpdateVerdict::FastForward,
        structure_changed: false,
        library_entry_usable: true,
        files: Vec::new(),
    };
    let plan = UpdatePlan {
        scope: Default::default(),
        library: id,
        library_name: String::from("Harbor Kit"),
        revision: LibraryRevision::new("rev"),
        entries: vec![entry],
        blockers: Vec::new(),
    };
    reduce(
        &mut state,
        AssetLibrariesAction::UpdatePlanLoaded {
            request,
            result: Ok(plan),
        },
    );
    let effects = reduce(&mut state, AssetLibrariesAction::UpdateApplyRequested);
    assert!(
        effects.iter().any(|effect| matches!(
            effect,
            Effect::AssetLibraries(AssetLibrariesEffect::ExecuteUpdate { .. })
        )),
        "a Git library update must execute through the same host interface: {effects:?}"
    );
}

#[test]
fn a_git_library_can_be_selected_and_confirmed_as_a_publish_target() {
    use kairos_editor_asset_library::{
        ContentDigest, EntryDigest, ImportFileRole, ImportRole, LibraryPath, PublishDisposition,
        PublishEntryPlan, PublishFilePlan, PublishPlan,
    };
    use kairos_engine::asset::project::AssetTypeId;

    let local_id = LibraryId::new();
    let git_id = LibraryId::new();
    let mut state = state("/project");
    reduce(
        &mut state,
        AssetLibrariesAction::AddLocalCompleted {
            binding: local_binding(local_id),
            snapshot: fresh_snapshot(snapshot_with_material(local_id)),
        },
    );
    reduce(
        &mut state,
        A::AddGitRepositoryRequested {
            url: "example".into(),
            reference: None,
        },
    );
    reduce(
        &mut state,
        AssetLibrariesAction::AddGitCompleted {
            request: 1,
            binding: git_binding(git_id),
            snapshot: fresh_snapshot(snapshot_with_material(git_id)),
        },
    );
    let path = RelPath::parse("res/env/materials/brick.mat").unwrap();
    let effects = reduce(
        &mut state,
        AssetLibrariesAction::PublishDialogRequested {
            paths: vec![path.clone()],
        },
    );
    let Effect::AssetLibraries(AssetLibrariesEffect::PlanPublish {
        request, binding, ..
    }) = &effects[0]
    else {
        panic!("expected a publish plan effect: {effects:?}");
    };
    assert_eq!(
        binding.id, local_id,
        "a local library stays the default target when one is bound"
    );
    let request = *request;
    let guid = AssetGuid::new();
    let digest = EntryDigest::v1(
        &AssetTypeId::new("material"),
        ContentDigest::Bytes([4; 32]),
        b"definition",
    );
    let publish_plan = |library: LibraryId| PublishPlan {
        library,
        library_name: String::from("Harbor Kit"),
        revision: LibraryRevision::new("rev"),
        destination: ImportDestination::parse("").unwrap(),
        selection: vec![guid],
        source_base: String::from("res/env/materials"),
        entries: vec![PublishEntryPlan {
            origin: kairos_editor_asset_library::PublishOrigin::Attach,
            guid,
            asset_type: AssetTypeId::new("material"),
            project_path: LibraryPath::parse("res/env/materials/brick.mat").unwrap(),
            target_path: LibraryPath::parse("materials/brick.mat").unwrap(),
            digest: digest.clone(),
            role: ImportRole::Requested,
            disposition: PublishDisposition::New,
            source_family: None,
        }],
        files: vec![PublishFilePlan {
            project_path: LibraryPath::parse("res/env/materials/brick.mat").unwrap(),
            target: LibraryPath::parse("materials/brick.mat").unwrap(),
            role: ImportFileRole::Asset,
            entry: Some(guid),
            family: None,
        }],
        blockers: Vec::new(),
    };
    reduce(
        &mut state,
        AssetLibrariesAction::PublishPlanLoaded {
            request,
            result: Ok(publish_plan(local_id)),
        },
    );

    let effects = reduce(
        &mut state,
        AssetLibrariesAction::PublishTargetChanged { library: git_id },
    );
    let Effect::AssetLibraries(AssetLibrariesEffect::PlanPublish {
        request, binding, ..
    }) = &effects[0]
    else {
        panic!("a Git library must be selectable as a publish target: {effects:?}");
    };
    assert_eq!(binding.id, git_id);
    let request = *request;
    reduce(
        &mut state,
        AssetLibrariesAction::PublishPlanLoaded {
            request,
            result: Ok(publish_plan(git_id)),
        },
    );
    let dialog = state.asset_libraries.publish_dialog.as_ref().unwrap();
    assert_eq!(
        dialog.commit_message,
        kairos_editor_asset_library::default_publish_message(&publish_plan(git_id)),
        "a Git target starts with an editable generated commit message"
    );
    reduce(
        &mut state,
        AssetLibrariesAction::PublishMessageChanged {
            message: String::from("Publish reviewed assets"),
        },
    );
    let effects = reduce(&mut state, AssetLibrariesAction::PublishConfirmRequested);
    let Some(Effect::AssetLibraries(AssetLibrariesEffect::ExecutePublish { message, .. })) =
        effects.iter().find(|effect| {
            matches!(
                effect,
                Effect::AssetLibraries(AssetLibrariesEffect::ExecutePublish { .. })
            )
        })
    else {
        panic!("a reviewed Git publish must execute through the same host interface: {effects:?}");
    };
    assert_eq!(message, "Publish reviewed assets");
}
use AssetLibrariesAction as A;

fn destination_preview(state: &mut EditorState, library: LibraryId) -> A {
    let guid = AssetGuid::new();
    let plan = fake_import_plan(library, "Harbor Kit", "rev", "res/env", vec![guid]);
    reduce(
        state,
        A::ImportDialogRequested {
            library,
            guids: vec![guid],
            destination: "res/env".into(),
        },
    );
    let request = state.asset_libraries.next_import_request;
    reduce(
        state,
        A::ImportPlanLoaded {
            request,
            result: Ok(plan.clone()),
        },
    );
    reduce(state, A::ImportConfirmRequested);
    let request = state
        .asset_libraries
        .import_dialog
        .as_ref()
        .unwrap()
        .phase
        .request();
    reduce(
        state,
        A::ImportDestinationChosen {
            request,
            result: Ok(Some("res/env".into())),
        },
    );
    let dialog = state.asset_libraries.import_dialog.as_ref().unwrap();
    assert!(matches!(dialog.phase, DialogPhase::PlanningDestination(_)));
    A::ImportPlanLoaded {
        request: dialog.phase.request(),
        result: Ok(plan),
    }
}

#[test]
fn destination_preview_rechecks_the_library_before_auto_execution() {
    let (mut state, library, _) = state_with_update_conflict();
    let action = destination_preview(&mut state, library);
    assert_eq!(reduce(&mut state, A::RefreshRequested { library }).len(), 1);
    assert!(reduce(&mut state, action.clone()).is_empty());
    let generation = state.asset_libraries.library(library).unwrap().generation;
    reduce(
        &mut state,
        A::Scanned {
            library,
            generation,
            result: Ok(snapshot_with_material(library)),
        },
    );
    assert!(reduce(&mut state, action).is_empty());
    let dialog = state.asset_libraries.import_dialog.as_ref().unwrap();
    assert!(!dialog.phase.executing() && !dialog.phase.planning() && dialog.error.is_some());
}

#[test]
fn import_owns_its_dialog_and_source_until_execution_finishes() {
    let (mut state, library, guid) = state_with_update_conflict();
    let action = destination_preview(&mut state, library);
    assert!(matches!(
        reduce(&mut state, action).as_slice(),
        [Effect::AssetLibraries(
            AssetLibrariesEffect::ExecuteImport { .. }
        )]
    ));
    for action in [
        A::RemoveRequested { library },
        A::RefreshRequested { library },
        A::DeleteEntriesRequested {
            library,
            paths: vec![RelPath::parse("materials/brick.mat").unwrap()],
        },
        A::ImportDialogRequested {
            library,
            guids: vec![guid],
            destination: "res".into(),
        },
    ] {
        assert!(reduce(&mut state, action.clone()).is_empty(), "{action:?}");
    }
    let request = state
        .asset_libraries
        .import_dialog
        .as_ref()
        .unwrap()
        .phase
        .request();
    reduce(
        &mut state,
        A::ImportCompleted {
            request,
            result: Err(ImportFailure::Failed("cancelled".into())),
        },
    );
    assert_eq!(reduce(&mut state, A::RefreshRequested { library }).len(), 1);
}

#[test]
fn recovery_serializes_project_writes_but_allows_unrelated_scans() {
    let (mut state, library, guid) = state_with_update_conflict();
    let other = LibraryId::new();
    reduce(
        &mut state,
        A::AddLocalCompleted {
            binding: git_binding(other),
            snapshot: fresh_snapshot(snapshot_with_material(other)),
        },
    );
    state
        .asset_libraries
        .pending_publishes
        .insert(other, "rev".into());
    let preview = destination_preview(&mut state, library);
    reduce(
        &mut state,
        A::UpdateChoiceChanged {
            entry: guid,
            choice: Some(UpdateChoice::TakeLibrary),
        },
    );
    let recover = A::RecoverPublishRequested { library: other };
    assert_eq!(reduce(&mut state, recover.clone()).len(), 1);
    let generation = state.asset_libraries.library(other).unwrap().generation;
    assert!(reduce(&mut state, A::UpdateApplyRequested).is_empty());
    assert!(reduce(&mut state, preview).is_empty());
    assert_eq!(reduce(&mut state, A::RefreshRequested { library }).len(), 1);
    let scan = state.asset_libraries.library(library).unwrap().generation;
    reduce(
        &mut state,
        A::Scanned {
            library,
            generation: scan,
            result: Ok(fresh_snapshot(snapshot_with_material(library))),
        },
    );
    reduce(
        &mut state,
        A::PublishRecoveryCompleted {
            library: other,
            generation,
            result: Err("retry".into()),
        },
    );
    assert_eq!(reduce(&mut state, A::UpdateApplyRequested).len(), 1);
    assert!(reduce(&mut state, recover).is_empty());
    assert!(reduce(&mut state, A::CheckForUpdatesRequested { library: other }).is_empty());
    assert!(
        state
            .asset_libraries
            .update_dialog
            .as_ref()
            .unwrap()
            .phase
            .executing()
    );
}

#[test]
fn duplicate_scan_completion_cannot_discard_a_successful_snapshot() {
    let (mut state, library, _) = state_with_update_conflict();
    reduce(&mut state, A::RefreshRequested { library });
    let generation = state.asset_libraries.next_generation;
    reduce(
        &mut state,
        A::Scanned {
            library,
            generation,
            result: Ok(snapshot_with_material(library)),
        },
    );
    reduce(
        &mut state,
        A::Scanned {
            library,
            generation,
            result: Err(LibraryScanFailure::IdentityMismatch("late".into())),
        },
    );
    let row = state.asset_libraries.library(library).unwrap();
    assert!(row.snapshot.is_some() && row.error.is_none());
}

#[test]
fn only_the_pending_preview_may_change_a_dialog() {
    let (mut state, _, _) = state_with_update_conflict();
    let request = state.asset_libraries.next_update_request;
    reduce(
        &mut state,
        A::UpdatePlanLoaded {
            request,
            result: Err("late".into()),
        },
    );
    assert!(
        state
            .asset_libraries
            .update_dialog
            .as_ref()
            .unwrap()
            .plan
            .is_some()
    );
    reduce(
        &mut state,
        A::PublishDialogRequested {
            paths: vec![RelPath::parse("res/env/brick.mat").unwrap()],
        },
    );
    let request = state.asset_libraries.next_publish_request;
    reduce(
        &mut state,
        A::PublishDestinationChanged {
            destination: "other".into(),
        },
    );
    reduce(
        &mut state,
        A::PublishPlanLoaded {
            request,
            result: Err("late".into()),
        },
    );
    let dialog = state.asset_libraries.publish_dialog.as_ref().unwrap();
    assert!(!dialog.phase.planning() && dialog.error.is_none());
    assert_eq!(reduce(&mut state, A::PublishPreviewRequested).len(), 1);
}

#[test]
fn a_duplicate_git_completion_cannot_rebind_a_removed_library() {
    let mut state = state("/project");
    let library = LibraryId::new();
    reduce(
        &mut state,
        A::AddGitRepositoryRequested {
            url: "example".into(),
            reference: None,
        },
    );
    let request = state.asset_libraries.next_add_request;
    let action = A::AddGitCompleted {
        request,
        binding: git_binding(library),
        snapshot: snapshot_with_material(library),
    };
    reduce(&mut state, action.clone());
    assert_eq!(reduce(&mut state, A::RemoveRequested { library }).len(), 1);
    let generation = state.asset_libraries.next_generation;
    reduce(
        &mut state,
        A::RemovalCompleted {
            library,
            generation,
            result: Ok(()),
        },
    );
    reduce(&mut state, action);
    assert!(state.asset_libraries.library(library).is_none());
}

#[test]
fn a_retry_of_the_same_git_url_rejects_the_first_response() {
    let mut state = state("/project");
    let url = String::from("file:///example");
    let probe = A::ListGitBranchesRequested { url: url.clone() };
    let first = reduce(&mut state, probe.clone());
    let second = reduce(&mut state, probe);
    assert_ne!(first, second);
    let [Effect::AssetLibraries(AssetLibrariesEffect::FetchGitBranches { request, .. })] =
        first.as_slice()
    else {
        panic!("{first:?}")
    };
    reduce(
        &mut state,
        A::GitBranchesFailed {
            request: *request,
            url,
            message: "late".into(),
        },
    );
    assert!(state.asset_libraries.git_branches.unwrap().loading);
}

#[test]
fn a_changed_revision_during_folder_selection_needs_another_review() {
    let (mut state, library, guid) = state_with_update_conflict();
    reduce(
        &mut state,
        A::ImportDialogRequested {
            library,
            guids: vec![guid],
            destination: "res".into(),
        },
    );
    let request = state.asset_libraries.next_import_request;
    reduce(
        &mut state,
        A::ImportPlanLoaded {
            request,
            result: Ok(fake_import_plan(
                library,
                "Harbor Kit",
                "rev",
                "res",
                vec![guid],
            )),
        },
    );
    reduce(&mut state, A::ImportConfirmRequested);
    let picker = state.asset_libraries.next_import_request;
    reduce(&mut state, A::RefreshRequested { library });
    let generation = state.asset_libraries.next_generation;
    let mut snapshot = snapshot_with_material(library);
    snapshot.revision = LibraryRevision::new("changed");
    reduce(
        &mut state,
        A::Scanned {
            library,
            generation,
            result: Ok(snapshot),
        },
    );
    assert_eq!(
        reduce(
            &mut state,
            A::ImportDestinationChosen {
                request: picker,
                result: Ok(Some("res".into()))
            }
        )
        .len(),
        1
    );
    let request = state.asset_libraries.next_import_request;
    assert!(
        reduce(
            &mut state,
            A::ImportPlanLoaded {
                request,
                result: Ok(fake_import_plan(
                    library,
                    "Harbor Kit",
                    "changed",
                    "res",
                    vec![guid]
                ))
            }
        )
        .is_empty()
    );
    let dialog = state.asset_libraries.import_dialog.unwrap();
    assert!(dialog.plan.is_some() && !dialog.phase.busy());
}

#[test]
fn removal_failure_releases_the_row_and_an_old_success_cannot_remove_a_new_binding() {
    let (mut state, library, _) = state_with_update_conflict();
    reduce(&mut state, A::RemoveRequested { library });
    let generation = state.asset_libraries.next_generation;
    assert!(reduce(&mut state, A::RefreshRequested { library }).is_empty());
    reduce(
        &mut state,
        A::RemovalCompleted {
            library,
            generation,
            result: Err("disk".into()),
        },
    );
    assert_eq!(state.asset_libraries.notice.as_deref(), Some("disk"));
    assert_eq!(reduce(&mut state, A::RemoveRequested { library }).len(), 1);
    let generation = state.asset_libraries.next_generation;
    let completed = A::RemovalCompleted {
        library,
        generation,
        result: Ok(()),
    };
    reduce(&mut state, completed.clone());
    assert!(state.asset_libraries.update_dialog.is_none());
    reduce(
        &mut state,
        A::AddLocalCompleted {
            binding: local_binding(library),
            snapshot: snapshot_with_material(library),
        },
    );
    reduce(&mut state, completed);
    assert!(state.asset_libraries.library(library).is_some());
}

#[test]
fn reimport_requires_a_reviewed_structural_row_and_never_auto_executes_after_the_picker() {
    use kairos_editor_asset_library::UpdateVerdict;
    let (mut state, library, entry) = state_with_update_conflict();
    let open = A::ReimportRequested { entry };
    assert!(reduce(&mut state, open.clone()).is_empty());
    let update = state.asset_libraries.update_dialog.as_mut().unwrap();
    let row = &mut update.plan.as_mut().unwrap().entries[0];
    row.verdict = UpdateVerdict::NeedsReimport;
    row.structure_changed = true;
    let mode = ImportMode::Reimport(Box::new(row.origin.clone()));
    let effects = reduce(&mut state, open.clone());
    let [
        Effect::AssetLibraries(AssetLibrariesEffect::PlanImport {
            request,
            destination,
            mode: actual,
            ..
        }),
    ] = effects.as_slice()
    else {
        panic!("{effects:?}")
    };
    assert_eq!(*actual, mode);
    assert_eq!(destination.as_str(), "res/env/materials");
    assert!(reduce(&mut state, A::ImportCancelRequested).is_empty());
    assert!(state.asset_libraries.update_dialog.is_some());
    assert!(state.asset_libraries.import_dialog.is_none());
    let mut plan = fake_import_plan(
        library,
        "Harbor Kit",
        "rev",
        destination.as_str(),
        vec![entry],
    );
    plan.mode = mode.clone();
    assert_eq!(reduce(&mut state, open).len(), 1);
    let reply = |request, plan| A::ImportPlanLoaded {
        request,
        result: Ok(plan),
    };
    reduce(&mut state, reply(*request, plan.clone()));
    assert!(
        state
            .asset_libraries
            .import_dialog
            .as_ref()
            .unwrap()
            .phase
            .planning()
    );
    let next = state.asset_libraries.next_import_request;
    assert!(reduce(&mut state, reply(next, plan.clone())).is_empty());
    assert!(
        reduce(
            &mut state,
            A::ImportReplanRequested {
                guids: vec![],
                include_source_families: false
            }
        )
        .is_empty()
    );
    assert_eq!(reduce(&mut state, A::ImportFolderRequested).len(), 1);
    let picker = state.asset_libraries.next_import_request;
    let effects = reduce(
        &mut state,
        A::ImportDestinationChosen {
            request: picker,
            result: Ok(Some("res/new".into())),
        },
    );
    let [
        Effect::AssetLibraries(AssetLibrariesEffect::PlanImport {
            request,
            destination,
            mode: actual,
            ..
        }),
    ] = effects.as_slice()
    else {
        panic!("{effects:?}")
    };
    assert_eq!(destination.as_str(), "res/new");
    assert_eq!(*actual, mode);
    plan.destination = destination.clone();
    assert!(reduce(&mut state, reply(*request, plan)).is_empty());
    let execute = reduce(&mut state, A::ImportConfirmRequested);
    let [Effect::AssetLibraries(AssetLibrariesEffect::ExecuteImport { plan, request, .. })] =
        execute.as_slice()
    else {
        panic!("{execute:?}")
    };
    assert_eq!(plan.mode, mode);
    let result = Ok(ImportOutcome {
        library,
        library_name: "Harbor Kit".into(),
        revision: "rev".into(),
        destination: "res/new".into(),
        copied_entries: 1,
        copied_files: 2,
        already_present: 0,
        locations: vec![ImportedAssetLocation {
            library,
            library_name: "Harbor Kit".into(),
            entry,
            path: "res/env/materials/brick.mat".into(),
        }],
    });
    let effects = reduce(
        &mut state,
        A::ImportCompleted {
            request: *request,
            result,
        },
    );
    assert!(matches!(
        effects.as_slice(),
        [Effect::AssetLibraries(
            AssetLibrariesEffect::PlanUpdate { .. }
        )]
    ));
    assert_eq!(
        state.asset_libraries.imported_path(library, entry),
        Some("res/env/materials/brick.mat")
    );
    assert!(state.asset_libraries.import_dialog.is_none());
    assert!(
        state
            .asset_libraries
            .update_dialog
            .as_ref()
            .unwrap()
            .phase
            .planning()
    );
}

#[test]
fn switching_library_requires_confirmation_and_removes_the_old_location() {
    use kairos_asset::project::AssetTypeId;
    use kairos_editor_asset_library::{
        ContentDigest, EntryDigest, LibraryEntry, LibraryOrigin, ProjectAssetFacts,
        ProjectImportFacts, plan_import_with_mode,
    };
    let mut state = state("/project");
    let library = LibraryId::new();
    let old = LibraryId::new();
    let entry = AssetGuid::new();
    let path = "res/moved.mat";
    let asset_type = AssetTypeId::new("material");
    let base = EntryDigest::v1(&asset_type, ContentDigest::Bytes([1; 32]), b"definition");
    let mut snapshot = fresh_snapshot(snapshot_with_material(library));
    snapshot.entries.push(LibraryEntry {
        guid: entry,
        asset_type: asset_type.clone(),
        path: LibraryPath::parse("materials/brick.mat").unwrap(),
        digest: Some(base),
        dependencies: vec![],
        source_family: None,
        importable: true,
    });
    let facts = ProjectImportFacts {
        assets: vec![ProjectAssetFacts {
            guid: entry,
            asset_type,
            path: LibraryPath::parse(path).unwrap(),
            digest: Some(base),
            origin: Some(LibraryOrigin {
                asset: entry,
                library: old,
                source: entry,
                base,
                revision: LibraryRevision::new("old"),
                source_base: None,
            }),
        }],
        ..Default::default()
    };
    let location = |library| ImportedAssetLocation {
        library,
        library_name: "Kit".into(),
        entry,
        path: path.into(),
    };
    state.asset_libraries.imported_assets.push(location(old));
    reduce(
        &mut state,
        A::AddLocalCompleted {
            binding: local_binding(library),
            snapshot: snapshot.clone(),
        },
    );
    let reply = |state: &mut EditorState, effects: Vec<Effect>| {
        let [
            Effect::AssetLibraries(AssetLibrariesEffect::PlanImport {
                request,
                mode,
                destination,
                ..
            }),
        ] = effects.as_slice()
        else {
            panic!("{effects:?}")
        };
        let plan = plan_import_with_mode(&snapshot, &[entry], destination, true, &facts, mode);
        assert!(
            reduce(
                state,
                A::ImportPlanLoaded {
                    request: *request,
                    result: Ok(plan)
                }
            )
            .is_empty()
        );
    };
    for cancel in [true, false] {
        let open = reduce(
            &mut state,
            A::ImportDialogRequested {
                library,
                guids: vec![entry],
                destination: "res".into(),
            },
        );
        reply(&mut state, open);
        assert!(reduce(&mut state, A::ImportConfirmRequested).is_empty());
        let choose = reduce(
            &mut state,
            A::ImportChoiceRequested {
                entry,
                choice: Some(ImportChoice::Switch),
            },
        );
        reply(&mut state, choose);
        assert_eq!(state.asset_libraries.imported_path(old, entry), Some(path));
        if cancel {
            assert!(reduce(&mut state, A::ImportCancelRequested).is_empty());
            assert!(state.asset_libraries.import_dialog.is_none());
        }
    }
    let run = reduce(&mut state, A::ImportConfirmRequested);
    let [Effect::AssetLibraries(AssetLibrariesEffect::ExecuteImport { request, .. })] =
        run.as_slice()
    else {
        panic!("{run:?}")
    };
    reduce(
        &mut state,
        A::ImportCompleted {
            request: *request,
            result: Ok(ImportOutcome {
                library,
                library_name: "Kit".into(),
                revision: "rev".into(),
                destination: "res".into(),
                copied_entries: 0,
                copied_files: 0,
                already_present: 1,
                locations: vec![location(library)],
            }),
        },
    );
    assert_eq!(state.asset_libraries.imported_path(old, entry), None);
    assert_eq!(
        state.asset_libraries.imported_path(library, entry),
        Some(path)
    );
    assert_eq!(
        state
            .asset_libraries
            .provenance_for_path(path)
            .unwrap()
            .library,
        library
    );
}

#[test]
fn single_asset_review_keeps_its_scope_and_inspector_verdict_expires() {
    let (mut state, library, entry) = state_with_update_conflict();
    let mut plan = state
        .asset_libraries
        .update_dialog
        .as_ref()
        .unwrap()
        .plan
        .clone()
        .unwrap();
    reduce(&mut state, A::UpdateCancelRequested);
    let row = ImportedAssetLocation {
        library,
        library_name: "Harbor Kit".into(),
        entry,
        path: plan.entries[0].path.as_str().into(),
    };
    let action = A::CheckAssetUpdatesRequested { library, entry };
    assert!(reduce(&mut state, action.clone()).is_empty());
    state.asset_libraries.imported_assets.push(row.clone());
    let open = reduce(&mut state, action.clone());
    let [Effect::AssetLibraries(AssetLibrariesEffect::PlanUpdate { scope, request, .. })] =
        open.as_slice()
    else {
        panic!("{open:?}")
    };
    assert_eq!(*scope, UpdateScope::Asset(entry));
    reduce(
        &mut state,
        A::UpdatePlanLoaded {
            request: *request,
            result: Ok(plan.clone()),
        },
    );
    assert!(
        state
            .asset_libraries
            .update_dialog
            .as_ref()
            .unwrap()
            .plan
            .is_none()
    );
    let open = reduce(&mut state, action);
    let [Effect::AssetLibraries(AssetLibrariesEffect::PlanUpdate { request, .. })] =
        open.as_slice()
    else {
        panic!("{open:?}")
    };
    plan.scope = *scope;
    reduce(
        &mut state,
        A::UpdatePlanLoaded {
            request: *request,
            result: Ok(plan),
        },
    );
    reduce(&mut state, A::UpdateCancelRequested);
    let rev = state.project.tree.revision();
    let s = &mut state.asset_libraries;
    assert_eq!(s.checked_verdict(rev, &row), Some(UpdateVerdict::Conflict));
    assert_eq!(s.checked_verdict(rev + 1, &row), None);
    s.libraries[0].error = Some("offline".into());
    assert_eq!(s.checked_verdict(rev, &row), None);
    s.libraries[0].error = None;
    let old = s.libraries[0]
        .snapshot
        .replace(fresh_snapshot(snapshot_with_material(library)));
    assert_eq!(s.checked_verdict(rev, &row), None);
    s.libraries[0].snapshot = old;
    s.imported_assets.replace(vec![row.clone()]);
    assert_eq!(s.checked_verdict(rev, &row), None);
}

#[test]
fn manager_publishes_to_the_selected_library_without_fallback() {
    let mut state = state("/project");
    let first = LibraryId::new();
    let second = LibraryId::new();
    for id in [first, second] {
        reduce(
            &mut state,
            A::AddLocalCompleted {
                binding: LibraryBinding::local(id, format!("/tmp/{id}")),
                snapshot: fresh_snapshot(snapshot_with_material(id)),
            },
        );
    }
    let action = A::PublishSelectionRequested { library: second };
    assert!(reduce(&mut state, action.clone()).is_empty());
    let path = RelPath::parse("res/brick.mat").unwrap();
    state.project.view.selection.insert(path.clone());
    let open = reduce(&mut state, action.clone());
    let [Effect::AssetLibraries(AssetLibrariesEffect::PlanPublish { binding, paths, .. })] =
        open.as_slice()
    else {
        panic!("{open:?}")
    };
    assert_eq!(binding.id, second);
    assert_eq!(paths, &[path]);
    reduce(&mut state, A::PublishCancelRequested);
    let index = state
        .asset_libraries
        .libraries
        .iter()
        .position(|r| r.binding.id == second)
        .unwrap();
    state.asset_libraries.libraries[index].scanning = true;
    assert!(reduce(&mut state, action.clone()).is_empty());
    let row = &mut state.asset_libraries.libraries[index];
    row.scanning = false;
    row.binding.source = LibrarySource::Git {
        url: "https://example.com/kit.git".into(),
        reference: Some("refs/tags/v1".into()),
    };
    assert!(reduce(&mut state, action).is_empty());
    assert!(state.asset_libraries.notice.unwrap().contains("read-only"));
    assert!(state.asset_libraries.publish_dialog.is_none());
}

#[test]
fn initialization_only_installs_the_last_review_and_ignores_late_replies() {
    use InitializeAction as I;
    let mut state = state("/project");
    let directory = PathBuf::from("/outside");
    let send = |s: &mut EditorState, a| reduce(s, A::Initialize(a));
    let open = I::Open {
        directory: directory.clone(),
    };
    send(&mut state, open.clone());
    assert!(send(&mut state, I::Confirm).is_empty());
    let preview = send(&mut state, I::Preview);
    let [
        Effect::AssetLibraries(AssetLibrariesEffect::Initialize(InitializeEffect::Preview {
            request,
            manifest,
            ..
        })),
    ] = preview.as_slice()
    else {
        panic!("{preview:?}")
    };
    let reply = |request, manifest: &kairos_editor_asset_library::LibraryManifest| {
        let mut snapshot = fresh_snapshot(snapshot_with_material(manifest.id));
        snapshot.manifest = manifest.clone();
        I::Reviewed {
            request,
            result: Ok(InitializationPlan {
                directory: directory.clone(),
                snapshot,
            }),
        }
    };
    send(&mut state, I::Cancel);
    send(&mut state, open);
    send(&mut state, reply(*request, manifest));
    assert!(
        state
            .asset_libraries
            .initialization
            .as_ref()
            .unwrap()
            .preview
            .is_none()
    );
    let review = |state: &mut EditorState| {
        let effects = send(state, I::Preview);
        let [
            Effect::AssetLibraries(AssetLibrariesEffect::Initialize(InitializeEffect::Preview {
                request,
                manifest,
                ..
            })),
        ] = effects.as_slice()
        else {
            panic!("{effects:?}")
        };
        send(state, reply(*request, manifest));
    };
    review(&mut state);
    send(
        &mut state,
        I::Edit {
            name: "Changed".into(),
            content_root: "assets".into(),
        },
    );
    assert!(send(&mut state, I::Confirm).is_empty());
    review(&mut state);
    let effects = send(&mut state, I::Confirm);
    let [
        Effect::AssetLibraries(AssetLibrariesEffect::Initialize(InitializeEffect::Install {
            request,
            plan,
            ..
        })),
    ] = effects.as_slice()
    else {
        panic!("{effects:?}")
    };
    send(&mut state, I::Cancel);
    assert!(send(&mut state, I::Confirm).is_empty());
    let id = plan.snapshot.manifest.id;
    send(
        &mut state,
        I::Completed {
            request: *request,
            result: Ok((LibraryBinding::local(id, &directory), plan.snapshot.clone())),
        },
    );
    assert!(state.asset_libraries.initialization.is_none());
    assert!(state.asset_libraries.library(id).is_some());
}
