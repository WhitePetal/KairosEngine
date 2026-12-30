//! The app-level Import Asset Package dialog.
//!
//! The dialog is drawn after the dock because a library hit can be opened from
//! either the Project panel or the Asset Libraries Browser; no panel instance
//! owns it. It follows Unity/Tuanjie's Import Unity Package flow: the first
//! panel shows the package contents as a folder tree with checkboxes, and only
//! pressing Import opens the destination folder picker. The UI never reads or
//! writes the file system; planning and execution are host work.
//! It belongs to the Asset Libraries feature alongside the manager panel and
//! its update/publish dialogs, even though the app draws it above the dock.

use std::collections::{BTreeMap, BTreeSet};

use egui::{Align, Color32, Layout, Pos2, RichText, Sense, Stroke, Ui, vec2};
use kairos_editor_asset_library::{
    AssetGuid, ImportChoice, ImportDisposition, ImportEntryPlan, ImportFileRole, ImportMode,
    ImportPlan, ImportRole,
};
use kairos_editor_core::{Action, AssetLibrariesAction, ImportDialog};
use kairos_editor_widgets::button::{Button, ButtonAlign};
use kairos_editor_widgets::modal::{Modal, ModalChoice, ModalRole};
use kairos_editor_widgets::progress::ProgressBar;
use kairos_editor_widgets::ui_image;

use crate::frame::{Frame, UiOut};
use crate::panels::ProjectStyle;

/// Draws the import dialog when one is open; otherwise draws nothing.
pub fn show(ui: &mut Ui, frame: &Frame, out: &mut UiOut) {
    let Some(dialog) = frame.state.asset_libraries.import_dialog.as_ref() else {
        return;
    };
    let mut style = frame.modal_style();
    style.width = 560.0;

    let mut actions: Vec<AssetLibrariesAction> = Vec::new();
    let title = match dialog.mode {
        ImportMode::Import => "Import Asset Package",
        ImportMode::Resolve(_) => "Review Import Changes",
        ImportMode::Reimport(_) => "Review Re-import",
    };
    let choice = Modal::new("asset-libraries-import", title, "")
        .buttons(&[])
        .show_ui(ui, &style, |ui| {
            draw_body(ui, frame, dialog, &style, &mut actions);
            draw_footer(ui, dialog, &style, &mut actions);
        });

    if matches!(choice, Some(ModalChoice::Dismissed)) {
        actions.push(AssetLibrariesAction::ImportCancelRequested);
    }
    for action in actions {
        out.push(Action::AssetLibraries(action));
    }
}

