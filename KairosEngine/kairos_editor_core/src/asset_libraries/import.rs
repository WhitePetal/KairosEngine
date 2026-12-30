use super::*;

pub(super) fn reimport(
    libraries: &mut AssetLibrariesState,
    root: PathBuf,
    entry: AssetGuid,
) -> Vec<Effect> {
    let Some(update) = libraries.update_dialog.as_ref().filter(|d| !d.phase.busy()) else {
        return Vec::new();
    };
    let Some(row) = update
        .plan
        .as_ref()
        .filter(|plan| plan.library == update.library)
        .and_then(|plan| {
            plan.entries
                .iter()
                .find(|e| e.guid == entry && e.can_reimport())
        })
    else {
        return Vec::new();
    };
    let destination = row
        .path
        .as_str()
        .rsplit_once('/')
        .map_or("", |(dir, _)| dir)
        .to_owned();
    let mode = ImportMode::Reimport(Box::new(row.origin.clone()));
    open(
        libraries,
        root,
        update.library,
        vec![entry],
        destination,
        mode,
    )
}

pub(super) fn open(
    libraries: &mut AssetLibrariesState,
    root: PathBuf,
    library: LibraryId,
    guids: Vec<AssetGuid>,
    destination: String,
    mode: ImportMode,
) -> Vec<Effect> {
    let mut effects = Vec::new();
    if libraries
        .import_dialog
        .as_ref()
        .is_some_and(|d| d.phase.executing())
    {
        libraries.notice = Some("Wait for the current import to finish.".into());
        return effects;
    }
    libraries.notice = None;
    let Some(row) = libraries
        .libraries
        .iter()
        .find(|state| state.binding.id == library)
    else {
        libraries.notice = Some(format!("Asset Library {library} is no longer bound"));
        return effects;
    };
    let Some(snapshot) = row.snapshot.clone() else {
        libraries.notice = Some(String::from(
            "this Asset Library has no snapshot to import from yet; refresh it first",
        ));
        return effects;
    };
    let binding = row.binding.clone();
    let destination = match ImportDestination::parse(&destination) {
        Ok(destination) => destination,
        Err(message) => {
            libraries.next_import_request += 1;
            libraries.import_dialog = Some(ImportDialog {
                mode: mode.clone(),
                phase: DialogPhase::Ready(libraries.next_import_request),
                library,
                guids,
                destination: String::new(),
                include_source_families: true,
                plan: None,
                progress_done: 0,
                progress_total: 0,
                error: Some(message),
            });
            return effects;
        }
    };
    libraries.next_import_request += 1;
    let request = libraries.next_import_request;
    libraries.import_dialog = Some(ImportDialog {
        mode: mode.clone(),
        phase: DialogPhase::Planning(request),
        library,
        guids: guids.clone(),
        destination: destination.as_str().to_owned(),
        include_source_families: true,
        plan: None,
        progress_done: 0,
        progress_total: 0,
        error: None,
    });
    effects.push(Effect::AssetLibraries(AssetLibrariesEffect::PlanImport {
        mode,
        request,
        root,
        binding,
        snapshot,
        guids,
        destination,
        include_source_families: true,
    }));
    effects
}

pub(super) fn choose(
    libraries: &mut AssetLibrariesState,
    root: PathBuf,
    entry: AssetGuid,
    choice: Option<ImportChoice>,
) -> Vec<Effect> {
    let Some(dialog) = libraries.import_dialog.as_ref().filter(|d| !d.phase.busy()) else {
        return Vec::new();
    };
    let Some(mode) = dialog.plan.as_ref().and_then(|p| p.choose(entry, choice)) else {
        return Vec::new();
    };
    replan(
        libraries,
        root,
        dialog.guids.clone(),
        dialog.include_source_families,
        mode,
    )
}

