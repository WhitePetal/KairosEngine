use super::*;

pub(super) fn recover(
    libraries: &mut AssetLibrariesState,
    root: PathBuf,
    library: LibraryId,
) -> Vec<Effect> {
    let mut effects = Vec::new();
    let Some(revision) = libraries.pending_publishes.get(&library).cloned() else {
        return effects;
    };
    if let Some(reason) = libraries.write_blocker(library) {
        libraries.notice = Some(reason.into());
        return effects;
    }
    let Some(row) = libraries
        .libraries
        .iter_mut()
        .find(|r| r.binding.id == library)
    else {
        return effects;
    };
    if !matches!(row.binding.source, LibrarySource::Git { .. }) {
        return effects;
    }
    libraries.notice = None;
    libraries.next_generation += 1;
    row.generation = libraries.next_generation;
    libraries.recovering_publish = Some((library, row.generation));
    row.scanning = true;
    effects.push(Effect::AssetLibraries(
        AssetLibrariesEffect::RecoverPublish {
            root,
            binding: row.binding.clone(),
            revision,
            generation: row.generation,
        },
    ));
    effects
}

pub(super) fn recovery_completed(
    libraries: &mut AssetLibrariesState,
    library: LibraryId,
    generation: u64,
    result: Result<Vec<ImportedAssetLocation>, String>,
) {
    if libraries.recovering_publish != Some((library, generation)) {
        return;
    }
    libraries.recovering_publish = None;
    let Some(_row) = libraries.finish_scan(library, generation) else {
        return;
    };
    match result {
        Ok(imports) => {
            libraries.project_change.record(None);
            libraries.imported_assets.replace(imports);
            libraries.pending_publishes.remove(&library);
            libraries.notice = None;
        }
        Err(message) => {
            libraries.notice = Some(format!("Cannot recover project origins: {message}"))
        }
    }
}

pub(super) fn open(
    libraries: &mut AssetLibrariesState,
    root: PathBuf,
    paths: Vec<RelPath>,
    target: Option<LibraryId>,
) -> Vec<Effect> {
    let mut effects = Vec::new();
    if libraries
        .publish_dialog
        .as_ref()
        .is_some_and(|d| d.phase.executing())
    {
        libraries.notice = Some("Wait for the current publish to finish.".into());
        return effects;
    }
    libraries.notice = None;
    if paths.is_empty() {
        libraries.notice = Some(String::from("select at least one project asset to publish"));
        return effects;
    }
    let index = if let Some(id) = target {
        if let Some(reason) = libraries.publish_selection_blocker(id) {
            libraries.notice = Some(reason.into());
            return effects;
        }
        libraries
            .libraries
            .iter()
            .position(|row| row.binding.id == id)
    } else {
        libraries
            .libraries
            .iter()
            .position(|state| {
                matches!(state.binding.source, LibrarySource::Local { .. })
                    && state.snapshot.is_some()
                    && !libraries.busy(state)
            })
            .or_else(|| {
                libraries
                    .libraries
                    .iter()
                    .position(|state| state.snapshot.is_some() && !libraries.busy(state))
            })
    };
    let Some(index) = index else {
        libraries.notice = Some(String::from(
            "bind an Asset Library with a ready snapshot before publishing",
        ));
        return effects;
    };
    let library = libraries.libraries[index].binding.id;
    let binding = libraries.libraries[index].binding.clone();
    let snapshot = libraries.libraries[index]
        .snapshot
        .clone()
        .expect("the snapshot was checked above");
    let destination = ImportDestination::parse("").expect("the library root is valid");
    libraries.next_publish_request += 1;
    let request = libraries.next_publish_request;
    libraries.publish_dialog = Some(PublishDialog {
        phase: DialogPhase::Planning(request),
        paths: paths.clone(),
        library: Some(library),
        destination: String::new(),
        plan: None,
        commit_message: String::new(),
        error: None,
    });
    effects.push(Effect::AssetLibraries(AssetLibrariesEffect::PlanPublish {
        request,
        root,
        binding,
        snapshot,
        paths,
        destination,
    }));
    effects
}

