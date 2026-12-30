//! The app-level Check for Updates dialog (M4, §6).
//!
//! The dialog only renders the pure update plan and records explicit conflict
//! choices. Library and project IO stays in the host; the reducer owns the
//! state machine and token checks.
//! It is drawn by the app (not owned by a panel instance), but belongs to the
//! Asset Libraries feature alongside the manager panel and its publish dialog.

use egui::{Align, Color32, Layout, RichText, Ui, vec2};
use kairos_editor_asset_library::{UpdateChoice, UpdateEntryPlan, UpdateVerdict};
use kairos_editor_core::{Action, AssetLibrariesAction, UpdateDialog};
use kairos_editor_widgets::button::{Button, ButtonAlign};
use kairos_editor_widgets::modal::{Modal, ModalChoice, ModalRole};

use crate::frame::{Frame, UiOut};

/// Draws the update dialog when one is open; otherwise draws nothing.
pub fn show(ui: &mut Ui, frame: &Frame, out: &mut UiOut) {
    // A re-import overlays this review. Preserve unresolved choices on cancel.
    if frame
        .state
        .asset_libraries
        .import_dialog
        .as_ref()
        .is_some_and(|d| matches!(d.mode, kairos_editor_asset_library::ImportMode::Reimport(_)))
    {
        return;
    }
    let Some(dialog) = frame.state.asset_libraries.update_dialog.as_ref() else {
        return;
    };
    let mut style = frame.modal_style();
    style.width = 620.0;
    let mut actions = Vec::new();
    let choice = Modal::new("asset-libraries-update", "Check for Updates", "")
        .buttons(&[])
        .show_ui(ui, &style, |ui| {
            draw_body(ui, frame, dialog, &style, &mut actions);
            draw_footer(ui, dialog, &style, &mut actions);
        });
    if matches!(choice, Some(ModalChoice::Dismissed)) {
        actions.push(AssetLibrariesAction::UpdateCancelRequested);
    }
    for action in actions {
        out.push(Action::AssetLibraries(action));
    }
}

fn draw_body(
    ui: &mut Ui,
    frame: &Frame,
    dialog: &UpdateDialog,
    style: &kairos_editor_widgets::modal::ModalStyle,
    actions: &mut Vec<AssetLibrariesAction>,
) {
    let library_name = dialog
        .plan
        .as_ref()
        .map(|plan| plan.library_name.clone())
        .or_else(|| {
            frame
                .state
                .asset_libraries
                .library(dialog.library)
                .and_then(|row| row.snapshot.as_ref())
                .map(|snapshot| snapshot.manifest.name.clone())
        })
        .unwrap_or_else(|| dialog.library.to_string());
    ui.add(
        egui::Label::new(
            RichText::new(format!("Library: {library_name}"))
                .size(style.text_size)
                .color(style.text),
        )
        .wrap(),
    );
    ui.add_space(4.0);
    if matches!(
        dialog.scope,
        kairos_editor_asset_library::UpdateScope::Asset(_)
    ) {
        status_line(
            ui,
            style,
            "Checking only the selected asset and its imported source group.",
        );
    }
    if dialog.phase.planning() {
        status_line(ui, style, "Checking imported assets for updates…");
    }
    if dialog.phase.executing() {
        status_line(ui, style, "Applying the update…");
    }
    if let Some(error) = &dialog.error {
        ui.add(
            egui::Label::new(
                RichText::new(error)
                    .size((style.text_size - 1.0).max(9.0))
                    .color(style.danger_hover),
            )
            .wrap(),
        );
        ui.add_space(4.0);
    }
    let Some(plan) = dialog.plan.as_ref() else {
        return;
    };
    for blocker in &plan.blockers {
        ui.add(
            egui::Label::new(
                RichText::new(format!("• {}", blocker.message()))
                    .size((style.text_size - 1.0).max(9.0))
                    .color(style.danger_hover),
            )
            .wrap(),
        );
    }
    if plan.entries.is_empty() && plan.blockers.is_empty() {
        status_line(
            ui,
            style,
            "No project assets carry provenance for this library.",
        );
        return;
    }

    let busy = dialog.phase.busy();
    let deferred = plan.deferred_families(&dialog.choices);
    let max_height = (ui.available_height() - 170.0).clamp(140.0, 380.0);
    egui::ScrollArea::vertical()
        .id_salt("asset-libraries-update-entries")
        .max_height(max_height)
        .auto_shrink([false, true])
        .show(ui, |ui| {
            for entry in &plan.entries {
                draw_entry(ui, dialog, entry, style, busy, actions);
                if entry
                    .origin
                    .source_base
                    .is_some_and(|family| deferred.contains(&family))
                {
                    status_line(
                        ui,
                        style,
                        "Source group on hold until all members are ready.",
                    );
                }
                ui.add_space(8.0);
            }
        });
    let summary = plan.work_summary(&dialog.choices);
    if plan.blockers.is_empty() {
        let text = if summary.is_empty() {
            String::from(
                "No update will be applied. Resolve conflicts above, or check again after the library changes.",
            )
        } else {
            let mut parts = Vec::new();
            if summary.take_library > 0 {
                parts.push(format!("{} take the library version", summary.take_library));
            }
            if summary.advance_base > 0 {
                parts.push(format!(
                    "{} keep local and advance base",
                    summary.advance_base
                ));
            }
            if summary.save_copy > 0 {
                parts.push(format!("{} save a local copy first", summary.save_copy));
            }
            if summary.clear_origin > 0 {
                parts.push(format!("{} clear origin", summary.clear_origin));
            }
            format!("Will apply: {}.", parts.join(", "))
        };
        status_line(ui, style, &text);
    }
    if plan
        .entries
        .iter()
        .any(|entry| entry.verdict == UpdateVerdict::Conflict)
    {
        ui.add(
            egui::Label::new(
                RichText::new(
                    "Conflicts without a choice are left untouched. Update only rewrites the assets listed here at their current project paths.",
                )
                .size((style.text_size - 1.0).max(9.0))
                .color(style.text.gamma_multiply(0.75)),
            )
            .wrap(),
        );
    }
}