pub(super) fn replan(
    libraries: &mut AssetLibrariesState,
    root: PathBuf,
    guids: Vec<AssetGuid>,
    include_source_families: bool,
    mode: ImportMode,
) -> Vec<Effect> {
    let mut effects = Vec::new();
    libraries.notice = None;
    let Some(dialog) = libraries.import_dialog.as_ref() else {
        return effects;
    };
    if matches!(dialog.mode, ImportMode::Reimport(_)) {
        return Vec::new();
    }
    if !dialog.phase.can_cancel() {
        libraries.notice = Some(String::from("the import is busy; wait for it to finish"));
        return effects;
    }
    let (library, destination) = (dialog.library, dialog.destination.clone());
    let destination = match ImportDestination::parse(&destination) {
        Ok(destination) => destination,
        Err(message) => {
            if let Some(dialog) = libraries.import_dialog.as_mut() {
                dialog.plan = None;
                dialog.phase = DialogPhase::Ready(dialog.phase.request());
                dialog.error = Some(message);
            }
            return effects;
        }
    };
    let Some(row) = libraries
        .libraries
        .iter()
        .find(|state| state.binding.id == library)
    else {
        libraries.notice = Some(format!("Asset Library {library} is no longer bound"));
        return effects;
    };
    let Some(snapshot) = row.snapshot.clone() else {
        if let Some(dialog) = libraries.import_dialog.as_mut() {
            dialog.phase = DialogPhase::Ready(dialog.phase.request());
            dialog.plan = None;
            dialog.error = Some(String::from(
                "this Asset Library has no snapshot to import from yet",
            ));
        }
        return effects;
    };
    let binding = row.binding.clone();
    libraries.next_import_request += 1;
    let request = libraries.next_import_request;
    if let Some(dialog) = libraries.import_dialog.as_mut() {
        dialog.mode = mode.clone();
        dialog.guids = guids.clone();
        dialog.destination = destination.as_str().to_owned();
        dialog.include_source_families = include_source_families;
        dialog.phase = DialogPhase::Planning(request);
        dialog.plan = None;
        dialog.error = None;
    }
    effects.push(Effect::AssetLibraries(AssetLibrariesEffect::PlanImport {
        mode,
        request,
        root,
        binding,
        snapshot,
        guids,
        destination,
        include_source_families,
    }));
    effects
}

pub(super) fn cancel(libraries: &mut AssetLibrariesState) {
    if libraries
        .import_dialog
        .as_ref()
        .is_some_and(|dialog| !dialog.phase.can_cancel())
    {
        libraries.notice = Some(String::from("the import is busy; wait for it to finish"));
    } else {
        libraries.import_dialog = None;
    }
}

pub(super) fn confirm(libraries: &mut AssetLibrariesState, root: PathBuf) -> Vec<Effect> {
    let mut effects = Vec::new();
    libraries.notice = None;
    let Some(dialog) = libraries.import_dialog.as_ref() else {
        return effects;
    };
    if dialog.phase.busy() {
        return effects;
    }
    let Some(plan) = dialog.plan.clone() else {
        if let Some(dialog) = libraries.import_dialog.as_mut() {
            dialog.error = Some(String::from(
                "there is no reviewed import plan to confirm; rebuild the preview",
            ));
        }
        return effects;
    };
    if !plan.can_choose_destination() {
        if let Some(dialog) = libraries.import_dialog.as_mut() {
            dialog.error = Some(String::from(
                "select at least one asset with no import blockers before importing",
            ));
        }
        return effects;
    }
    let mode = dialog.mode.clone();
    let library = dialog.library;
    let guids = dialog.guids.clone();
    let destination_text = dialog.destination.clone();
    let include_source_families = dialog.include_source_families;
    let stale = match libraries
        .libraries
        .iter()
        .find(|state| state.binding.id == library)
        .and_then(|row| row.snapshot.as_ref())
    {
        Some(snapshot) => {
            plan.library != library
                || plan.revision != snapshot.revision
                || plan.destination.as_str() != destination_text
                || plan.include_source_families != include_source_families
        }
        None => {
            if let Some(dialog) = libraries.import_dialog.as_mut() {
                dialog.error = Some(String::from(
                    "this Asset Library no longer has a snapshot; rebuild the preview",
                ));
            }
            return effects;
        }
    };
    if stale {
        let Ok(destination) = ImportDestination::parse(&destination_text) else {
            return effects;
        };
        let Some(row) = libraries
            .libraries
            .iter()
            .find(|state| state.binding.id == library)
        else {
            return effects;
        };
        let binding = row.binding.clone();
        let Some(snapshot) = row.snapshot.clone() else {
            return effects;
        };
        libraries.next_import_request += 1;
        let request = libraries.next_import_request;
        if let Some(dialog) = libraries.import_dialog.as_mut() {
            dialog.phase = DialogPhase::Planning(request);
            dialog.plan = None;
            dialog.error = Some(String::from(
                "the library snapshot changed; reviewing the fresh import plan",
            ));
        }
        effects.push(Effect::AssetLibraries(AssetLibrariesEffect::PlanImport {
            mode,
            request,
            root,
            binding,
            snapshot,
            guids,
            destination,
            include_source_families,
        }));
        return effects;
    }
    if !matches!(mode, ImportMode::Import) {
        if !plan.can_import() {
            return Vec::new();
        }
        // An explicit import decision may retry the same reviewed preview after a
        // failed execution. Give each attempt its own completion token.
        libraries.next_import_request += 1;
        return execute(libraries, root, libraries.next_import_request, plan);
    }
    choose_destination(libraries, root, false)
}

