//! Asset Libraries manager: one selectable list of the libraries bound to this
//! project, the detail of the selected library, and (for a local snapshot) its
//! embedded ProjectPanel-shaped content browser.
//!
//! The panel is a view over `EditorState::asset_libraries`; it never touches a
//! library file. The list is one column on purpose (like Blender's Asset
//! Libraries preferences): every bound library is a row, the `+` and `−` cells
//! are the connected pair hanging under the list's right edge (the shared List
//! widget's footer), and the area under the list always describes the selected
//! library. The browser (see `browser.rs`) replaces the former read-only Entries
//! text list: it browses `content_root` and requests local create/delete
//! operations; the panel itself still never touches the file system. Binding an
//! existing local folder or creating a new local library both go through the
//! host. Refresh asks the host for a rescan, Remove deletes only the binding
//! declaration — never library content — and the browser's own create/delete
//! actions go through separate Asset Libraries effects.
//!
//! A row only labels its source (`Local` / `Git`); the detail pane's Binding
//! row names the scope: `This machine` (`Library/asset_libraries.toml`) or
//! `Project shared` (`kairos.libraries.toml`). Git bindings can appear (the
//! binding files are shared) but their source is not enabled yet (M5); the row
//! and the detail pane show why.
//!
//! # View state
//!
//! Selection, the neighbour to select after a removal, the Create Local Library
//! dialog and the read/acknowledge state of the error alert are panel view
//! state. They are not in core: closing the tab deliberately forgets them. A
//! selection whose LibraryId disappears falls back to the same position in the
//! new list (or the last row when the list shrank). Errors are shown in that
//! modal alert instead of as warning lines on the panel; acknowledgement lasts
//! only while the same error remains, so a recurrence announces itself again.
//!
//! # What is reusable
//!
//! Buttons, the field box in the creation dialog, its modal frame and the menu
//! are the editor's shared widgets and skins; the panel only owns its list and
//! detail frame (`style.rs`). The hand-painted list row is private because no
//! other manager uses this exact row yet.

mod browser;
mod style;

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use egui::{
    Align, Color32, CornerRadius, Id, Key, Layout, Margin, Rect, Response, Sense, Stroke, Ui,
    WidgetText, pos2, vec2,
};
use kairos_editor_asset_library::{BindingScope, LibraryId, LibrarySource};
use kairos_editor_core::project::FileName;
use kairos_editor_core::{Action, AssetLibrariesAction, AssetLibrariesState, LibraryBindingState};
use kairos_editor_widgets::button::{Button, ButtonAlign};
use kairos_editor_widgets::color::ColorExt;
use kairos_editor_widgets::divider::Divider;
use kairos_editor_widgets::field::{ListChromeStyle, TextField};
use kairos_editor_widgets::menu;
use kairos_editor_widgets::modal::{Modal, ModalButton, ModalChoice, ModalRole};
use kairos_editor_widgets::style::StyleFile;
use kairos_editor_widgets::ui_image;

use crate::frame::{Frame, UiOut};
use crate::panel::Panel;
use crate::panels::project::style::ProjectStyle;

use self::browser::LibraryBrowser;
use self::style::AssetLibrariesPanelStyle;

/// Stable id of the − cell in the list header.
fn remove_button_id() -> Id {
    Id::unique("kairos.asset-libraries.remove")
}

/// Stable id of one library's row: tests click the real row through it.
fn row_id(library: LibraryId) -> Id {
    Id::unique(("kairos.asset-libraries.row", library))
}

/// Stable id of one library's Refresh button.
fn refresh_button_id(library: LibraryId) -> Id {
    Id::unique(("kairos.asset-libraries.refresh", library))
}

/// Stable id of one library's index-repair button.
fn repair_index_button_id(library: LibraryId) -> Id {
    Id::unique(("kairos.asset-libraries.repair-index", library))
}

/// Stable id of the name field in the Create Local Library dialog.
fn create_name_id() -> Id {
    Id::unique("kairos.asset-libraries.create.name")
}

/// The dialog's two buttons, in the shared modal's left-to-right order.
const CREATE_LOCAL_BUTTONS: [ModalButton<'static>; 2] = [
    ModalButton::new("Cancel", ModalRole::Default),
    ModalButton::new("Create", ModalRole::Default),
];

/// The single acknowledgement button of the Asset Libraries error alert.
const ERROR_BUTTONS: [ModalButton<'static>; 1] = [ModalButton::new("OK", ModalRole::Default)];

/// A stale checked-in index gets the repair action first: Enter performs the
/// repair, while the ordinary acknowledgement remains available to its right.
const REPAIR_INDEX_BUTTONS: [ModalButton<'static>; 2] = [
    ModalButton::new("Repair Index", ModalRole::Default),
    ModalButton::new("OK", ModalRole::Default),
];

/// One error currently present in the Asset Libraries slice, normalized for
/// the modal alert. `key` identifies the issue while it remains active: it is
/// what lets a dismissed dialog stay dismissed until the error goes away and
/// later comes back.
struct AssetLibraryError {
    key: String,
    message: String,
    /// The local library whose checked-in index this error is about, when the
    /// alert can offer a one-click repair.
    repair_index: Option<LibraryId>,
}

/// Everything the panel's read-only draw pass asks the app to do afterwards.
///
/// The popup and the modal run their closures while the panel is borrowed, so
/// they only record a command here; the one apply step turns it into an
/// [`Action`] or a view-state change after the draw pass.
#[derive(Default)]
struct Commands {
    select: Option<LibraryId>,
    add_local: bool,
    create_local: bool,
    refresh: Option<LibraryId>,
    repair_index: Option<LibraryId>,
    remove: Option<LibraryId>,
}

/// The open Create Local Library dialog. All of it is disposable panel state.
#[derive(Default)]
struct CreateLocalDialog {
    name: String,
    /// Set when the form was submitted empty (or when focus should return to
    /// the name field after fixing it).
    error: Option<String>,
    /// The name field takes keyboard focus on the first frame it is shown.
    focus: bool,
}

/// The manager panel.
pub struct AssetLibrariesPanel {
    style: AssetLibrariesPanelStyle,
    /// The embedded ProjectPanel-shaped browser for the selected library.
    browser: LibraryBrowser,
    /// The same skin files as the Project panel, reused for the embedded
    /// browser so both trees/grids really look and measure the same.
    project_style: ProjectStyle,
    /// The selected library, kept by identity so a rescan cannot lose it.
    selected: Option<LibraryId>,
    /// Where the selected row sat, so a removal can pick its neighbour.
    selected_index: usize,
    /// The LibraryIds the previous pass saw. An id that appears on a later
    /// pass is a completed Add/Create and becomes the selection, so the new
    /// library's detail is immediately visible.
    known: Vec<LibraryId>,
    /// The Create Local Library dialog, while one is open.
    create_local: Option<CreateLocalDialog>,
    /// Errors the user has already acknowledged while they are still active.
    /// Keys whose error disappeared are dropped on the next pass, so the same
    /// failure announces itself again after a retry.
    acknowledged_errors: HashSet<String>,
}

impl Default for AssetLibrariesPanel {
    fn default() -> Self {
        Self {
            style: AssetLibrariesPanelStyle::default(),
            browser: LibraryBrowser::default(),
            project_style: ProjectStyle::default(),
            selected: None,
            selected_index: 0,
            known: Vec::new(),
            create_local: None,
            acknowledged_errors: HashSet::new(),
        }
    }
}

#[crate::panel(ASSET_LIBRARIES = "asset-libraries", skin = AssetLibrariesPanelStyle)]
impl Panel for AssetLibrariesPanel {
    fn title(&self, _frame: &Frame) -> WidgetText {
        "Asset Libraries".into()
    }

    fn init(&mut self, ctx: &egui::Context) {
        match StyleFile::<AssetLibrariesPanelStyle>::load_or_default() {
            Ok(file) => {
                self.style = if ctx.theme() == egui::Theme::Light {
                    file.light
                } else {
                    file.dark
                };
            }
            Err(error) => {
                kairos_log::warn!(target: "kairos_editor", "asset libraries style: {error}");
            }
        }
        // The embedded browser draws with the Project panel's own skin: one
        // source for row metrics, icons, search field and content grid.
        match StyleFile::<ProjectStyle>::load_or_default() {
            Ok(file) => {
                self.project_style = if ctx.theme() == egui::Theme::Light {
                    file.light
                } else {
                    file.dark
                };
            }
            Err(error) => {
                kairos_log::warn!(target: "kairos_editor", "project style: {error}");
            }
        }
    }

    fn ui(&mut self, ui: &mut Ui, frame: &Frame, out: &mut UiOut) {
        let style = self.style.clone();
        let state = &frame.state.asset_libraries;
        self.sync_selection(&state.libraries);
        let selected = self.selected;
        let mut commands = Commands::default();

        // The dock paints a body colour behind every tab; a floating window uses
        // the panel's own. Painting it here keeps both cases identical.
        ui.painter().rect_filled(
            ui.max_rect(),
            CornerRadius::ZERO,
            style.background.to_egui(),
        );
        // Chrome text is not a text editor selection surface.
        ui.style_mut().interaction.selectable_labels = false;

        egui::Frame::NONE
            .inner_margin(Margin::same(style.padding.round() as i8))
            .show(ui, |ui| {
                ui.label(style.title().strong().rich("Asset Libraries"));
                ui.add_space(2.0);
                ui.add(
                    egui::Label::new(style.secondary().rich(
                        "Libraries bound to this project. A binding adds no files to the project.",
                    ))
                    .wrap(),
                );
                ui.add_space(style.section_gap);

                list_section(ui, &style, frame, state, selected, &mut commands);

                if let Some(library) = selected
                    && let Some(row) = state.library(library)
                {
                    ui.add_space(style.section_gap);
                    ui.add(
                        Divider::horizontal()
                            .thickness(1.0)
                            .color(style.divider.to_egui()),
                    );
                    ui.add_space(style.section_gap);
                    detail_section(
                        ui,
                        &style,
                        &self.project_style,
                        frame,
                        row,
                        &mut self.browser,
                        &mut commands,
                        out,
                    );
                }
            });

        self.apply_commands(state, commands, out);

        if self.create_local.is_some() {
            self.create_local_dialog(ui, frame, out);
        }

        // Draw last so the alert sits above the panel and the Create dialog:
        // an operation failure ends the form, and an older unacknowledged
        // error must not leave the rest of the manager clickable behind it.
        self.error_dialog(ui, frame, out);
    }

    /// The list and the detail pane scroll inside the panel: the list is the
    /// section list, the detail pane is its own scroll area. A second outer
    /// scroll area would let the page disappear behind the list.
    fn scroll_bars(&self) -> [bool; 2] {
        [false, false]
    }
}

impl AssetLibrariesPanel {
    /// Keep the selection pointing at a live library without ever inventing one
    /// from nothing. A missing id falls back to its old index (the next row, or
    /// the last row when the list shrank).
    fn sync_selection(&mut self, libraries: &[LibraryBindingState]) {
        let added = libraries
            .iter()
            .map(|row| row.binding.id)
            .filter(|id| !self.known.contains(id))
            .collect::<Vec<_>>();
        self.known = libraries.iter().map(|row| row.binding.id).collect();

        // An Add/Create completion adds a new id to the list. Select it (the
        // last new one, which is where completed adds are appended) once there
        // is already a selection; with an empty list the normal fallback below
        // selects the first library, which is that new one.
        if self.selected.is_some()
            && let Some(added) = added.last()
            && let Some(index) = libraries.iter().position(|row| row.binding.id == *added)
        {
            self.selected = Some(*added);
            self.selected_index = index;
            return;
        }

        if let Some(selected) = self.selected
            && let Some(index) = libraries.iter().position(|row| row.binding.id == selected)
        {
            self.selected_index = index;
            return;
        }
        if libraries.is_empty() {
            self.selected = None;
            self.selected_index = 0;
        } else {
            let index = self.selected_index.min(libraries.len() - 1);
            self.selected = Some(libraries[index].binding.id);
            self.selected_index = index;
        }
    }

    /// Turn the commands recorded by this pass's popup/modal closures into
    /// actions and view-state changes. Runs once, after every closure is done.
    fn apply_commands(&mut self, state: &AssetLibrariesState, commands: Commands, out: &mut UiOut) {
        if let Some(library) = commands.select {
            self.selected = Some(library);
            self.selected_index = state
                .libraries
                .iter()
                .position(|row| row.binding.id == library)
                .unwrap_or(self.selected_index);
        }
        if commands.add_local {
            out.push(Action::AssetLibraries(
                AssetLibrariesAction::AddLocalFolderRequested,
            ));
        }
        if commands.create_local {
            self.create_local = Some(CreateLocalDialog {
                focus: true,
                ..CreateLocalDialog::default()
            });
        }
        if let Some(library) = commands.refresh {
            out.push(Action::AssetLibraries(
                AssetLibrariesAction::RefreshRequested { library },
            ));
        }
        if let Some(library) = commands.repair_index {
            out.push(Action::AssetLibraries(
                AssetLibrariesAction::RepairIndexRequested { library },
            ));
        }
        if let Some(library) = commands.remove {
            out.push(Action::AssetLibraries(
                AssetLibrariesAction::RemoveRequested { library },
            ));
        }
    }

    /// Show every active Asset Libraries error in one modal alert.
    ///
    /// Dismissing acknowledges all the errors on screen. They stay
    /// acknowledged for as long as the same issues remain in the slice; once an
    /// issue clears (a successful retry, a rescan, a repaired binding file),
    /// its acknowledgement is forgotten so the same failure announces itself
    /// again if it comes back.
    fn error_dialog(&mut self, ui: &mut Ui, frame: &Frame, out: &mut UiOut) {
        let notices = asset_library_errors(&frame.state.asset_libraries);
        let active = notices
            .iter()
            .map(|notice| notice.key.as_str())
            .collect::<HashSet<_>>();
        self.acknowledged_errors
            .retain(|key| active.contains(key.as_str()));

        let pending = notices
            .iter()
            .filter(|notice| !self.acknowledged_errors.contains(&notice.key))
            .collect::<Vec<_>>();
        if pending.is_empty() {
            return;
        }

        let title = if pending.len() == 1 {
            "Asset Libraries Error"
        } else {
            "Asset Libraries Errors"
        };
        let mut body = if pending.len() == 1 {
            pending[0].message.clone()
        } else {
            pending
                .iter()
                .map(|notice| format!("• {}", notice.message))
                .collect::<Vec<_>>()
                .join("\n\n")
        };
        let repair_libraries = pending
            .iter()
            .filter_map(|notice| notice.repair_index)
            .collect::<Vec<_>>();
        if !repair_libraries.is_empty() {
            body.push_str(
                "\n\nRepair Index rebuilds kairos.library.index from the current .meta records \
                 and files, then rescans the library. It changes the library source for every \
                 project bound to it.",
            );
        }
        let modal_style = frame.modal_style();
        let buttons: &[ModalButton<'static>] = if repair_libraries.is_empty() {
            &ERROR_BUTTONS
        } else {
            &REPAIR_INDEX_BUTTONS
        };
        let choice = Modal::new("asset-libraries-error", title, &body)
            .buttons(buttons)
            .show(ui, &modal_style);
        if let Some(choice) = choice {
            if !repair_libraries.is_empty() && choice == ModalChoice::Button(0) {
                for library in repair_libraries {
                    out.push(Action::AssetLibraries(
                        AssetLibrariesAction::RepairIndexRequested { library },
                    ));
                }
            }
            self.acknowledged_errors
                .extend(pending.into_iter().map(|notice| notice.key.clone()));
        }
    }

    /// Draw the Create Local Library dialog and hand its name to the host.
    ///
    /// The host opens the folder picker after the dialog is accepted. Cancel,
    /// Escape and the title close circle all dismiss it without an action; the
    /// text typed but not submitted is as disposable as the rest of the view
    /// state.
    fn create_local_dialog(&mut self, ui: &mut Ui, frame: &Frame, out: &mut UiOut) {
        let Some(mut dialog) = self.create_local.take() else {
            return;
        };
        let style = self.style.clone();
        let modal_style = frame.modal_style();
        let mut field_style = frame.field_style();
        // egui paints a text caret `row_height + 3 px` tall. The shared 18 px
        // field leaves no room for that caret once the font is installed, so
        // this standalone dialog field gets the measured row plus breathing
        // room; its text stays vertically centred by TextField.
        let name_font = field_style.text.font_id(ui.style());
        let name_row_height = ui.fonts_mut(|fonts| fonts.row_height(&name_font));
        field_style.height = field_style.height.max(name_row_height.ceil() + 8.0);
        let name_id = create_name_id();
        let had_focus = ui.memory(|memory| memory.has_focus(name_id));
        let enter_pressed = ui.input(|input| input.key_pressed(Key::Enter));
        let mut submit = false;

        let choice = Modal::new("asset-libraries-create-local", "Create Local Library", "")
            .buttons(&CREATE_LOCAL_BUTTONS)
            .show_ui(ui, &modal_style, |ui| {
                ui.add(
                    egui::Label::new(style.body().rich(
                        "Create a new Asset Library in a folder of its own. The library gets a \
                         manifest, a fresh index and res/ and scripts/ folders; it is bound to \
                         this project on this machine.",
                    ))
                    .wrap(),
                );
                ui.add_space(10.0);
                ui.label(style.secondary().strong().rich("Name"));
                ui.add_space(3.0);
                if dialog.focus {
                    ui.memory_mut(|memory| memory.request_focus(name_id));
                }
                let (rect, _) = ui.allocate_exact_size(
                    vec2(ui.available_width(), field_style.height),
                    Sense::hover(),
                );
                let field = TextField::new(name_id, &mut dialog.name, &field_style).show(ui, rect);
                if field.response.has_focus() {
                    dialog.focus = false;
                }
                ui.add_space(4.0);
                if let Some(error) = &dialog.error {
                    warning_line(ui, &style, error);
                    ui.add_space(3.0);
                }
                ui.add(
                    egui::Label::new(style.secondary().rich(
                        "After Create, choose where to put it. A new folder named after the \
                         library will be created there.",
                    ))
                    .wrap(),
                );

                // Enter in the name field is the dialog's default action. The
                // shared modal's Enter rule presses the first non-danger button
                // (Cancel here), so consume the key before its button row sees
                // it; focus elsewhere keeps the modal's usual Escape/Enter rule.
                if enter_pressed && (had_focus || field.response.has_focus()) {
                    ui.input_mut(|input| input.consume_key(egui::Modifiers::NONE, Key::Enter));
                    submit = true;
                }
            });

        match choice {
            Some(ModalChoice::Button(1)) => submit = true,
            Some(_) => return,
            None => {}
        }

        if submit {
            let name = dialog.name.trim().to_owned();
            if let Err(error) = FileName::parse(&name) {
                dialog.error = Some(error.message());
                dialog.focus = true;
                self.create_local = Some(dialog);
            } else {
                out.push(Action::AssetLibraries(
                    AssetLibrariesAction::CreateLocalLibraryRequested { name },
                ));
            }
        } else {
            self.create_local = Some(dialog);
        }
    }
}

/// Every error currently present in the Asset Libraries slice, in a stable
/// order: binding-file problems, the slice-level operation notice, failed or
/// outdated scans, and stale checked-in indexes. Each one carries an identity
/// so the alert can be acknowledged without hiding a later occurrence.
fn asset_library_errors(state: &AssetLibrariesState) -> Vec<AssetLibraryError> {
    let mut errors = Vec::new();

    for problem in &state.problems {
        errors.push(AssetLibraryError {
            key: format!("binding:{problem}"),
            message: problem.clone(),
            repair_index: None,
        });
    }
    if let Some(notice) = &state.notice {
        errors.push(AssetLibraryError {
            key: format!("notice:{notice}"),
            message: notice.clone(),
            repair_index: None,
        });
    }
    for row in &state.libraries {
        let name = row.display_name();
        if let Some(message) = &row.error {
            let prefix = if row.snapshot.is_some() {
                "Not updated"
            } else {
                "Scan failed"
            };
            errors.push(AssetLibraryError {
                key: format!("scan:{}:{}:{message}", row.binding.id, row.generation),
                message: format!("{name}: {prefix}: {message}"),
                repair_index: None,
            });
        }
        if let Some(snapshot) = &row.snapshot
            && snapshot.is_stale()
        {
            errors.push(AssetLibraryError {
                key: format!("stale:{}:{}", row.binding.id, snapshot.revision.short()),
                message: format!(
                    "{name}: The checked-in index is stale; importability is disabled."
                ),
                repair_index: Some(row.binding.id),
            });
        }
    }

    errors
}

/// The immediate validation line of the Create Local Library form. Operation
/// failures and scan errors are raised in the modal error alert instead.
fn warning_line(ui: &mut Ui, style: &AssetLibrariesPanelStyle, message: &str) {
    let text = style
        .body()
        .color(style.warning.to_egui())
        .rich(format!("⚠ {message}"));
    ui.add(egui::Label::new(text).wrap());
}

/// The list section: a "Libraries" heading, the list, and the add/remove pair
/// hanging flush under its bottom-right corner, exactly like the shared List
/// widget. The list keeps a minimum height even with one row, so its spare
/// capacity reads as a place more libraries can go.
fn list_section(
    ui: &mut Ui,
    style: &AssetLibrariesPanelStyle,
    frame: &Frame,
    state: &AssetLibrariesState,
    selected: Option<LibraryId>,
    commands: &mut Commands,
) {
    let libraries = &state.libraries;

    ui.label(style.body().strong().rich("Libraries"));
    ui.add_space(4.0);

    let cap = (ui.available_height() * style.list_max_fraction)
        .min(style.list_max_height)
        .max(style.list_min_height);
    let viewport = (libraries.len() as f32 * style.row_height + 2.0)
        .max(style.list_min_height)
        .min(cap);
    let list_width = ui.available_width();
    let field_style = frame.field_style();
    let menu_style = field_style.menu.clone();
    let chrome = frame.list_style().tokens(&field_style);
    let project_root = &frame.state.project.root;
    let remove_enabled = selected.is_some_and(|id| {
        libraries
            .iter()
            .any(|row| row.binding.id == id && !row.scanning)
    });

    ui.scope(|ui| {
        // The add/remove cells hang directly under the list's bottom edge:
        // no page-level item gap may separate the two pieces.
        ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
        ui.allocate_ui_with_layout(
            vec2(list_width, viewport),
            Layout::top_down(Align::Min),
            |ui| {
                ui.set_min_width(list_width);
                ui.set_max_width(list_width);
                list_frame(style).show(ui, |ui| {
                    ui.set_min_height(viewport - 2.0);
                    if libraries.is_empty() {
                        ui.add_space(22.0);
                        ui.vertical_centered(|ui| {
                            ui.label(
                                style
                                    .body()
                                    .strong()
                                    .rich("No Asset Libraries in this project."),
                            );
                            ui.add_space(4.0);
                            ui.add(
                                egui::Label::new(style.secondary().rich(
                                    "Use + to add an existing library, or create a new one.",
                                ))
                                .wrap(),
                            );
                        });
                    } else {
                        egui::ScrollArea::vertical()
                            .id_salt("kairos.asset-libraries.list")
                            .max_height(viewport - 2.0)
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                for row in libraries {
                                    let selected_here = Some(row.binding.id) == selected;
                                    let response =
                                        library_row(ui, style, row, selected_here, project_root);
                                    if response.clicked() {
                                        commands.select = Some(row.binding.id);
                                    }
                                }
                            });
                    }
                });
            },
        );
        list_controls(
            ui,
            &chrome,
            &menu_style,
            list_width,
            selected,
            remove_enabled,
            commands,
        );
    });
}

