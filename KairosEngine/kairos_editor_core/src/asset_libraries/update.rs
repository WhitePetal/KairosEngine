use super::*;

pub(super) fn check(
    libraries: &mut AssetLibrariesState,
    root: PathBuf,
    library: LibraryId,
    scope: UpdateScope,
    tree_revision: u64,
) -> Vec<Effect> {
    let mut effects = Vec::new();
    if libraries
        .update_dialog
        .as_ref()
        .is_some_and(|d| d.phase.executing())
    {
        libraries.notice = Some("Wait for the current update to finish.".into());
        return effects;
    }
    libraries.notice = None;
    let Some(index) = libraries
        .libraries
        .iter()
        .position(|state| state.binding.id == library)
    else {
        libraries.notice = Some(format!("Asset Library {library} is no longer bound"));
        return effects;
    };
    let busy = libraries.busy(&libraries.libraries[index]);
    if busy {
        libraries.notice = Some(String::from(
            "this Asset Library is busy with a scan, publish or update; wait for it to finish",
        ));
        return effects;
    }
    let Some(snapshot) = libraries.libraries[index].snapshot.clone() else {
        libraries.notice = Some(String::from(
            "this Asset Library has no snapshot to check against; refresh it first",
        ));
        return effects;
    };
    let binding = libraries.libraries[index].binding.clone();
    libraries.next_update_request += 1;
    let request = libraries.next_update_request;
    libraries.last_update_check = Some(UpdateInspection {
        request,
        snapshot: snapshot.clone(),
        tree_revision,
        origin_revision: libraries.imported_assets.revision(),
        verdicts: BTreeMap::new(),
    });
    libraries.update_dialog = Some(UpdateDialog {
        scope,
        phase: DialogPhase::Planning(request),
        library,
        plan: None,
        choices: BTreeMap::new(),
        error: None,
    });
    effects.push(Effect::AssetLibraries(AssetLibrariesEffect::PlanUpdate {
        scope,
        request,
        root,
        binding,
        snapshot,
    }));
    effects
}

pub(super) fn plan_loaded(
    libraries: &mut AssetLibrariesState,
    request: u64,
    result: Result<UpdatePlan, String>,
) {
    let Some(dialog) = libraries.update_dialog.as_mut() else {
        return;
    };
    if !dialog.phase.finish_preview(request) {
        return;
    }
    match result {
        Ok(plan) if plan.library == dialog.library && plan.scope == dialog.scope => {
            if let Some(check) = libraries.last_update_check.as_mut()
                && check.request == request
                && check.snapshot.revision == plan.revision
                && plan.blockers.is_empty()
            {
                check.verdicts = plan
                    .entries
                    .iter()
                    .map(|row| (row.guid, row.verdict))
                    .collect();
            }
            dialog.replace_plan(plan);
            dialog.error = None;
        }
        Ok(_) => {
            dialog.plan = None;
            dialog.error = Some("The update target changed. Check again.".into());
        }
        Err(message) => {
            dialog.plan = None;
            dialog.error = Some(message);
        }
    }
}

pub(super) fn choice_changed(
    libraries: &mut AssetLibrariesState,
    entry: AssetGuid,
    choice: Option<UpdateChoice>,
) {
    let Some(dialog) = libraries.update_dialog.as_mut() else {
        return;
    };
    if dialog.phase.busy() {
        return;
    }
    let Some(plan) = dialog.plan.as_ref() else {
        return;
    };
    let Some(entry_plan) = plan.entries.iter().find(|item| item.guid == entry) else {
        return;
    };
    if choice.is_some_and(|choice| !entry_plan.accepts_choice(&choice)) {
        return;
    }
    match choice {
        Some(choice) => {
            dialog.choices.insert(entry, choice);
        }
        None => {
            dialog.choices.remove(&entry);
        }
    }
    dialog.error = None;
}