pub(super) fn choose_destination(
    libraries: &mut AssetLibrariesState,
    root: PathBuf,
    preview_only: bool,
) -> Vec<Effect> {
    let Some(dialog) = libraries.import_dialog.as_mut() else {
        return Vec::new();
    };
    if dialog.phase.busy() || matches!(dialog.mode, ImportMode::Import) == preview_only {
        return Vec::new();
    }
    libraries.next_import_request += 1;
    let request = libraries.next_import_request;
    dialog.phase = DialogPhase::ChoosingDestination(request);
    dialog.error = None;
    vec![Effect::AssetLibraries(
        AssetLibrariesEffect::ChooseImportDestination {
            request,
            root,
            default_directory: dialog.destination.clone(),
        },
    )]
}

pub(super) fn destination_chosen(
    libraries: &mut AssetLibrariesState,
    root: PathBuf,
    request: u64,
    result: Result<Option<String>, String>,
) -> Vec<Effect> {
    let Some(dialog) = libraries.import_dialog.as_mut() else {
        return Vec::new();
    };
    if dialog.phase != DialogPhase::ChoosingDestination(request) {
        return Vec::new();
    }
    dialog.phase = DialogPhase::Ready(request);
    let destination = match result
        .and_then(|path| path.map(|text| ImportDestination::parse(&text)).transpose())
    {
        Ok(Some(destination)) => destination,
        Ok(None) => return Vec::new(),
        Err(message) => {
            dialog.error = Some(message);
            return Vec::new();
        }
    };
    let Some((binding, snapshot)) = libraries
        .libraries
        .iter()
        .find(|row| row.binding.id == dialog.library)
        .and_then(|row| {
            row.snapshot
                .clone()
                .map(|snapshot| (row.binding.clone(), snapshot))
        })
    else {
        dialog.error = Some("The library is unavailable. Refresh it and try again.".into());
        return Vec::new();
    };
    // The picker may stay open across a library refresh. The user approved
    // the previous revision, so a changed revision needs a new confirmation.
    let reviewed = dialog
        .plan
        .as_ref()
        .is_some_and(|plan| plan.library == dialog.library && plan.revision == snapshot.revision);
    libraries.next_import_request += 1;
    let request = libraries.next_import_request;
    dialog.destination = destination.as_str().to_owned();
    dialog.phase = if reviewed && matches!(dialog.mode, ImportMode::Import) {
        DialogPhase::PlanningDestination(request)
    } else {
        DialogPhase::Planning(request)
    };
    dialog.plan = None;
    dialog.error = None;
    vec![Effect::AssetLibraries(AssetLibrariesEffect::PlanImport {
        mode: dialog.mode.clone(),
        request,
        root,
        binding,
        snapshot,
        guids: dialog.guids.clone(),
        destination,
        include_source_families: dialog.include_source_families,
    })]
}