/// The shared List widget's add/remove pair: two adjacent 24 px cells in a
/// single outline, hanging outside the list at its bottom-right corner. `+`
/// opens the add menu; `−` removes the selected binding and greys out when
/// there is nothing to remove.
fn list_controls(
    ui: &mut Ui,
    chrome: &ListChromeStyle,
    menu_style: &menu::MenuStyle,
    list_width: f32,
    selected: Option<LibraryId>,
    remove_enabled: bool,
    commands: &mut Commands,
) {
    let (row, _) =
        ui.allocate_exact_size(vec2(list_width, chrome.button_height + 2.0), Sense::hover());
    let group_width = chrome.button_cell * 2.0;
    let group = Rect::from_min_size(
        pos2(row.right() - 2.0 - group_width, row.top()),
        vec2(group_width, chrome.button_height),
    );
    let add_rect = Rect::from_min_size(group.min, vec2(chrome.button_cell, group.height()));
    let remove_rect = Rect::from_min_size(
        pos2(group.left() + chrome.button_cell, group.top()),
        vec2(chrome.button_cell, group.height()),
    );

    let _ = menu::menu_button_at_with(
        ui,
        menu_style,
        "asset-libraries-add",
        add_rect,
        |ui, id, rect, open| {
            let response = ui.interact(rect, id, Sense::click());
            let fill = if open || response.hovered() || response.is_pointer_button_down_on() {
                chrome.button_hover
            } else {
                chrome.button_fill
            };
            ui.painter().rect_filled(rect, CornerRadius::ZERO, fill);
            paint_list_control_glyph(ui, rect, chrome, "+", true);
            response.widget_info(|| {
                egui::WidgetInfo::selected(egui::Role::Button, true, open, "Add Asset Library")
            });
            response.on_hover_text("Add Asset Library")
        },
        |ui| {
            if menu::menu_item(ui, "Add Local Library…").clicked() {
                commands.add_local = true;
            }
            menu::menu_separator(ui);
            if menu::menu_item(ui, "Create Local Library…").clicked() {
                commands.create_local = true;
            }
        },
    );

    let remove = ui
        .scope(|ui| {
            if !remove_enabled {
                ui.disable();
            }
            let response = ui.interact(remove_rect, remove_button_id(), Sense::click());
            let fill = if remove_enabled && response.hovered() {
                chrome.button_hover
            } else {
                chrome.button_fill
            };
            ui.painter()
                .rect_filled(remove_rect, CornerRadius::ZERO, fill);
            paint_list_control_glyph(ui, remove_rect, chrome, "−", remove_enabled);
            response.widget_info(|| {
                egui::WidgetInfo::labeled(
                    egui::Role::Button,
                    remove_enabled,
                    "Remove selected Asset Library",
                )
            });
            response
        })
        .inner;
    if remove.clicked() {
        commands.remove = selected;
    }

    // One outline around both cells and one divider between them, the same
    // square shared-chrome treatment as ListField's footer.
    let stroke = Stroke::new(chrome.button_border_width.max(1.0), chrome.button_border);
    ui.painter()
        .rect_stroke(group, CornerRadius::ZERO, stroke, egui::StrokeKind::Inside);
    ui.painter().line_segment(
        [
            pos2(group.center().x, group.top() + 1.0),
            pos2(group.center().x, group.bottom() - 1.0),
        ],
        Stroke::new(1.0, chrome.button_border),
    );
}

/// One add/remove glyph centred in its cell. The disabled colour is the same
/// 45% dim the shared List widget applies.
fn paint_list_control_glyph(
    ui: &Ui,
    rect: Rect,
    chrome: &ListChromeStyle,
    glyph: &str,
    enabled: bool,
) {
    let ink = if enabled {
        chrome.button_text
    } else {
        chrome.button_text.gamma_multiply(0.45)
    };
    let font = chrome.field.text.font_id(ui.style());
    ui.painter()
        .text(rect.center(), egui::Align2::CENTER_CENTER, glyph, font, ink);
}

/// The list's dark inset frame (same shape as the Preferences page list).
fn list_frame(style: &AssetLibrariesPanelStyle) -> egui::Frame {
    egui::Frame::NONE
        .fill(style.list_background.to_egui())
        .stroke(Stroke::new(
            style.list_border_width,
            style.list_border.to_egui(),
        ))
        .corner_radius(CornerRadius::same(style.list_radius))
        .inner_margin(Margin::same(1))
}

/// One selectable library row: library icon and name at the left, source
/// (plus a warning glyph when the last scan failed or the index is stale) at
/// the right.
fn library_row(
    ui: &mut Ui,
    style: &AssetLibrariesPanelStyle,
    row: &LibraryBindingState,
    selected: bool,
    project_root: &Path,
) -> Response {
    let (rect, _) =
        ui.allocate_exact_size(vec2(ui.available_width(), style.row_height), Sense::hover());
    let response = ui.interact(rect, row_id(row.binding.id), Sense::click());
    let painter = ui.painter();

    if selected {
        painter.rect_filled(
            rect,
            CornerRadius::same(style.list_radius),
            style.row_selected.to_egui(),
        );
        painter.rect_filled(
            Rect::from_min_size(rect.min, vec2(style.accent_width, rect.height())),
            CornerRadius::ZERO,
            style.accent.to_egui(),
        );
    } else if response.hovered() {
        painter.rect_filled(
            rect,
            CornerRadius::same(style.list_radius),
            style.row_hover.to_egui(),
        );
    }

    let icon_rect = Rect::from_min_size(
        pos2(
            rect.left() + style.row_inset,
            rect.center().y - style.icon_size * 0.5,
        ),
        vec2(style.icon_size, style.icon_size),
    );
    paint_library_icon(ui, icon_rect, style, row, project_root);

    let (meta, warning) = row_meta(row);
    let meta_style = if warning {
        style.secondary().color(style.warning.to_egui())
    } else {
        style.secondary()
    };
    let meta_galley = meta_style.layout(ui, &meta);
    let meta_left = rect.right() - style.row_inset - meta_galley.size().x;
    let meta_top = rect.center().y - meta_galley.size().y * 0.5;
    painter.galley(
        pos2(meta_left, meta_top),
        meta_galley,
        meta_style.text_color(),
    );

    let name_style = if selected {
        style.body().strong().color(style.title_text.to_egui())
    } else {
        style.body().strong()
    };
    let name = row.display_name();
    let name_galley = name_style.layout(ui, &name);
    let text_left = icon_rect.right() + style.icon_gap;
    let name_clip = Rect::from_min_max(
        pos2(text_left, rect.top()),
        pos2((meta_left - 8.0).max(text_left), rect.bottom()),
    );
    let name_top = rect.center().y - name_galley.size().y * 0.5;
    ui.painter()
        .with_clip_rect(name_clip.intersect(ui.clip_rect()))
        .galley(
            pos2(text_left, name_top),
            name_galley,
            name_style.text_color(),
        );

    response
}

