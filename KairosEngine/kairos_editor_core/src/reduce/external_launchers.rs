//! External-launchers reducer: user overrides, sniffing results, the chooser
//! hand-off and the user-level settings file.
//!
//! The slice owns machine-level opening policy; the project slice asks it for a
//! [`ResolvedTarget`](crate::external_launchers::ResolvedTarget) when a file is
//! opened. Any action that changes what would be persisted answers with
//! [`ExternalLaunchersEffect::Persist`]; writing the file is the app's IO.

use crate::external_launchers::{
    BrowseTarget, DetectionState, ExternalLaunchersAction, ExternalLaunchersEffect, InstallPhase,
    InstallPreparation, InstallState, InstallTask, LauncherTarget, MissingPrograms, PendingAsk,
    ResolvedTarget, default_install_directory, installable_app, installable_path,
};
use crate::project::ProjectError;
use crate::{EditorState, Effect};

use super::project::open_effect;

pub(super) fn reduce(state: &mut EditorState, action: ExternalLaunchersAction) -> Vec<Effect> {
    match action {
        ExternalLaunchersAction::Loaded { settings, missing } => {
            let slice = &mut state.external_launchers;
            slice.settings = settings;
            slice.missing = missing;
            slice.detection = DetectionState::Idle;
            slice.error = None;
            Vec::new()
        }
        ExternalLaunchersAction::Detected { apps } => {
            let slice = &mut state.external_launchers;
            slice.detected = apps;
            slice.detection = DetectionState::Idle;
            Vec::new()
        }
        ExternalLaunchersAction::DetectionFailed { message } => {
            let slice = &mut state.external_launchers;
            slice.detection = DetectionState::Failed(message);
            Vec::new()
        }
        ExternalLaunchersAction::DetectRequested => {
            let slice = &mut state.external_launchers;
            slice.detection = DetectionState::Running;
            slice.error = None;
            vec![Effect::ExternalLaunchers(ExternalLaunchersEffect::Detect)]
        }
        ExternalLaunchersAction::SetTarget { key, target } => {
            let slice = &mut state.external_launchers;
            slice.missing.remove(&key);
            slice.error = None;
            slice.settings.overrides.insert(key, target);
            persist(state)
        }
        ExternalLaunchersAction::SetDefaultEditor { kind, id } => {
            let slice = &mut state.external_launchers;
            if !slice.settings.set_default_editor(kind, id) {
                return Vec::new();
            }
            slice.error = None;
            persist(state)
        }
        ExternalLaunchersAction::InstallRequested { app_id } => {
            let slice = &mut state.external_launchers;
            if slice.install.is_busy() {
                return Vec::new();
            }
            let Some(app) = installable_app(app_id) else {
                return Vec::new();
            };
            if slice.detected.iter().any(|app| app.id == app_id) {
                return Vec::new();
            }
            slice.next_install_generation = slice.next_install_generation.saturating_add(1);
            let generation = slice.next_install_generation;
            slice.install = InstallState::Preparing(InstallPreparation {
                generation,
                app_id: app.id,
                destination_dir: default_install_directory(app),
                release: None,
                error: None,
            });
            slice.error = None;
            vec![Effect::ExternalLaunchers(
                ExternalLaunchersEffect::ResolveInstall {
                    app_id: app.id,
                    generation,
                },
            )]
        }
        ExternalLaunchersAction::InstallReleaseResolved {
            app_id,
            generation,
            result,
        } => {
            let InstallState::Preparing(preparation) = &mut state.external_launchers.install else {
                return Vec::new();
            };
            if preparation.app_id != app_id || preparation.generation != generation {
                return Vec::new();
            }
            match result {
                Ok(release) => {
                    preparation.release = Some(release);
                    preparation.error = None;
                }
                Err(message) => {
                    preparation.release = None;
                    preparation.error = Some(message);
                }
            }
            Vec::new()
        }
        ExternalLaunchersAction::InstallLocationRequested { app_id, generation } => {
            let InstallState::Preparing(preparation) = &state.external_launchers.install else {
                return Vec::new();
            };
            if preparation.app_id != app_id || preparation.generation != generation {
                return Vec::new();
            }
            let start_directory = preparation.destination_dir.clone();
            vec![Effect::ExternalLaunchers(ExternalLaunchersEffect::Browse {
                target: BrowseTarget::InstallLocation {
                    app_id,
                    generation,
                    start_directory,
                },
            })]
        }
        ExternalLaunchersAction::InstallLocationChosen {
            app_id,
            generation,
            directory,
        } => {
            let InstallState::Preparing(preparation) = &mut state.external_launchers.install else {
                return Vec::new();
            };
            if preparation.app_id == app_id && preparation.generation == generation {
                preparation.destination_dir = directory;
            }
            Vec::new()
        }
        ExternalLaunchersAction::InstallStartRequested { app_id, generation } => {
            let slice = &mut state.external_launchers;
            let next = match &slice.install {
                InstallState::Preparing(preparation)
                    if preparation.app_id == app_id
                        && preparation.generation == generation
                        && preparation.error.is_none() =>
                {
                    preparation.release.clone().map(|release| InstallTask {
                        generation,
                        app_id,
                        destination_dir: preparation.destination_dir.clone(),
                        phase: InstallPhase::Downloading,
                        downloaded: 0,
                        total: release.size,
                        release,
                    })
                }
                _ => None,
            };
            let Some(task) = next else {
                return Vec::new();
            };
            let release = task.release.clone();
            let destination_dir = task.destination_dir.clone();
            slice.install = InstallState::Active(task);
            slice.error = None;
            vec![Effect::ExternalLaunchers(
                ExternalLaunchersEffect::Install {
                    app_id,
                    generation,
                    release,
                    destination_dir,
                },
            )]
        }
        ExternalLaunchersAction::InstallProgress {
            app_id,
            generation,
            downloaded,
            total,
        } => {
            let InstallState::Active(task) = &mut state.external_launchers.install else {
                return Vec::new();
            };
            if task.app_id == app_id && task.generation == generation {
                task.downloaded = downloaded;
                task.total = total.or(task.total);
            }
            Vec::new()
        }
        ExternalLaunchersAction::InstallStageChanged {
            app_id,
            generation,
            phase,
        } => {
            let InstallState::Active(task) = &mut state.external_launchers.install else {
                return Vec::new();
            };
            if task.app_id == app_id && task.generation == generation {
                task.phase = phase;
                if phase != InstallPhase::Downloading
                    && let Some(total) = task.total
                {
                    task.downloaded = total;
                }
            }
            Vec::new()
        }
        ExternalLaunchersAction::InstallSucceeded { app_id, generation } => {
            let slice = &mut state.external_launchers;
            let InstallState::Active(task) = &slice.install else {
                return Vec::new();
            };
            if task.app_id != app_id || task.generation != generation {
                return Vec::new();
            }
            let Some(app) = installable_app(app_id) else {
                return Vec::new();
            };
            let destination = installable_path(app, &task.destination_dir);
            let version = task.release.version.clone();
            slice
                .settings
                .installed_apps
                .insert(app.id.to_owned(), destination.clone());
            slice.install = InstallState::Completed {
                generation,
                app_id: app.id,
                version,
                destination,
            };
            slice.detection = DetectionState::Running;
            slice.error = None;
            let mut effects = persist(state);
            effects.push(Effect::ExternalLaunchers(ExternalLaunchersEffect::Detect));
            effects
        }
        ExternalLaunchersAction::InstallFailed {
            app_id,
            generation,
            message,
        } => {
            let InstallState::Active(task) = &state.external_launchers.install else {
                return Vec::new();
            };
            if task.app_id != app_id || task.generation != generation {
                return Vec::new();
            }
            let task = task.clone();
            state.external_launchers.install = InstallState::Failed { task, message };
            Vec::new()
        }
        ExternalLaunchersAction::InstallRetryRequested { app_id, generation } => {
            let slice = &mut state.external_launchers;
            match &slice.install {
                InstallState::Preparing(preparation)
                    if preparation.app_id == app_id
                        && preparation.generation == generation
                        && preparation.error.is_some() =>
                {
                    let destination_dir = preparation.destination_dir.clone();
                    slice.next_install_generation = slice.next_install_generation.saturating_add(1);
                    let next = slice.next_install_generation;
                    slice.install = InstallState::Preparing(InstallPreparation {
                        generation: next,
                        app_id,
                        destination_dir,
                        release: None,
                        error: None,
                    });
                    vec![Effect::ExternalLaunchers(
                        ExternalLaunchersEffect::ResolveInstall {
                            app_id,
                            generation: next,
                        },
                    )]
                }
                InstallState::Failed { task, .. }
                    if task.app_id == app_id && task.generation == generation =>
                {
                    slice.next_install_generation = slice.next_install_generation.saturating_add(1);
                    let next = slice.next_install_generation;
                    let task = InstallTask {
                        generation: next,
                        app_id,
                        destination_dir: task.destination_dir.clone(),
                        phase: InstallPhase::Downloading,
                        downloaded: 0,
                        total: task.release.size,
                        release: task.release.clone(),
                    };
                    let release = task.release.clone();
                    let destination_dir = task.destination_dir.clone();
                    slice.install = InstallState::Active(task);
                    slice.error = None;
                    vec![Effect::ExternalLaunchers(
                        ExternalLaunchersEffect::Install {
                            app_id,
                            generation: next,
                            release,
                            destination_dir,
                        },
                    )]
                }
                _ => Vec::new(),
            }
        }
        ExternalLaunchersAction::InstallCancelRequested { app_id, generation } => {
            let slice = &mut state.external_launchers;
            match &slice.install {
                InstallState::Preparing(preparation)
                    if preparation.app_id == app_id && preparation.generation == generation =>
                {
                    slice.install = InstallState::Idle;
                    vec![Effect::ExternalLaunchers(
                        ExternalLaunchersEffect::CancelInstall { app_id, generation },
                    )]
                }
                InstallState::Active(task)
                    if task.app_id == app_id && task.generation == generation =>
                {
                    slice.install = InstallState::Idle;
                    vec![Effect::ExternalLaunchers(
                        ExternalLaunchersEffect::CancelInstall { app_id, generation },
                    )]
                }
                _ => Vec::new(),
            }
        }
        ExternalLaunchersAction::InstallDismissed { generation } => {
            let slice = &mut state.external_launchers;
            if !matches!(slice.install, InstallState::Active(_))
                && slice.install.generation() == Some(generation)
            {
                slice.install = InstallState::Idle;
            }
            Vec::new()
        }
        ExternalLaunchersAction::ClearTarget { key } => {
            let slice = &mut state.external_launchers;
            slice.missing.remove(&key);
            slice.error = None;
            slice.settings.overrides.remove(&key);
            persist(state)
        }
        ExternalLaunchersAction::SetArgs { key, args } => {
            let slice = &mut state.external_launchers;
            let Some(LauncherTarget::Program(program)) = slice.settings.overrides.get_mut(&key)
            else {
                return Vec::new();
            };
            if program.args == args {
                return Vec::new();
            }
            program.args = args;
            persist(state)
        }
        ExternalLaunchersAction::BrowseRequested { key } => {
            vec![Effect::ExternalLaunchers(ExternalLaunchersEffect::Browse {
                target: BrowseTarget::Panel(key),
            })]
        }
        ExternalLaunchersAction::BrowseCompleted { key, program } => {
            let slice = &mut state.external_launchers;
            slice.missing.remove(&key);
            slice.error = None;
            slice
                .settings
                .overrides
                .insert(key, LauncherTarget::Program(program));
            persist(state)
        }
        ExternalLaunchersAction::BrowseFailed { message } => {
            state.external_launchers.error = Some(message);
            Vec::new()
        }
        ExternalLaunchersAction::PersistFailed { message } => {
            state.external_launchers.error = Some(message);
            Vec::new()
        }
        ExternalLaunchersAction::Validated { missing } => {
            apply_missing(state, missing);
            Vec::new()
        }
        ExternalLaunchersAction::LaunchFailed { message } => {
            state.external_launchers.error = Some(message);
            Vec::new()
        }
        ExternalLaunchersAction::AskResolved { target } => open_pending(state, target),
        ExternalLaunchersAction::AskBrowseRequested => {
            vec![Effect::ExternalLaunchers(ExternalLaunchersEffect::Browse {
                target: BrowseTarget::Ask,
            })]
        }
        ExternalLaunchersAction::AskBrowseCompleted { program } => {
            open_pending(state, ResolvedTarget::Program(program))
        }
        ExternalLaunchersAction::OpenWithBrowseCompleted { path, program } => {
            // The picker only completes while the file still exists: the
            // one-time Program target then opens exactly that file once.
            if state
                .project
                .tree
                .get(&path)
                .is_some_and(|node| !node.is_folder())
            {
                vec![open_effect(state, path, ResolvedTarget::Program(program))]
            } else {
                Vec::new()
            }
        }
        ExternalLaunchersAction::AskCancelled => {
            state.external_launchers.pending_ask = None;
            promote_pending_ask(state);
            Vec::new()
        }
    }
}