pub(super) fn plan_loaded(
    libraries: &mut AssetLibrariesState,
    root: PathBuf,
    request: u64,
    result: Result<ImportPlan, String>,
) -> Vec<Effect> {
    let Some(dialog) = libraries.import_dialog.as_mut() else {
        return Vec::new();
    };
    let auto_execute = dialog.phase == DialogPhase::PlanningDestination(request);
    if !dialog.phase.finish_preview(request) {
        return Vec::new();
    }
    let plan = match result {
        Ok(plan) => plan,
        Err(message) => {
            dialog.plan = None;
            dialog.error = Some(message);
            return Vec::new();
        }
    };
    if plan.mode != dialog.mode {
        dialog.plan = None;
        dialog.error = Some("The import request changed. Rebuild the preview.".into());
        return Vec::new();
    }
    dialog.error = None;
    if !auto_execute || !plan.can_import() {
        dialog.plan = Some(plan);
        return Vec::new();
    }
    execute(libraries, root, request, plan)
}

fn execute(
    libraries: &mut AssetLibrariesState,
    root: PathBuf,
    request: u64,
    plan: ImportPlan,
) -> Vec<Effect> {
    let library = plan.library;
    let blocker = libraries.write_blocker(library);
    let Some(dialog) = libraries.import_dialog.as_mut() else {
        return Vec::new();
    };
    if let Some(reason) = blocker {
        dialog.plan = Some(plan);
        dialog.error = Some(reason.into());
        return Vec::new();
    }
    let Some((binding, snapshot)) = libraries
        .libraries
        .iter()
        .find(|row| row.binding.id == library)
        .and_then(|row| {
            row.snapshot
                .clone()
                .map(|snapshot| (row.binding.clone(), snapshot))
        })
        .filter(|(_, snapshot)| {
            dialog.library == library
                && dialog.mode == plan.mode
                && snapshot.revision == plan.revision
                && plan.destination.as_str() == dialog.destination
                && plan.include_source_families == dialog.include_source_families
        })
    else {
        dialog.plan = Some(plan);
        dialog.error =
            Some("The library or import settings changed. Review the import again.".into());
        return Vec::new();
    };
    dialog.phase = DialogPhase::Executing(request);
    dialog.progress_done = 0;
    dialog.progress_total = plan.files.len();
    dialog.plan = Some(plan.clone());
    vec![Effect::AssetLibraries(
        AssetLibrariesEffect::ExecuteImport {
            request,
            root,
            binding,
            snapshot,
            plan,
        },
    )]
}

pub(super) fn progress(
    libraries: &mut AssetLibrariesState,
    request: u64,
    completed: usize,
    total: usize,
) {
    if let Some(dialog) = libraries.import_dialog.as_mut()
        && dialog.phase == DialogPhase::Executing(request)
    {
        dialog.progress_done = completed.min(total);
        dialog.progress_total = total;
    }
}