fn draw_entry(
    ui: &mut Ui,
    dialog: &UpdateDialog,
    entry: &UpdateEntryPlan,
    style: &kairos_editor_widgets::modal::ModalStyle,
    busy: bool,
    actions: &mut Vec<AssetLibrariesAction>,
) {
    ui.horizontal(|ui| {
        ui.add(
            egui::Label::new(
                RichText::new(entry.path.as_str())
                    .size(style.text_size)
                    .color(style.text),
            )
            .truncate(),
        );
    });
    let color = verdict_color(entry.verdict, style);
    ui.add(
        egui::Label::new(
            RichText::new(verdict_label(entry.verdict))
                .size((style.text_size - 1.0).max(9.0))
                .color(color),
        )
        .wrap(),
    );
    let mut details = vec![format!(
        "base {} · local {} · library {}",
        short_digest(Some(&entry.base)),
        short_digest(entry.local.as_ref()),
        short_digest(entry.current.as_ref())
    )];
    if let Some(library_path) = &entry.library_path {
        details.push(format!("library path: {library_path}"));
    }
    if entry.verdict == UpdateVerdict::LibraryAmbiguous {
        details.push(format!(
            "conflicting paths: {}",
            entry
                .conflicting_paths
                .iter()
                .map(|path| path.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    if entry.verdict == UpdateVerdict::NeedsReimport && entry.structure_changed {
        details.push(String::from(
            "type, dependency or source-family structure changed; re-import it explicitly",
        ));
    }
    if entry.verdict == UpdateVerdict::Conflict {
        details.push(String::from(
            "local and library both changed since the recorded base",
        ));
    }
    ui.add(
        egui::Label::new(
            RichText::new(details.join(" · "))
                .size((style.text_size - 1.5).max(8.5))
                .color(style.text.gamma_multiply(0.72)),
        )
        .wrap(),
    );
    match entry.verdict {
        UpdateVerdict::NeedsReimport if entry.can_reimport() => {
            if ui.add(Button::new("Review Re-import…", &style.button_style(ModalRole::Default))
                .enabled(!busy).height(style.button.y).align(ButtonAlign::Center)
                .tooltip("Review existing paths, new dependencies and the entire source family before writing.")).clicked() {
                actions.push(AssetLibrariesAction::ReimportRequested {entry:entry.guid});
            }
        }
        UpdateVerdict::Conflict => {
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = vec2(6.0, 4.0);
                for (choice, label, tooltip) in [
                    (
                        UpdateChoice::TakeLibrary,
                        "Take Library",
                        "Replace the local asset at its current project path with the library version.",
                    ),
                    (
                        UpdateChoice::KeepLocal,
                        "Keep Local",
                        "Keep the local bytes and advance the base to the library's current digest.",
                    ),
                    (
                        UpdateChoice::SaveLocalCopy,
                        "Save Local Copy + Take Library",
                        "Save the local edit as a new-GUID local copy, then take the library version for the original GUID. Existing references keep the original GUID.",
                    ),
                ] {
                    let selected = dialog.choices.get(&entry.guid) == Some(&choice);
                    let button = ui.add(
                        Button::new(label, &style.button_style(ModalRole::Default))
                            .selected(selected)
                            .enabled(!busy)
                            .height(style.button.y)
                            .align(ButtonAlign::Center)
                            .tooltip(tooltip),
                    );
                    if button.clicked() {
                        actions.push(AssetLibrariesAction::UpdateChoiceChanged {
                            entry: entry.guid,
                            choice: Some(choice),
                        });
                    }
                }
            });
            if dialog.choices.get(&entry.guid) == Some(&UpdateChoice::SaveLocalCopy) {
                ui.add(
                    egui::Label::new(
                        RichText::new(
                            "The local copy gets a new GUID and no Library origin in the same folder; project references are not rewritten.",
                        )
                        .size((style.text_size - 1.5).max(8.5))
                        .color(style.text.gamma_multiply(0.72)),
                    )
                    .wrap(),
                );
            }
        }
        UpdateVerdict::LocalMissing if entry.can_restore() => {
            let selected = dialog.choices.get(&entry.guid) == Some(&UpdateChoice::RestoreMissing);
            let button = ui.add(
                Button::new("Restore from Library", &style.button_style(ModalRole::Default))
                    .selected(selected)
                    .enabled(!busy)
                    .height(style.button.y)
                    .align(ButtonAlign::Center)
                    .tooltip("Restore the library version at the recorded project path. An existing file will never be overwritten."),
            );
            if button.clicked() {
                actions.push(AssetLibrariesAction::UpdateChoiceChanged {
                    entry: entry.guid,
                    choice: (!selected).then_some(UpdateChoice::RestoreMissing),
                });
            }
        }
        UpdateVerdict::LocalMissing => {
            ui.label("Cannot restore safely. Check the library entry, loader, dependencies and source group.");
        }
        UpdateVerdict::LibraryMissing => {
            let selected = dialog.choices.get(&entry.guid) == Some(&UpdateChoice::ClearOrigin);
            let button = ui.add(
                Button::new("Clear Origin", &style.button_style(ModalRole::Default))
                    .selected(selected)
                    .enabled(!busy)
                    .height(style.button.y)
                    .align(ButtonAlign::Center)
                    .tooltip(
                        "Keep the project file but remove its Library provenance because this library no longer offers the GUID.",
                    ),
            );
            if button.clicked() {
                actions.push(AssetLibrariesAction::UpdateChoiceChanged {
                    entry: entry.guid,
                    choice: Some(UpdateChoice::ClearOrigin),
                });
            }
        }
        _ => {}
    }
}

fn draw_footer(
    ui: &mut Ui,
    dialog: &UpdateDialog,
    style: &kairos_editor_widgets::modal::ModalStyle,
    actions: &mut Vec<AssetLibrariesAction>,
) {
    ui.add_space(style.footer_gap);
    let width = style.width - f32::from(style.padding.left) - f32::from(style.padding.right);
    let busy = dialog.phase.busy();
    let can_apply = !busy
        && dialog
            .plan
            .as_ref()
            .is_some_and(|plan| plan.can_apply(&dialog.choices));
    let cancel_enabled = !dialog.phase.executing();
    ui.allocate_ui_with_layout(
        vec2(width, style.button.y),
        Layout::right_to_left(Align::Center),
        |ui| {
            let apply = ui.add(
                Button::new("Apply Update", &style.button_style(ModalRole::Default))
                    .enabled(can_apply)
                    .width(style.button.x.max(96.0))
                    .height(style.button.y)
                    .align(ButtonAlign::Center),
            );
            if apply.clicked() {
                actions.push(AssetLibrariesAction::UpdateApplyRequested);
            }
            ui.add_space(style.button_gap);
            let cancel = ui.add(
                Button::new("Cancel", &style.button_style(ModalRole::Default))
                    .enabled(cancel_enabled)
                    .width(style.button.x.max(74.0))
                    .height(style.button.y)
                    .align(ButtonAlign::Center),
            );
            if cancel.clicked() {
                actions.push(AssetLibrariesAction::UpdateCancelRequested);
            }
        },
    );
}

pub(crate) fn verdict_label(verdict: UpdateVerdict) -> &'static str {
    match verdict {
        UpdateVerdict::UpToDate => "Up to date",
        UpdateVerdict::FastForward => "Update available (fast-forward)",
        UpdateVerdict::LocalOnly => "Local changes only — publish to share",
        UpdateVerdict::Converged => "Both sides have the same content — advance base",
        UpdateVerdict::Conflict => "Conflict — choose what to keep",
        UpdateVerdict::LibraryMissing => "The library no longer offers this asset",
        UpdateVerdict::LibraryAmbiguous => {
            "Duplicate GUID in library — resolve the conflicting paths"
        }
        UpdateVerdict::LocalMissing => "Local asset file is missing",
        UpdateVerdict::IncomparableDigestVersion => "Digest version differs — re-import needed",
        UpdateVerdict::NeedsReimport => "Structure changed — re-import needed",
    }
}

fn verdict_color(
    verdict: UpdateVerdict,
    style: &kairos_editor_widgets::modal::ModalStyle,
) -> Color32 {
    match verdict {
        UpdateVerdict::Conflict
        | UpdateVerdict::LibraryAmbiguous
        | UpdateVerdict::NeedsReimport => style.danger_hover,
        UpdateVerdict::FastForward | UpdateVerdict::Converged => style.title,
        UpdateVerdict::UpToDate => style.text.gamma_multiply(0.65),
        _ => style.text.gamma_multiply(0.8),
    }
}

fn short_digest(digest: Option<&kairos_editor_asset_library::EntryDigest>) -> String {
    let Some(digest) = digest else {
        return String::from("—");
    };
    let text = digest.to_string();
    let hex = text.rsplit(':').next().unwrap_or(&text);
    hex.chars().take(8).collect()
}

fn status_line(ui: &mut Ui, style: &kairos_editor_widgets::modal::ModalStyle, text: &str) {
    ui.add(egui::Label::new(RichText::new(text).size(style.text_size).color(style.text)).wrap());
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frame::HostView;
    use crate::shared_style::SharedStyles;
    use kairos_editor_core::EditorState;

    struct NoHost;
    impl HostView for NoHost {}

    fn texts(state: &EditorState) -> Vec<String> {
        let ctx = egui::Context::default();
        let styles = SharedStyles::default();
        let frame = Frame::new(state, &NoHost, &styles);
        let mut out = UiOut::new();
        let mut input = egui::RawInput::default();
        input.screen_rect = Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(900.0, 700.0),
        ));
        let _ = kairos_editor_widgets::test_util::run_ui(&ctx, input.clone(), |ui| {
            show(ui, &frame, &mut out)
        });
        let output =
            kairos_editor_widgets::test_util::run_ui(&ctx, input, |ui| show(ui, &frame, &mut out));
        let mut found = Vec::new();
        fn walk(shape: &egui::Shape, out: &mut Vec<String>) {
            match shape {
                egui::Shape::Text(text) => out.push(text.galley.text().to_owned()),
                egui::Shape::Vec(shapes) => {
                    for shape in shapes {
                        walk(shape, out);
                    }
                }
                _ => {}
            }
        }
        for clipped in &output.shapes {
            walk(&clipped.shape, &mut found);
        }
        found
    }

    fn state_with_update_dialog(
        verdict: UpdateVerdict,
    ) -> (EditorState, kairos_editor_asset_library::AssetGuid) {
        use kairos_editor_asset_library::{
            AssetGuid, EntryDigest, LibraryId, LibraryOrigin, LibraryPath, LibraryRevision,
            UpdateEntryPlan, UpdatePlan,
        };
        use kairos_editor_core::{AssetLibrariesState, UpdateDialog};
        let library = LibraryId::new();
        let guid = AssetGuid::new();
        let digest = EntryDigest::v1(
            &kairos_engine::asset::project::AssetTypeId::new("material"),
            kairos_editor_asset_library::ContentDigest::Bytes([1; 32]),
            b"definition",
        );
        let origin = LibraryOrigin {
            asset: guid,
            library,
            source: guid,
            base: digest,
            revision: LibraryRevision::new("rev"),
            source_base: None,
        };
        let entry = UpdateEntryPlan {
            local_files: None,
            guid,
            asset_type: kairos_engine::asset::project::AssetTypeId::new("material"),
            path: LibraryPath::parse("res/materials/brick.mat").unwrap(),
            library_path: Some(LibraryPath::parse("materials/brick.mat").unwrap()),
            conflicting_paths: Vec::new(),
            local: Some(digest),
            current: Some(digest),
            base: digest,
            revision: LibraryRevision::new("rev"),
            origin,
            verdict,
            structure_changed: false,
            library_entry_usable: true,
            files: Vec::new(),
        };
        let mut state = EditorState::new();
        state.asset_libraries = AssetLibrariesState {
            update_dialog: Some(UpdateDialog {
                scope: Default::default(),
                phase: kairos_editor_core::asset_libraries::DialogPhase::Ready(1),
                library,
                plan: Some(UpdatePlan {
                    scope: Default::default(),
                    library,
                    library_name: String::from("Harbor Kit"),
                    revision: LibraryRevision::new("rev"),
                    entries: vec![entry],
                    blockers: Vec::new(),
                }),
                choices: Default::default(),
                error: None,
            }),
            ..Default::default()
        };
        (state, guid)
    }

    #[test]
    fn reimport_is_offered_only_for_usable_structural_updates() {
        let (mut state, _) = state_with_update_dialog(UpdateVerdict::NeedsReimport);
        assert!(texts(&state).join(" ").contains("Review Re-import"));
        state
            .asset_libraries
            .update_dialog
            .as_mut()
            .unwrap()
            .plan
            .as_mut()
            .unwrap()
            .entries[0]
            .library_entry_usable = false;
        assert!(!texts(&state).join(" ").contains("Review Re-import"));
    }

    #[test]
    fn restore_button_requires_verified_missing_value() {
        use kairos_editor_asset_library::{FileDigest, UpdateLocalFiles};
        let (mut state, _) = state_with_update_dialog(UpdateVerdict::LocalMissing);
        assert!(!texts(&state).join(" ").contains("Restore from Library"));
        let row = &mut state
            .asset_libraries
            .update_dialog
            .as_mut()
            .unwrap()
            .plan
            .as_mut()
            .unwrap()
            .entries[0];
        row.local = None;
        row.local_files = Some(UpdateLocalFiles {
            value: None,
            meta: FileDigest::from_bytes(b"meta"),
        });
        assert!(texts(&state).join(" ").contains("Restore from Library"));
    }

    #[test]
    fn duplicate_guid_lists_the_conflicting_paths_without_clear_origin() {
        let (mut state, _) = state_with_update_dialog(UpdateVerdict::LibraryAmbiguous);
        let dialog = state.asset_libraries.update_dialog.as_mut().unwrap();
        let entry = &mut dialog.plan.as_mut().unwrap().entries[0];
        entry.library_path = None;
        entry.conflicting_paths = ["a.mat", "b.mat"]
            .into_iter()
            .map(|path| kairos_editor_asset_library::LibraryPath::parse(path).unwrap())
            .collect();
        let painted = texts(&state).join(" ");
        assert!(
            painted.contains("Duplicate GUID") && painted.contains("a.mat, b.mat"),
            "{painted}"
        );
        assert!(!painted.contains("Clear Origin"));
    }

    #[test]
    fn a_conflict_offers_the_three_explicit_choices() {
        let (state, _guid) = state_with_update_dialog(UpdateVerdict::Conflict);
        let painted = texts(&state);
        for expected in [
            "Take Library",
            "Keep Local",
            "Save Local Copy + Take Library",
            "Apply Update",
            "Conflict — choose what to keep",
        ] {
            assert!(
                painted.iter().any(|text| text.contains(expected)),
                "missing {expected:?}: {painted:?}"
            );
        }
    }
}
