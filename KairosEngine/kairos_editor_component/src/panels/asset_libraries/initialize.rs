//! Preview the existing directory before allowing either new file to be created.

use super::*;
use kairos_editor_core::asset_libraries::{InitializationPlan, InitializeAction as I};

pub(super) fn show(ui: &mut Ui, frame: &Frame, out: &mut UiOut) {
    let Some(dialog) = frame.state.asset_libraries.initialization.as_ref() else {
        return;
    };
    let busy = dialog.phase.busy();
    let mut style = frame.modal_style();
    style.width = 560.;
    let mut action = None;
    let choice = Modal::new("asset-library-initialize", "Initialize as Library", "")
        .buttons(&[])
        .show_ui(ui, &style, |ui| {
            let folder = dialog
                .preview
                .as_ref()
                .map_or(&dialog.directory, |plan| &plan.directory);
            ui.label(folder.display().to_string());
            ui.weak("Add kairos.library.toml and kairos.library.index here.");
            ui.weak("Bind locally and keep existing assets and sidecars unchanged.");
            ui.add_space(6.);
            let mut name = dialog.name.clone();
            let mut content_root = dialog.content_root.clone();
            let mut field = frame.field_style();
            let font = field.text.font_id(ui.style());
            field.height = field
                .height
                .max(ui.fonts_mut(|fonts| fonts.row_height(&font)).ceil() + 8.);
            ui.add_enabled_ui(!busy, |ui| {
                for (key, label, draft) in [
                    ("name", "Library name", &mut name),
                    (
                        "root",
                        "Content folder (relative to this directory)",
                        &mut content_root,
                    ),
                ] {
                    ui.label(label);
                    let (rect, _) = ui.allocate_exact_size(
                        vec2(ui.available_width(), field.height),
                        Sense::hover(),
                    );
                    TextField::new(
                        Id::unique(("kairos.library-init", dialog.id, key)),
                        draft,
                        &field,
                    )
                    .show(ui, rect);
                }
            });
            let edited = name != dialog.name || content_root != dialog.content_root;
            if edited && !busy {
                action = Some(I::Edit { name, content_root });
            }
            ui.add_space(6.);
            if busy {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(if dialog.phase.executing() {
                        "Creating library…"
                    } else {
                        "Scanning content…"
                    });
                });
            } else if !edited {
                if let Some(error) = &dialog.error {
                    ui.colored_label(style.danger_hover, error);
                }
                if let Some(plan) = &dialog.preview {
                    preview(ui, plan, style.danger_hover);
                }
            }
            ui.add_space(style.footer_gap);
            ui.horizontal_wrapped(|ui| {
                for (label, enabled, intent) in [
                    ("Cancel", dialog.phase.can_cancel(), I::Cancel),
                    ("Preview", !busy && !edited, I::Preview),
                    (
                        "Initialize",
                        !busy
                            && !edited
                            && dialog
                                .preview
                                .as_ref()
                                .is_some_and(InitializationPlan::can_install),
                        I::Confirm,
                    ),
                ] {
                    if ui
                        .add(
                            Button::new(label, &style.button_style(ModalRole::Default))
                                .enabled(enabled)
                                .width(110.)
                                .height(style.button.y)
                                .align(ButtonAlign::Center),
                        )
                        .clicked()
                    {
                        action = Some(intent);
                    }
                }
            });
        });
    if matches!(choice, Some(ModalChoice::Dismissed)) && dialog.phase.can_cancel() {
        action = Some(I::Cancel);
    }
    if let Some(action) = action {
        out.push(Action::AssetLibraries(AssetLibrariesAction::Initialize(
            action,
        )));
    }
}

fn preview(ui: &mut Ui, plan: &InitializationPlan, danger: Color32) {
    let snapshot = &plan.snapshot;
    ui.separator();
    ui.label(format!("Library ID  {}", snapshot.manifest.id));
    ui.strong(format!(
        "Index preview · {} of {} assets importable · {} files",
        snapshot.importable_count(),
        snapshot.entries.len(),
        snapshot.files.len()
    ));
    let diagnostics = &snapshot.diagnostics;
    if !plan.can_install() {
        ui.colored_label(danger, "Resolve the scan errors and preview again.");
    } else if !diagnostics.is_empty() {
        ui.label("Unavailable entries will stay listed but cannot be imported.");
    }
    if !diagnostics.is_empty() {
        egui::ScrollArea::vertical()
            .id_salt("init-diagnostics")
            .max_height(90.)
            .show(ui, |ui| {
                for diagnostic in diagnostics {
                    ui.colored_label(danger, &diagnostic.message);
                }
            });
    }
    let height = ui.text_style_height(&egui::TextStyle::Body);
    egui::ScrollArea::vertical()
        .id_salt("init-entries")
        .max_height(140.)
        .show_rows(ui, height, snapshot.entries.len(), |ui, rows| {
            for entry in &snapshot.entries[rows] {
                let status = if entry.importable {
                    "Ready"
                } else {
                    "Unavailable"
                };
                ui.add(
                    egui::Label::new(format!("{status}   {}   {}", entry.asset_type, entry.path))
                        .truncate(),
                )
                .on_hover_text(format!("{}\n{}", entry.path, entry.guid));
            }
        });
}