pub(super) fn completed(
    libraries: &mut AssetLibrariesState,
    root: PathBuf,
    request: u64,
    result: Result<ImportOutcome, ImportFailure>,
) -> Vec<Effect> {
    let Some(dialog) = libraries.import_dialog.as_mut() else {
        return Vec::new();
    };
    if !dialog.phase.finish_execution(request) {
        return Vec::new();
    }

    let resolved = matches!(dialog.mode, ImportMode::Resolve(_));
    let reimport = matches!(dialog.mode, ImportMode::Reimport(_));
    match result {
        Ok(outcome) => {
            libraries.project_change.record(
                outcome
                    .locations
                    .first()
                    .and_then(|row| crate::project::RelPath::parse(&row.path).ok()),
            );
            let incoming: BTreeSet<_> = outcome
                .locations
                .iter()
                .map(|r| (r.library, r.entry))
                .collect();
            let paths: BTreeSet<_> = outcome.locations.iter().map(|r| r.path.clone()).collect();
            libraries.imported_assets.edit(|rows| {
                rows.retain(|r| {
                    !incoming.contains(&(r.library, r.entry)) && !paths.contains(&r.path)
                });
                rows.extend(outcome.locations);
            });
            libraries.import_dialog = None;
            if reimport
                && libraries
                    .update_dialog
                    .as_ref()
                    .is_some_and(|d| d.library == outcome.library && !d.phase.busy())
            {
                return update::refresh_after_reimport(libraries, root, outcome.library);
            }
            if resolved {
                libraries.notice = Some(format!(
                    "Applied the reviewed import from {}. {} asset(s) copied.",
                    outcome.library_name, outcome.copied_entries
                ));
                return Vec::new();
            }
            let destination = if outcome.destination.is_empty() {
                "Project root"
            } else {
                outcome.destination.as_str()
            };
            libraries.notice = Some(format!(
                "Imported {} asset(s) ({} file(s)) from {} into {}",
                outcome.copied_entries, outcome.copied_files, outcome.library_name, destination
            ));
        }
        Err(ImportFailure::PlanChanged(plan)) => {
            if let Some(dialog) = libraries.import_dialog.as_mut() {
                dialog.destination = plan.destination.as_str().to_owned();
                dialog.include_source_families = plan.include_source_families;
                dialog.plan = Some(*plan);
                dialog.error = Some(String::from(
                    "the project changed since this plan was reviewed; review the updated plan and confirm again",
                ));
            }
        }
        Err(ImportFailure::Failed(message)) => {
            if let Some(dialog) = libraries.import_dialog.as_mut() {
                dialog.error = Some(message);
            }
        }
    }
    Vec::new()
}

/// Picks the project directory that matches a library's existing structure.
///
/// The library's `content_root` name wins when the project already has that
/// directory (for example `res`). Otherwise every project directory is scored
/// by how many of the selected closure's parent folders already exist below it;
/// the best non-zero match wins, with shallower paths breaking ties. With no
/// match the caller's fallback (normally the active Project folder) is kept.
pub fn default_import_destination(
    tree: &ProjectTree,
    snapshot: &LibrarySnapshot,
    guids: &[AssetGuid],
    fallback: &str,
) -> String {
    let fallback = ImportDestination::parse(fallback)
        .map(|destination| destination.as_str().to_owned())
        .unwrap_or_default();
    let content_root = snapshot.manifest.content_root.as_str();
    if let Ok(path) = RelPath::parse(content_root)
        && tree.get(&path).is_some_and(|node| node.is_folder())
    {
        return content_root.to_owned();
    }

    let mut pending: Vec<AssetGuid> = guids.to_vec();
    let mut seen = BTreeSet::new();
    let mut parents = BTreeSet::new();
    while let Some(guid) = pending.pop() {
        if !seen.insert(guid) {
            continue;
        }
        let Some(entry) = snapshot.entry(guid) else {
            continue;
        };
        if let Some((parent, _)) = entry.path.as_str().rsplit_once('/') {
            parents.insert(parent.to_owned());
        }
        for dependency in &entry.dependencies {
            if let DependencySpec::Asset { guid, .. } = dependency {
                pending.push(*guid);
            }
        }
    }
    if parents.is_empty() {
        return fallback;
    }

    let mut best: Option<(usize, &RelPath)> = None;
    for folder in tree.paths() {
        if !tree.get(folder).is_some_and(|node| node.is_folder()) {
            continue;
        }
        if ImportDestination::parse(folder.as_str()).is_err() {
            continue;
        }
        let mut score = 0;
        for parent in &parents {
            let Ok(parent) = RelPath::parse(parent) else {
                continue;
            };
            let candidate = folder.join(&parent);
            if tree.get(&candidate).is_some_and(|node| node.is_folder()) {
                score += 1;
            }
        }
        if score == 0 {
            continue;
        }
        let better = match best {
            None => true,
            Some((best_score, best_folder)) => {
                score > best_score
                    || (score == best_score
                        && (folder.as_str().len(), folder.as_str())
                            < (best_folder.as_str().len(), best_folder.as_str()))
            }
        };
        if better {
            best = Some((score, folder));
        }
    }
    match best {
        Some((_, folder)) => folder.as_str().to_owned(),
        None => fallback,
    }
}