fn draw_body(
    ui: &mut Ui,
    frame: &Frame,
    dialog: &ImportDialog,
    style: &kairos_editor_widgets::modal::ModalStyle,
    actions: &mut Vec<AssetLibrariesAction>,
) {
    let library_name = frame
        .state
        .asset_libraries
        .library(dialog.library)
        .and_then(|row| row.snapshot.as_ref())
        .map(|snapshot| snapshot.manifest.name.clone())
        .or_else(|| dialog.plan.as_ref().map(|plan| plan.library_name.clone()))
        .unwrap_or_else(|| dialog.library.to_string());
    ui.add(
        egui::Label::new(
            RichText::new(format!("From library: {library_name}"))
                .size(style.text_size)
                .color(style.text),
        )
        .wrap(),
    );
    ui.add_space(4.0);
    let busy = dialog.phase.busy();
    if dialog.phase.planning() {
        status_line(ui, style, "Building the import preview…");
    }
    if dialog.phase.executing() {
        let total = dialog.progress_total;
        let done = dialog.progress_done.min(total);
        let label = if total > 0 {
            format!("Importing assets… {done} / {total} files")
        } else {
            String::from("Importing assets…")
        };
        status_line(ui, style, &label);
        let ratio = if total > 0 {
            done as f32 / total as f32
        } else {
            0.0
        };
        ui.add(
            ProgressBar::new(ratio)
                .track(style.button_fill)
                .fill(style.title)
                .height(6.0)
                .corner_radius(3),
        );
        ui.add_space(4.0);
    }
    if dialog.phase.choosing_destination() {
        status_line(ui, style, "Choose a destination folder…");
    }

    if let ImportMode::Reimport(origin) = &dialog.mode {
        let folder = if dialog.destination.is_empty() {
            "Project root"
        } else {
            &dialog.destination
        };
        ui.horizontal_wrapped(|ui| {
            if ui
                .add(
                    Button::new("Choose Folder…", &style.button_style(ModalRole::Default))
                        .enabled(!busy)
                        .height(style.button.y)
                        .align(ButtonAlign::Center),
                )
                .clicked()
            {
                actions.push(AssetLibrariesAction::ImportFolderRequested);
            }
            ui.label(format!("New files go under {folder}"));
        });
        status_line(
            ui,
            style,
            "Existing assets keep their paths and tags. All listed changes are applied together.",
        );
        egui::ScrollArea::vertical()
            .id_salt("reimport-files")
            .max_height((ui.available_height() - 90.0).clamp(120.0, 360.0))
            .show(ui, |ui| {
                if let Some(plan) = &dialog.plan {
                    ui.label(format!(
                        "Revision {} → {}",
                        origin.revision.short(),
                        plan.revision.short()
                    ));
                    for blocker in &plan.blockers {
                        ui.colored_label(style.danger_hover, blocker.message());
                    }
                    for file in &plan.files {
                        let action = if plan.overwrites.contains_key(&file.target) {
                            "Replace"
                        } else {
                            "Add"
                        };
                        ui.add(
                            egui::Label::new(format!(
                                "{action}   {} → {}",
                                file.source, file.target
                            ))
                            .wrap(),
                        );
                    }
                    for entry in plan
                        .entries
                        .iter()
                        .filter(|e| !e.disposition.copies_bytes())
                    {
                        ui.add(egui::Label::new(format!("Keep   {}", entry.target_path)).wrap());
                    }
                }
                if let Some(message) = &dialog.error {
                    ui.colored_label(style.danger_hover, message);
                }
            });
        return;
    }
    ui.add(
        egui::Label::new(
            RichText::new("Select the assets to import:")
                .size(style.text_size)
                .color(style.text),
        )
        .wrap(),
    );
    ui.add_space(6.0);

    let project_style = ProjectStyle::default();
    let mut new_guids = dialog.guids.clone();
    let mut selection_changed = false;
    let mut include_sources = dialog.include_source_families;
    let mut source_toggle_changed = false;

    // Folder expansion belongs to this dialog instance; a new import request
    // starts with every folder expanded.
    let state_id = ui.make_persistent_id("asset-libraries-import-tree-state");
    let mut tree_state = ui
        .data(|data| data.get_temp::<ImportTreeState>(state_id))
        .unwrap_or_default();
    if tree_state.request != dialog.phase.request() {
        tree_state = ImportTreeState {
            request: dialog.phase.request(),
            ..ImportTreeState::default()
        };
    }

    let max_height = (ui.available_height() - 180.0).clamp(120.0, 320.0);
    egui::ScrollArea::vertical()
        .id_salt("asset-libraries-import-preview")
        .max_height(max_height)
        .auto_shrink([false, true])
        .show(ui, |ui| {
            let Some(plan) = dialog.plan.as_ref() else {
                return;
            };
            draw_import_choices(ui, plan, busy, style, actions);
            let tree = ImportTree::from_plan(plan);
            if tree.root.is_empty() {
                ui.add(
                    egui::Label::new(
                        RichText::new("No assets are selected.")
                            .size(style.text_size)
                            .color(style.text),
                    )
                    .wrap(),
                );
                return;
            }
            let selected_color = style.text.gamma_multiply(0.8);
            draw_folder_contents(
                ui,
                frame,
                plan,
                &tree.root,
                0,
                style,
                &project_style,
                busy,
                &mut tree_state.collapsed,
                &mut new_guids,
                &mut selection_changed,
                selected_color,
            );
        });
    ui.data_mut(|data| data.insert_temp(state_id, tree_state));

    if let Some(plan) = dialog.plan.as_ref()
        && plan
            .entries
            .iter()
            .any(|entry| entry.source_family.is_some())
    {
        ui.add_space(4.0);
        ui.add_enabled(
            !busy,
            egui::Checkbox::new(&mut include_sources, "Include source files"),
        );
        if include_sources != dialog.include_source_families {
            source_toggle_changed = true;
        }
    }

    if selection_changed {
        actions.push(AssetLibrariesAction::ImportReplanRequested {
            guids: new_guids,
            include_source_families: dialog.include_source_families,
        });
    } else if source_toggle_changed {
        actions.push(AssetLibrariesAction::ImportReplanRequested {
            guids: dialog.guids.clone(),
            include_source_families: include_sources,
        });
    }

    if let Some(plan) = dialog.plan.as_ref() {
        draw_summary(ui, plan, dialog, style);
    }
    if let Some(error) = dialog.error.as_deref() {
        ui.add_space(6.0);
        ui.add(
            egui::Label::new(
                RichText::new(error)
                    .size(style.text_size)
                    .color(style.danger_hover),
            )
            .wrap(),
        );
    }
}

fn draw_import_choices(
    ui: &mut Ui,
    plan: &ImportPlan,
    busy: bool,
    style: &kairos_editor_widgets::modal::ModalStyle,
    actions: &mut Vec<AssetLibrariesAction>,
) {
    for (&entry, conflict) in &plan.conflicts {
        ui.push_id(entry, |ui| {
            let chosen = plan.choice(entry);
            ui.strong(conflict.local.path.as_str());
            if let Some(prior) = &conflict.local.origin {
                ui.label(format!(
                    "Current library {} · {}",
                    prior.library,
                    prior.revision.short()
                ));
                ui.colored_label(
                    style.danger_hover,
                    "Switching or replacing stops updates from the current library.",
                );
            } else {
                ui.label("No current library");
            }
            ui.label(format!(
                "Incoming library {} · {}",
                plan.library_name, plan.library
            ));
            ui.horizontal_wrapped(|ui| {
                for &choice in conflict.choices() {
                    let label = match choice {
                        ImportChoice::Attach => "Attach to library",
                        ImportChoice::Keep => "Keep current source",
                        ImportChoice::Switch => "Switch source",
                        ImportChoice::Replace => "Save local copy and replace",
                    };
                    let selected = chosen == Some(choice);
                    if ui
                        .add_enabled(!busy, egui::Button::new(label).selected(selected))
                        .clicked()
                    {
                        actions.push(AssetLibrariesAction::ImportChoiceRequested {
                            entry,
                            choice: (!selected).then_some(choice),
                        });
                    }
                }
            });
            if let Some(copy) = plan.local_copies.get(&entry) {
                ui.label(format!(
                    "Save original as {copy} with a new GUID and no library."
                ));
                ui.label("Existing references will use the replacement.");
            } else if chosen == Some(ImportChoice::Keep) {
                ui.label("The existing asset keeps its current update relationship.");
            } else if matches!(chosen, Some(ImportChoice::Attach | ImportChoice::Switch)) {
                ui.label("Only the library origin and baseline will change for this asset.");
            }
            ui.separator();
        });
    }
}

