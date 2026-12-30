//! The app-level Publish to Asset Library dialog (M4, §7).
//!
//! The dialog renders the pure publish plan, target library/folder drafts and
//! closure/path mapping. Planning and writing happen in the host; the reducer
//! owns the token checks and the library snapshot replacement.
//! It is drawn by the app (not owned by a panel instance), but belongs to the
//! Asset Libraries feature alongside the manager panel and its update dialog.

use egui::{Align, Layout, RichText, Ui, vec2};
use kairos_editor_asset_library::{
    ImportDestination, LibrarySource, PublishDisposition, PublishEntryPlan, PublishOrigin,
    PublishPlan, default_publish_message,
};
use kairos_editor_core::{Action, AssetLibrariesAction, PublishDialog};
use kairos_editor_widgets::button::{Button, ButtonAlign};
use kairos_editor_widgets::modal::{Modal, ModalChoice, ModalRole};

use crate::frame::{Frame, UiOut};

/// Draws the publish dialog when one is open; otherwise draws nothing.
pub fn show(ui: &mut Ui, frame: &Frame, out: &mut UiOut) {
    let Some(dialog) = frame.state.asset_libraries.publish_dialog.as_ref() else {
        return;
    };
    let mut style = frame.modal_style();
    style.width = 640.0;
    let mut actions = Vec::new();
    let choice = Modal::new("asset-libraries-publish", "Publish to Asset Library", "")
        .buttons(&[])
        .show_ui(ui, &style, |ui| {
            draw_body(ui, frame, dialog, &style, &mut actions);
            draw_footer(ui, dialog, &style, &mut actions);
        });
    if matches!(choice, Some(ModalChoice::Dismissed)) {
        actions.push(AssetLibrariesAction::PublishCancelRequested);
    }
    for action in actions {
        out.push(Action::AssetLibraries(action));
    }
}

