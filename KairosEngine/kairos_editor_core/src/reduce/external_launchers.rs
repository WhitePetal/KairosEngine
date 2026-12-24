//! External-launchers reducer: user overrides, sniffing results, the chooser
//! hand-off and the user-level settings file.
//!
//! The slice owns machine-level opening policy; the project slice asks it for a
//! [`ResolvedTarget`](crate::external_launchers::ResolvedTarget) when a file is
//! opened. Any action that changes what would be persisted answers with
//! [`ExternalLaunchersEffect::Persist`]; writing the file is the app's IO.

use crate::external_launchers::{
    BrowseTarget, DetectedAppKind, DetectionState, ExternalLaunchersAction,
    ExternalLaunchersEffect, LauncherTarget, MissingPrograms, PendingAsk, ResolvedTarget,
};
use crate::project::ProjectError;
use crate::{EditorState, Effect, ProjectEffect};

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
            let slot = match kind {
                DetectedAppKind::ScriptEditor => &mut slice.settings.default_script_editor,
                DetectedAppKind::ArtEditor => &mut slice.settings.default_art_editor,
            };
            if *slot == id {
                return Vec::new();
            }
            *slot = id;
            slice.error = None;
            persist(state)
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
                vec![Effect::Project(ProjectEffect::Open {
                    root: state.project.root.clone(),
                    path,
                    target: ResolvedTarget::Program(program),
                })]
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
        target => vec![Effect::Project(ProjectEffect::Open {
            root: state.project.root.clone(),
            path: pending.path,
            target,
        })],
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
        DetectedApp, DetectedAppKind, ExternalLaunchersAction, LauncherKey, LauncherProgram,
        PendingAsk,
    };

    use crate::project::RelPath;
    use crate::{Action, EditorState};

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
                .default_script_editor
                .as_deref(),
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
        assert_eq!(
            state.external_launchers.settings.default_script_editor,
            None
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
                .default_art_editor
                .as_deref(),
            Some("blender")
        );
        assert_eq!(
            state.external_launchers.settings.default_script_editor, None,
            "the two groups keep independent defaults"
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
