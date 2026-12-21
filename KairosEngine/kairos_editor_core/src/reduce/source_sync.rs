//! Source-sync slice reducer: mirror the host's prompt and route an answer.
//!
//! The dialog is a question the host asks (through [`SourceSyncAction::Prompt`])
//! and the user's answer is an effect the host carries out. The reducer neither
//! reads nor writes files; the root travels in the effect the same way
//! [`crate::ProjectEffect`] carries it.

use crate::{EditorState, Effect, SourceSyncAction, SourceSyncEffect};

pub(super) fn reduce(state: &mut EditorState, action: SourceSyncAction) -> Vec<Effect> {
    let root = state.project.root.clone();
    match action {
        SourceSyncAction::CheckRequested => {
            vec![Effect::SourceSync(SourceSyncEffect::Check { root })]
        }
        SourceSyncAction::ReimportRequested => {
            vec![Effect::SourceSync(SourceSyncEffect::Reimport { root })]
        }
        SourceSyncAction::ExportRequested => {
            vec![Effect::SourceSync(SourceSyncEffect::Export { root })]
        }
        SourceSyncAction::Prompt(dialog) => {
            state.source_sync.dialog = Some(dialog);
            state.source_sync.error = None;
            Vec::new()
        }
        SourceSyncAction::Decided { source, choice } => {
            state.source_sync.dialog = None;
            vec![Effect::SourceSync(SourceSyncEffect::Resolve {
                root,
                source,
                choice,
            })]
        }
        SourceSyncAction::Dismissed => {
            state.source_sync.dialog = None;
            state.source_sync.error = None;
            Vec::new()
        }
        SourceSyncAction::Failed(message) => {
            state.source_sync.error = Some(message);
            Vec::new()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        Action, SourceConflict, SourceConflictDetail, SourceSyncAction, SourceSyncChoice,
        SourceSyncDialog, SourceSyncEffect,
    };
    use std::path::PathBuf;

    fn state() -> EditorState {
        let mut state = EditorState::new();
        state.project.root = PathBuf::from("/project");
        state
    }

    fn dialog() -> SourceSyncDialog {
        SourceSyncDialog {
            source: "res/a.glb".to_owned(),
            conflicts: vec![SourceConflict {
                guid: "g".to_owned(),
                kind: "mesh".to_owned(),
                name: "Body".to_owned(),
                detail: SourceConflictDetail::Content {
                    base: "a".to_owned(),
                    source: "b".to_owned(),
                    local: "c".to_owned(),
                },
            }],
            all_content: true,
        }
    }

    #[test]
    fn a_check_request_carries_the_project_root() {
        let mut state = state();
        let effects = crate::reduce(
            &mut state,
            Action::SourceSync(SourceSyncAction::CheckRequested),
        );
        assert_eq!(
            effects,
            [Effect::SourceSync(SourceSyncEffect::Check {
                root: PathBuf::from("/project")
            })]
        );
    }

    #[test]
    fn a_prompt_is_state_and_an_answer_is_an_effect() {
        let mut state = state();
        let prompt = dialog();
        let effects = crate::reduce(
            &mut state,
            Action::SourceSync(SourceSyncAction::Prompt(prompt.clone())),
        );
        assert!(effects.is_empty());
        assert_eq!(state.source_sync.dialog.as_ref(), Some(&prompt));

        let effects = crate::reduce(
            &mut state,
            Action::SourceSync(SourceSyncAction::Decided {
                source: prompt.source.clone(),
                choice: SourceSyncChoice::UseSource,
            }),
        );
        assert!(state.source_sync.dialog.is_none());
        assert_eq!(
            effects,
            [Effect::SourceSync(SourceSyncEffect::Resolve {
                root: PathBuf::from("/project"),
                source: prompt.source,
                choice: SourceSyncChoice::UseSource,
            })]
        );
    }

    #[test]
    fn a_failure_is_state_until_dismissed() {
        let mut state = state();
        let effects = crate::reduce(
            &mut state,
            Action::SourceSync(SourceSyncAction::Failed("broken source".to_owned())),
        );
        assert!(effects.is_empty());
        assert_eq!(state.source_sync.error.as_deref(), Some("broken source"));
        let effects = crate::reduce(&mut state, Action::SourceSync(SourceSyncAction::Dismissed));
        assert!(effects.is_empty());
        assert_eq!(state.source_sync.error, None);
    }

    #[test]
    fn dismissal_only_clears_the_dialog() {
        let mut state = state();
        state.source_sync.dialog = Some(dialog());
        let effects = crate::reduce(&mut state, Action::SourceSync(SourceSyncAction::Dismissed));
        assert!(effects.is_empty());
        assert!(state.source_sync.dialog.is_none());
    }
}
