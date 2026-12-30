use super::*;
use kairos_editor_core::AssetLibrariesAction;

pub(super) fn show(ui: &mut Ui, frame: &Frame, out: &mut UiOut, path: &RelPath) {
    let project = &frame.state.project;
    let libraries = &frame.state.asset_libraries;
    let Some(origin) = libraries.provenance_for_path(path.as_str()) else {
        return;
    };
    let mut rows = information::Rows::new(frame);
    rows.value(ui, "Library", &origin.library_name, false);
    rows.value(ui, "Library ID", &origin.library.to_string(), true);
    rows.value(ui, "Entry GUID", &origin.entry.to_string(), true);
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
        rows.value(ui, "Library path", &entry.path.to_string(), true);
    }
    rows.value(
        ui,
        "Snapshot",
        &snapshot.revision.short().to_string(),
        false,
    );
    ui.add_space(5.);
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
        rows.value(
            ui,
            "Last check",
            crate::panels::asset_libraries::update_dialog::verdict_label(verdict),
            false,
        );
    } else {
        ui.weak("Not checked against this snapshot");
    }
    ui.add_space(4.);
    let field = frame.field_style();
    let style = field.menu_button_style(field.menu_button_edge);
    if ui
        .add_enabled(
            !active,
            Button::new("Check for Updates…", &style).height(22.),
        )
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