/// The icon of a local library inside its configured file, if one is set and
/// the file still resolves inside the library root. A missing file, a broken
/// symlink or another library source falls back to the editor icon at the
/// call site.
fn library_icon_path(row: &LibraryBindingState, project_root: &Path) -> Option<PathBuf> {
    let icon = row.snapshot.as_ref()?.manifest.icon.as_ref()?;
    let LibrarySource::Local { path } = &row.binding.source else {
        return None;
    };
    let library_root = if path.is_absolute() {
        path.clone()
    } else {
        project_root.join(path)
    };
    let root = std::fs::canonicalize(library_root).ok()?;
    let icon = std::fs::canonicalize(root.join(icon.as_path())).ok()?;
    (icon.is_file() && icon.starts_with(&root)).then_some(icon)
}

/// Paint a library's configured icon, or the engine icon when there is no
/// usable configuration. Painting is delegated to the same runtime image
/// loader as every other editor icon; an image that has not finished decoding
/// simply paints nothing until its next frame.
fn paint_library_icon(
    ui: &Ui,
    rect: Rect,
    style: &AssetLibrariesPanelStyle,
    row: &LibraryBindingState,
    project_root: &Path,
) {
    let configured = library_icon_path(row, project_root);
    let path = configured
        .as_deref()
        .and_then(Path::to_str)
        .unwrap_or(style.default_icon.as_str());
    ui_image::paint(ui, rect, path, Color32::WHITE);
}

/// What a list row says to the right of the name, and whether to draw it in
/// the warning colour.
fn row_meta(row: &LibraryBindingState) -> (String, bool) {
    let mut text = source_label(&row.binding.source).to_owned();
    if row.scanning {
        text.push_str(" · Scanning…");
    }
    let warning = row.error.is_some()
        || row
            .snapshot
            .as_ref()
            .is_some_and(|snapshot| snapshot.is_stale());
    if warning {
        text.insert_str(0, "⚠ ");
    }
    (text, warning)
}

/// The detail pane for the selected library.
#[allow(clippy::too_many_arguments)]
fn detail_section(
    ui: &mut Ui,
    style: &AssetLibrariesPanelStyle,
    project_style: &ProjectStyle,
    frame: &Frame,
    row: &LibraryBindingState,
    browser: &mut LibraryBrowser,
    commands: &mut Commands,
    out: &mut UiOut,
) {
    let project_root = frame.state.project.root.as_path();
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = style.icon_gap;
        let (icon_rect, _) =
            ui.allocate_exact_size(vec2(style.icon_size, style.icon_size), Sense::hover());
        paint_library_icon(ui, icon_rect, style, row, project_root);
        ui.label(style.title().strong().rich(row.display_name()));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let refresh = ui.add(
                Button::new("Refresh", &style.button_style())
                    .id(refresh_button_id(row.binding.id))
                    .enabled(!row.scanning)
                    .height(style.button_height)
                    .align(ButtonAlign::Center),
            );
            if refresh.clicked() {
                commands.refresh = Some(row.binding.id);
            }
            if row
                .snapshot
                .as_ref()
                .is_some_and(|snapshot| snapshot.is_stale())
            {
                let repair = ui.add(
                    Button::new("Repair Index", &style.button_style())
                        .id(repair_index_button_id(row.binding.id))
                        .enabled(!row.scanning)
                        .height(style.button_height)
                        .align(ButtonAlign::Center),
                );
                if repair.clicked() {
                    commands.repair_index = Some(row.binding.id);
                }
            }
        });
    });
    ui.add_space(style.section_gap);

    if let Some(snapshot) = &row.snapshot {
        let entries = snapshot.entries.len();
        let diagnostics = snapshot.diagnostics.len();
        ui.add(
            egui::Label::new(style.secondary().rich(format!(
                "{} · {entries} {} · {} importable · {diagnostics} {}",
                source_label(&row.binding.source),
                if entries == 1 { "entry" } else { "entries" },
                snapshot.importable_count(),
                if diagnostics == 1 {
                    "diagnostic"
                } else {
                    "diagnostics"
                }
            )))
            .wrap(),
        );
        ui.add_space(style.detail_row_gap);
        egui::CollapsingHeader::new(style.body().strong().rich("Library details"))
            .id_salt(("kairos.asset-libraries.details", row.binding.id))
            .show(ui, |ui| {
                // Details are optional; keep a very large diagnostic list from
                // pushing the browser (and its own scroll areas) out entirely.
                egui::ScrollArea::vertical()
                    .id_salt(("kairos.asset-libraries.details.body", row.binding.id))
                    .max_height(180.0)
                    .auto_shrink([false, true])
                    .show(ui, |ui| detail_fields(ui, style, row));
            });
    } else {
        detail_fields(ui, style, row);
    }

    ui.add_space(style.detail_row_gap);
    if row.scanning {
        let message = if row.snapshot.is_some() {
            "Refreshing the library metadata… (showing the last successful snapshot)"
        } else {
            "Scanning the library metadata…"
        };
        ui.add(egui::Label::new(style.secondary().rich(message)).wrap());
    }
    if row.snapshot.is_none() && !row.scanning && row.error.is_none() {
        ui.add(egui::Label::new(style.secondary().rich("No snapshot has been read yet.")).wrap());
    }

    if row.snapshot.is_some() && matches!(row.binding.source, LibrarySource::Local { .. }) {
        ui.add_space(style.section_gap);
        browser.show(ui, frame, row, project_style, style, out);
    }
}

/// The metadata the manager showed before the embedded browser took the
/// remaining height: description, identity/source records, revision, and the
/// snapshot's diagnostics (but no longer the per-entry text list).
fn detail_fields(ui: &mut Ui, style: &AssetLibrariesPanelStyle, row: &LibraryBindingState) {
    if let Some(description) = row
        .snapshot
        .as_ref()
        .and_then(|snapshot| snapshot.manifest.description.as_deref())
    {
        detail_row(ui, style, "Description", description);
    }
    match &row.binding.source {
        LibrarySource::Local { path } => {
            detail_row(ui, style, "Source", path.display().to_string());
        }
        LibrarySource::Git { url, reference } => {
            let reference = reference
                .as_deref()
                .map(|reference| format!(" @ {reference}"))
                .unwrap_or_default();
            detail_row(ui, style, "Source", format!("{url}{reference}"));
        }
    }
    detail_row(ui, style, "Library ID", row.binding.id.to_string());
    detail_row(
        ui,
        style,
        "Binding",
        format!("{} · {}", scope_label(row.scope), row.scope.file()),
    );
    if let Some(snapshot) = &row.snapshot {
        detail_row(ui, style, "Revision", snapshot.revision.short().to_string());
        let entries = snapshot.entries.len();
        let diagnostics = snapshot.diagnostics.len();
        detail_row(
            ui,
            style,
            "Snapshot",
            format!(
                "{entries} {} · {} importable · {diagnostics} {}",
                if entries == 1 { "entry" } else { "entries" },
                snapshot.importable_count(),
                if diagnostics == 1 {
                    "diagnostic"
                } else {
                    "diagnostics"
                }
            ),
        );
        if !snapshot.diagnostics.is_empty() {
            egui::CollapsingHeader::new(
                style
                    .body()
                    .strong()
                    .rich(format!("Diagnostics ({})", snapshot.diagnostics.len())),
            )
            .id_salt(("kairos.asset-libraries.diagnostics", row.binding.id))
            .show(ui, |ui| {
                for diagnostic in &snapshot.diagnostics {
                    ui.add(
                        egui::Label::new(style.secondary().rich(format!(
                            "[{}] {}",
                            diagnostic.kind.as_str(),
                            diagnostic.message
                        )))
                        .wrap(),
                    );
                }
            });
        }
    }
}

/// One key/value line in the detail pane: a fixed-width label column and a
/// wrapped value column.
fn detail_row(
    ui: &mut Ui,
    style: &AssetLibrariesPanelStyle,
    label: &str,
    value: impl Into<String>,
) {
    let value = value.into();
    ui.horizontal_top(|ui| {
        ui.allocate_ui_with_layout(
            vec2(style.detail_label_width, 0.0),
            Layout::left_to_right(Align::Min),
            |ui| {
                // allocate_ui_with_layout shrinks to the used width; pin the
                // column so every value starts on the same x.
                ui.set_min_width(style.detail_label_width);
                ui.add(egui::Label::new(style.secondary().rich(label)));
            },
        );
        ui.add(egui::Label::new(style.body().rich(value)).wrap());
    });
    ui.add_space(style.detail_row_gap);
}

fn source_label(source: &LibrarySource) -> &'static str {
    match source {
        LibrarySource::Local { .. } => "Local",
        LibrarySource::Git { .. } => "Git",
    }
}