/// Keep the sniffed rows' missing-program verdicts, but drop entries whose
/// override is gone: a stale warning must not outlive the row it described.
fn apply_missing(state: &mut EditorState, missing: MissingPrograms) {
    let overrides = &state.external_launchers.settings.overrides;
    state.external_launchers.missing = missing
        .into_iter()
        .filter(|(key, _)| overrides.contains_key(key))
        .collect();
}

/// Queue a one-time chooser question behind the one already on screen.
///
/// A multi-selection Open walks its files in path order. Files whose target is
/// immediate open without waiting; these wait for a previous chooser answer so
/// a second `Ask` cannot overwrite a question the user is still looking at.
pub(super) fn enqueue_pending_ask(state: &mut EditorState, pending: PendingAsk) {
    let slice = &mut state.external_launchers;
    if slice.pending_ask.is_none() {
        slice.pending_ask = Some(pending);
    } else {
        slice.pending_ask_queue.push_back(pending);
    }
}

/// Put the next queued question on screen once the current one is answered.
fn promote_pending_ask(state: &mut EditorState) {
    let slice = &mut state.external_launchers;
    if slice.pending_ask.is_none() {
        slice.pending_ask = slice.pending_ask_queue.pop_front();
    }
}

/// Resolve the chooser for the path it was opened for.
fn open_pending(state: &mut EditorState, target: ResolvedTarget) -> Vec<Effect> {
    let Some(pending) = state.external_launchers.pending_ask.take() else {
        return Vec::new();
    };
    let effects = match target {
        // Asking again would reopen the chooser forever; a chooser entry never
        // resolves to Ask, but stale UI input must not loop.
        ResolvedTarget::Ask => {
            state.external_launchers.pending_ask = Some(pending);
            return Vec::new();
        }
        ResolvedTarget::Internal(_) => {
            state.project.error =
                Some(ProjectError::new("this file type has no internal view yet"));
            Vec::new()
        }
        target => vec![open_effect(state, pending.path, target)],
    };
    promote_pending_ask(state);
    effects
}