pub(super) fn target_changed(
    libraries: &mut AssetLibrariesState,
    root: PathBuf,
    library: LibraryId,
) -> Vec<Effect> {
    let mut effects = Vec::new();
    libraries.notice = None;
    let Some(dialog) = libraries.publish_dialog.as_ref() else {
        return effects;
    };
    if dialog.phase.busy() {
        return effects;
    }
    let destination = match ImportDestination::parse(&dialog.destination) {
        Ok(destination) => destination,
        Err(message) => {
            if let Some(dialog) = libraries.publish_dialog.as_mut() {
                dialog.error = Some(message);
            }
            return effects;
        }
    };
    let paths = dialog.paths.clone();
    let Some(index) = libraries
        .libraries
        .iter()
        .position(|state| state.binding.id == library)
    else {
        if let Some(dialog) = libraries.publish_dialog.as_mut() {
            dialog.error = Some(format!("Asset Library {library} is no longer bound"));
        }
        return effects;
    };
    let row = &libraries.libraries[index];
    let Some(snapshot) = row.snapshot.clone() else {
        if let Some(dialog) = libraries.publish_dialog.as_mut() {
            dialog.error = Some(String::from(
                "this Asset Library has no snapshot to publish into; refresh it first",
            ));
        }
        return effects;
    };
    if libraries.busy(row) {
        if let Some(dialog) = libraries.publish_dialog.as_mut() {
            dialog.error = Some(String::from(
                "this Asset Library is busy; wait for its scan or publish to finish",
            ));
        }
        return effects;
    }
    let binding = row.binding.clone();
    libraries.next_publish_request += 1;
    let request = libraries.next_publish_request;
    if let Some(dialog) = libraries.publish_dialog.as_mut() {
        dialog.library = Some(library);
        dialog.destination = destination.as_str().to_owned();
        dialog.commit_message.clear();
        dialog.phase = DialogPhase::Planning(request);
        dialog.plan = None;
        dialog.error = None;
    }
    effects.push(Effect::AssetLibraries(AssetLibrariesEffect::PlanPublish {
        request,
        root,
        binding,
        snapshot,
        paths,
        destination,
    }));
    effects
}

pub(super) fn destination_changed(libraries: &mut AssetLibrariesState, destination: String) {
    if let Some(dialog) = libraries.publish_dialog.as_mut()
        && !dialog.phase.executing()
    {
        dialog.phase = DialogPhase::Ready(dialog.phase.request());
        dialog.destination = destination;
        dialog.plan = None;
        dialog.error = None;
    }
}

pub(super) fn message_changed(libraries: &mut AssetLibrariesState, message: String) {
    if let Some(dialog) = libraries.publish_dialog.as_mut()
        && !dialog.phase.executing()
    {
        dialog.commit_message = message;
    }
}

pub(super) fn preview(libraries: &mut AssetLibrariesState, root: PathBuf) -> Vec<Effect> {
    let mut effects = Vec::new();
    libraries.notice = None;
    let Some(dialog) = libraries.publish_dialog.as_ref() else {
        return effects;
    };
    if dialog.phase.busy() {
        return effects;
    }
    let destination = match ImportDestination::parse(&dialog.destination) {
        Ok(destination) => destination,
        Err(message) => {
            if let Some(dialog) = libraries.publish_dialog.as_mut() {
                dialog.error = Some(message);
                dialog.plan = None;
            }
            return effects;
        }
    };
    let Some(library) = dialog.library else {
        if let Some(dialog) = libraries.publish_dialog.as_mut() {
            dialog.error = Some(String::from("choose a target library first"));
        }
        return effects;
    };
    let paths = dialog.paths.clone();
    let Some(index) = libraries
        .libraries
        .iter()
        .position(|state| state.binding.id == library)
    else {
        if let Some(dialog) = libraries.publish_dialog.as_mut() {
            dialog.error = Some(format!("Asset Library {library} is no longer bound"));
        }
        return effects;
    };
    let row = &libraries.libraries[index];
    if libraries.busy(row) {
        if let Some(dialog) = libraries.publish_dialog.as_mut() {
            dialog.error = Some(String::from(
                "this Asset Library is busy; wait for its scan or publish to finish",
            ));
        }
        return effects;
    }
    let Some(snapshot) = row.snapshot.clone() else {
        if let Some(dialog) = libraries.publish_dialog.as_mut() {
            dialog.error = Some(String::from(
                "this Asset Library has no snapshot to publish into; refresh it first",
            ));
        }
        return effects;
    };
    let binding = row.binding.clone();
    libraries.next_publish_request += 1;
    let request = libraries.next_publish_request;
    if let Some(dialog) = libraries.publish_dialog.as_mut() {
        dialog.destination = destination.as_str().to_owned();
        dialog.phase = DialogPhase::Planning(request);
        dialog.plan = None;
        dialog.error = None;
    }
    effects.push(Effect::AssetLibraries(AssetLibrariesEffect::PlanPublish {
        request,
        root,
        binding,
        snapshot,
        paths,
        destination,
    }));
    effects
}