fn draw_summary(
    ui: &mut Ui,
    plan: &ImportPlan,
    dialog: &ImportDialog,
    style: &kairos_editor_widgets::modal::ModalStyle,
) {
    let closure_blockers: Vec<_> = plan.closure_blockers().collect();
    let destination_blockers: Vec<_> = plan.destination_blockers().collect();
    ui.add_space(6.0);
    ui.add(
        egui::Label::new(
            RichText::new(format!(
                "{} {} · {} file(s) to copy · snapshot {}",
                plan.entries.len(),
                if plan.entries.len() == 1 {
                    "asset"
                } else {
                    "assets"
                },
                plan.files.len(),
                plan.revision.short()
            ))
            .size((style.text_size - 1.0).max(9.0))
            .color(style.text.gamma_multiply(0.8)),
        )
        .wrap(),
    );
    if !closure_blockers.is_empty() {
        ui.add_space(4.0);
        egui::ScrollArea::vertical()
            .id_salt("import-blockers")
            .max_height(80.0)
            .show(ui, |ui| {
                for blocker in closure_blockers {
                    ui.add(
                        egui::Label::new(
                            RichText::new(format!("• {}", blocker.message()))
                                .size((style.text_size - 1.0).max(9.0))
                                .color(style.danger_hover),
                        )
                        .wrap(),
                    );
                }
            });
    }
    if !destination_blockers.is_empty() {
        ui.add_space(4.0);
        let destination = if dialog.destination.is_empty() {
            "the project root"
        } else {
            dialog.destination.as_str()
        };
        ui.add(
            egui::Label::new(
                RichText::new(format!(
                    "Destination \"{destination}\" has path conflicts; choose another folder after pressing Import."
                ))
                    .size((style.text_size - 1.0).max(9.0))
                    .color(style.danger_hover),
            )
            .wrap(),
        );
        for blocker in destination_blockers.into_iter().take(3) {
            ui.add(
                egui::Label::new(
                    RichText::new(format!("• {}", blocker.message()))
                        .size((style.text_size - 1.0).max(9.0))
                        .color(style.danger_hover),
                )
                .wrap(),
            );
        }
    }
    let renamed: Vec<_> = plan
        .entries
        .iter()
        .filter(|entry| {
            entry.disposition == ImportDisposition::Copy
                && plan
                    .destination
                    .join(&entry.source_path)
                    .is_ok_and(|default| default != entry.target_path)
        })
        .collect();
    if !renamed.is_empty() {
        ui.add_space(4.0);
        ui.add(
            egui::Label::new(
                RichText::new("Renamed in the project (Library source unchanged):")
                    .size((style.text_size - 1.0).max(9.0))
                    .color(style.text),
            )
            .wrap(),
        );
        for entry in renamed.into_iter().take(5) {
            ui.add(
                egui::Label::new(
                    RichText::new(format!("• {} → {}", entry.source_path, entry.target_path))
                        .size((style.text_size - 1.0).max(9.0))
                        .color(style.text.gamma_multiply(0.8)),
                )
                .wrap(),
            );
        }
    }
    if !plan.closure_is_blocked() && !plan.has_work() {
        ui.add_space(4.0);
        status_line(ui, style, "All selected assets are already in the project.");
    }
    if matches!(dialog.mode, ImportMode::Resolve(_)) {
        return;
    }
    ui.add_space(4.0);
    ui.add(
        egui::Label::new(
            RichText::new(
                "Click Import to choose a destination folder. Folders below keep their structure in the project.",
            )
                .size((style.text_size - 1.0).max(9.0))
                .color(style.text.gamma_multiply(0.75)),
        )
        .wrap(),
    );
}

fn draw_footer(
    ui: &mut Ui,
    dialog: &ImportDialog,
    style: &kairos_editor_widgets::modal::ModalStyle,
    actions: &mut Vec<AssetLibrariesAction>,
) {
    ui.add_space(style.footer_gap);
    let width = style.width - f32::from(style.padding.left) - f32::from(style.padding.right);
    let busy = dialog.phase.busy();
    let plan = dialog.plan.as_ref();
    let (label, allowed) = match dialog.mode {
        ImportMode::Import => (
            "Import",
            plan.is_some_and(ImportPlan::can_choose_destination),
        ),
        ImportMode::Reimport(_) => ("Re-import", plan.is_some_and(ImportPlan::can_import)),
        ImportMode::Resolve(_) => ("Confirm", plan.is_some_and(ImportPlan::can_import)),
    };
    if matches!(dialog.mode, ImportMode::Resolve(_)) {
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(!busy, egui::Button::new("Reset choices"))
                .clicked()
            {
                actions.push(AssetLibrariesAction::ImportReplanRequested {
                    guids: dialog.guids.clone(),
                    include_source_families: dialog.include_source_families,
                });
            }
            if let Some(plan) = plan
                && plan
                    .files
                    .iter()
                    .any(|f| !plan.overwrites.contains_key(&f.target))
            {
                if ui
                    .add_enabled(!busy, egui::Button::new("Choose Folder…"))
                    .clicked()
                {
                    actions.push(AssetLibrariesAction::ImportFolderRequested);
                }
                ui.label(format!("New files go under {}", plan.destination));
            }
        });
    }
    let import_enabled = !busy && allowed;
    let cancel_enabled = dialog.phase.can_cancel();
    ui.allocate_ui_with_layout(
        vec2(width, style.button.y),
        Layout::right_to_left(Align::Center),
        |ui| {
            let import = ui.add(
                Button::new(label, &style.button_style(ModalRole::Default))
                    .enabled(import_enabled)
                    .width(style.button.x.max(96.0))
                    .height(style.button.y)
                    .align(ButtonAlign::Center),
            );
            if import.clicked() {
                actions.push(AssetLibrariesAction::ImportConfirmRequested);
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
                actions.push(AssetLibrariesAction::ImportCancelRequested);
            }
        },
    );
}