fn draw_body(
    ui: &mut Ui,
    frame: &Frame,
    dialog: &PublishDialog,
    style: &kairos_editor_widgets::modal::ModalStyle,
    actions: &mut Vec<AssetLibrariesAction>,
) {
    let busy = dialog.phase.busy();
    let selected = if dialog.paths.len() == 1 {
        dialog.paths[0].as_str().to_owned()
    } else {
        format!("{} selected project paths", dialog.paths.len())
    };
    ui.add(
        egui::Label::new(
            RichText::new(format!("Publishing from the project: {selected}"))
                .size(style.text_size)
                .color(style.text),
        )
        .wrap(),
    );
    ui.add_space(6.0);

    let libraries = &frame.state.asset_libraries.libraries;
    ui.horizontal(|ui| {
        ui.add(egui::Label::new(
            RichText::new("Target library")
                .size(style.text_size)
                .color(style.text),
        ));
        let current_name = dialog
            .library
            .and_then(|id| {
                libraries
                    .iter()
                    .find(|row| row.binding.id == id)
                    .map(|row| row.display_name())
            })
            .unwrap_or_else(|| String::from("Choose a library"));
        ui.add_enabled_ui(!busy, |ui| {
            egui::ComboBox::from_id_salt("asset-libraries-publish-target")
                .selected_text(current_name)
                .show_ui(ui, |ui| {
                    for row in libraries {
                        if row.snapshot.is_none() {
                            continue;
                        }
                        let mut label = row.display_name();
                        if matches!(row.binding.source, LibrarySource::Git { .. }) {
                            label.push_str(" (Git)");
                        }
                        let selected = dialog.library == Some(row.binding.id);
                        if ui.selectable_label(selected, label).clicked() && !selected {
                            actions.push(AssetLibrariesAction::PublishTargetChanged {
                                library: row.binding.id,
                            });
                        }
                    }
                });
        });
    });
    let git_target = dialog.library.is_some_and(|id| {
        libraries
            .iter()
            .find(|row| row.binding.id == id)
            .is_some_and(|row| matches!(row.binding.source, LibrarySource::Git { .. }))
    });
    if git_target {
        ui.add(
            egui::Label::new(
                RichText::new(
                    "Publishing to a Git library creates a commit and pushes it to the bound branch. The push is fast-forward only and is never forced.",
                )
                .size((style.text_size - 1.5).max(8.5))
                .color(style.text.gamma_multiply(0.72)),
            )
            .wrap(),
        );
    }
    if git_target {
        ui.horizontal(|ui| {
            ui.add(egui::Label::new(
                RichText::new("Commit message")
                    .size(style.text_size)
                    .color(style.text),
            ));
            let mut message = dialog.commit_message.clone();
            let hint = dialog
                .plan
                .as_ref()
                .map(|plan| default_publish_message(plan))
                .unwrap_or_else(|| String::from("Generated from the publish plan"));
            let response = ui.add_enabled(
                !busy,
                egui::TextEdit::singleline(&mut message)
                    .desired_width(380.0)
                    .hint_text(hint),
            );
            if response.changed() {
                actions.push(AssetLibrariesAction::PublishMessageChanged { message });
            }
        });
    }
    ui.add_space(4.0);
    ui.horizontal(|ui| {
        ui.add(egui::Label::new(
            RichText::new("Library folder")
                .size(style.text_size)
                .color(style.text),
        ));
        let mut destination = dialog.destination.clone();
        let response = ui.add_enabled(
            !busy,
            egui::TextEdit::singleline(&mut destination)
                .desired_width(240.0)
                .hint_text("content root"),
        );
        if response.changed() {
            actions.push(AssetLibrariesAction::PublishDestinationChanged { destination });
        }
        ui.add(egui::Label::new(
            RichText::new("below the library content root")
                .size((style.text_size - 1.5).max(8.5))
                .color(style.text.gamma_multiply(0.72)),
        ));
    });
    ui.add_space(4.0);
    ui.add(
        egui::Label::new(
            RichText::new(
                "The project structure below the closure's common folder is kept. Existing library entries keep their library path and are updated in place.",
            )
            .size((style.text_size - 1.5).max(8.5))
            .color(style.text.gamma_multiply(0.72)),
        )
        .wrap(),
    );
    ui.add_space(4.0);

    if dialog.phase.planning() {
        status_line(ui, style, "Building the publish preview…");
    }
    if dialog.phase.executing() {
        status_line(ui, style, "Publishing to the library…");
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
    draw_plan(ui, plan, style);
}

fn draw_plan(ui: &mut Ui, plan: &PublishPlan, style: &kairos_editor_widgets::modal::ModalStyle) {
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
    if plan.blockers.is_empty() && !plan.has_work() {
        status_line(
            ui,
            style,
            "Everything in this selection is already identical in the target library.",
        );
        return;
    }
    let destination = if plan.destination.is_root() {
        "content root"
    } else {
        plan.destination.as_str()
    };
    status_line(
        ui,
        style,
        &format!(
            "{} new · {} updated · {} unchanged · {} file(s) → {destination}",
            plan.new_count(),
            plan.update_count(),
            plan.unchanged_count(),
            plan.files.len()
        ),
    );
    let max_height = (ui.available_height() - 170.0).clamp(120.0, 320.0);
    egui::ScrollArea::vertical()
        .id_salt("asset-libraries-publish-entries")
        .max_height(max_height)
        .auto_shrink([false, true])
        .show(ui, |ui| {
            for entry in &plan.entries {
                draw_entry(ui, entry, &plan.library_name, style);
                ui.add_space(6.0);
            }
        });
    if !plan.files.is_empty() {
        ui.add_space(2.0);
        ui.add(
            egui::Label::new(
                RichText::new("Files to copy:")
                    .size((style.text_size - 1.0).max(9.0))
                    .color(style.text)
                    .strong(),
            )
            .wrap(),
        );
        let files_height = (ui.available_height() - 90.0).clamp(60.0, 140.0);
        egui::ScrollArea::vertical()
            .id_salt("asset-libraries-publish-files")
            .max_height(files_height)
            .auto_shrink([false, true])
            .show(ui, |ui| {
                for file in &plan.files {
                    ui.add(
                        egui::Label::new(
                            RichText::new(format!("{} → {}", file.project_path, file.target))
                                .size((style.text_size - 1.5).max(8.5))
                                .color(style.text.gamma_multiply(0.78)),
                        )
                        .wrap(),
                    );
                }
            });
    }
}

fn draw_entry(
    ui: &mut Ui,
    entry: &PublishEntryPlan,
    target: &str,
    style: &kairos_editor_widgets::modal::ModalStyle,
) {
    let (label, color) = match &entry.disposition {
        PublishDisposition::New => ("New", style.title),
        PublishDisposition::Update { .. } => ("Update", style.danger_hover),
        PublishDisposition::Unchanged { .. } => ("Unchanged", style.text.gamma_multiply(0.65)),
    };
    ui.horizontal(|ui| {
        ui.add(egui::Label::new(
            RichText::new(label)
                .size((style.text_size - 1.0).max(9.0))
                .color(color)
                .strong(),
        ));
        ui.add(
            egui::Label::new(
                RichText::new(format!("{} → {}", entry.project_path, entry.target_path))
                    .size(style.text_size)
                    .color(style.text),
            )
            .truncate(),
        );
    });
    let mut detail = Vec::new();
    if entry.role == kairos_editor_asset_library::ImportRole::Dependency {
        detail.push(String::from("required dependency"));
    } else if entry.role == kairos_editor_asset_library::ImportRole::SourceFamilyMember {
        detail.push(String::from("source family member"));
    }
    if entry.source_family.is_some() {
        detail.push(String::from("source family included"));
    }
    detail.push(match &entry.origin {
        PublishOrigin::Attach => format!("Track updates from {target}"),
        PublishOrigin::Advance(_) => format!("Advance baseline in {target}"),
        PublishOrigin::Preserve(None) => String::from("Keep without a library origin"),
        PublishOrigin::Preserve(Some(origin)) => {
            format!("Keep origin {} ({})", origin.library_name, origin.library)
        }
    });
    ui.add(
        egui::Label::new(
            RichText::new(detail.join(" · "))
                .size((style.text_size - 1.5).max(8.5))
                .color(style.text.gamma_multiply(0.72)),
        )
        .wrap(),
    );
}

fn draw_footer(
    ui: &mut Ui,
    dialog: &PublishDialog,
    style: &kairos_editor_widgets::modal::ModalStyle,
    actions: &mut Vec<AssetLibrariesAction>,
) {
    ui.add_space(style.footer_gap);
    let width = style.width - f32::from(style.padding.left) - f32::from(style.padding.right);
    let busy = dialog.phase.busy();
    let destination_ok = ImportDestination::parse(&dialog.destination)
        .ok()
        .is_some_and(|destination| {
            dialog
                .plan
                .as_ref()
                .is_some_and(|plan| plan.destination == destination)
        });
    let can_publish = !busy
        && destination_ok
        && dialog.library.is_some_and(|library| {
            dialog
                .plan
                .as_ref()
                .is_some_and(|plan| plan.library == library && plan.can_publish())
        });
    let can_preview = !busy && dialog.library.is_some();
    let cancel_enabled = !dialog.phase.executing();
    ui.allocate_ui_with_layout(
        vec2(width, style.button.y),
        Layout::right_to_left(Align::Center),
        |ui| {
            let publish = ui.add(
                Button::new("Publish", &style.button_style(ModalRole::Default))
                    .enabled(can_publish)
                    .width(style.button.x.max(84.0))
                    .height(style.button.y)
                    .align(ButtonAlign::Center),
            );
            if publish.clicked() {
                actions.push(AssetLibrariesAction::PublishConfirmRequested);
            }
            ui.add_space(style.button_gap);
            let review = ui.add(
                Button::new("Preview", &style.button_style(ModalRole::Default))
                    .enabled(can_preview)
                    .width(style.button.x.max(84.0))
                    .height(style.button.y)
                    .align(ButtonAlign::Center),
            );
            if review.clicked() {
                actions.push(AssetLibrariesAction::PublishPreviewRequested);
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
                actions.push(AssetLibrariesAction::PublishCancelRequested);
            }
        },
    );
}

fn status_line(ui: &mut Ui, style: &kairos_editor_widgets::modal::ModalStyle, text: &str) {
    ui.add(egui::Label::new(RichText::new(text).size(style.text_size).color(style.text)).wrap());
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frame::HostView;
    use crate::shared_style::SharedStyles;
    use kairos_editor_asset_library::{
        AssetGuid, ContentDigest, EntryDigest, ImportFileRole, ImportRole, LibraryId, LibraryPath,
        LibraryRevision, PublishDisposition, PublishEntryPlan, PublishFilePlan,
    };
    use kairos_editor_core::project::ProjectState;
    use kairos_editor_core::{
        AssetLibrariesState, EditorState, PublishDialog as CorePublishDialog,
    };
    use kairos_engine::asset::project::AssetTypeId;

    struct NoHost;
    impl HostView for NoHost {}

    fn test_state() -> EditorState {
        let library = LibraryId::new();
        let guid = AssetGuid::new();
        let digest = EntryDigest::v1(
            &AssetTypeId::new("material"),
            ContentDigest::Bytes([4; 32]),
            b"definition",
        );
        let plan = PublishPlan {
            library,
            library_name: String::from("Harbor Kit"),
            revision: LibraryRevision::new("rev"),
            destination: ImportDestination::parse("").unwrap(),
            selection: vec![guid],
            source_base: String::from("res/env"),
            entries: vec![PublishEntryPlan {
                origin: PublishOrigin::Attach,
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
        let mut state = EditorState::default();
        state.project = ProjectState::at("D:/project");
        state.asset_libraries = AssetLibrariesState {
            publish_dialog: Some(CorePublishDialog {
                phase: kairos_editor_core::asset_libraries::DialogPhase::Ready(1),
                paths: vec![
                    kairos_editor_core::project::RelPath::parse("res/env/materials/brick.mat")
                        .unwrap(),
                ],
                library: Some(library),
                destination: String::new(),
                plan: Some(plan),
                commit_message: String::new(),
                error: None,
            }),
            ..Default::default()
        };
        state
    }

    #[test]
    fn the_publish_dialog_paints_the_closure_mapping_and_actions() {
        let state = test_state();
        let ctx = egui::Context::default();
        let styles = SharedStyles::default();
        let frame = Frame::new(&state, &NoHost, &styles);
        let mut input = egui::RawInput::default();
        input.screen_rect = Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1000.0, 800.0),
        ));
        let mut out = UiOut::new();
        let _ = kairos_editor_widgets::test_util::run_ui(&ctx, input.clone(), |ui| {
            show(ui, &frame, &mut out)
        });
        let output =
            kairos_editor_widgets::test_util::run_ui(&ctx, input, |ui| show(ui, &frame, &mut out));
        let mut texts = Vec::new();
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
            walk(&clipped.shape, &mut texts);
        }
        for expected in [
            "Publish to Asset Library",
            "Target library",
            "Library folder",
            "Preview",
            "Publish",
            "Cancel",
            "New",
            "Track updates from Harbor Kit",
            "res/env/materials/brick.mat → materials/brick.mat",
        ] {
            assert!(
                texts.iter().any(|text| text.contains(expected)),
                "the publish dialog paints {expected:?}: {texts:?}"
            );
        }
    }
}
