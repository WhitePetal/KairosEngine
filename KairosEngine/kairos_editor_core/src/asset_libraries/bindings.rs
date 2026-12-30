use super::*;

/// Install a newly added binding's snapshot into the live state.
///
/// Add Local and Create produce a machine-local row; Add Git produces a
/// project-shared row. Every new row has one successful snapshot and no
/// in-flight scan. Replacing an existing row keeps the "one binding per
/// LibraryId" invariant the merge rule relies on.
fn install_snapshot(
    libraries: &mut AssetLibrariesState,
    binding: LibraryBinding,
    scope: BindingScope,
    snapshot: LibrarySnapshot,
) {
    // Installing a snapshot consumes a fresh token. After remove + re-add the
    // same LibraryId can have another binding, and a late completion from the
    // old one must not match the new row's generation.
    libraries.next_generation += 1;
    let generation = libraries.next_generation;
    let row = LibraryBindingState {
        binding: binding.clone(),
        scope,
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

pub(super) fn load(
    libraries: &mut AssetLibrariesState,
    root: PathBuf,
    bindings: Vec<(BindingScope, LibraryBinding)>,
    problems: Vec<String>,
) -> Vec<Effect> {
    let mut effects = Vec::new();
    libraries.libraries.clear();
    libraries.pending_git_adds.clear();
    libraries.pending_publishes.clear();
    libraries.recovering_publish = None;
    libraries.removing.clear();
    libraries.git_branches = None;
    libraries.import_dialog = None;
    libraries.update_dialog = None;
    libraries.publish_dialog = None;
    libraries.problems = problems;
    libraries.notice = None;
    for (scope, binding) in bindings {
        // Local folders are scanned and Git repositories fetch their
        // manifest + index on the host worker. Both answer with the
        // same `Scanned` completion and enter the same row shape.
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
    effects
}

pub(super) fn add_local_completed(
    libraries: &mut AssetLibrariesState,
    binding: LibraryBinding,
    snapshot: LibrarySnapshot,
) {
    libraries.notice = None;
    if snapshot.manifest.id != binding.id {
        libraries.notice = Some(format!(
            "the added library snapshot names {}, not the binding's {}",
            snapshot.manifest.id, binding.id
        ));
        return;
    }
    install_snapshot(libraries, binding, BindingScope::Local, snapshot);
}

pub(super) fn add_git_repository(
    libraries: &mut AssetLibrariesState,
    root: PathBuf,
    url: String,
    reference: Option<String>,
) -> Vec<Effect> {
    let mut effects = Vec::new();
    libraries.notice = None;
    libraries.next_add_request += 1;
    let request = libraries.next_add_request;
    libraries.git_branches = None;
    libraries.pending_git_adds.push(PendingLibraryAdd {
        request,
        url: url.clone(),
        reference: reference.clone(),
    });
    effects.push(Effect::AssetLibraries(
        AssetLibrariesEffect::AddGitRepository {
            request,
            root,
            url,
            reference,
        },
    ));
    effects
}

pub(super) fn add_git_completed(
    libraries: &mut AssetLibrariesState,
    request: u64,
    binding: LibraryBinding,
    snapshot: LibrarySnapshot,
) {
    let Some(index) = libraries
        .pending_git_adds
        .iter()
        .position(|p| p.request == request)
    else {
        return;
    };
    libraries.pending_git_adds.remove(index);
    libraries.notice = None;
    if snapshot.manifest.id != binding.id {
        libraries.notice = Some(format!(
            "the added Git library snapshot names {}, not the binding's {}",
            snapshot.manifest.id, binding.id
        ));
        return;
    }
    install_snapshot(libraries, binding, BindingScope::Shared, snapshot);
}

pub(super) fn add_git_failed(libraries: &mut AssetLibrariesState, request: u64, message: String) {
    let Some(index) = libraries
        .pending_git_adds
        .iter()
        .position(|p| p.request == request)
    else {
        return;
    };
    libraries.pending_git_adds.remove(index);
    libraries.notice = Some(message);
}

pub(super) fn list_branches(libraries: &mut AssetLibrariesState, url: String) -> Vec<Effect> {
    let mut effects = Vec::new();
    libraries.next_generation += 1;
    let request = libraries.next_generation;
    libraries.git_branches = Some(GitBranchProbe {
        request,
        url: url.clone(),
        loading: true,
        branches: Vec::new(),
        default_branch: None,
        error: None,
    });
    effects.push(Effect::AssetLibraries(
        AssetLibrariesEffect::FetchGitBranches { request, url },
    ));
    effects
}

pub(super) fn git_branches_loaded(
    libraries: &mut AssetLibrariesState,
    request: u64,
    url: String,
    branches: Vec<String>,
    default_branch: Option<String>,
) {
    if let Some(probe) = libraries.git_branches.as_mut()
        && probe.request == request
        && probe.url == url
        && probe.loading
    {
        probe.loading = false;
        probe.branches = branches;
        probe.default_branch = default_branch;
        probe.error = None;
    }
}

pub(super) fn git_branches_failed(
    libraries: &mut AssetLibrariesState,
    request: u64,
    url: String,
    message: String,
) {
    if let Some(probe) = libraries.git_branches.as_mut()
        && probe.request == request
        && probe.url == url
        && probe.loading
    {
        probe.loading = false;
        probe.error = Some(message);
    }
}

pub(super) fn create_local_library_completed(
    libraries: &mut AssetLibrariesState,
    binding: LibraryBinding,
    snapshot: LibrarySnapshot,
) {
    libraries.notice = None;
    if snapshot.manifest.id != binding.id {
        libraries.notice = Some(format!(
            "the created library snapshot names {}, not the binding's {}",
            snapshot.manifest.id, binding.id
        ));
        return;
    }
    install_snapshot(libraries, binding, BindingScope::Local, snapshot);
}

pub(super) fn refresh(
    libraries: &mut AssetLibrariesState,
    root: PathBuf,
    library: LibraryId,
) -> Vec<Effect> {
    let mut effects = Vec::new();
    libraries.notice = None;
    let Some(index) = libraries
        .libraries
        .iter()
        .position(|state| state.binding.id == library)
    else {
        return effects;
    };
    if libraries.busy(&libraries.libraries[index]) {
        libraries.notice = Some(String::from(
            "this Asset Library is already scanning or busy with another operation; wait for it to finish",
        ));
        return effects;
    }
    let binding = libraries.libraries[index].binding.clone();
    // Refresh is explicit for both sources: a local library rescans its
    // content and checks the index; a Git library fetches the manifest
    // and index at the current commit. Search never reaches the host.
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
    effects
}

pub(super) fn repair_index(
    libraries: &mut AssetLibrariesState,
    root: PathBuf,
    library: LibraryId,
) -> Vec<Effect> {
    let mut effects = Vec::new();
    libraries.notice = None;
    let Some(index) = libraries
        .libraries
        .iter()
        .position(|state| state.binding.id == library)
    else {
        return effects;
    };
    if libraries.busy(&libraries.libraries[index]) {
        libraries.notice = Some(String::from(
            "this Asset Library is already scanning or busy with another operation; wait for it to finish",
        ));
        return effects;
    }
    let row = &libraries.libraries[index];
    let Some(snapshot) = row.snapshot.as_ref() else {
        libraries.notice = Some(String::from(
            "this Asset Library has no snapshot to repair; refresh it first",
        ));
        return effects;
    };
    if !snapshot.is_stale() {
        libraries.notice = Some(String::from(
            "this Asset Library's checked-in index is already fresh; nothing to repair",
        ));
        return effects;
    }
    let binding = row.binding.clone();
    if !matches!(binding.source, LibrarySource::Local { .. }) {
        libraries.notice = Some(String::from(
            "only local Asset Libraries can rebuild their checked-in index",
        ));
        return effects;
    }
    libraries.next_generation += 1;
    let generation = libraries.next_generation;
    let row = &mut libraries.libraries[index];
    row.generation = generation;
    row.scanning = true;
    row.error = None;
    effects.push(Effect::AssetLibraries(AssetLibrariesEffect::RepairIndex {
        root,
        binding,
        generation,
    }));
    effects
}

pub(super) fn scanned(
    libraries: &mut AssetLibrariesState,
    library: LibraryId,
    generation: u64,
    result: Result<LibrarySnapshot, LibraryScanFailure>,
) {
    let Some(row) = libraries.finish_scan(library, generation) else {
        return;
    };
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
        Err(LibraryScanFailure::UnavailableWithSnapshot { message, snapshot }) => {
            // Offline Git fetches can fall back to the last successful
            // snapshot persisted on disk (for example after a restart).
            // Only a snapshot for this same LibraryId may be shown.
            if snapshot.manifest.id == row.binding.id {
                row.snapshot = Some(*snapshot);
            }
            row.error = Some(message);
        }
    }
    let scanned_name = row
        .snapshot
        .as_ref()
        .filter(|snapshot| snapshot.manifest.id == library)
        .map(|snapshot| snapshot.manifest.name.clone());
    if let Some(name) = scanned_name {
        // The asset's `.meta` carries the name captured at import time;
        // a renamed bound library should still show its current name.
        for location in &mut libraries.imported_assets.rows {
            if location.library == library && location.library_name != name {
                location.library_name.clone_from(&name);
            }
        }
    }
}

pub(super) fn remove(
    libraries: &mut AssetLibrariesState,
    root: PathBuf,
    library: LibraryId,
) -> Vec<Effect> {
    let mut effects = Vec::new();
    libraries.notice = None;
    let Some(index) = libraries
        .libraries
        .iter()
        .position(|state| state.binding.id == library)
    else {
        return effects;
    };
    if libraries.busy(&libraries.libraries[index]) {
        libraries.notice = Some(String::from(
            "this Asset Library is already scanning or busy with another operation; wait for it to finish",
        ));
        return effects;
    }
    let scope = libraries.libraries[index].scope;
    libraries.next_generation += 1;
    let generation = libraries.next_generation;
    libraries.removing.insert(library, generation);
    effects.push(Effect::AssetLibraries(
        AssetLibrariesEffect::RemoveBinding {
            generation,
            root,
            library,
            scope,
        },
    ));
    effects
}

pub(super) fn removal_completed(
    libraries: &mut AssetLibrariesState,
    library: LibraryId,
    generation: u64,
    result: Result<(), String>,
) {
    if libraries.removing.get(&library) != Some(&generation) {
        return;
    }
    libraries.removing.remove(&library);
    if let Err(message) = result {
        libraries.notice = Some(message);
        return;
    }
    libraries
        .libraries
        .retain(|state| state.binding.id != library);
    if libraries
        .import_dialog
        .as_ref()
        .is_some_and(|dialog| dialog.library == library)
    {
        libraries.import_dialog = None;
    }
    if libraries
        .update_dialog
        .as_ref()
        .is_some_and(|dialog| dialog.library == library)
    {
        libraries.update_dialog = None;
    }
    if libraries
        .publish_dialog
        .as_ref()
        .is_some_and(|dialog| dialog.library == Some(library))
    {
        libraries.publish_dialog = None;
    }
}