fn scope_label(scope: BindingScope) -> &'static str {
    match scope {
        BindingScope::Shared => "Project shared",
        BindingScope::Local => "This machine",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frame::HostView;
    use crate::panels::project::browser_shell::BrowserLayout;
    use crate::panels::project::browser_zoom::zoom_slider_rect;
    use crate::panels::project::toolbar;
    use crate::shared_style::SharedStyles;
    use egui::{Context, Event, Modifiers, PointerButton, Pos2, RawInput, vec2};
    use kairos_editor_asset_library::{
        BindingScope, DiagnosticKind, FileDigest, IndexState, LibraryBinding, LibraryDiagnostic,
        LibraryFile, LibraryId, LibraryManifest, LibraryPath, LibraryRevision, LibrarySnapshot,
        LibrarySource,
    };
    use kairos_editor_core::project::{CONTENT_ICON_DEFAULT, CreateKind, FileName, RelPath};
    use kairos_editor_core::{EditorState, LibraryBindingState, reduce};
    use kairos_editor_widgets::style::Style;

    struct NoHost;
    impl HostView for NoHost {}

    fn snapshot(id: LibraryId, name: &str) -> LibrarySnapshot {
        LibrarySnapshot {
            manifest: LibraryManifest {
                format_version: 1,
                id,
                name: name.into(),
                icon: None,
                description: None,
                content_root: LibraryPath::parse("assets").unwrap(),
                authors: vec![],
                license: None,
            },
            revision: LibraryRevision::new("0123456789abcdef"),
            entries: vec![],
            source_families: vec![],
            files: vec![],
            directories: vec![],
            diagnostics: vec![],
            index_state: IndexState::Fresh,
        }
    }

    fn add_library(state: &mut EditorState, name: &str, path: &str) -> LibraryId {
        let id = LibraryId::new();
        state.asset_libraries.next_generation = 1;
        state.asset_libraries.libraries.push(LibraryBindingState {
            binding: LibraryBinding {
                id,
                source: LibrarySource::Local { path: path.into() },
            },
            scope: BindingScope::Local,
            snapshot: Some(snapshot(id, name)),
            scanning: false,
            error: None,
            generation: 1,
        });
        id
    }

    fn state_with_library() -> (EditorState, LibraryId) {
        let mut state = EditorState::new();
        let id = add_library(&mut state, "Harbor Kit", "/tmp/harbor-kit");
        (state, id)
    }

    fn state_with_two_libraries() -> (EditorState, LibraryId, LibraryId) {
        let mut state = EditorState::new();
        let first = add_library(&mut state, "Harbor Kit", "/tmp/harbor-kit");
        let second = add_library(&mut state, "Environment Pack", "/tmp/environment");
        (state, first, second)
    }

    fn library_file(path: &str, byte: u8) -> LibraryFile {
        LibraryFile {
            path: LibraryPath::parse(path).unwrap(),
            digest: FileDigest::from_digest([byte; 32]),
            tags: Vec::new(),
        }
    }

    /// A tiny snapshot with real rows in two folders, including hidden `.meta`
    /// companions, so the embedded browser is exercised rather than an empty
    /// tree.
    fn snapshot_with_browser_files(id: LibraryId) -> LibrarySnapshot {
        let mut snapshot = snapshot(id, "Harbor Kit");
        snapshot.revision = LibraryRevision::new("fedcba9876543210");
        snapshot.directories = vec![
            LibraryPath::parse("materials").unwrap(),
            LibraryPath::parse("shaders").unwrap(),
        ];
        snapshot.files = vec![
            library_file("materials/brick.mat", 1),
            library_file("materials/brick.mat.meta", 2),
            library_file("materials/iron.mat", 3),
            library_file("shaders/brick.wgsl", 4),
            library_file("shaders/brick.wgsl.meta", 5),
        ];
        snapshot
    }

    fn state_with_browser_library() -> (EditorState, LibraryId) {
        let (mut state, id) = state_with_library();
        state.asset_libraries.libraries[0].snapshot = Some(snapshot_with_browser_files(id));
        (state, id)
    }

    fn text_rects(output: &egui::FullOutput) -> Vec<(String, Rect)> {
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

    /// Every painted text run, its layout rectangle and the clip rectangle
    /// that decides its actually-visible part.
    fn visible_text_rects(output: &egui::FullOutput) -> Vec<(String, Rect, Rect)> {
        fn walk(shape: &egui::Shape, clip: Rect, out: &mut Vec<(String, Rect, Rect)>) {
            match shape {
                egui::Shape::Text(text) => out.push((
                    text.galley.text().to_owned(),
                    Rect::from_min_size(text.pos, text.galley.size()),
                    clip,
                )),
                egui::Shape::Vec(shapes) => {
                    shapes.iter().for_each(|shape| walk(shape, clip, out));
                }
                _ => {}
            }
        }
        let mut out = Vec::new();
        for clipped in &output.shapes {
            walk(&clipped.shape, clipped.clip_rect, &mut out);
        }
        out
    }

    /// One filled/stroked rect a frame painted, for chrome geometry assertions.
    #[derive(Clone, Copy, Debug)]
    struct PaintedRect {
        rect: Rect,
        fill: egui::Color32,
        stroke: egui::Stroke,
    }

    fn painted_rects(output: &egui::FullOutput) -> Vec<PaintedRect> {
        fn walk(shape: &egui::Shape, out: &mut Vec<PaintedRect>) {
            match shape {
                egui::Shape::Rect(shape) => out.push(PaintedRect {
                    rect: shape.rect,
                    fill: shape.fill,
                    stroke: shape.stroke,
                }),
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

    fn painted_polygons(output: &egui::FullOutput) -> Vec<(Rect, egui::Color32)> {
        fn walk(shape: &egui::Shape, out: &mut Vec<(Rect, egui::Color32)>) {
            match shape {
                egui::Shape::Path(path) if path.points.len() >= 3 => {
                    out.push((Rect::from_points(&path.points), path.fill));
                }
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

    struct Harness {
        ctx: Context,
        state: EditorState,
        panel: AssetLibrariesPanel,
        shared: SharedStyles,
        out: UiOut,
        time: f64,
        screen: egui::Vec2,
    }

    impl Harness {
        fn new(state: EditorState) -> Self {
            let mut harness = Self {
                ctx: Context::default(),
                state,
                panel: AssetLibrariesPanel::default(),
                shared: SharedStyles::default(),
                out: UiOut::new(),
                time: 0.0,
                screen: vec2(980.0, 720.0),
            };
            let _ = harness.frame(Vec::new());
            harness
        }

        fn frame(&mut self, events: Vec<Event>) -> egui::FullOutput {
            self.time += 0.016;
            let input = RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, self.screen)),
                time: Some(self.time),
                events,
                ..Default::default()
            };
            let Self {
                ctx,
                state,
                panel,
                shared,
                out,
                ..
            } = self;
            let frame = Frame::new(state, &NoHost, shared);
            kairos_editor_widgets::test_util::run_ui(ctx, input, |ui| panel.ui(ui, &frame, out))
        }

        fn resize(&mut self, width: f32, height: f32) {
            self.screen = vec2(width, height);
        }

        fn texts(&mut self) -> Vec<String> {
            text_rects(&self.frame(Vec::new()))
                .into_iter()
                .map(|(text, _)| text)
                .collect()
        }

        fn text_rect(&mut self, label: &str) -> Rect {
            text_rects(&self.frame(Vec::new()))
                .into_iter()
                .find(|(text, _)| text == label)
                .unwrap_or_else(|| panic!("no painted text {label:?}"))
                .1
        }

        fn rect_of(&self, id: Id) -> Rect {
            self.ctx
                .read_response(id)
                .unwrap_or_else(|| panic!("no widget with id {id:?}"))
                .rect
        }

        fn click_at(&mut self, center: Pos2) -> Vec<Action> {
            self.frame(vec![Event::PointerMoved(center)]);
            self.frame(vec![Event::PointerButton {
                pos: center,
                button: PointerButton::Primary,
                pressed: true,
                modifiers: Modifiers::NONE,
            }]);
            self.frame(vec![Event::PointerButton {
                pos: center,
                button: PointerButton::Primary,
                pressed: false,
                modifiers: Modifiers::NONE,
            }]);
            self.out.take()
        }

        fn drag_pointer(&mut self, from: Pos2, to: Pos2) -> Vec<Action> {
            self.frame(vec![Event::PointerMoved(from)]);
            self.frame(vec![Event::PointerButton {
                pos: from,
                button: PointerButton::Primary,
                pressed: true,
                modifiers: Modifiers::NONE,
            }]);
            self.frame(vec![Event::PointerMoved(to)]);
            self.frame(vec![Event::PointerButton {
                pos: to,
                button: PointerButton::Primary,
                pressed: false,
                modifiers: Modifiers::NONE,
            }]);
            self.out.take()
        }

        fn double_click_at(&mut self, center: Pos2) -> Vec<Action> {
            self.frame(vec![Event::PointerMoved(center)]);
            for _ in 0..2 {
                self.frame(vec![Event::PointerButton {
                    pos: center,
                    button: PointerButton::Primary,
                    pressed: true,
                    modifiers: Modifiers::NONE,
                }]);
                self.frame(vec![Event::PointerButton {
                    pos: center,
                    button: PointerButton::Primary,
                    pressed: false,
                    modifiers: Modifiers::NONE,
                }]);
            }
            self.out.take()
        }

        fn click_with(&mut self, center: Pos2, modifiers: Modifiers) -> Vec<Action> {
            self.frame(vec![
                Event::ModifiersChanged(modifiers),
                Event::PointerMoved(center),
            ]);
            self.frame(vec![
                Event::ModifiersChanged(modifiers),
                Event::PointerButton {
                    pos: center,
                    button: PointerButton::Primary,
                    pressed: true,
                    modifiers,
                },
            ]);
            self.frame(vec![
                Event::ModifiersChanged(modifiers),
                Event::PointerButton {
                    pos: center,
                    button: PointerButton::Primary,
                    pressed: false,
                    modifiers,
                },
            ]);
            let actions = self.out.take();
            // egui keeps the event-stream modifier state between frames: put
            // it back so the next ordinary click is not still a Ctrl-click.
            let _ = self.frame(vec![Event::ModifiersChanged(Modifiers::NONE)]);
            actions
        }

        fn click_id(&mut self, id: Id) -> Vec<Action> {
            let center = self.rect_of(id).center();
            self.click_at(center)
        }

        fn key(&mut self, key: egui::Key) -> Vec<Action> {
            self.key_with(key, Modifiers::NONE)
        }

        fn key_with(&mut self, key: egui::Key, modifiers: Modifiers) -> Vec<Action> {
            let _ = self.frame(vec![
                Event::ModifiersChanged(modifiers),
                Event::Key {
                    key,
                    physical_key: Some(key),
                    pressed: true,
                    repeat: false,
                    modifiers,
                },
            ]);
            let actions = self.out.take();
            let _ = self.frame(vec![Event::ModifiersChanged(Modifiers::NONE)]);
            actions
        }

        fn click_text(&mut self, label: &str) -> Vec<Action> {
            let output = self.frame(Vec::new());
            let center = text_rects(&output)
                .into_iter()
                .find(|(text, _)| text == label)
                .unwrap_or_else(|| panic!("no painted text {label:?}"))
                .1
                .center();
            self.click_at(center)
        }

        fn click_text_output(&mut self, label: &str) -> egui::FullOutput {
            let output = self.frame(Vec::new());
            let center = text_rects(&output)
                .into_iter()
                .find(|(text, _)| text == label)
                .unwrap_or_else(|| panic!("no painted text {label:?}"))
                .1
                .center();
            self.frame(vec![Event::PointerMoved(center)]);
            self.frame(vec![Event::PointerButton {
                pos: center,
                button: PointerButton::Primary,
                pressed: true,
                modifiers: Modifiers::NONE,
            }]);
            self.frame(vec![Event::PointerButton {
                pos: center,
                button: PointerButton::Primary,
                pressed: false,
                modifiers: Modifiers::NONE,
            }])
        }

        fn double_click_text(&mut self, label: &str) -> Vec<Action> {
            let output = self.frame(Vec::new());
            let center = text_rects(&output)
                .into_iter()
                .find(|(text, _)| text == label)
                .unwrap_or_else(|| panic!("no painted text {label:?}"))
                .1
                .center();
            self.double_click_at(center)
        }

        /// Click the lowest painted run with `label`: the search field repeats
        /// the query above the content results, so tests targeting a result
        /// must click the pane body, not the toolbar text.
        fn click_result_text(&mut self, label: &str) -> Vec<Action> {
            let output = self.frame(Vec::new());
            let center = text_rects(&output)
                .into_iter()
                .filter(|(text, _)| text == label)
                .max_by(|left, right| left.1.top().total_cmp(&right.1.top()))
                .unwrap_or_else(|| panic!("no painted result text {label:?}"))
                .1
                .center();
            self.click_at(center)
        }

        /// Click the rightmost painted run with `label`: content panes sit to
        /// the right of the tree.
        fn click_content_text(&mut self, label: &str) -> Vec<Action> {
            let output = self.frame(Vec::new());
            let center = text_rects(&output)
                .into_iter()
                .filter(|(text, _)| text == label)
                .max_by(|left, right| left.1.center().x.total_cmp(&right.1.center().x))
                .unwrap_or_else(|| panic!("no painted text {label:?}"))
                .1
                .center();
            self.click_at(center)
        }

        /// The leftmost painted run with `label`: tree rows are painted before
        /// the content pane.
        fn text_center_leftmost(&mut self, label: &str) -> Pos2 {
            let output = self.frame(Vec::new());
            text_rects(&output)
                .into_iter()
                .filter(|(text, _)| text == label)
                .min_by(|left, right| left.1.center().x.total_cmp(&right.1.center().x))
                .unwrap_or_else(|| panic!("no painted text {label:?}"))
                .1
                .center()
        }

        /// The rightmost painted run with `label`: content cells sit right of
        /// the tree.
        fn text_center_rightmost(&mut self, label: &str) -> Pos2 {
            let output = self.frame(Vec::new());
            text_rects(&output)
                .into_iter()
                .filter(|(text, _)| text == label)
                .max_by(|left, right| left.1.center().x.total_cmp(&right.1.center().x))
                .unwrap_or_else(|| panic!("no painted text {label:?}"))
                .1
                .center()
        }

        fn secondary_click_at(&mut self, center: Pos2) -> Vec<Action> {
            self.frame(vec![Event::PointerMoved(center)]);
            self.frame(vec![Event::PointerButton {
                pos: center,
                button: PointerButton::Secondary,
                pressed: true,
                modifiers: Modifiers::NONE,
            }]);
            self.frame(vec![Event::PointerButton {
                pos: center,
                button: PointerButton::Secondary,
                pressed: false,
                modifiers: Modifiers::NONE,
            }]);
            self.out.take()
        }

        fn secondary_click_text(&mut self, label: &str) -> Vec<Action> {
            let output = self.frame(Vec::new());
            let center = text_rects(&output)
                .into_iter()
                .find(|(text, _)| text == label)
                .unwrap_or_else(|| panic!("no painted text {label:?}"))
                .1
                .center();
            self.secondary_click_at(center)
        }

        /// The browser group's painted outer rectangle.
        fn browser_group_rect(&mut self) -> Rect {
            let fill = self.panel.style.browser_group_background.to_egui();
            painted_rects(&self.frame(Vec::new()))
                .into_iter()
                .find(|painted| painted.fill == fill)
                .expect("the browser paints its group background")
                .rect
        }

        /// The Create trigger's rect, derived from the same shared geometry
        /// and the browser's painted group origin.
        fn browser_create_rect(&mut self) -> Rect {
            let group = self.browser_group_rect();
            let style = &self.panel.style;
            let inner =
                group.shrink(style.browser_group_padding + style.browser_group_border_width);
            let project_style = ProjectStyle::dark();
            let row =
                Rect::from_min_size(inner.min, vec2(inner.width(), project_style.toolbar_height));
            toolbar::toolbar_create_rect(row, &project_style)
        }

        fn browser_zoom_slider_rect(&mut self) -> Rect {
            let group = self.browser_group_rect();
            let style = self.panel.style.clone();
            let inner =
                group.shrink(style.browser_group_padding + style.browser_group_border_width);
            let project_style = ProjectStyle::dark();
            let row =
                Rect::from_min_size(inner.min, vec2(inner.width(), project_style.toolbar_height));
            let body = Rect::from_min_max(pos2(inner.left(), row.bottom()), inner.max);
            let layout = BrowserLayout::new(body, &project_style, 0.28);
            zoom_slider_rect(layout.status_rect, layout.boundary, &project_style)
        }

        fn open_add_menu(&mut self) {
            let _ = self.click_text("+");
            let _ = self.frame(Vec::new());
        }
    }

    #[test]
    fn it_draws_the_library_list_and_the_selected_library_detail() {
        let (state, _) = state_with_library();
        let mut harness = Harness::new(state);
        let texts = harness.texts();
        assert!(
            texts.iter().filter(|text| *text == "Harbor Kit").count() >= 2,
            "the name is in both the list and the detail pane: {texts:?}"
        );
        assert!(texts.iter().any(|text| text == "Libraries"), "{texts:?}");
        assert!(
            texts
                .iter()
                .any(|text| text == "Local" || text == "⚠ Local"),
            "the row's source is the only source/scope label: {texts:?}"
        );
        assert!(
            texts.iter().any(|text| text.contains("0 entries")),
            "{texts:?}"
        );
        assert!(texts.iter().any(|text| text == "Refresh"), "{texts:?}");
    }

    #[test]
    fn clicking_a_row_selects_it_and_swaps_the_detail_pane() {
        let (state, first, second) = state_with_two_libraries();
        let mut harness = Harness::new(state);
        assert_eq!(harness.panel.selected, Some(first));

        let actions = harness.click_id(row_id(second));
        assert!(
            actions.is_empty(),
            "selecting emits no domain action: {actions:?}"
        );
        let _ = harness.frame(Vec::new());
        assert_eq!(harness.panel.selected, Some(second));
        let _ = harness.click_text("Library details");
        let texts = harness.texts();
        assert!(
            texts.iter().any(|text| text == "/tmp/environment"),
            "the detail pane follows the selected row: {texts:?}"
        );
        assert!(
            texts
                .iter()
                .any(|text| text == "Local" || text == "⚠ Local"),
            "the rows still carry their source: {texts:?}"
        );
        assert!(
            !texts.iter().any(
                |text| text == "Local · This machine" || text == "Local library · This machine"
            ),
            "the redundant scope label is gone from the list and detail header: {texts:?}"
        );
    }

    #[test]
    fn minus_removes_the_selected_binding_and_is_disabled_on_an_empty_list() {
        let (state, id) = state_with_library();
        let mut harness = Harness::new(state);
        let actions = harness.click_id(remove_button_id());
        assert_eq!(
            actions,
            vec![Action::AssetLibraries(
                AssetLibrariesAction::RemoveRequested { library: id }
            )]
        );

        let mut empty = Harness::new(EditorState::new());
        let _ = empty.frame(Vec::new());
        let remove = empty
            .ctx
            .read_response(remove_button_id())
            .expect("the − cell is still allocated when disabled");
        assert!(!remove.enabled(), "− is disabled without a selection");
    }

    #[test]
    fn a_removed_selection_falls_back_to_the_same_position() {
        let (state, first, second) = state_with_two_libraries();
        let mut harness = Harness::new(state);
        assert_eq!(harness.panel.selected, Some(first));

        harness
            .state
            .asset_libraries
            .libraries
            .retain(|row| row.binding.id != first);
        let _ = harness.frame(Vec::new());
        assert_eq!(
            harness.panel.selected,
            Some(second),
            "the neighbour at the removed index is selected"
        );
    }

    #[test]
    fn a_newly_added_library_becomes_the_selection() {
        let (state, first) = state_with_library();
        let mut harness = Harness::new(state);
        assert_eq!(harness.panel.selected, Some(first));

        let added = add_library(&mut harness.state, "Field Notes", "/tmp/field-notes");
        let _ = harness.frame(Vec::new());
        assert_eq!(
            harness.panel.selected,
            Some(added),
            "a completed Add selects the new library so its detail is visible"
        );
        assert_eq!(harness.panel.selected_index, 1);
        let _ = harness.click_text("Library details");
        let texts = harness.texts();
        assert!(
            texts.iter().any(|text| text == "/tmp/field-notes"),
            "the detail pane follows the new selection: {texts:?}"
        );
    }

    #[test]
    fn the_add_menu_offers_the_two_local_actions_directly() {
        let (state, _) = state_with_library();
        let mut harness = Harness::new(state);
        harness.open_add_menu();
        let output = harness.frame(Vec::new());
        let rects = text_rects(&output);
        let texts: Vec<String> = rects.iter().map(|(text, _)| text.clone()).collect();
        assert!(
            !texts.iter().any(|text| text == "Add existing library"),
            "menu groups are not repeated as separate captions: {texts:?}"
        );
        assert!(
            !texts.iter().any(|text| text == "Create a new library"),
            "{texts:?}"
        );
        assert!(
            texts.iter().any(|text| text == "Add Local Library…"),
            "{texts:?}"
        );
        assert!(
            texts.iter().any(|text| text == "Create Local Library…"),
            "{texts:?}"
        );
        let add_y = rects
            .iter()
            .find(|(text, _)| text == "Add Local Library…")
            .expect("Add action")
            .1
            .center()
            .y;
        let create_y = rects
            .iter()
            .find(|(text, _)| text == "Create Local Library…")
            .expect("Create action")
            .1
            .center()
            .y;
        assert!(
            create_y - add_y > 24.0,
            "a full-width rule separates the two 22 px actions: {add_y} -> {create_y}"
        );

        let actions = harness.click_text("Add Local Library…");
        assert_eq!(
            actions,
            vec![Action::AssetLibraries(
                AssetLibrariesAction::AddLocalFolderRequested
            )]
        );
    }

    #[test]
    fn refreshing_the_detail_pane_emits_the_slice_action() {
        let (state, id) = state_with_library();
        let mut harness = Harness::new(state);
        let actions = harness.click_id(refresh_button_id(id));
        assert_eq!(
            actions,
            vec![Action::AssetLibraries(
                AssetLibrariesAction::RefreshRequested { library: id }
            )]
        );

        harness.state.asset_libraries.libraries[0].scanning = true;
        let _ = harness.frame(Vec::new());
        let actions = harness.click_id(refresh_button_id(id));
        assert!(
            actions.is_empty(),
            "Refresh is disabled while the library's scan is in flight: {actions:?}"
        );
    }

    #[test]
    fn the_create_local_dialog_requires_a_name_and_emits_the_request() {
        let (state, _) = state_with_library();
        let mut harness = Harness::new(state);
        harness.open_add_menu();
        let _ = harness.click_text("Create Local Library…");
        let _ = harness.frame(Vec::new());
        assert!(harness.panel.create_local.is_some(), "the dialog opens");

        // An empty name is rejected in place, without an action.
        let actions = harness.click_text("Create");
        assert!(actions.is_empty(), "{actions:?}");
        let texts = harness.frame(Vec::new());
        let texts: Vec<String> = text_rects(&texts)
            .into_iter()
            .map(|(text, _)| text)
            .collect();
        assert!(
            texts.iter().any(|text| text.contains("cannot be empty")),
            "{texts:?}"
        );

        harness.panel.create_local.as_mut().unwrap().name = "  Field Notes  ".into();
        let _ = harness.frame(Vec::new());
        let actions = harness.click_text("Create");
        assert_eq!(
            actions,
            vec![Action::AssetLibraries(
                AssetLibrariesAction::CreateLocalLibraryRequested {
                    name: "Field Notes".into()
                }
            )]
        );
        assert!(
            harness.panel.create_local.is_none(),
            "the dialog closes on Create"
        );
    }

    #[test]
    fn the_create_dialog_focuses_its_name_field_and_enter_submits() {
        let (state, _) = state_with_library();
        let mut harness = Harness::new(state);
        harness.open_add_menu();
        let _ = harness.click_text("Create Local Library…");
        let _ = harness.frame(Vec::new());
        assert!(
            harness
                .ctx
                .memory(|memory| memory.has_focus(create_name_id())),
            "the name field takes focus when the dialog opens"
        );

        let _ = harness.frame(vec![Event::Text("Field Notes".into())]);
        assert_eq!(
            harness.panel.create_local.as_ref().unwrap().name,
            "Field Notes"
        );

        let _ = harness.frame(vec![Event::Key {
            key: egui::Key::Enter,
            physical_key: Some(egui::Key::Enter),
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        }]);
        let actions = harness.out.take();
        assert_eq!(
            actions,
            vec![Action::AssetLibraries(
                AssetLibrariesAction::CreateLocalLibraryRequested {
                    name: "Field Notes".into()
                }
            )]
        );
        assert!(harness.panel.create_local.is_none());
    }

    #[test]
    fn the_empty_state_still_offers_the_add_menu() {
        let mut harness = Harness::new(EditorState::new());
        let texts = harness.texts();
        assert!(
            texts
                .iter()
                .any(|text| text == "No Asset Libraries in this project."),
            "{texts:?}"
        );
        harness.open_add_menu();
        assert!(
            harness
                .texts()
                .iter()
                .any(|text| text == "Add Local Library…")
        );
    }

    #[test]
    fn the_list_controls_hang_together_under_the_list() {
        let (state, _, second) = state_with_two_libraries();
        let mut harness = Harness::new(state);
        let plus = harness.text_rect("+");
        let minus = harness.text_rect("−");
        let last_row = harness.rect_of(row_id(second));

        assert!(
            plus.center().y > last_row.bottom(),
            "the pair is under the list, not beside its rows: {plus:?} vs {last_row:?}"
        );
        assert!(
            (plus.center().y - minus.center().y).abs() < 1.0,
            "the two cells sit side by side: {plus:?} {minus:?}"
        );
        assert!(
            (minus.center().x - plus.center().x - 24.0).abs() < 1.0,
            "the two 24 px cells are adjacent: {plus:?} {minus:?}"
        );
        assert!(
            (minus.center().x + 12.0 - last_row.right()).abs() <= 1.0,
            "the pair is flush with the list's right edge: {minus:?} vs {last_row:?}"
        );
    }

    #[test]
    fn a_library_icon_is_resolved_inside_its_library_root() {
        let scratch = std::env::temp_dir().join(format!(
            "kairos-asset-libraries-icon-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&scratch);
        let project = scratch.join("project");
        let library = scratch.join("library");
        let outside = scratch.join("outside");
        std::fs::create_dir_all(&project).unwrap();
        std::fs::create_dir_all(&library).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        let icon = library.join("icon.png");
        std::fs::write(&icon, b"not decoded by this headless test").unwrap();

        let mut state = EditorState::new();
        let id = add_library(&mut state, "Harbor Kit", library.to_str().unwrap());
        let row = &mut state.asset_libraries.libraries[0];
        row.snapshot.as_mut().unwrap().manifest.icon =
            Some(LibraryPath::parse("icon.png").unwrap());

        assert_eq!(
            library_icon_path(row, &project),
            Some(std::fs::canonicalize(&icon).unwrap()),
            "a configured icon inside the library resolves to its absolute file"
        );

        row.snapshot.as_mut().unwrap().manifest.icon =
            Some(LibraryPath::parse("missing.png").unwrap());
        assert_eq!(library_icon_path(row, &project), None);

        #[cfg(unix)]
        {
            let outside_icon = outside.join("outside.png");
            std::fs::write(&outside_icon, b"outside").unwrap();
            let escaped = library.join("escape.png");
            std::os::unix::fs::symlink(&outside_icon, &escaped).unwrap();
            row.snapshot.as_mut().unwrap().manifest.icon =
                Some(LibraryPath::parse("escape.png").unwrap());
            assert_eq!(
                library_icon_path(row, &project),
                None,
                "a symlink escaping the library root cannot provide its icon"
            );
        }

        // The resolved icon flows through both paint sites without touching
        // the rest of the panel's layout.
        row.snapshot.as_mut().unwrap().manifest.icon =
            Some(LibraryPath::parse("icon.png").unwrap());
        let mut harness = Harness::new(state);
        let texts = harness.texts();
        assert!(texts.iter().any(|text| text == "Harbor Kit"), "{texts:?}");
        assert!(texts.iter().any(|text| text == "Refresh"), "{texts:?}");
        assert_eq!(harness.panel.selected, Some(id));
        let _ = std::fs::remove_dir_all(&scratch);
    }

    #[test]
    fn the_create_dialog_name_field_leaves_room_for_the_caret() {
        let (state, _) = state_with_library();
        let mut harness = Harness::new(state);
        harness.open_add_menu();
        let _ = harness.click_text("Create Local Library…");
        let _ = harness.frame(Vec::new());

        let row_height = harness.ctx.fonts_mut(|fonts| {
            fonts.row_height(&egui::FontId::new(12.0, egui::FontFamily::Proportional))
        });
        let field = harness.rect_of(create_name_id());
        assert!(
            field.height() >= row_height + 5.0,
            "the caret is row_height + 3 px; the field must leave it room, not clip it: \
             field {field:?}, row {row_height}"
        );
    }

    #[test]
    fn an_operation_error_opens_a_modal_alert_and_a_retry_announces_it_again() {
        let (state, _) = state_with_library();
        let mut harness = Harness::new(state);
        let message = "Create Local Library: the folder already exists";

        harness.state.asset_libraries.notice = Some(message.into());
        let _ = harness.frame(Vec::new());
        let texts = harness.texts();
        assert!(
            texts.iter().any(|text| text == "Asset Libraries Error"),
            "an operation error is an explicit dialog: {texts:?}"
        );
        assert!(
            texts.iter().any(|text| text == message),
            "the dialog carries the full error text: {texts:?}"
        );

        let actions = harness.click_text("OK");
        assert!(
            actions.is_empty(),
            "acknowledging the alert is panel state, not a domain action: {actions:?}"
        );
        let texts = harness.texts();
        assert!(
            !texts.iter().any(|text| text == "Asset Libraries Error"),
            "OK dismisses the alert: {texts:?}"
        );
        assert!(
            !texts
                .iter()
                .any(|text| text.contains("the folder already exists")),
            "the error is no longer stuffed into the panel as a warning line: {texts:?}"
        );

        // A dismissal keeps the current error quiet, but clearing the error and
        // hitting the same failure again opens the alert again.
        harness.state.asset_libraries.notice = None;
        let _ = harness.frame(Vec::new());
        harness.state.asset_libraries.notice = Some(message.into());
        let _ = harness.frame(Vec::new());
        let texts = harness.texts();
        assert!(
            texts.iter().any(|text| text == "Asset Libraries Error"),
            "a fresh occurrence announces itself again: {texts:?}"
        );
    }

    #[test]
    fn every_asset_library_error_is_raised_in_one_alert() {
        let (mut state, _) = state_with_library();
        state
            .asset_libraries
            .problems
            .push("Library/asset_libraries.toml: could not parse the binding file".into());
        state.asset_libraries.notice = Some("Add Local Folder: permission denied".into());
        let row = &mut state.asset_libraries.libraries[0];
        row.error = Some("cannot read the manifest".into());
        let snapshot = row.snapshot.as_mut().unwrap();
        snapshot.index_state = IndexState::Stale;
        snapshot.diagnostics.push(LibraryDiagnostic::new(
            None,
            DiagnosticKind::IndexStale,
            "index is stale",
        ));

        let mut harness = Harness::new(state);
        let texts = harness.texts();
        assert!(
            texts.iter().any(|text| text == "Asset Libraries Errors"),
            "one alert lists every active error: {texts:?}"
        );
        for expected in [
            "could not parse the binding file",
            "permission denied",
            "cannot read the manifest",
            "The checked-in index is stale",
        ] {
            assert!(
                texts.iter().any(|text| text.contains(expected)),
                "the alert is missing {expected:?}: {texts:?}"
            );
        }

        let _ = harness.click_text("OK");
        let _ = harness.click_text("Library details");
        // The collapsing header animates to its full height; pump a few frames
        // so the bottom of the opened detail body (snapshot/diagnostics) is
        // actually laid out.
        for _ in 0..12 {
            let _ = harness.frame(Vec::new());
        }
        let texts = harness.texts();
        assert!(
            !texts.iter().any(|text| text == "Asset Libraries Errors"),
            "one OK acknowledges the whole alert: {texts:?}"
        );
        assert!(
            !texts
                .iter()
                .any(|text| text.contains("could not parse the binding file")),
            "binding problems are no longer repeated inline in the panel: {texts:?}"
        );
        assert!(
            texts.iter().any(|text| text == "Diagnostics (1)"),
            "the structured diagnostics inspector stays in the detail pane: {texts:?}"
        );
    }

    #[test]
    fn a_stale_index_alert_offers_a_one_click_repair() {
        let (mut state, id) = state_with_browser_library();
        let snapshot = state.asset_libraries.libraries[0]
            .snapshot
            .as_mut()
            .unwrap();
        snapshot.index_state = IndexState::Stale;
        snapshot.diagnostics.push(LibraryDiagnostic::new(
            None,
            DiagnosticKind::IndexStale,
            "index is stale",
        ));

        let mut harness = Harness::new(state);
        let texts = harness.texts();
        assert!(
            texts.iter().any(|text| text == "Asset Libraries Error"),
            "{texts:?}"
        );
        assert!(
            texts
                .iter()
                .any(|text| text.contains("Repair Index rebuilds kairos.library.index")),
            "the alert explains what repair does: {texts:?}"
        );
        let output = harness.frame(Vec::new());
        let repair = text_rects(&output)
            .into_iter()
            .filter(|(text, _)| text == "Repair Index")
            .last()
            .expect("the modal offers Repair Index above the detail header's copy")
            .1
            .center();
        let actions = harness.click_at(repair);
        assert_eq!(
            actions,
            vec![Action::AssetLibraries(
                AssetLibrariesAction::RepairIndexRequested { library: id }
            )],
            "the alert's button asks the reducer to rebuild the selected library's index"
        );
        assert!(
            !harness
                .texts()
                .iter()
                .any(|text| text == "Asset Libraries Error"),
            "the acknowledged alert closes while the repair runs"
        );
    }

    #[test]
    fn the_detail_header_keeps_index_repair_available_after_the_alert_is_dismissed() {
        let (mut state, id) = state_with_browser_library();
        state.asset_libraries.libraries[0]
            .snapshot
            .as_mut()
            .unwrap()
            .index_state = IndexState::Stale;
        let mut harness = Harness::new(state);
        let _ = harness.click_text("OK");
        let _ = harness.frame(Vec::new());
        let actions = harness.click_id(repair_index_button_id(id));
        assert_eq!(
            actions,
            vec![Action::AssetLibraries(
                AssetLibrariesAction::RepairIndexRequested { library: id }
            )],
            "the detail header remains a discoverable repair entry point after dismissal"
        );
    }

    #[test]
    fn the_embedded_browser_browses_the_snapshot_instead_of_the_entries_list() {
        let (state, _) = state_with_browser_library();
        let mut harness = Harness::new(state);
        let texts = harness.texts();
        assert!(texts.iter().any(|text| text == "materials"), "{texts:?}");
        assert!(texts.iter().any(|text| text == "shaders"), "{texts:?}");
        assert!(texts.iter().any(|text| text == "2 items"), "{texts:?}");
        assert!(
            !texts.iter().any(|text| text == "+ ▾"),
            "the Create trigger is the shared painted glyph pair, not text: {texts:?}"
        );
        assert!(
            !texts.iter().any(|text| text.starts_with("Entries (")),
            "the old per-entry text list is gone: {texts:?}"
        );

        harness.panel.browser.test_set_active("materials");
        let texts = harness.texts();
        assert!(texts.iter().any(|text| text == "brick"), "{texts:?}");
        assert!(texts.iter().any(|text| text == "iron"), "{texts:?}");
        assert!(
            !texts.iter().any(|text| text == "meta"),
            "dot/companion entries are hidden by default: {texts:?}"
        );
        assert!(texts.iter().any(|text| text == "2 items"), "{texts:?}");

        let _ = harness.click_text("brick");
        assert!(
            harness
                .panel
                .browser
                .test_view()
                .selection
                .contains(&RelPath::parse("materials/brick.mat").unwrap()),
            "a content cell click selects the library-relative path"
        );
    }

    #[test]
    fn the_browser_uses_the_project_selection_gestures_and_status_label() {
        let (state, _) = state_with_browser_library();
        let mut harness = Harness::new(state);
        harness.panel.browser.test_set_active("materials");
        let _ = harness.frame(Vec::new());

        let brick = harness.text_rect("brick").center();
        let _ = harness.click_at(brick);
        let iron = harness.text_rect("iron").center();
        let _ = harness.click_with(iron, Modifiers::CTRL);
        let view = harness.panel.browser.test_view();
        assert!(
            view.selection
                .contains(&RelPath::parse("materials/brick.mat").unwrap())
                && view
                    .selection
                    .contains(&RelPath::parse("materials/iron.mat").unwrap()),
            "Ctrl-click toggles the second content item into the selection: {:?}",
            view.selection
        );
        assert!(
            harness.texts().iter().any(|text| text == "2 selected"),
            "the library status row uses the Project panel's multi-selection wording"
        );

        let _ = harness.click_at(brick);
        let iron = harness.text_rect("iron").center();
        let _ = harness.click_with(iron, Modifiers::SHIFT);
        let view = harness.panel.browser.test_view();
        assert_eq!(
            view.selection.len(),
            2,
            "Shift-click extends over the library's own visible content order: {:?}",
            view.selection
        );
        assert!(
            view.selection
                .contains(&RelPath::parse("materials/brick.mat").unwrap())
        );
        assert!(
            view.selection
                .contains(&RelPath::parse("materials/iron.mat").unwrap())
        );
    }

    #[test]
    fn the_browser_does_not_arm_an_edit_while_the_library_is_scanning() {
        let (mut state, _) = state_with_browser_library();
        state.asset_libraries.libraries[0].scanning = true;
        let mut harness = Harness::new(state);
        harness.panel.browser.test_set_active("materials");
        let _ = harness.frame(Vec::new());

        let actions = harness.click_id(remove_button_id());
        assert!(
            actions.is_empty(),
            "the − control cannot remove the binding while its scan is in flight: {actions:?}"
        );

        let create = harness.browser_create_rect();
        let _ = harness.click_at(create.center());
        let _ = harness.frame(Vec::new());
        let actions = harness.click_text("Folder");
        assert!(
            actions.is_empty(),
            "a Create command cannot reach the reducer while the scan is in flight: {actions:?}"
        );
        assert!(
            harness
                .texts()
                .iter()
                .any(|text| text.contains("wait for the current library scan")),
            "the blocked command is explained instead of silently arming a pending edit"
        );
    }

    /// The embedded browser is not its own visual dialect: the Project panel's
    /// toolbar geometry and vector Create trigger are reused, the two chrome
    /// rules close those segments, and all of it sits inside one dark group
    /// frame instead of floating directly on the Asset Libraries page.
    #[test]
    fn the_browser_reuses_the_project_chrome_inside_one_group_frame() {
        let (state, _) = state_with_browser_library();
        let mut harness = Harness::new(state);
        let style = harness.panel.style.clone();
        let project_style = ProjectStyle::dark();
        let group = harness.browser_group_rect();
        let inset = style.browser_group_padding + style.browser_group_border_width;
        let inner = group.shrink(inset);
        let row = Rect::from_min_size(inner.min, vec2(inner.width(), project_style.toolbar_height));
        let create = toolbar::toolbar_create_rect(row, &project_style);
        let output = harness.frame(Vec::new());
        let painted = painted_rects(&output);

        let frame = painted
            .iter()
            .find(|painted| painted.fill == style.browser_group_background.to_egui())
            .expect("the browser paints its group background");
        assert_eq!(frame.rect, group);
        assert!(
            painted.iter().any(|painted| {
                painted.rect == group
                    && painted.stroke.width == style.browser_group_border_width
                    && painted.stroke.color == style.browser_group_border.to_egui()
            }),
            "the group frame paints its shared outline: {painted:?}"
        );
        assert!(
            group.height() > row.height() + project_style.header_height,
            "the group surrounds the chrome, not just the toolbar: {group:?}"
        );
        let header_rule = painted
            .iter()
            .find(|painted| {
                painted.fill == project_style.separator.to_egui()
                    && painted.rect.left() >= inner.left()
                    && painted.rect.width() > row.width() * 0.5
                    && painted.rect.top() >= row.bottom() - 1.0
            })
            .expect("the content header rule paints inside the group");
        assert!(
            header_rule.rect.top() >= row.bottom() - 0.6
                && header_rule.rect.top() <= row.bottom() + 1.0,
            "the toolbar rule sits directly on the body with no page-background gap: \
             rule {header_rule:?}, toolbar {row:?}"
        );

        // The plus is the shared pair of bars, not the old small text glyph.
        let plus_bars: Vec<Rect> = painted
            .iter()
            .filter(|painted| {
                painted.fill == project_style.row_text.to_egui()
                    && create.contains(painted.rect.center())
                    && (painted.rect.width() >= toolbar::CREATE_PLUS_SIZE - 0.6
                        || painted.rect.height() >= toolbar::CREATE_PLUS_SIZE - 0.6)
            })
            .map(|painted| painted.rect)
            .collect();
        assert_eq!(
            plus_bars.len(),
            2,
            "the same bold two-bar plus is painted: {plus_bars:?}"
        );
        let plus = Rect::from_points(
            &plus_bars
                .iter()
                .flat_map(|rect| [rect.min, rect.max])
                .collect::<Vec<_>>(),
        );
        assert!(
            (plus.width() - toolbar::CREATE_PLUS_SIZE).abs() < 0.6
                && (plus.height() - toolbar::CREATE_PLUS_SIZE).abs() < 0.6,
            "the plus is the Project panel's 18 px glyph box: {plus:?}"
        );
        let caret = painted_polygons(&output)
            .into_iter()
            .find(|(rect, fill)| {
                *fill == project_style.row_text.to_egui()
                    && create.contains(rect.min)
                    && create.contains(rect.max)
                    && rect.width() >= 7.0
            })
            .expect("the Create trigger paints the shared dropdown caret");
        assert!(
            caret.0.width() < plus.width() * 0.6 && caret.0.height() < plus.height() * 0.5,
            "the plus stays dominant and the caret legible: plus {plus:?}, caret {:?}",
            caret.0
        );

        // Both toolbar groups end in Project-style 1 px rules: after Create
        // and immediately before the hidden-files eye (the separator that was
        // missing beside the search field).
        let eye = toolbar::toolbar_eye_rect(row, &project_style);
        for x in [
            create.right() + toolbar::TOOLBAR_RULE_GAP,
            eye.left() - project_style.separator_width,
        ] {
            assert!(
                painted.iter().any(|painted| {
                    painted.fill == project_style.separator.to_egui()
                        && painted.rect.width() <= project_style.separator_width + 0.5
                        && (painted.rect.center().x - x).abs() < 0.6
                        && (painted.rect.top() - row.top()).abs() < 0.6
                        && painted.rect.bottom() <= row.bottom() + 0.5
                }),
                "the shared toolbar rule is painted at x={x}: {painted:?}"
            );
        }
        assert!(
            text_rects(&output).iter().all(|(text, _)| text != "+ ▾"),
            "the trigger must not fall back to a text glyph"
        );
    }

    #[test]
    fn the_browser_content_lets_the_group_background_show_through() {
        let (state, _) = state_with_browser_library();
        let mut harness = Harness::new(state);
        let output = harness.frame(Vec::new());
        let group = painted_rects(&output)
            .into_iter()
            .find(|painted| painted.fill == harness.panel.style.browser_group_background.to_egui())
            .expect("the browser paints its group background")
            .rect;
        let project_style = ProjectStyle::dark();
        for (surface, color) in [
            ("body background", project_style.background),
            ("content header background", project_style.header_bg),
        ] {
            let leaked_plane = painted_rects(&output)
                .into_iter()
                .find(|painted| painted.fill == color.to_egui() && painted.rect.intersects(group));
            assert!(
                leaked_plane.is_none(),
                "the embedded browser should use its group surface, not lay a ProjectStyle \
                 {surface} inside it: {leaked_plane:?}"
            );
        }
    }

    #[test]
    fn a_short_browser_clips_its_panes_to_the_group() {
        let (state, _) = state_with_browser_library();
        let mut harness = Harness::new(state);
        for height in [480.0, 450.0, 430.0, 410.0, 390.0, 370.0, 350.0] {
            harness.resize(663.0, height);
            let output = harness.frame(Vec::new());
            let Some(group) = painted_rects(&output)
                .into_iter()
                .find(|painted| {
                    painted.fill == harness.panel.style.browser_group_background.to_egui()
                })
                .map(|painted| painted.rect)
            else {
                continue;
            };

            let leaks = visible_text_rects(&output)
                .into_iter()
                .filter_map(|(text, rect, clip)| {
                    let visible = rect.intersect(clip);
                    if visible.width() <= 0.0
                        || visible.height() <= 0.0
                        || visible.center().x < group.left()
                        || visible.center().x > group.right()
                        || visible.top() < group.top()
                    {
                        return None;
                    }
                    (visible.bottom() > group.bottom() + 0.5).then_some((
                        text,
                        visible,
                        group.bottom(),
                    ))
                })
                .collect::<Vec<_>>();
            assert!(
                leaks.is_empty(),
                "pane text must stay clipped to the browser group at height {height}: {leaks:?}"
            );
        }
    }

    #[test]
    fn resizing_the_panel_does_not_ratchet_the_tree_column_wider() {
        let (state, _) = state_with_browser_library();
        let mut harness = Harness::new(state);
        let before = harness.panel.browser.test_tree_split_fraction();

        // This crosses the width where the two pane minimums no longer fit.
        // Merely clamping geometry is not a splitter drag: it must not rewrite
        // the stored split fraction.
        for width in [
            900.0, 700.0, 500.0, 400.0, 320.0, 300.0, 280.0, 260.0, 250.0,
        ] {
            harness.resize(width, 720.0);
            let _ = harness.frame(Vec::new());
        }
        for width in [260.0, 300.0, 400.0, 600.0, 800.0, 980.0] {
            harness.resize(width, 720.0);
            let _ = harness.frame(Vec::new());
        }
        let _ = harness.frame(Vec::new());
        let after = harness.panel.browser.test_tree_split_fraction();
        assert!(
            (after - before).abs() < 0.001,
            "restoring the width restores the original split fraction, not a ratcheted one: \
             before {before}, after {after}"
        );
    }

    #[test]
    fn dragging_a_cramped_splitter_does_not_commit_its_scaled_minimum_ratio() {
        let (state, _) = state_with_browser_library();
        let mut harness = Harness::new(state);
        let before = harness.panel.browser.test_tree_split_fraction();
        harness.resize(300.0, 720.0);
        let output = harness.frame(Vec::new());
        let style = ProjectStyle::dark();
        let splitter = painted_rects(&output)
            .into_iter()
            .find(|painted| {
                painted.fill == style.splitter_idle.to_egui()
                    && painted.rect.width() <= style.splitter_width + 0.5
                    && painted.rect.height() > style.header_height
            })
            .expect("the cramped splitter still paints its vertical rule")
            .rect;
        let center = splitter.center();
        let _ = harness.drag_pointer(center, center + vec2(16.0, 0.0));
        assert!(
            (harness.panel.browser.test_tree_split_fraction() - before).abs() < 0.001,
            "a drag that cannot move the splitter must not commit its geometric minimum as a \
             user-chosen fraction"
        );

        harness.resize(980.0, 720.0);
        let _ = harness.frame(Vec::new());
        assert!(
            (harness.panel.browser.test_tree_split_fraction() - before).abs() < 0.001,
            "widening the panel again must not inherit a fraction nobody chose"
        );
    }

    #[test]
    fn browser_search_uses_the_project_query_syntax_and_offers_library_scopes() {
        let (state, _) = state_with_browser_library();
        let mut harness = Harness::new(state);
        harness.panel.browser.test_set_search("brick");
        let texts = harness.texts();
        assert!(
            texts.iter().any(|text| text == "Whole library"),
            "{texts:?}"
        );
        assert!(
            texts.iter().any(|text| text == "Selected folder"),
            "{texts:?}"
        );
        assert!(texts.iter().any(|text| text == "2 results"), "{texts:?}");
        assert!(!texts.iter().any(|text| text == "This folder is empty"));

        harness.panel.browser.test_set_search("t:material");
        let texts = harness.texts();
        assert!(
            texts.iter().any(|text| text == "2 results"),
            "the Project panel's t: family filter works over the library tree: {texts:?}"
        );

        harness
            .panel
            .browser
            .test_set_search("definitely-no-such-file");
        let texts = harness.texts();
        assert!(texts.iter().any(|text| text == "No results"), "{texts:?}");
    }

    #[test]
    fn browser_search_exit_locates_the_selected_result_in_both_panes() {
        let (state, _) = state_with_browser_library();
        let mut harness = Harness::new(state);
        harness.panel.browser.test_set_search("iron");
        let actions = harness.click_result_text("iron");
        assert!(actions.is_empty(), "selection stays inside the browser");
        assert!(harness.panel.browser.test_search_active());

        let actions = harness.key(egui::Key::Escape);
        assert!(
            actions.is_empty(),
            "the browser locates its local model, not a project action: {actions:?}"
        );
        assert!(!harness.panel.browser.test_search_active());
        let view = harness.panel.browser.test_view();
        assert_eq!(
            view.active,
            Some(RelPath::parse("materials").unwrap()),
            "the selected result's containing folder becomes active"
        );
        assert!(
            view.expanded
                .contains(&RelPath::parse("materials").unwrap()),
            "the ancestor folder is expanded"
        );
        assert_eq!(
            view.selection,
            [RelPath::parse("materials/iron.mat").unwrap()]
                .into_iter()
                .collect(),
            "the selection survives leaving search"
        );
        assert_eq!(
            view.anchor,
            Some(RelPath::parse("materials/iron.mat").unwrap())
        );
        let _ = harness.frame(Vec::new());
        let texts = harness.texts();
        assert!(
            texts.iter().any(|text| text == "iron"),
            "the located result is visible again: {texts:?}"
        );
    }

    #[test]
    fn browser_search_exit_scrolls_both_panes_to_the_selected_result() {
        let (mut state, id) = state_with_library();
        let mut snapshot = snapshot(id, "Harbor Kit");
        snapshot.revision = LibraryRevision::new("tall-tree-scroll");
        snapshot.directories = vec![
            LibraryPath::parse("deep").unwrap(),
            LibraryPath::parse("deep/targetdir").unwrap(),
        ];
        let mut files = vec![library_file("deep/targetdir/zzz_target.txt", 1)];
        for index in 0..90 {
            files.push(library_file(
                &format!("deep/targetdir/item_{index:02}.txt"),
                2,
            ));
        }
        snapshot.files = files;
        state.asset_libraries.libraries[0].snapshot = Some(snapshot);

        let mut harness = Harness::new(state);
        harness.panel.browser.test_set_search("zzz_target");
        let _ = harness.click_result_text("zzz_target");
        let _ = harness.key(egui::Key::Escape);
        assert_eq!(
            harness.panel.browser.test_view().active,
            Some(RelPath::parse("deep/targetdir").unwrap())
        );

        let group = harness.browser_group_rect();
        let panel_style = harness.panel.style.clone();
        let inner = group
            .shrink(panel_style.browser_group_padding + panel_style.browser_group_border_width);
        let boundary = inner.left() + inner.width() * 0.28;
        let _ = harness.frame(Vec::new());
        harness.time += 5.0;
        let _ = harness.frame(Vec::new());
        let output = harness.frame(Vec::new());
        let painted: Vec<Rect> = text_rects(&output)
            .into_iter()
            .filter(|(text, _)| text == "zzz_target")
            .map(|(_, rect)| rect)
            .collect();
        assert!(
            painted
                .iter()
                .any(|rect| rect.center().x < boundary && rect.bottom() < harness.screen.y),
            "the tree scrolled the selected row into view: {painted:?}"
        );
        assert!(
            painted
                .iter()
                .any(|rect| rect.center().x > boundary && rect.bottom() < harness.screen.y),
            "the content grid scrolled the selected cell into view: {painted:?}"
        );
    }

    #[test]
    fn browser_frame_selected_exits_search_and_locates_the_result() {
        let (state, _) = state_with_browser_library();
        let mut harness = Harness::new(state);
        harness.panel.browser.test_set_search("iron");
        let _ = harness.click_result_text("iron");
        assert!(harness.panel.browser.test_search_active());

        let actions = harness.key(egui::Key::F);
        assert!(actions.is_empty());
        assert!(!harness.panel.browser.test_search_active());
        assert_eq!(
            harness.panel.browser.test_view().active,
            Some(RelPath::parse("materials").unwrap())
        );
    }

    #[test]
    fn browser_tree_click_closes_whole_library_search_but_not_selected_folder() {
        let (state, _) = state_with_browser_library();
        let mut harness = Harness::new(state);
        harness.panel.browser.test_set_search("iron");
        let _ = harness.frame(Vec::new());
        let actions = harness.click_text("materials");
        assert!(actions.is_empty());
        assert!(
            !harness.panel.browser.test_search_active(),
            "Whole library closes the search on a tree pick"
        );
        assert_eq!(
            harness.panel.browser.test_view().active,
            Some(RelPath::parse("materials").unwrap())
        );

        harness.panel.browser.test_set_search("iron");
        let _ = harness.frame(Vec::new());
        let _ = harness.click_text("Selected folder");
        let _ = harness.click_text("shaders");
        assert!(
            harness.panel.browser.test_search_active(),
            "Selected folder keeps the search active and follows the tree pick"
        );
    }

    #[test]
    fn browser_tree_keyboard_navigates_selects_and_navigates() {
        let (state, _) = state_with_browser_library();
        let mut harness = Harness::new(state);
        let _ = harness.click_text("materials");
        assert!(harness.panel.browser.test_tree_focused());

        let _ = harness.key(egui::Key::ArrowDown);
        assert_eq!(
            harness.panel.browser.test_view().anchor,
            Some(RelPath::parse("shaders").unwrap()),
            "ArrowDown moves the tree selection to the next visible row"
        );
        let _ = harness.key(egui::Key::Home);
        assert!(
            harness
                .panel
                .browser
                .test_view()
                .selection
                .contains(&RelPath::parse("materials").unwrap())
        );
        let _ = harness.key_with(egui::Key::ArrowDown, Modifiers::SHIFT);
        assert_eq!(
            harness.panel.browser.test_view().selection.len(),
            2,
            "Shift+Arrow extends the visible tree range"
        );
        let _ = harness.key_with(egui::Key::A, Modifiers::CTRL);
        assert_eq!(harness.panel.browser.test_view().selection.len(), 2);
        let _ = harness.key(egui::Key::Escape);
        assert!(harness.panel.browser.test_view().selection.is_empty());

        let _ = harness.key(egui::Key::Home);
        let _ = harness.key(egui::Key::Enter);
        let view = harness.panel.browser.test_view();
        assert_eq!(
            view.active,
            Some(RelPath::parse("materials").unwrap()),
            "Enter navigates into the selected tree folder"
        );
        assert!(
            view.expanded
                .contains(&RelPath::parse("materials").unwrap())
        );
    }

    #[test]
    fn browser_content_keyboard_moves_in_grid_and_navigates_folders() {
        let (state, _) = state_with_browser_library();
        let mut harness = Harness::new(state);
        harness.panel.browser.test_set_active("materials");
        let _ = harness.click_text("brick");
        assert!(harness.panel.browser.test_content_focused());

        let _ = harness.key(egui::Key::ArrowRight);
        assert!(
            harness
                .panel
                .browser
                .test_view()
                .selection
                .contains(&RelPath::parse("materials/iron.mat").unwrap()),
            "ArrowRight moves to the next content cell"
        );
        let _ = harness.key_with(egui::Key::A, Modifiers::CTRL);
        assert_eq!(harness.panel.browser.test_view().selection.len(), 2);
        let _ = harness.key(egui::Key::Escape);
        assert!(harness.panel.browser.test_view().selection.is_empty());

        let _ = harness.key(egui::Key::ArrowDown);
        let view = harness.panel.browser.test_view();
        assert_eq!(
            view.selection,
            [RelPath::parse("materials/brick.mat").unwrap()]
                .into_iter()
                .collect(),
            "with no current cell the first arrow lands on the first cell"
        );
        let _ = harness.key_with(egui::Key::ArrowRight, Modifiers::SHIFT);
        assert_eq!(
            harness.panel.browser.test_view().selection.len(),
            2,
            "Shift+Arrow extends over the content grid's visible order"
        );

        harness.panel.browser.test_set_active("");
        let _ = harness.frame(Vec::new());
        let _ = harness.click_content_text("materials");
        let _ = harness.key(egui::Key::Enter);
        assert_eq!(
            harness.panel.browser.test_view().active,
            Some(RelPath::parse("materials").unwrap()),
            "Enter on a content folder navigates into it"
        );
    }

    #[test]
    fn browser_keyboard_opens_rename_and_delete_for_the_selection() {
        let (state, _) = state_with_browser_library();
        let mut harness = Harness::new(state);
        harness.panel.browser.test_set_active("materials");
        let _ = harness.click_text("brick");

        let _ = harness.key(egui::Key::F2);
        assert_eq!(harness.panel.browser.test_rename_buffer(), Some("brick"));
        let _ = harness.key(egui::Key::Escape);
        assert_eq!(harness.panel.browser.test_rename_buffer(), None);

        let _ = harness.click_text("brick");
        let _ = harness.key(egui::Key::Delete);
        let texts = harness.texts();
        assert!(
            texts
                .iter()
                .any(|text| text == "Delete Asset Library Entry"),
            "Delete opens the shared confirmation dialog: {texts:?}"
        );
    }

    #[test]
    fn browser_tree_f2_opens_and_cancels_inline_rename() {
        let (state, _) = state_with_browser_library();
        let mut harness = Harness::new(state);
        let _ = harness.click_text("materials");
        let _ = harness.key(egui::Key::F2);
        assert_eq!(
            harness.panel.browser.test_rename_buffer(),
            Some("materials")
        );
        let _ = harness.key(egui::Key::Escape);
        assert_eq!(
            harness.panel.browser.test_rename_buffer(),
            None,
            "tree-row inline rename cancels through the shared TreeView edit lifecycle"
        );
    }

    #[test]
    fn browser_zoom_slider_changes_grid_and_double_click_resets() {
        let (state, _) = state_with_browser_library();
        let mut harness = Harness::new(state);
        let slider = harness.browser_zoom_slider_rect();
        let _ = harness.click_at(pos2(slider.left() + 1.0, slider.center().y));
        assert_eq!(
            harness.panel.browser.test_view().content_icon_size,
            0.0,
            "the far left of the slider selects list mode"
        );

        let _ = harness.click_at(pos2(slider.right() - 1.0, slider.center().y));
        let size = harness.panel.browser.test_view().content_icon_size;
        assert!(
            size > 90.0,
            "the right edge commits a large grid size: {size}"
        );

        // Let egui's previous click streak age out before the double click.
        harness.time += 1.0;
        let _ = harness.double_click_at(slider.center());
        assert!(
            (harness.panel.browser.test_view().content_icon_size - CONTENT_ICON_DEFAULT).abs()
                < 0.001,
            "double-click resets the browser's grid size"
        );
    }

    #[test]
    fn browser_tags_come_from_the_selected_snapshot_for_search_and_editing() {
        let (mut state, id) = state_with_browser_library();
        let snapshot = state.asset_libraries.libraries[0]
            .snapshot
            .as_mut()
            .unwrap();
        for file in &mut snapshot.files {
            match file.path.as_str() {
                "materials/brick.mat" => {
                    file.tags = vec![String::from("CombatSystem/Buffer")];
                }
                "materials/iron.mat" => {
                    file.tags = vec![String::from("CombatSystem/Cooldown")];
                }
                _ => {}
            }
        }

        let mut harness = Harness::new(state);
        harness.panel.browser.test_set_search("cooldown");
        let texts = harness.texts();
        assert!(
            texts.iter().any(|text| text == "1 results"),
            "a bare word should find a Library file by its Tag: {texts:?}"
        );
        harness.panel.browser.test_set_search("");
        harness.panel.browser.test_set_active("materials");
        let _ = harness.frame(Vec::new());
        let _ = harness.secondary_click_text("brick");
        let _ = harness.click_text("Tag");
        let texts = harness.texts();
        for label in ["Create Tag…", "CombatSystem", "Buffer", "Cooldown"] {
            assert!(
                texts.iter().any(|text| text == label),
                "the Library Tag picker should show {label:?}: {texts:?}"
            );
        }

        let actions = harness.click_text("Cooldown");
        assert!(
            actions.iter().any(|action| matches!(
                action,
                Action::AssetLibraries(AssetLibrariesAction::SetTagRequested {
                    library,
                    paths,
                    tag,
                    attach: true,
                }) if *library == id
                    && paths == &vec![RelPath::parse("materials/brick.mat").unwrap()]
                    && tag.as_str() == "CombatSystem/Cooldown"
            )),
            "the selected file should receive the library-scoped Tag action: {actions:?}"
        );
    }

    #[test]
    fn creating_from_the_browser_menu_enters_inline_naming_after_the_rescan() {
        let (state, id) = state_with_browser_library();
        let mut harness = Harness::new(state);
        harness.panel.browser.test_set_active("materials");
        let _ = harness.frame(Vec::new());

        let create = harness.browser_create_rect();
        let _ = harness.click_at(create.center());
        let _ = harness.frame(Vec::new());
        assert!(
            harness.texts().iter().any(|text| text == "Folder"),
            "the Create menu is the Project panel's file-type table: {:?}",
            harness.texts()
        );
        let actions = harness.click_text("Folder");
        let expected = Action::AssetLibraries(AssetLibrariesAction::CreateEntryRequested {
            library: id,
            parent: RelPath::parse("materials").unwrap(),
            name: FileName::parse("New Folder").unwrap(),
            kind: CreateKind::Folder,
        });
        assert_eq!(actions, vec![expected]);

        let _ = reduce(&mut harness.state, actions.into_iter().next().unwrap());
        let generation = harness.state.asset_libraries.libraries[0].generation;
        let mut snapshot = harness.state.asset_libraries.libraries[0]
            .snapshot
            .clone()
            .unwrap();
        snapshot
            .directories
            .push(LibraryPath::parse("materials/New Folder").unwrap());
        let _ = harness.frame(Vec::new());
        let _ = reduce(
            &mut harness.state,
            Action::AssetLibraries(AssetLibrariesAction::Scanned {
                library: id,
                generation,
                result: Ok(snapshot),
            }),
        );
        let _ = harness.frame(Vec::new());
        assert_eq!(
            harness.panel.browser.test_rename_buffer(),
            Some("New Folder"),
            "the created row starts in inline naming"
        );

        harness.panel.browser.test_set_rename_buffer("Props");
        let _ = harness.frame(vec![Event::Key {
            key: egui::Key::Enter,
            physical_key: Some(egui::Key::Enter),
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        }]);
        let actions = harness.out.take();
        assert_eq!(
            actions,
            vec![Action::AssetLibraries(
                AssetLibrariesAction::RenameEntryRequested {
                    library: id,
                    path: RelPath::parse("materials/New Folder").unwrap(),
                    name: FileName::parse("Props").unwrap(),
                }
            )]
        );
    }

    #[test]
    fn a_rescan_that_drops_the_renamed_row_closes_the_orphaned_editor() {
        let (state, id) = state_with_browser_library();
        let mut harness = Harness::new(state);
        harness.panel.browser.test_set_active("materials");
        let _ = harness.frame(Vec::new());

        let create = harness.browser_create_rect();
        let _ = harness.click_at(create.center());
        let _ = harness.frame(Vec::new());
        let actions = harness.click_text("Folder");
        let _ = reduce(&mut harness.state, actions.into_iter().next().unwrap());

        // Land the rescan the create asked for, then make the new row vanish
        // under the editor: the next snapshot has the same generation but no
        // `New Folder` entry.
        let generation = harness.state.asset_libraries.libraries[0].generation;
        let mut snapshot = harness.state.asset_libraries.libraries[0]
            .snapshot
            .clone()
            .unwrap();
        snapshot
            .directories
            .push(LibraryPath::parse("materials/New Folder").unwrap());
        let _ = reduce(
            &mut harness.state,
            Action::AssetLibraries(AssetLibrariesAction::Scanned {
                library: id,
                generation,
                result: Ok(snapshot),
            }),
        );
        let _ = harness.frame(Vec::new());
        assert_eq!(
            harness.panel.browser.test_rename_buffer(),
            Some("New Folder")
        );

        let mut gone = harness.state.asset_libraries.libraries[0]
            .snapshot
            .clone()
            .unwrap();
        gone.directories
            .retain(|path| path.as_str() != "materials/New Folder");
        let _ = reduce(
            &mut harness.state,
            Action::AssetLibraries(AssetLibrariesAction::Scanned {
                library: id,
                generation,
                result: Ok(gone),
            }),
        );
        let _ = harness.frame(Vec::new());
        assert!(
            harness.panel.browser.test_rename_buffer().is_none(),
            "a rename whose row left the snapshot must not keep modal ownership forever"
        );
    }

    #[test]
    fn deleting_from_the_browser_asks_once_and_names_the_shared_source_effect() {
        let (state, id) = state_with_browser_library();
        let mut harness = Harness::new(state);
        harness.panel.browser.test_set_active("materials");
        let _ = harness.frame(Vec::new());

        let actions = harness.secondary_click_text("brick");
        assert!(
            actions.is_empty(),
            "opening a menu emits no action: {actions:?}"
        );
        let texts = harness.texts();
        assert!(texts.iter().any(|text| text == "Delete"), "{texts:?}");
        let _ = harness.click_text("Delete");
        let texts = harness.texts();
        assert!(
            texts
                .iter()
                .any(|text| text == "Delete Asset Library Entry"),
            "the menu opens the shared confirmation, not a direct delete: {texts:?}"
        );
        assert!(
            texts
                .iter()
                .any(|text| text.contains("affects every project bound to it")),
            "the dialog explains that this edits shared library source: {texts:?}"
        );

        let actions = harness.click_text("Delete");
        assert_eq!(
            actions,
            vec![Action::AssetLibraries(
                AssetLibrariesAction::DeleteEntriesRequested {
                    library: id,
                    paths: vec![RelPath::parse("materials/brick.mat").unwrap()],
                }
            )]
        );
    }

    #[test]
    fn browser_file_context_menu_offers_all_shared_commands_and_opens_library_files() {
        let (state, id) = state_with_browser_library();
        let mut harness = Harness::new(state);
        harness.panel.browser.test_set_active("materials");
        let _ = harness.frame(Vec::new());

        let actions = harness.secondary_click_text("brick");
        assert!(
            actions.is_empty(),
            "opening the browser menu emits no action: {actions:?}"
        );
        harness.time += 2.0;
        let texts = harness.texts();
        for label in [
            "Open",
            "Open With",
            "Create",
            "Tag",
            "Rename",
            "Copy Path",
            "Reveal",
            "Delete",
        ] {
            assert!(
                texts.iter().any(|text| text == label),
                "the browser file menu is missing {label}: {texts:?}"
            );
        }

        let actions = harness.click_text("Open");
        assert_eq!(
            actions,
            vec![Action::AssetLibraries(
                AssetLibrariesAction::OpenRequested {
                    library: id,
                    path: RelPath::parse("materials/brick.mat").unwrap(),
                }
            )]
        );
    }

    #[test]
    fn browser_open_with_browse_and_reveal_emit_library_file_actions() {
        let (state, id) = state_with_browser_library();
        let mut harness = Harness::new(state);
        harness.panel.browser.test_set_active("materials");
        let _ = harness.frame(Vec::new());
        let path = RelPath::parse("materials/brick.mat").unwrap();

        harness.time += 1.0;
        let _ = harness.secondary_click_text("brick");
        harness.time += 2.0;
        let _ = harness.click_text("Open With");
        harness.time += 2.0;
        let actions = harness.click_text("System default");
        assert_eq!(
            actions,
            vec![Action::AssetLibraries(
                AssetLibrariesAction::OpenWithRequested {
                    library: id,
                    path: path.clone(),
                    target: kairos_editor_core::ResolvedTarget::SystemDefault,
                }
            )]
        );

        harness.time += 1.0;
        let _ = harness.secondary_click_text("brick");
        harness.time += 2.0;
        let _ = harness.click_text("Open With");
        harness.time += 2.0;
        let actions = harness.click_text("Choose program…");
        assert_eq!(
            actions,
            vec![Action::AssetLibraries(
                AssetLibrariesAction::OpenWithBrowseRequested {
                    library: id,
                    path: path.clone(),
                }
            )]
        );

        harness.time += 1.0;
        let _ = harness.secondary_click_text("brick");
        harness.time += 2.0;
        let actions = harness.click_text("Reveal");
        assert_eq!(
            actions,
            vec![Action::AssetLibraries(
                AssetLibrariesAction::RevealRequested { library: id, path }
            )]
        );
    }

    #[test]
    fn browser_context_menu_renames_and_copies_the_library_relative_path() {
        let (state, _) = state_with_browser_library();
        let mut harness = Harness::new(state);
        harness.panel.browser.test_set_active("materials");
        let _ = harness.frame(Vec::new());

        let _ = harness.secondary_click_text("brick");
        harness.time += 2.0;
        let actions = harness.click_text("Rename");
        assert!(actions.is_empty(), "Rename is panel-local state");
        assert_eq!(
            harness.panel.browser.test_rename_buffer(),
            Some("brick"),
            "a file's inline rename edits its stem and keeps the extension"
        );
        let _ = harness.key(egui::Key::Escape);
        assert_eq!(harness.panel.browser.test_rename_buffer(), None);

        harness.time += 1.0;
        let _ = harness.secondary_click_text("brick");
        harness.time += 2.0;
        let output = harness.click_text_output("Copy Path");
        assert!(
            output
                .platform_output
                .commands
                .iter()
                .any(|command| matches!(
                    command,
                    egui::OutputCommand::CopyText(text) if text == "materials/brick.mat"
                )),
            "Copy Path writes the content-relative library path: {:?}",
            output.platform_output.commands
        );
    }

    #[test]
    fn browser_double_click_and_enter_open_library_files() {
        let (state, id) = state_with_browser_library();
        let mut harness = Harness::new(state);
        harness.panel.browser.test_set_active("materials");
        let _ = harness.frame(Vec::new());
        let expected = Action::AssetLibraries(AssetLibrariesAction::OpenRequested {
            library: id,
            path: RelPath::parse("materials/brick.mat").unwrap(),
        });

        let actions = harness.double_click_text("brick");
        assert!(
            actions.contains(&expected),
            "double-clicking a file asks the host to open it: {actions:?}"
        );

        harness.time += 1.0;
        let _ = harness.click_content_text("brick");
        let actions = harness.key(egui::Key::Enter);
        assert_eq!(
            actions,
            vec![expected],
            "Enter on the selected content file is the same open request"
        );
    }

    #[test]
    fn browser_drag_moves_content_and_tree_entries_across_panes() {
        let (state, id) = state_with_browser_library();
        let mut harness = Harness::new(state);
        harness.panel.browser.test_set_active("materials");
        let _ = harness.frame(Vec::new());
        let brick = harness.text_center_rightmost("brick");
        let shaders = harness.text_center_leftmost("shaders");
        let actions = harness.drag_pointer(brick, shaders);
        assert_eq!(
            actions,
            vec![Action::AssetLibraries(
                AssetLibrariesAction::MoveEntriesRequested {
                    library: id,
                    paths: vec![RelPath::parse("materials/brick.mat").unwrap()],
                    target: RelPath::parse("shaders").unwrap(),
                }
            )],
            "a content cell dropped on a tree folder is one library move"
        );

        let (state, id) = state_with_browser_library();
        let mut harness = Harness::new(state);
        harness.panel.browser.test_set_active("");
        let _ = harness.frame(Vec::new());
        let shaders = harness.text_center_leftmost("shaders");
        let materials = harness.text_center_rightmost("materials");
        let actions = harness.drag_pointer(shaders, materials);
        assert_eq!(
            actions,
            vec![Action::AssetLibraries(
                AssetLibrariesAction::MoveEntriesRequested {
                    library: id,
                    paths: vec![RelPath::parse("shaders").unwrap()],
                    target: RelPath::parse("materials").unwrap(),
                }
            )],
            "a tree folder dropped on a content folder is one library move"
        );
    }

    #[test]
    fn browser_move_onto_a_taken_name_opens_the_shared_blocked_dialog() {
        let (mut state, _) = state_with_browser_library();
        state.asset_libraries.libraries[0]
            .snapshot
            .as_mut()
            .unwrap()
            .directories
            .push(LibraryPath::parse("shaders/materials").unwrap());
        let mut harness = Harness::new(state);
        harness.panel.browser.test_set_active("");
        let _ = harness.frame(Vec::new());
        let materials = harness.text_center_leftmost("materials");
        let shaders = harness.text_center_rightmost("shaders");
        let actions = harness.drag_pointer(materials, shaders);
        assert!(
            actions.is_empty(),
            "a blocked move asks the host for nothing"
        );
        harness.time += 2.0;
        let texts = harness.texts();
        assert!(
            texts.iter().any(|text| text == "Cannot Move"),
            "the shared blocked dialog is shown: {texts:?}"
        );
        assert!(
            texts.iter().any(|text| text.contains("already exists")),
            "the dialog names the collision: {texts:?}"
        );
        let actions = harness.click_text("OK");
        assert!(actions.is_empty());
        let texts = harness.texts();
        assert!(!texts.iter().any(|text| text == "Cannot Move"));
    }

    #[test]
    fn browser_move_selects_and_reveals_the_destination_after_rescan() {
        let (state, id) = state_with_browser_library();
        let mut harness = Harness::new(state);
        harness.panel.browser.test_set_active("materials");
        let _ = harness.frame(Vec::new());
        let brick = harness.text_center_rightmost("brick");
        let shaders = harness.text_center_leftmost("shaders");
        let actions = harness.drag_pointer(brick, shaders);
        assert_eq!(actions.len(), 1);
        let _ = reduce(&mut harness.state, actions.into_iter().next().unwrap());
        let generation = harness.state.asset_libraries.libraries[0].generation;
        let mut snapshot = harness.state.asset_libraries.libraries[0]
            .snapshot
            .clone()
            .unwrap();
        snapshot.files.retain(|file| {
            file.path.as_str() != "materials/brick.mat"
                && file.path.as_str() != "materials/brick.mat.meta"
        });
        snapshot.files.push(library_file("shaders/brick.mat", 1));
        snapshot
            .files
            .push(library_file("shaders/brick.mat.meta", 6));
        snapshot.revision = LibraryRevision::new("moved-brick");
        let _ = harness.frame(Vec::new());
        let _ = reduce(
            &mut harness.state,
            Action::AssetLibraries(AssetLibrariesAction::Scanned {
                library: id,
                generation,
                result: Ok(snapshot),
            }),
        );
        let _ = harness.frame(Vec::new());
        let view = harness.panel.browser.test_view();
        let moved = RelPath::parse("shaders/brick.mat").unwrap();
        assert_eq!(view.active, Some(RelPath::parse("shaders").unwrap()));
        assert_eq!(view.anchor, Some(moved.clone()));
        assert_eq!(view.selection.len(), 1);
        assert!(view.selection.contains(&moved));
    }

    #[test]
    fn browser_escape_cancels_a_drag_without_moving() {
        let (state, _) = state_with_browser_library();
        let mut harness = Harness::new(state);
        harness.panel.browser.test_set_active("materials");
        let _ = harness.frame(Vec::new());
        let brick = harness.text_center_rightmost("brick");
        let shaders = harness.text_center_leftmost("shaders");
        let _ = harness.frame(vec![Event::PointerMoved(brick)]);
        let _ = harness.frame(vec![Event::PointerButton {
            pos: brick,
            button: PointerButton::Primary,
            pressed: true,
            modifiers: Modifiers::NONE,
        }]);
        let _ = harness.frame(vec![Event::PointerMoved(shaders)]);
        assert!(
            harness.panel.browser.test_drag_in_flight(),
            "the drag is in flight before Escape"
        );
        let _ = harness.frame(vec![Event::Key {
            key: egui::Key::Escape,
            physical_key: Some(egui::Key::Escape),
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        }]);
        assert!(!harness.panel.browser.test_drag_in_flight());
        let _ = harness.frame(vec![Event::PointerButton {
            pos: shaders,
            button: PointerButton::Primary,
            pressed: false,
            modifiers: Modifiers::NONE,
        }]);
        assert!(
            harness.out.take().is_empty(),
            "the release after Escape must not become a move"
        );
    }

    #[test]
    fn browser_dragging_out_of_the_window_emits_a_library_drag_out_with_its_preview() {
        let (state, id) = state_with_browser_library();
        let root = state.project.root.clone();
        let mut harness = Harness::new(state);
        harness.panel.browser.test_set_active("materials");
        let _ = harness.frame(Vec::new());
        let brick = harness.text_center_rightmost("brick");
        let actions = harness.drag_pointer(brick, pos2(2000.0, 100.0));
        assert_eq!(
            actions,
            vec![Action::AssetLibraries(
                AssetLibrariesAction::DragOutRequested {
                    library: id,
                    paths: vec![RelPath::parse("materials/brick.mat").unwrap()],
                    preview_icon: Some(
                        root.join("Preferences/Textures/project/types/material.png")
                    ),
                }
            )],
        );
        assert!(!harness.panel.browser.test_drag_in_flight());
    }

    #[test]
    fn browser_tree_context_create_arms_the_rename_in_the_tree_pane() {
        let (state, id) = state_with_browser_library();
        let mut harness = Harness::new(state);
        harness.panel.browser.test_set_active("materials");
        let _ = harness.frame(Vec::new());
        let _ = harness.secondary_click_text("shaders");
        harness.time += 2.0;
        let _ = harness.click_text("Create");
        harness.time += 2.0;
        let actions = harness.click_text("Folder");
        assert_eq!(
            actions,
            vec![Action::AssetLibraries(
                AssetLibrariesAction::CreateEntryRequested {
                    library: id,
                    parent: RelPath::parse("shaders").unwrap(),
                    name: FileName::parse("New Folder").unwrap(),
                    kind: CreateKind::Folder,
                }
            )]
        );
        let _ = reduce(&mut harness.state, actions.into_iter().next().unwrap());
        let generation = harness.state.asset_libraries.libraries[0].generation;
        let mut snapshot = harness.state.asset_libraries.libraries[0]
            .snapshot
            .clone()
            .unwrap();
        snapshot
            .directories
            .push(LibraryPath::parse("shaders/New Folder").unwrap());
        let _ = harness.frame(Vec::new());
        let _ = reduce(
            &mut harness.state,
            Action::AssetLibraries(AssetLibrariesAction::Scanned {
                library: id,
                generation,
                result: Ok(snapshot),
            }),
        );
        let _ = harness.frame(Vec::new());
        assert_eq!(
            harness.panel.browser.test_rename_buffer(),
            Some("New Folder")
        );
        assert_eq!(
            harness.panel.browser.test_rename_pane(),
            Some(crate::panels::project::Pane::Tree)
        );
    }
}