/// The expanded/collapsed state of the folder tree for one import request.
#[derive(Clone, Default)]
struct ImportTreeState {
    request: u64,
    collapsed: BTreeSet<String>,
}

/// The plan projected into the folder hierarchy of its Library-relative paths.
struct ImportTree {
    root: ImportFolder,
}

#[derive(Default)]
struct ImportFolder {
    name: String,
    path: String,
    folders: BTreeMap<String, ImportFolder>,
    entries: Vec<usize>,
    sources: Vec<String>,
}

impl ImportTree {
    fn from_plan(plan: &ImportPlan) -> Self {
        let mut tree = Self {
            root: ImportFolder::default(),
        };
        for (index, entry) in plan.entries.iter().enumerate() {
            tree.root.insert_entry(entry.source_path.as_str(), index);
        }
        for file in &plan.files {
            if file.role == ImportFileRole::Source {
                tree.root.insert_source(file.source.as_str());
            }
        }
        tree.root.sort_sources();
        tree
    }
}

impl ImportFolder {
    fn is_empty(&self) -> bool {
        self.folders.values().all(ImportFolder::is_empty)
            && self.entries.is_empty()
            && self.sources.is_empty()
    }

    fn insert_entry(&mut self, source_path: &str, index: usize) {
        let Some(parent) = self.folder_for_parent(source_path) else {
            return;
        };
        parent.entries.push(index);
    }

    fn insert_source(&mut self, source_path: &str) {
        let path = source_path.to_owned();
        let Some(parent) = self.folder_for_parent(source_path) else {
            return;
        };
        parent.sources.push(path);
    }

    fn sort_sources(&mut self) {
        self.sources.sort();
        self.sources.dedup();
        for child in self.folders.values_mut() {
            child.sort_sources();
        }
    }

    /// Walks/creates every folder above `source_path` and returns the leaf's
    /// containing folder. `None` only for an empty path, which a validated
    /// Library path can never be.
    fn folder_for_parent(&mut self, source_path: &str) -> Option<&mut ImportFolder> {
        let mut segments: Vec<&str> = source_path
            .split('/')
            .filter(|segment| !segment.is_empty())
            .collect();
        if segments.is_empty() {
            return None;
        }
        segments.pop();
        let mut folder = self;
        for segment in segments {
            let child_path = if folder.path.is_empty() {
                segment.to_owned()
            } else {
                format!("{}/{}", folder.path, segment)
            };
            folder = folder
                .folders
                .entry(segment.to_owned())
                .or_insert_with(|| ImportFolder {
                    name: segment.to_owned(),
                    path: child_path,
                    ..ImportFolder::default()
                });
        }
        Some(folder)
    }

