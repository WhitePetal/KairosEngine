//! The app-level dialog that resolves a source-asset conflict.
//!
//! The host fills [`SourceSyncDialog`](kairos_editor_core::SourceSyncDialog)
//! when both the source file and the local asset changed the same value.
//! The dialog is drawn after the dock (like the external-launchers chooser):
//! it is not owned by a panel and must survive closing every tab. Its answer
//! is pushed as [`SourceSyncAction`]; the host performs the IO.

use egui::Ui;
use kairos_editor_core::{
    Action, SourceConflictDetail, SourceSyncAction, SourceSyncChoice, SourceSyncDialog,
};
use kairos_editor_widgets::modal::{Modal, ModalButton, ModalChoice, ModalRole};

use crate::frame::{Frame, UiOut};

const KEEP_LOCAL: usize = 1;
const USE_SOURCE: usize = 2;

/// Draws the conflict dialog when the host has a question open; otherwise
/// draws nothing.
pub fn show(ui: &mut Ui, frame: &Frame, out: &mut UiOut) {
    let style = frame.modal_style();
    if let Some(dialog) = frame.state.source_sync.dialog.as_ref() {
        let body = describe(dialog);

        let choice = if dialog.all_content {
            Modal::new("source-sync-conflict", "Source Asset Conflict", &body)
                .buttons(&[
                    ModalButton::new("Cancel", ModalRole::Default),
                    ModalButton::new("Keep Local", ModalRole::Default),
                    ModalButton::new("Use Source", ModalRole::Default),
                ])
                .show(ui, &style)
        } else {
            Modal::new("source-sync-conflict", "Source Asset Conflict", &body)
                .buttons(&[ModalButton::new("Close", ModalRole::Default)])
                .show(ui, &style)
        };

        let action = match choice {
            Some(ModalChoice::Button(KEEP_LOCAL)) if dialog.all_content => {
                SourceSyncAction::Decided {
                    source: dialog.source.clone(),
                    choice: SourceSyncChoice::KeepLocal,
                }
            }
            Some(ModalChoice::Button(USE_SOURCE)) if dialog.all_content => {
                SourceSyncAction::Decided {
                    source: dialog.source.clone(),
                    choice: SourceSyncChoice::UseSource,
                }
            }
            Some(_) => SourceSyncAction::Dismissed,
            None => return,
        };
        out.push(Action::SourceSync(action));
        return;
    }

    let Some(error) = frame.state.source_sync.error.as_ref() else {
        return;
    };
    let body = format!("Source sync failed:\n\n{error}");
    match Modal::new("source-sync-error", "Source Sync Failed", &body)
        .buttons(&[ModalButton::new("OK", ModalRole::Default)])
        .show(ui, &style)
    {
        Some(_) => out.push(Action::SourceSync(SourceSyncAction::Dismissed)),
        None => {}
    }
}

/// The dialog body: the source path, every blocking item and the three
/// fingerprints a content conflict compared.
fn describe(dialog: &SourceSyncDialog) -> String {
    let mut body = format!(
        "\"{}\" was changed in both the source and the editor.\n",
        dialog.source
    );
    for conflict in &dialog.conflicts {
        body.push('\n');
        body.push_str(&format!(
            "{} \"{}\" ({}):\n",
            conflict.kind, conflict.name, conflict.guid
        ));
        match &conflict.detail {
            SourceConflictDetail::Content {
                base,
                source,
                local,
            } => {
                body.push_str(&format!("  base   {}\n", short(base)));
                body.push_str(&format!("  source {}\n", short(source)));
                body.push_str(&format!("  local  {}\n", short(local)));
            }
            SourceConflictDetail::Identity(reason) => {
                body.push_str(&format!("  identity: {reason}\n"));
            }
            SourceConflictDetail::LocalMissing => {
                body.push_str("  the local asset file is missing\n");
            }
        }
    }
    if dialog.all_content {
        body.push_str(
            "\nUse Source replaces the local value. Keep Local keeps it and leaves \
             a local change to export.",
        );
    } else {
        body.push_str("\nThis conflict cannot be resolved here; close to dismiss.");
    }
    body
}

fn short(fingerprint: &str) -> &str {
    fingerprint.get(..12).unwrap_or(fingerprint)
}

#[cfg(test)]
mod tests {
    use super::*;
    use kairos_editor_core::{SourceConflict, SourceSyncState};

    fn dialog() -> SourceSyncDialog {
        SourceSyncDialog {
            source: "res/models/Ball.glb".to_owned(),
            conflicts: vec![SourceConflict {
                guid: "11111111-1111-4111-8111-111111111111".to_owned(),
                kind: "mesh".to_owned(),
                name: "Sphere".to_owned(),
                detail: SourceConflictDetail::Content {
                    base: "a".repeat(64),
                    source: "b".repeat(64),
                    local: "c".repeat(64),
                },
            }],
            all_content: true,
        }
    }

    #[test]
    fn the_body_names_the_source_the_asset_and_the_three_values() {
        let body = describe(&dialog());
        assert!(body.contains("res/models/Ball.glb"));
        assert!(body.contains("mesh \"Sphere\""));
        assert!(body.contains(&format!("base   {}", "a".repeat(12))));
        assert!(body.contains(&format!("source {}", "b".repeat(12))));
        assert!(body.contains(&format!("local  {}", "c".repeat(12))));
        assert!(body.contains("Use Source"));
    }

    #[test]
    fn an_undecidable_conflict_does_not_offer_the_two_choices() {
        let mut dialog = dialog();
        dialog.all_content = false;
        dialog.conflicts[0].detail =
            SourceConflictDetail::Identity("the source names another asset".to_owned());
        let body = describe(&dialog);
        assert!(body.contains("identity:"));
        assert!(!body.contains("Use Source replaces"));
        let _ = SourceSyncState::default();
    }
}