/// The settings changed: ask the app to write them (it debounces the write).
fn persist(state: &EditorState) -> Vec<Effect> {
    vec![Effect::ExternalLaunchers(
        ExternalLaunchersEffect::Persist {
            settings: state.external_launchers.settings.clone(),
        },
    )]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::external_launchers::{
        DetectedApp, DetectedAppKind, ExternalLaunchersAction, InstallRelease, LauncherKey,
        LauncherProgram, PendingAsk,
    };
    use std::path::PathBuf;

    use crate::project::{OpenIntent, RelPath};
    use crate::{Action, EditorState, ProjectEffect};

    /// A canonical test path; `parse` is the only public constructor.
    fn rel(path: impl AsRef<str>) -> RelPath {
        RelPath::parse(path.as_ref()).expect("test path is canonical")
    }

    fn detected() -> DetectedApp {
        DetectedApp {
            id: "cursor",
            label: "Cursor",
            kind: DetectedAppKind::ScriptEditor,
            program: LauncherProgram::new("Cursor", "/Applications/Cursor.app"),
        }
    }

    fn state_with_app() -> EditorState {
        let mut state = EditorState::new();
        reduce(
            &mut state,
            ExternalLaunchersAction::Detected {
                apps: vec![detected()],
            },
        );
        state
    }

    fn apply(state: &mut EditorState, action: ExternalLaunchersAction) -> Vec<Effect> {
        crate::reduce(state, Action::ExternalLaunchers(action))
    }

    #[test]
    fn setting_a_target_persists_it() {
        let mut state = EditorState::new();
        let effects = apply(
            &mut state,
            ExternalLaunchersAction::SetTarget {
                key: LauncherKey::Type("script"),
                target: LauncherTarget::SystemDefault,
            },
        );
        assert_eq!(
            state
                .external_launchers
                .settings
                .overrides
                .get(&LauncherKey::Type("script")),
            Some(&LauncherTarget::SystemDefault)
        );
        assert_eq!(
            effects,
            vec![Effect::ExternalLaunchers(
                ExternalLaunchersEffect::Persist {
                    settings: state.external_launchers.settings.clone(),
                }
            )]
        );
    }

    #[test]
    fn setting_the_default_script_editor_persists_it() {
        let mut state = EditorState::new();
        let effects = apply(
            &mut state,
            ExternalLaunchersAction::SetDefaultEditor {
                kind: DetectedAppKind::ScriptEditor,
                id: Some(String::from("code")),
            },
        );
        assert_eq!(
            state
                .external_launchers
                .settings
                .default_editors
                .get(&DetectedAppKind::ScriptEditor)
                .map(String::as_str),
            Some("code")
        );
        assert_eq!(
            effects,
            vec![Effect::ExternalLaunchers(
                ExternalLaunchersEffect::Persist {
                    settings: state.external_launchers.settings.clone(),
                }
            )]
        );

        let effects = apply(
            &mut state,
            ExternalLaunchersAction::SetDefaultEditor {
                kind: DetectedAppKind::ScriptEditor,
                id: Some(String::from("code")),
            },
        );
        assert!(
            effects.is_empty(),
            "choosing the same default again writes nothing"
        );

        let effects = apply(
            &mut state,
            ExternalLaunchersAction::SetDefaultEditor {
                kind: DetectedAppKind::ScriptEditor,
                id: None,
            },
        );
        assert!(
            !state
                .external_launchers
                .settings
                .default_editors
                .contains_key(&DetectedAppKind::ScriptEditor)
        );
        assert_eq!(effects.len(), 1, "clearing the choice persists too");
    }

    #[test]
    fn the_default_3d_editor_is_a_separate_setting() {
        let mut state = EditorState::new();
        let effects = apply(
            &mut state,
            ExternalLaunchersAction::SetDefaultEditor {
                kind: DetectedAppKind::ArtEditor,
                id: Some(String::from("blender")),
            },
        );
        assert_eq!(
            state
                .external_launchers
                .settings
                .default_editors
                .get(&DetectedAppKind::ArtEditor)
                .map(String::as_str),
            Some("blender")
        );
        assert!(
            !state
                .external_launchers
                .settings
                .default_editors
                .contains_key(&DetectedAppKind::ScriptEditor),
            "the groups keep independent defaults"
        );
        assert_eq!(
            effects,
            vec![Effect::ExternalLaunchers(
                ExternalLaunchersEffect::Persist {
                    settings: state.external_launchers.settings.clone(),
                }
            )]
        );
    }

    #[test]
    fn setting_the_same_args_does_not_persist() {
        let mut state = EditorState::new();
        let key = LauncherKey::Type("script");
        let program = LauncherProgram::new("Editor", "/opt/editor");
        apply(
            &mut state,
            ExternalLaunchersAction::SetTarget {
                key: key.clone(),
                target: LauncherTarget::Program(program.clone()),
            },
        );
        let effects = apply(
            &mut state,
            ExternalLaunchersAction::SetArgs {
                key: key.clone(),
                args: program.args.clone(),
            },
        );
        assert!(effects.is_empty());
    }

    #[test]
    fn detect_request_marks_running_and_asks_the_host() {
        let mut state = EditorState::new();
        let effects = apply(&mut state, ExternalLaunchersAction::DetectRequested);
        assert_eq!(state.external_launchers.detection, DetectionState::Running);
        assert_eq!(
            effects,
            vec![Effect::ExternalLaunchers(ExternalLaunchersEffect::Detect)]
        );
    }

    #[test]
    fn asking_sets_a_pending_choice_and_the_choice_opens_the_file_once() {
        let mut state = EditorState::new();
        state.project.root = std::path::PathBuf::from("/tmp/project");
        state.external_launchers.pending_ask = Some(PendingAsk {
            key: LauncherKey::Unknown,
            path: rel("notes.xyz"),
        });
        let effects = apply(
            &mut state,
            ExternalLaunchersAction::AskResolved {
                target: ResolvedTarget::SystemDefault,
            },
        );
        assert_eq!(
            effects,
            vec![Effect::Project(ProjectEffect::Open {
                root: std::path::PathBuf::from("/tmp/project"),
                path: rel("notes.xyz"),
                target: ResolvedTarget::SystemDefault,
                intent: OpenIntent::Open,
            })]
        );
        assert_eq!(state.external_launchers.pending_ask, None);
        assert!(
            apply(
                &mut state,
                ExternalLaunchersAction::AskResolved {
                    target: ResolvedTarget::SystemDefault,
                },
            )
            .is_empty(),
            "a stale chooser completion opens nothing"
        );
    }

    #[test]
    fn cancelling_the_chooser_drops_the_pending_open() {
        let mut state = EditorState::new();
        state.external_launchers.pending_ask = Some(PendingAsk {
            key: LauncherKey::Unknown,
            path: rel("notes.xyz"),
        });
        let effects = apply(&mut state, ExternalLaunchersAction::AskCancelled);
        assert!(effects.is_empty());
        assert_eq!(state.external_launchers.pending_ask, None);
    }

    #[test]
    fn validated_drops_missing_entries_without_an_override() {
        let mut state = state_with_app();
        let mut missing = MissingPrograms::new();
        missing.insert(LauncherKey::Type("script"), String::from("gone"));
        apply(&mut state, ExternalLaunchersAction::Validated { missing });
        assert!(
            state.external_launchers.missing.is_empty(),
            "a warning must not outlive the override it described"
        );
    }

    fn release() -> InstallRelease {
        InstallRelease {
            version: String::from("1.33.0"),
            download_url: String::from(
                "https://github.com/zed-industries/zed/releases/download/v1.33.0/Zed-aarch64.dmg",
            ),
            sha256: "5d80497d046a802b9b9f418a35a3ff6ff31ccb691bcbba4328a8f0168e626938".into(),
            size: Some(50_000_000),
        }
    }

    /// Move a fresh editor through metadata resolution to an active task.
    fn active_install(state: &mut EditorState) -> u64 {
        let effects = apply(
            state,
            ExternalLaunchersAction::InstallRequested { app_id: "zed" },
        );
        let generation = match &effects[0] {
            Effect::ExternalLaunchers(ExternalLaunchersEffect::ResolveInstall {
                generation,
                ..
            }) => *generation,
            other => panic!("expected ResolveInstall, got {other:?}"),
        };
        apply(
            state,
            ExternalLaunchersAction::InstallReleaseResolved {
                app_id: "zed",
                generation,
                result: Ok(release()),
            },
        );
        let effects = apply(
            state,
            ExternalLaunchersAction::InstallStartRequested {
                app_id: "zed",
                generation,
            },
        );
        assert!(matches!(
            effects.as_slice(),
            [Effect::ExternalLaunchers(
                ExternalLaunchersEffect::Install { .. }
            )]
        ));
        generation
    }

    #[test]
    fn install_request_opens_setup_and_resolves_the_release_in_the_host() {
        let mut state = EditorState::new();
        let effects = apply(
            &mut state,
            ExternalLaunchersAction::InstallRequested { app_id: "zed" },
        );
        let InstallState::Preparing(preparation) = &state.external_launchers.install else {
            panic!("an install request opens the setup state");
        };
        assert_eq!(preparation.app_id, "zed");
        assert_eq!(
            preparation.destination_dir,
            default_install_directory(installable_app("zed").expect("zed"))
        );
        assert!(preparation.release.is_none());
        assert!(preparation.error.is_none());
        assert_eq!(state.external_launchers.next_install_generation, 1);
        assert_eq!(
            effects,
            vec![Effect::ExternalLaunchers(
                ExternalLaunchersEffect::ResolveInstall {
                    app_id: "zed",
                    generation: 1,
                }
            )]
        );

        let effects = apply(
            &mut state,
            ExternalLaunchersAction::InstallReleaseResolved {
                app_id: "zed",
                generation: 1,
                result: Ok(release()),
            },
        );
        assert!(effects.is_empty());
        let InstallState::Preparing(preparation) = &state.external_launchers.install else {
            panic!("the setup dialog is still open");
        };
        assert_eq!(preparation.release.as_ref(), Some(&release()));
    }

    #[test]
    fn install_setup_cancel_clears_the_lookup_and_drops_the_pending_release() {
        let mut state = EditorState::new();
        apply(
            &mut state,
            ExternalLaunchersAction::InstallRequested { app_id: "zed" },
        );
        let effects = apply(
            &mut state,
            ExternalLaunchersAction::InstallCancelRequested {
                app_id: "zed",
                generation: 1,
            },
        );
        assert_eq!(state.external_launchers.install, InstallState::Idle);
        assert_eq!(
            effects,
            vec![Effect::ExternalLaunchers(
                ExternalLaunchersEffect::CancelInstall {
                    app_id: "zed",
                    generation: 1,
                }
            )]
        );
    }

    #[test]
    fn install_metadata_failure_retries_with_the_same_destination() {
        let mut state = EditorState::new();
        apply(
            &mut state,
            ExternalLaunchersAction::InstallRequested { app_id: "zed" },
        );
        apply(
            &mut state,
            ExternalLaunchersAction::InstallLocationChosen {
                app_id: "zed",
                generation: 1,
                directory: PathBuf::from("/tmp/kairos-apps"),
            },
        );
        apply(
            &mut state,
            ExternalLaunchersAction::InstallReleaseResolved {
                app_id: "zed",
                generation: 1,
                result: Err(String::from("offline")),
            },
        );
        let InstallState::Preparing(preparation) = &state.external_launchers.install else {
            panic!("the failed lookup keeps the dialog up");
        };
        assert_eq!(preparation.error.as_deref(), Some("offline"));

        let effects = apply(
            &mut state,
            ExternalLaunchersAction::InstallRetryRequested {
                app_id: "zed",
                generation: 1,
            },
        );
        let InstallState::Preparing(preparation) = &state.external_launchers.install else {
            panic!("retry asks for metadata again");
        };
        assert_eq!(preparation.generation, 2);
        assert_eq!(
            preparation.destination_dir,
            PathBuf::from("/tmp/kairos-apps")
        );
        assert_eq!(
            effects,
            vec![Effect::ExternalLaunchers(
                ExternalLaunchersEffect::ResolveInstall {
                    app_id: "zed",
                    generation: 2,
                }
            )]
        );
    }

    #[test]
    fn install_setup_starts_the_worker_and_success_records_the_installed_path() {
        let mut state = EditorState::new();
        let generation = active_install(&mut state);
        let InstallState::Active(task) = &state.external_launchers.install else {
            panic!("the install is active");
        };
        assert_eq!(task.phase, InstallPhase::Downloading);
        assert_eq!(task.total, Some(50_000_000));

        apply(
            &mut state,
            ExternalLaunchersAction::InstallProgress {
                app_id: "zed",
                generation,
                downloaded: 12_000_000,
                total: Some(50_000_000),
            },
        );
        let InstallState::Active(task) = &state.external_launchers.install else {
            panic!("still active");
        };
        assert_eq!(task.downloaded, 12_000_000);

        apply(
            &mut state,
            ExternalLaunchersAction::InstallStageChanged {
                app_id: "zed",
                generation,
                phase: InstallPhase::Verifying,
            },
        );
        let InstallState::Active(task) = &state.external_launchers.install else {
            panic!("still active");
        };
        assert_eq!(task.phase, InstallPhase::Verifying);
        assert_eq!(
            task.downloaded, 50_000_000,
            "verification is the completed download"
        );

        let effects = apply(
            &mut state,
            ExternalLaunchersAction::InstallSucceeded {
                app_id: "zed",
                generation,
            },
        );
        let zed = installable_app("zed").expect("zed");
        let destination = installable_path(zed, &default_install_directory(zed));
        assert!(matches!(
            state.external_launchers.install,
            InstallState::Completed { generation: completed, .. } if completed == generation
        ));
        assert_eq!(
            state.external_launchers.settings.installed_apps.get("zed"),
            Some(&destination)
        );
        assert_eq!(state.external_launchers.detection, DetectionState::Running);
        assert_eq!(effects.len(), 2, "{effects:?}");
        assert!(matches!(
            &effects[0],
            Effect::ExternalLaunchers(ExternalLaunchersEffect::Persist { settings })
                if settings.installed_apps.get("zed") == Some(&destination)
        ));
        assert_eq!(
            effects[1],
            Effect::ExternalLaunchers(ExternalLaunchersEffect::Detect)
        );
    }

    #[test]
    fn install_failure_keeps_the_task_and_retry_starts_a_new_generation() {
        let mut state = EditorState::new();
        let generation = active_install(&mut state);
        apply(
            &mut state,
            ExternalLaunchersAction::InstallFailed {
                app_id: "zed",
                generation,
                message: String::from("download interrupted"),
            },
        );
        let InstallState::Failed { task, message } = &state.external_launchers.install else {
            panic!("the failure remains visible");
        };
        assert_eq!(message, "download interrupted");
        assert_eq!(task.generation, generation);

        let effects = apply(
            &mut state,
            ExternalLaunchersAction::InstallRetryRequested {
                app_id: "zed",
                generation,
            },
        );
        let InstallState::Active(task) = &state.external_launchers.install else {
            panic!("retry starts a worker again");
        };
        assert_eq!(task.generation, generation + 1);
        assert_eq!(task.downloaded, 0);
        assert!(matches!(
            effects.as_slice(),
            [Effect::ExternalLaunchers(ExternalLaunchersEffect::Install {
                generation: next,
                ..
            })] if *next == generation + 1
        ));
    }

    #[test]
    fn install_cancel_stops_the_worker_and_a_stale_progress_cannot_revive_it() {
        let mut state = EditorState::new();
        let generation = active_install(&mut state);
        let effects = apply(
            &mut state,
            ExternalLaunchersAction::InstallCancelRequested {
                app_id: "zed",
                generation,
            },
        );
        assert_eq!(state.external_launchers.install, InstallState::Idle);
        assert_eq!(
            effects,
            vec![Effect::ExternalLaunchers(
                ExternalLaunchersEffect::CancelInstall {
                    app_id: "zed",
                    generation,
                }
            )]
        );
        assert!(
            apply(
                &mut state,
                ExternalLaunchersAction::InstallProgress {
                    app_id: "zed",
                    generation,
                    downloaded: 1,
                    total: Some(50_000_000),
                },
            )
            .is_empty()
        );
        assert_eq!(state.external_launchers.install, InstallState::Idle);
    }

    #[test]
    fn a_second_install_request_is_ignored_while_one_is_busy() {
        let mut state = EditorState::new();
        apply(
            &mut state,
            ExternalLaunchersAction::InstallRequested { app_id: "zed" },
        );
        assert!(
            apply(
                &mut state,
                ExternalLaunchersAction::InstallRequested { app_id: "krita" }
            )
            .is_empty()
        );
        let InstallState::Preparing(preparation) = &state.external_launchers.install else {
            panic!("the first setup stays in charge");
        };
        assert_eq!(preparation.app_id, "zed");
    }

    #[test]
    fn browse_completion_sets_a_program_override() {
        let mut state = EditorState::new();
        let key = LauncherKey::Type("texture");
        let program = LauncherProgram::new("Preview", "/Applications/Preview.app");
        let effects = apply(
            &mut state,
            ExternalLaunchersAction::BrowseCompleted {
                key: key.clone(),
                program: program.clone(),
            },
        );
        assert_eq!(
            state.external_launchers.settings.overrides.get(&key),
            Some(&LauncherTarget::Program(program))
        );
        assert!(!effects.is_empty(), "the new override is persisted");
    }
}