pub(super) fn plan_loaded(
    libraries: &mut AssetLibrariesState,
    request: u64,
    result: Result<PublishPlan, String>,
) {
    let Some(dialog) = libraries.publish_dialog.as_mut() else {
        return;
    };
    if !dialog.phase.finish_preview(request) {
        return;
    }
    let default_message = match &result {
        Ok(plan)
            if libraries.libraries.iter().any(|row| {
                row.binding.id == plan.library
                    && matches!(row.binding.source, LibrarySource::Git { .. })
            }) =>
        {
            Some(kairos_editor_asset_library::default_publish_message(plan))
        }
        _ => None,
    };
    match result {
        Ok(plan) => {
            if dialog.commit_message.is_empty()
                && let Some(default_message) = default_message
            {
                dialog.commit_message = default_message;
            }
            dialog.plan = Some(plan);
            dialog.error = None;
        }
        Err(message) => {
            dialog.plan = None;
            dialog.error = Some(message);
        }
    }
}

pub(super) fn confirm(libraries: &mut AssetLibrariesState, root: PathBuf) -> Vec<Effect> {
    let mut effects = Vec::new();
    libraries.notice = None;
    let Some(dialog) = libraries.publish_dialog.as_ref() else {
        return effects;
    };
    if dialog.phase.busy() {
        return effects;
    }
    let Some(plan) = dialog.plan.clone() else {
        if let Some(dialog) = libraries.publish_dialog.as_mut() {
            dialog.error = Some(String::from(
                "there is no reviewed publish plan; press Preview before publishing",
            ));
        }
        return effects;
    };
    let message = dialog.commit_message.clone();
    let Some(library) = dialog.library else {
        if let Some(dialog) = libraries.publish_dialog.as_mut() {
            dialog.error = Some(String::from("choose a target library first"));
        }
        return effects;
    };
    if libraries.pending_publishes.contains_key(&library) {
        if let Some(dialog) = libraries.publish_dialog.as_mut() {
            dialog.error =
                Some("Recover project origins in Asset Libraries before publishing again.".into());
        }
        return effects;
    }
    let destination = match ImportDestination::parse(&dialog.destination) {
        Ok(destination) => destination,
        Err(message) => {
            if let Some(dialog) = libraries.publish_dialog.as_mut() {
                dialog.error = Some(message);
            }
            return effects;
        }
    };
    if plan.library != library || plan.destination != destination {
        if let Some(dialog) = libraries.publish_dialog.as_mut() {
            dialog.error = Some(String::from(
                "review the publish plan for the current library and folder before publishing",
            ));
        }
        return effects;
    }
    if !plan.can_publish() {
        if let Some(dialog) = libraries.publish_dialog.as_mut() {
            dialog.error = Some(String::from(
                "the publish plan has blockers or nothing to publish",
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
        if let Some(dialog) = libraries.publish_dialog.as_mut() {
            dialog.error = Some(reason.into());
        }
        return effects;
    }
    let Some(snapshot) = libraries.libraries[index].snapshot.clone() else {
        libraries.notice = Some(String::from(
            "this Asset Library has no snapshot to publish into; refresh it first",
        ));
        return effects;
    };
    let binding = libraries.libraries[index].binding.clone();
    if snapshot.revision != plan.revision {
        let paths = libraries.publish_dialog.as_ref().unwrap().paths.clone();
        libraries.next_publish_request += 1;
        let request = libraries.next_publish_request;
        if let Some(dialog) = libraries.publish_dialog.as_mut() {
            dialog.phase = DialogPhase::Planning(request);
            dialog.plan = None;
            dialog.error = Some(String::from(
                "the target library changed; reviewing the fresh publish plan",
            ));
        }
        effects.push(Effect::AssetLibraries(AssetLibrariesEffect::PlanPublish {
            request,
            root,
            binding,
            snapshot,
            paths,
            destination,
        }));
        return effects;
    }
    libraries.next_publish_request += 1;
    let request = libraries.next_publish_request;
    if let Some(dialog) = libraries.publish_dialog.as_mut() {
        dialog.phase = DialogPhase::Executing(request);
        dialog.error = None;
    }
    effects.push(Effect::AssetLibraries(
        AssetLibrariesEffect::ExecutePublish {
            request,
            root,
            binding,
            snapshot,
            plan,
            message,
        },
    ));
    effects
}

pub(super) fn cancel(libraries: &mut AssetLibrariesState) {
    if libraries
        .publish_dialog
        .as_ref()
        .is_some_and(|dialog| dialog.phase.executing())
    {
        libraries.notice = Some(String::from(
            "the publish is writing the library; wait for it to finish",
        ));
    } else {
        libraries.publish_dialog = None;
    }
}

pub(super) fn completed(
    libraries: &mut AssetLibrariesState,
    request: u64,
    result: Result<PublishOutcome, PublishFailure>,
) {
    let Some(dialog) = libraries.publish_dialog.as_mut() else {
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
            if let Some(row) = libraries
                .libraries
                .iter_mut()
                .find(|row| row.binding.id == outcome.library)
                && outcome.snapshot.manifest.id == row.binding.id
            {
                row.snapshot = Some(*outcome.snapshot);
                row.error = None;
            }
            // A published closure can span several libraries. Replace only
            // the reviewed identities and paths, including newly unowned rows.
            libraries.imported_assets.edit(|rows| {
                if let Some(plan) = libraries
                    .publish_dialog
                    .as_ref()
                    .and_then(|dialog| dialog.plan.as_ref())
                {
                    let guids: BTreeSet<_> = plan.entries.iter().map(|entry| entry.guid).collect();
                    let paths: BTreeSet<_> = plan
                        .entries
                        .iter()
                        .map(|entry| entry.project_path.as_str())
                        .collect();
                    rows.retain(|location| {
                        !guids.contains(&location.entry) && !paths.contains(location.path.as_str())
                    });
                }
                rows.extend(outcome.locations);
            });
            libraries.publish_dialog = None;
            libraries.notice = Some(format!(
                "Published to {}: {} new, {} updated, {} unchanged ({} file(s))",
                outcome.library_name,
                outcome.added,
                outcome.updated,
                outcome.unchanged,
                outcome.files_written
            ));
        }
        Err(PublishFailure::Unconfirmed {
            library,
            revision,
            message,
        }) => {
            libraries
                .pending_publishes
                .insert(library, revision.clone());
            libraries.publish_dialog = None;
            libraries.notice = Some(format!(
                "Could not verify push {revision}. Use Recover Origins in Asset Libraries when online. {message}"
            ));
        }
        Err(PublishFailure::Pushed { snapshot, message }) => {
            let id = snapshot.manifest.id;
            let revision = snapshot.revision.as_str().to_owned();
            if let Some(row) = libraries
                .libraries
                .iter_mut()
                .find(|row| row.binding.id == id)
            {
                row.snapshot = Some(*snapshot);
                row.error = None;
            }
            libraries.pending_publishes.insert(id, revision.clone());
            libraries.publish_dialog = None;
            libraries.notice = Some(format!(
                "Published {revision}. Project origins are pending. Use Recover Origins in Asset Libraries. {message}"
            ));
        }
        Err(PublishFailure::PlanChanged { plan, snapshot }) => {
            if let Some(row) = libraries
                .libraries
                .iter_mut()
                .find(|row| row.binding.id == snapshot.manifest.id)
            {
                row.snapshot = Some(*snapshot);
                row.error = None;
            }
            let plan = *plan;
            if let Some(dialog) = libraries.publish_dialog.as_mut() {
                dialog.library = Some(plan.library);
                dialog.destination = plan.destination.as_str().to_owned();
                dialog.plan = Some(plan);
                dialog.error = Some(String::from(
                    "the project or target library changed since this publish was reviewed; review the fresh plan and publish again",
                ));
            }
        }
        Err(PublishFailure::Failed(message)) => {
            if let Some(dialog) = libraries.publish_dialog.as_mut() {
                dialog.error = Some(message);
            }
        }
    }
}