    fn requested_guids(&self, plan: &ImportPlan, out: &mut Vec<AssetGuid>) {
        for index in &self.entries {
            let entry = &plan.entries[*index];
            if entry.role == ImportRole::Requested && !out.contains(&entry.guid) {
                out.push(entry.guid);
            }
        }
        for child in self.folders.values() {
            child.requested_guids(plan, out);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_folder_contents(
    ui: &mut Ui,
    frame: &Frame,
    plan: &ImportPlan,
    folder: &ImportFolder,
    depth: usize,
    style: &kairos_editor_widgets::modal::ModalStyle,
    project_style: &ProjectStyle,
    busy: bool,
    collapsed: &mut BTreeSet<String>,
    new_guids: &mut Vec<AssetGuid>,
    selection_changed: &mut bool,
    muted_color: Color32,
) {
    for child in folder.folders.values() {
        draw_folder(
            ui,
            frame,
            plan,
            child,
            depth,
            style,
            project_style,
            busy,
            collapsed,
            new_guids,
            selection_changed,
            muted_color,
        );
    }

    let mut entries: Vec<usize> = folder.entries.clone();
    entries.sort_by(|left, right| {
        file_name(plan.entries[*left].source_path.as_str())
            .to_lowercase()
            .cmp(&file_name(plan.entries[*right].source_path.as_str()).to_lowercase())
            .then_with(|| {
                plan.entries[*left]
                    .source_path
                    .cmp(&plan.entries[*right].source_path)
            })
    });
    for index in entries {
        draw_entry(
            ui,
            frame,
            plan,
            index,
            depth,
            style,
            project_style,
            busy,
            new_guids,
            selection_changed,
            muted_color,
        );
    }

    for source in &folder.sources {
        draw_source_file(ui, frame, source, depth, style, project_style, muted_color);
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_folder(
    ui: &mut Ui,
    frame: &Frame,
    plan: &ImportPlan,
    folder: &ImportFolder,
    depth: usize,
    style: &kairos_editor_widgets::modal::ModalStyle,
    project_style: &ProjectStyle,
    busy: bool,
    collapsed: &mut BTreeSet<String>,
    new_guids: &mut Vec<AssetGuid>,
    selection_changed: &mut bool,
    muted_color: Color32,
) {
    let is_collapsed = collapsed.contains(&folder.path);
    let mut toggle = false;
    let mut requested = Vec::new();
    folder.requested_guids(plan, &mut requested);
    ui.horizontal(|ui| {
        ui.add_space(depth as f32 * 16.0);
        let (rect, response) = ui.allocate_exact_size(vec2(14.0, 16.0), Sense::click());
        paint_chevron(ui, rect.center(), !is_collapsed, muted_color);
        if response.clicked() {
            toggle = true;
        }
        if !folder.path.is_empty() {
            response.on_hover_text(&folder.path);
        }
        paint_folder_icon(ui, frame, project_style);
        let mut checked = true;
        let enabled = !requested.is_empty() && !busy;
        let response = ui.add_enabled(
            enabled,
            egui::Checkbox::new(
                &mut checked,
                RichText::new(folder.name.as_str())
                    .size(style.text_size)
                    .color(style.text),
            ),
        );
        let label = if requested.is_empty() {
            format!("{} (included with the closure)", folder.path)
        } else {
            format!(
                "{}\nSelecting this folder toggles its requested asset(s).",
                folder.path
            )
        };
        let response = response.on_hover_text(label);
        if response.changed() && enabled {
            new_guids.retain(|guid| !requested.contains(guid));
            *selection_changed = true;
        }
    });
    if toggle {
        if is_collapsed {
            collapsed.remove(&folder.path);
        } else {
            collapsed.insert(folder.path.clone());
        }
    }
    if collapsed.contains(&folder.path) {
        return;
    }
    draw_folder_contents(
        ui,
        frame,
        plan,
        folder,
        depth + 1,
        style,
        project_style,
        busy,
        collapsed,
        new_guids,
        selection_changed,
        muted_color,
    );
}

#[allow(clippy::too_many_arguments)]
fn draw_entry(
    ui: &mut Ui,
    frame: &Frame,
    plan: &ImportPlan,
    index: usize,
    depth: usize,
    style: &kairos_editor_widgets::modal::ModalStyle,
    project_style: &ProjectStyle,
    busy: bool,
    new_guids: &mut Vec<AssetGuid>,
    selection_changed: &mut bool,
    muted_color: Color32,
) {
    let entry: &ImportEntryPlan = &plan.entries[index];
    let requested = entry.role == ImportRole::Requested;
    let name = file_name(entry.source_path.as_str());
    ui.horizontal(|ui| {
        ui.add_space(depth as f32 * 16.0 + 14.0);
        paint_entry_icon(ui, frame, project_style, entry.source_path.as_str());
        let mut checked = true;
        let enabled = requested && !busy;
        let response = ui.add_enabled(
            enabled,
            egui::Checkbox::new(
                &mut checked,
                RichText::new(name).size(style.text_size).color(style.text),
            ),
        );
        let tooltip = format!(
            "Source: {}\nDestination: {}",
            entry.source_path, entry.target_path
        );
        let response = response.on_hover_text(tooltip);
        if response.changed() && requested {
            new_guids.retain(|guid| *guid != entry.guid);
            *selection_changed = true;
        }
        if let Some(tag) = entry_tag(entry) {
            ui.add(egui::Label::new(
                RichText::new(tag)
                    .size((style.text_size - 1.0).max(9.0))
                    .color(muted_color),
            ));
        }
    });
}

fn draw_source_file(
    ui: &mut Ui,
    frame: &Frame,
    source: &str,
    depth: usize,
    style: &kairos_editor_widgets::modal::ModalStyle,
    project_style: &ProjectStyle,
    muted_color: Color32,
) {
    let name = file_name(source);
    ui.horizontal(|ui| {
        ui.add_space(depth as f32 * 16.0 + 14.0);
        paint_entry_icon(ui, frame, project_style, source);
        let mut checked = true;
        ui.add_enabled(
            false,
            egui::Checkbox::new(
                &mut checked,
                RichText::new(name).size(style.text_size).color(style.text),
            ),
        );
        ui.add(egui::Label::new(
            RichText::new("source")
                .size((style.text_size - 1.0).max(9.0))
                .color(muted_color),
        ));
    });
}

fn file_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

fn paint_chevron(ui: &mut Ui, center: Pos2, expanded: bool, color: Color32) {
    let stroke = Stroke::new(1.3, color);
    let size = 4.0;
    if expanded {
        ui.painter().line_segment(
            [
                center + vec2(-size, -size * 0.5),
                center + vec2(0.0, size * 0.5),
            ],
            stroke,
        );
        ui.painter().line_segment(
            [
                center + vec2(0.0, size * 0.5),
                center + vec2(size, -size * 0.5),
            ],
            stroke,
        );
    } else {
        ui.painter().line_segment(
            [
                center + vec2(-size * 0.5, -size),
                center + vec2(size * 0.5, 0.0),
            ],
            stroke,
        );
        ui.painter().line_segment(
            [
                center + vec2(size * 0.5, 0.0),
                center + vec2(-size * 0.5, size),
            ],
            stroke,
        );
    }
}

fn paint_folder_icon(ui: &mut Ui, frame: &Frame, style: &ProjectStyle) {
    let _ = frame;
    let (rect, _) = ui.allocate_exact_size(vec2(16.0, 16.0), Sense::hover());
    ui_image::paint(ui, rect, &style.icons.folder, Color32::WHITE);
}

fn paint_entry_icon(ui: &mut Ui, frame: &Frame, style: &ProjectStyle, path: &str) {
    let name = file_name(path);
    let icon = frame
        .state
        .project
        .file_types
        .lookup(name)
        .filter(|kind| !kind.icon.is_empty())
        .map(|kind| format!("{}/{}", style.type_icon_root, kind.icon))
        .unwrap_or_else(|| style.icons.file.clone());
    let (rect, _) = ui.allocate_exact_size(vec2(16.0, 16.0), Sense::hover());
    ui_image::paint(ui, rect, &icon, Color32::WHITE);
}

fn status_line(ui: &mut Ui, style: &kairos_editor_widgets::modal::ModalStyle, text: &str) {
    ui.add(egui::Label::new(RichText::new(text).size(style.text_size).color(style.text)).wrap());
}

fn entry_tag(entry: &ImportEntryPlan) -> Option<&'static str> {
    if entry.role == ImportRole::Dependency {
        Some("required dependency")
    } else if entry.role == ImportRole::SourceFamilyMember {
        Some("source family")
    } else if entry.disposition == ImportDisposition::AlreadyPresent {
        Some("already present")
    } else if entry.disposition == ImportDisposition::AlreadyPresentFromLibrary {
        Some("already imported")
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frame::HostView;
    use crate::shared_style::SharedStyles;
    use egui::{Context, Event, FullOutput, Modifiers, PointerButton, Pos2, RawInput, Rect};
    use kairos_editor_asset_library::{
        AssetGuid, ContentDigest, EntryDigest, ImportBlocker, ImportDestination, ImportEntryPlan,
        LibraryId, LibraryRevision,
    };
    use kairos_editor_core::project::ProjectState;
    use kairos_editor_core::{AssetLibrariesState, EditorState, ImportDialog as CoreImportDialog};
    use kairos_engine::asset::project::AssetTypeId;

    struct NoHost;
    impl HostView for NoHost {}

    fn test_plan() -> ImportPlan {
        let library = LibraryId::new();
        let guid = AssetGuid::new();
        let shader_guid = AssetGuid::new();
        ImportPlan {
            mode: Default::default(),
            conflicts: Default::default(),
            local_copies: Default::default(),
            overwrites: Default::default(),
            library,
            library_name: String::from("Harbor Kit"),
            revision: LibraryRevision::new("0123456789abcdef"),
            selection: vec![guid],
            destination: ImportDestination::parse("res").unwrap(),
            include_source_families: true,
            entries: vec![
                ImportEntryPlan {
                    guid,
                    asset_type: AssetTypeId::new("material"),
                    source_path: kairos_editor_asset_library::LibraryPath::parse(
                        "materials/brick.mat",
                    )
                    .unwrap(),
                    target_path: kairos_editor_asset_library::LibraryPath::parse(
                        "res/materials/brick.mat",
                    )
                    .unwrap(),
                    digest: EntryDigest::v1(
                        &AssetTypeId::new("material"),
                        ContentDigest::Bytes([1; 32]),
                        b"definition",
                    ),
                    role: ImportRole::Requested,
                    disposition: ImportDisposition::Copy,
                    source_family: None,
                },
                ImportEntryPlan {
                    guid: shader_guid,
                    asset_type: AssetTypeId::new("shader"),
                    source_path: kairos_editor_asset_library::LibraryPath::parse(
                        "shaders/light.wgsl",
                    )
                    .unwrap(),
                    target_path: kairos_editor_asset_library::LibraryPath::parse(
                        "res/shaders/light.wgsl",
                    )
                    .unwrap(),
                    digest: EntryDigest::v1(
                        &AssetTypeId::new("shader"),
                        ContentDigest::Bytes([2; 32]),
                        b"shader-definition",
                    ),
                    role: ImportRole::Dependency,
                    disposition: ImportDisposition::Copy,
                    source_family: None,
                },
            ],
            files: Vec::new(),
            origins: Vec::new(),
            provenance_changed: true,
            blockers: Vec::new(),
        }
    }

    struct DialogHarness {
        ctx: Context,
        state: EditorState,
        shared_styles: SharedStyles,
        out: UiOut,
        time: f64,
    }

    impl DialogHarness {
        fn new() -> Self {
            let mut state = EditorState::default();
            state.project = ProjectState::at("D:/project");
            state.asset_libraries = AssetLibrariesState::default();
            let plan = test_plan();
            state.asset_libraries.import_dialog = Some(CoreImportDialog {
                mode: Default::default(),
                phase: kairos_editor_core::asset_libraries::DialogPhase::Ready(1),
                library: plan.library,
                guids: plan.selection.clone(),
                destination: plan.destination.as_str().to_owned(),
                include_source_families: true,
                plan: Some(plan),
                progress_done: 0,
                progress_total: 0,
                error: None,
            });
            let mut harness = Self {
                ctx: Context::default(),
                state,
                shared_styles: SharedStyles::default(),
                out: UiOut::new(),
                time: 10.0,
            };
            let _ = harness.frame_output(Vec::new());
            harness
        }

        fn frame_output(&mut self, events: Vec<Event>) -> FullOutput {
            self.time += 0.016;
            let mut input = RawInput::default();
            input.screen_rect = Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(900.0, 700.0)));
            input.time = Some(self.time);
            input.events = events;
            let Self {
                ctx,
                state,
                shared_styles,
                out,
                ..
            } = self;
            let frame = Frame::new(state, &NoHost, shared_styles);
            kairos_editor_widgets::test_util::run_ui(&ctx, input, |ui| show(ui, &frame, out))
        }

        fn texts(&mut self) -> Vec<String> {
            let output = self.frame_output(Vec::new());
            painted_texts(&output)
        }

        fn click_text(&mut self, label: &str) -> Vec<Action> {
            let output = self.frame_output(Vec::new());
            let rect = text_rects(&output)
                .into_iter()
                .find(|(text, _)| text == label)
                .unwrap_or_else(|| panic!("{label:?} is not painted"))
                .1;
            let pos = rect.center();
            let press = vec![
                Event::PointerMoved(pos),
                Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed: true,
                    modifiers: Modifiers::NONE,
                },
            ];
            let release = vec![Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed: false,
                modifiers: Modifiers::NONE,
            }];
            let _ = self.frame_output(press);
            let _ = self.frame_output(release);
            self.out.take()
        }
    }

    fn painted_texts(output: &FullOutput) -> Vec<String> {
        text_rects(output)
            .into_iter()
            .map(|(text, _)| text)
            .collect()
    }

    fn text_rects(output: &FullOutput) -> Vec<(String, Rect)> {
        fn walk(shape: &egui::Shape, out: &mut Vec<(String, Rect)>) {
            match shape {
                egui::Shape::Text(text) => out.push((
                    text.galley.text().to_owned(),
                    Rect::from_min_size(text.pos, text.galley.size()),
                )),
                egui::Shape::Vec(shapes) => shapes.iter().for_each(|shape| walk(shape, out)),
                _ => {}
            }
        }
        let mut out = Vec::new();
        for clipped in &output.shapes {
            walk(&clipped.shape, &mut out);
        }
        out
    }

    #[test]
    fn switching_sources_shows_both_libraries_and_requests_only_a_preview() {
        use kairos_editor_asset_library::{
            IndexState, LibraryEntry, LibraryManifest, LibraryOrigin, LibraryPath, LibrarySnapshot,
            ProjectAssetFacts, ProjectImportFacts, SnapshotData, plan_import,
        };
        let mut harness = DialogHarness::new();
        let dialog = harness
            .state
            .asset_libraries
            .import_dialog
            .as_mut()
            .unwrap();
        let first = dialog.plan.as_ref().unwrap().entries[0].clone();
        let entry = first.guid;
        let old = LibraryId::new();
        let snapshot = LibrarySnapshot::new(SnapshotData {
            resolved_icon: None,
            manifest: LibraryManifest {
                format_version: 1,
                id: dialog.library,
                name: "Harbor Kit".into(),
                icon: None,
                description: None,
                authors: vec![],
                license: None,
                content_root: LibraryPath::parse("assets").unwrap(),
            },
            revision: LibraryRevision::new("next"),
            entries: vec![LibraryEntry {
                guid: entry,
                asset_type: first.asset_type.clone(),
                path: first.source_path,
                digest: Some(first.digest),
                dependencies: vec![],
                source_family: None,
                importable: true,
            }],
            source_families: vec![],
            files: vec![],
            directories: vec![],
            diagnostics: vec![],
            index_state: IndexState::Fresh,
        });
        let facts = ProjectImportFacts {
            assets: vec![ProjectAssetFacts {
                guid: entry,
                asset_type: first.asset_type,
                path: first.target_path,
                digest: Some(first.digest),
                origin: Some(LibraryOrigin {
                    asset: entry,
                    source: entry,
                    library: old,
                    base: first.digest,
                    source_base: None,
                    revision: LibraryRevision::new("old"),
                }),
            }],
            ..Default::default()
        };
        dialog.plan = Some(plan_import(
            &snapshot,
            &[entry],
            &ImportDestination::parse("res").unwrap(),
            true,
            &facts,
        ));
        let texts = harness.texts().join(" ");
        for text in [
            old.to_string(),
            snapshot.manifest.id.to_string(),
            "stops updates".into(),
            "Keep current source".into(),
            "Switch source".into(),
        ] {
            assert!(texts.contains(&text), "{texts}");
        }
        let actions = harness.click_text("Switch source");
        let [
            Action::AssetLibraries(AssetLibrariesAction::ImportChoiceRequested {
                entry: guid,
                choice: Some(ImportChoice::Switch),
            }),
        ] = actions.as_slice()
        else {
            panic!("{actions:?}")
        };
        assert_eq!(*guid, entry);
    }

    #[test]
    fn the_import_panel_shows_a_folder_tree_and_import_opens_the_destination_step() {
        let mut harness = DialogHarness::new();
        let texts = harness.texts();
        for expected in [
            "Import Asset Package",
            "From library: Harbor Kit",
            "Select the assets to import:",
            "materials",
            "brick.mat",
            "shaders",
            "light.wgsl",
            "required dependency",
            "2 assets · 0 file(s) to copy",
            "Click Import to choose a destination folder",
            "Cancel",
            "Import",
        ] {
            assert!(
                texts.iter().any(|text| text.contains(expected)),
                "the dialog paints {expected:?}: {texts:?}"
            );
        }
        assert!(
            !texts
                .iter()
                .any(|text| text.contains("materials/brick.mat")),
            "the asset list is a folder tree, not flat full paths: {texts:?}"
        );
        assert!(
            !texts
                .iter()
                .any(|text| text.contains("Destination (project-relative")),
            "the destination is chosen only after Import: {texts:?}"
        );
        let actions = harness.click_text("Import");
        assert_eq!(
            actions,
            vec![Action::AssetLibraries(
                AssetLibrariesAction::ImportConfirmRequested
            )]
        );

        let mut harness = DialogHarness::new();
        let actions = harness.click_text("Cancel");
        assert_eq!(
            actions,
            vec![Action::AssetLibraries(
                AssetLibrariesAction::ImportCancelRequested
            )]
        );
    }

    #[test]
    fn reimport_shows_each_destination_and_separates_folder_selection_from_confirmation() {
        use kairos_editor_asset_library::{FileDigest, ImportFilePlan, LibraryOrigin};
        let mut harness = DialogHarness::new();
        let dialog = harness
            .state
            .asset_libraries
            .import_dialog
            .as_mut()
            .unwrap();
        let plan = dialog.plan.as_mut().unwrap();
        let first = &plan.entries[0];
        dialog.mode = ImportMode::Reimport(Box::new(LibraryOrigin {
            asset: first.guid,
            library: plan.library,
            source: first.guid,
            base: first.digest,
            revision: LibraryRevision::new("old"),
            source_base: None,
        }));
        plan.mode = dialog.mode.clone();
        plan.overwrites
            .insert(first.target_path.clone(), FileDigest::from_bytes(b"old"));
        for e in &plan.entries {
            plan.files.push(ImportFilePlan {
                source: e.source_path.clone(),
                target: e.target_path.clone(),
                digest: FileDigest::from_bytes(b"new"),
                role: ImportFileRole::Asset,
                entry: Some(e.guid),
                family: None,
            });
        }
        let _ = harness.texts();
        let text = harness.texts().join(" ");
        for expected in [
            "Review Re-import",
            "Replace",
            "Add",
            "res/materials/brick.mat",
            "res/shaders/light.wgsl",
        ] {
            assert!(text.contains(expected), "{text:?}");
        }
        assert!(!text.contains("Select the assets"));
        assert_eq!(
            harness.click_text("Choose Folder…"),
            [Action::AssetLibraries(
                AssetLibrariesAction::ImportFolderRequested
            )]
        );
        assert_eq!(
            harness.click_text("Re-import"),
            [Action::AssetLibraries(
                AssetLibrariesAction::ImportConfirmRequested
            )]
        );
    }

    #[test]
    fn unchecking_a_selected_asset_requests_a_fresh_preview() {
        let mut harness = DialogHarness::new();
        let actions = harness.click_text("brick.mat");
        assert_eq!(
            actions,
            vec![Action::AssetLibraries(
                AssetLibrariesAction::ImportReplanRequested {
                    guids: Vec::new(),
                    include_source_families: true,
                }
            )]
        );
    }

    #[test]
    fn a_folder_checkbox_toggles_only_its_requested_assets_and_leaves_dependencies() {
        let mut harness = DialogHarness::new();
        let actions = harness.click_text("materials");
        assert_eq!(
            actions,
            vec![Action::AssetLibraries(
                AssetLibrariesAction::ImportReplanRequested {
                    guids: Vec::new(),
                    include_source_families: true,
                }
            )]
        );

        let mut harness = DialogHarness::new();
        let actions = harness.click_text("shaders");
        assert!(
            actions.is_empty(),
            "a folder holding only required dependencies cannot be unchecked: {actions:?}"
        );
    }

    #[test]
    fn a_blocked_plan_disables_import() {
        let mut harness = DialogHarness::new();
        harness
            .state
            .asset_libraries
            .import_dialog
            .as_mut()
            .unwrap()
            .plan
            .as_mut()
            .unwrap()
            .blockers
            .push(ImportBlocker::StaleSnapshot);
        let texts = harness.texts();
        assert!(
            texts
                .iter()
                .any(|text| text.contains("library index is stale")),
            "the dialog lists the blocker: {texts:?}"
        );
        let actions = harness.click_text("Import");
        assert!(
            actions.is_empty(),
            "a blocked plan cannot open the destination step: {actions:?}"
        );
    }

    #[test]
    fn importing_paints_a_file_progress_bar() {
        let mut harness = DialogHarness::new();
        let dialog = harness
            .state
            .asset_libraries
            .import_dialog
            .as_mut()
            .unwrap();
        dialog.phase =
            kairos_editor_core::asset_libraries::DialogPhase::Executing(dialog.phase.request());
        dialog.progress_done = 2;
        dialog.progress_total = 5;
        let texts = harness.texts();
        assert!(
            texts
                .iter()
                .any(|text| text.contains("Importing assets… 2 / 5 files")),
            "the in-flight import reports fetched file progress: {texts:?}"
        );
        let actions = harness.click_text("Import");
        assert!(actions.is_empty(), "Import is disabled while in flight");
    }

    #[test]
    fn a_plan_renamed_in_the_project_previews_the_new_target_names() {
        let mut harness = DialogHarness::new();
        let plan = harness
            .state
            .asset_libraries
            .import_dialog
            .as_mut()
            .unwrap()
            .plan
            .as_mut()
            .unwrap();
        plan.entries[0].target_path =
            kairos_editor_asset_library::LibraryPath::parse("res/materials/brick 1.mat").unwrap();
        let texts = harness.texts();
        for expected in [
            "Renamed in the project (Library source unchanged):",
            "materials/brick.mat → res/materials/brick 1.mat",
            "Import",
        ] {
            assert!(
                texts.iter().any(|text| text.contains(expected)),
                "the plan paints {expected:?}: {texts:?}"
            );
        }
    }
}
