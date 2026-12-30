//! Selected project asset and its editor-only library provenance.
//! Draw from the origin index, shared snapshot and last explicit update check.

use egui::{Context, Ui, WidgetText};
use kairos_editor_core::{Action, AssetLibrariesAction};
use kairos_editor_widgets::ui_image;

use crate::frame::{Frame, UiOut};
use crate::panel::Panel;

/// Tab-header artwork; a runtime file under `Preferences/Textures`, not an
/// embedded asset (see `kairos_editor_widgets::ui_image`).
const TAB_ICON: &str = "Preferences/Textures/tab_icons/inspector.png";

#[derive(Default)]
pub(crate) struct InspectorPanel;

#[crate::panel(INSPECTOR = "inspector")]
impl Panel for InspectorPanel {
    fn icon(&self) -> Option<&str> {
        Some(TAB_ICON)
    }

    fn init(&mut self, ctx: &Context) {
        ui_image::preload(ctx, TAB_ICON);
    }

    fn title(&self, _frame: &Frame) -> WidgetText {
        "Inspector".into()
    }

    fn ui(&mut self, ui: &mut Ui, frame: &Frame, out: &mut UiOut) {
        let project = &frame.state.project;
        let libraries = &frame.state.asset_libraries;
        ui.heading("Inspector");
        ui.separator();
        let selection = &project.view.selection;
        if selection.len() != 1 {
            ui.weak("Select one project asset to inspect its library origin.");
            return;
        }
        let Some(path) = selection.first() else {
            return;
        };
        ui.strong(path.as_str());
        ui.add_space(8.0);
        ui.label("Asset Library");
        let Some(origin) = libraries.provenance_for_path(path.as_str()) else {
            ui.weak("No library origin");
            return;
        };
        ui.strong(&origin.library_name);
        ui.label(format!("Library ID  {}", origin.library));
        ui.label(format!("Entry GUID  {}", origin.entry));
        let Some(row) = libraries.library(origin.library) else {
            ui.weak("This library is no longer bound. The project asset is still local.");
            return;
        };
        if row.scanning {
            ui.spinner();
            ui.label("Refreshing library…");
            return;
        }
        let Some(snapshot) = row.snapshot.as_ref() else {
            ui.weak(
                row.error
                    .as_deref()
                    .unwrap_or("No snapshot available. Refresh the library."),
            );
            return;
        };
        if let Some(entry) = snapshot.entry(origin.entry) {
            ui.label(format!("Library path  {}", entry.path));
        }
        ui.label(format!("Snapshot  {}", snapshot.revision.short()));
        ui.separator();
        if let Some(error) = &row.error {
            ui.label("Refresh failed. Showing cached library data.");
            ui.weak(error);
        }
        if snapshot.is_stale() {
            ui.weak("The library index is stale. Refresh or repair it before checking.");
            return;
        }
        let active = libraries
            .update_dialog
            .as_ref()
            .is_some_and(|dialog| dialog.library == origin.library && dialog.phase.busy());
        if active {
            ui.spinner();
            ui.label("Update in progress…");
        } else if let Some(verdict) = libraries.checked_verdict(project.tree.revision(), origin) {
            ui.label("Last check");
            ui.strong(super::asset_libraries::update_dialog::verdict_label(
                verdict,
            ));
        } else {
            ui.weak("Not checked against this snapshot");
        }
        if ui
            .add_enabled(!active, egui::Button::new("Check for Updates…"))
            .clicked()
        {
            out.push(Action::AssetLibraries(
                AssetLibrariesAction::CheckAssetUpdatesRequested {
                    library: origin.library,
                    entry: origin.entry,
                },
            ));
        }
    }
}