pub(super) fn apply(libraries: &mut AssetLibrariesState, root: PathBuf) -> Vec<Effect> {
    let mut effects = Vec::new();
    libraries.notice = None;
    let Some(dialog) = libraries.update_dialog.as_ref() else {
        return effects;
    };
    if dialog.phase.busy() {
        return effects;
    }
    let Some(plan) = dialog.plan.clone() else {
        if let Some(dialog) = libraries.update_dialog.as_mut() {
            dialog.error = Some(String::from(
                "there is no reviewed update plan to apply; check for updates again",
            ));
        }
        return effects;
    };
    let choices = dialog.choices.clone();
    let library = dialog.library;
    if plan.scope != dialog.scope || plan.library != library || !plan.can_apply(&choices) {
        if let Some(dialog) = libraries.update_dialog.as_mut() {
            dialog.error = Some(String::from(
                "choose how to resolve each conflict or wait for an update to apply",
            ));
        }
        return effects;
    }
    let Some(index) = libraries
        .libraries
        .iter()
        .position(|state| state.binding.id == library)
    else {
        libraries.notice = Some(format!("Asset Library {library} is no longer bound"));
        return effects;
    };
    if let Some(reason) = libraries.write_blocker(library) {
        if let Some(dialog) = libraries.update_dialog.as_mut() {
            dialog.error = Some(reason.into());
        }
        return effects;
    }
    let Some(snapshot) = libraries.libraries[index].snapshot.clone() else {
        libraries.notice = Some(String::from(
            "this Asset Library has no snapshot to update from; refresh it first",
        ));
        return effects;
    };
    let binding = libraries.libraries[index].binding.clone();
    if snapshot.revision != plan.revision {
        libraries.next_update_request += 1;
        let request = libraries.next_update_request;
        if let Some(dialog) = libraries.update_dialog.as_mut() {
            dialog.phase = DialogPhase::Planning(request);
            dialog.error = Some(String::from(
                "the library snapshot changed; checking for updates again",
            ));
        }
        effects.push(Effect::AssetLibraries(AssetLibrariesEffect::PlanUpdate {
            scope: plan.scope,
            request,
            root,
            binding,
            snapshot,
        }));
        return effects;
    }
    libraries.next_update_request += 1;
    let request = libraries.next_update_request;
    if let Some(dialog) = libraries.update_dialog.as_mut() {
        dialog.phase = DialogPhase::Executing(request);
        dialog.error = None;
    }
    effects.push(Effect::AssetLibraries(
        AssetLibrariesEffect::ExecuteUpdate {
            request,
            root,
            binding,
            snapshot,
            plan,
            choices: choices.into_iter().collect(),
        },
    ));
    effects
}

pub(super) fn cancel(libraries: &mut AssetLibrariesState) {
    if libraries
        .update_dialog
        .as_ref()
        .is_some_and(|dialog| dialog.phase.executing())
    {
        libraries.notice = Some(String::from(
            "the update is being applied; wait for it to finish",
        ));
    } else {
        libraries.update_dialog = None;
    }
}

pub(super) fn completed(
    libraries: &mut AssetLibrariesState,
    request: u64,
    result: Result<UpdateOutcome, UpdateFailure>,
) {
    let Some(dialog) = libraries.update_dialog.as_mut() else {
        return;
    };
    if !dialog.phase.finish_execution(request) {
        return;
    }
    match result {
        Ok(outcome) => {
            if outcome.project_changed {
                libraries.project_change.record(None);
            }
            libraries.imported_assets.edit(|rows| {
                rows.retain(|r| r.library != outcome.library);
                rows.extend(outcome.locations);
            });
            libraries.update_dialog = None;
            let mut summary = format!(
                "Updated from {}: {} took the library version, {} kept local (base advanced), {} origin(s) cleared",
                outcome.library_name, outcome.taken, outcome.advanced, outcome.cleared_origins
            );
            if !outcome.saved_copies.is_empty() {
                summary.push_str(&format!(
                    "; saved local copy: {}",
                    outcome.saved_copies.join(", ")
                ));
            }
            libraries.notice = Some(summary);
        }
        Err(UpdateFailure::PlanChanged { plan, snapshot }) => {
            if plan.scope != dialog.scope
                || plan.library != dialog.library
                || snapshot.manifest.id != dialog.library
            {
                dialog.plan = None;
                dialog.error = Some("The update target changed. Check again.".into());
                return;
            }
            if let Some(row) = libraries
                .libraries
                .iter_mut()
                .find(|row| row.binding.id == snapshot.manifest.id)
            {
                row.snapshot = Some(*snapshot);
                row.error = None;
            }
            if let Some(dialog) = libraries.update_dialog.as_mut() {
                dialog.replace_plan(*plan);
                dialog.error = Some(String::from(
                    "the project or library changed since this update was reviewed; review the fresh plan and apply again",
                ));
            }
        }
        Err(UpdateFailure::Failed(message)) => {
            if let Some(dialog) = libraries.update_dialog.as_mut() {
                dialog.error = Some(message);
            }
        }
    }
}

/// Keep unrelated, still-valid choices while replacing the re-imported row.
pub(super) fn refresh_after_reimport(
    libraries: &mut AssetLibrariesState,
    root: PathBuf,
    library: LibraryId,
) -> Vec<Effect> {
    let Some(row) = libraries.library(library) else {
        return Vec::new();
    };
    let Some(snapshot) = row.snapshot.clone() else {
        return Vec::new();
    };
    let binding = row.binding.clone();
    let Some(dialog) = libraries.update_dialog.as_mut() else {
        return Vec::new();
    };
    libraries.next_update_request += 1;
    let request = libraries.next_update_request;
    dialog.phase = DialogPhase::Planning(request);
    dialog.error = None;
    vec![Effect::AssetLibraries(AssetLibrariesEffect::PlanUpdate {
        scope: dialog.scope,
        request,
        root,
        binding,
        snapshot,
    })]
}
