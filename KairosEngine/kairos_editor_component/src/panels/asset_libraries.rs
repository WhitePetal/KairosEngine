//! Asset Libraries manager: one selectable list of the libraries bound to this
//! project, the detail of the selected library, and its embedded
//! ProjectPanel-shaped content browser when a snapshot is available.
//!
//! The panel is a view over `EditorState::asset_libraries`; it never touches a
//! library file. The list is one column on purpose (like Blender's Asset
//! Libraries preferences): every bound library is a row, the `+` and `−` cells
//! are the connected pair hanging under the list's right edge (the shared List
//! widget's footer), and the area under the list always describes the selected
//! library. The browser (see `browser.rs`) replaces the former read-only Entries
//! text list: it browses a library snapshot and, for local libraries, requests
//! create/delete operations; the panel itself still never touches the file
//! system. Binding an existing local folder or creating a new local library
//! both go through the host. Refresh asks the host for a rescan, Remove deletes
//! only the binding declaration — never library content — and the browser's own
//! create/delete actions go through separate Asset Libraries effects.
//!
//! A row only labels its source (`Local` / `Git`); the detail pane's Binding
//! row names the scope: `This machine` (`Library/asset_libraries.toml`) or
//! `Project shared` (`kairos.libraries.toml`). Git bindings are added from a
//! repository URL as a shared read-only source. Their snapshot gets the same
//! browser in read-only mode: folders, search, selection and Copy Path work,
//! while create/rename/delete/move/tag/reveal and opening uncached content are
//! omitted. A Git add in flight is shown as a pending row after the real
//! libraries until the host resolves it.
//!
//! # View state
//!
//! Selection, the neighbour to select after a removal, the pending Git add
//! selection, the Add Git dialog step and the read/acknowledge state of the error alert are panel view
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
pub mod import_dialog;
mod initialize;
pub mod publish_dialog;
mod style;
pub mod update_dialog;

use std::collections::HashSet;

use egui::{
    Align, Color32, CornerRadius, Id, Key, Layout, Margin, Rect, Response, Sense, Stroke, Ui,
    WidgetText, pos2, vec2,
};
use kairos_editor_asset_library::{BindingScope, LibraryId, LibrarySource, validate_git_url};
use kairos_editor_core::project::FileName;
use kairos_editor_core::{
    Action, AssetLibrariesAction, AssetLibrariesState, LibraryBindingState, PendingLibraryAdd,
};
use kairos_editor_widgets::button::{Button, ButtonAlign, ButtonStyle};
use kairos_editor_widgets::color::ColorExt;
use kairos_editor_widgets::divider::Divider;
use kairos_editor_widgets::field::{FieldStyle, ListChromeStyle, TextField};
use kairos_editor_widgets::menu;
use kairos_editor_widgets::modal::{Modal, ModalButton, ModalChoice, ModalRole};
use kairos_editor_widgets::style::StyleFile;
use kairos_editor_widgets::text::TextStyle;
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

/// Stable id of one pending Git add row: tests click the real row through it.
fn pending_row_id(request: u64) -> Id {
    Id::unique(("kairos.asset-libraries.pending-row", request))
}

/// Stable id of one library's Refresh button.
fn refresh_button_id(library: LibraryId) -> Id {
    Id::unique(("kairos.asset-libraries.refresh", library))
}

fn recover_origins_button_id(library: LibraryId) -> Id {
    Id::unique(("kairos.asset-libraries.recover-origins", library))
}

/// Stable id of one library's index-repair button.
fn repair_index_button_id(library: LibraryId) -> Id {
    Id::unique(("kairos.asset-libraries.repair-index", library))
}

fn publish_selection_button_id(library: LibraryId) -> Id {
    Id::unique(("kairos.asset-libraries.publish-selection", library))
}

/// Stable id of one library's Check for Updates button.
fn check_updates_button_id(library: LibraryId) -> Id {
    Id::unique(("kairos.asset-libraries.check-updates", library))
}

/// Stable id of the name field in the Create Local Library dialog.
fn create_name_id() -> Id {
    Id::unique("kairos.asset-libraries.create.name")
}

/// Stable id of the repository URL field in the Add Git Repository dialog.
fn git_url_id() -> Id {
    Id::unique("kairos.asset-libraries.git.url")
}

/// Stable id of the branch dropdown trigger in the Add Git dialog.
fn git_branch_trigger_id() -> Id {
    Id::unique("kairos.asset-libraries.git.branch-trigger")
}

/// Stable id of one branch menu item in the Add Git dialog.
fn git_branch_item_id(branch: &str) -> Id {
    Id::unique(("kairos.asset-libraries.git.branch-item", branch))
}

/// The dialog's two buttons, in the shared modal's left-to-right order.
const CREATE_LOCAL_BUTTONS: [ModalButton<'static>; 2] = [
    ModalButton::new("Cancel", ModalRole::Default),
    ModalButton::new("Create", ModalRole::Default),
];

/// The URL step of the Add Git dialog: Cancel and Fetch Branches.
const ADD_GIT_URL_BUTTONS: [ModalButton<'static>; 2] = [
    ModalButton::new("Cancel", ModalRole::Default),
    ModalButton::new("Fetch Branches", ModalRole::Default),
];

/// The branch step of the Add Git dialog: Cancel, Back and Add.
const ADD_GIT_BRANCH_BUTTONS: [ModalButton<'static>; 3] = [
    ModalButton::new("Cancel", ModalRole::Default),
    ModalButton::new("Back", ModalRole::Default),
    ModalButton::new("Add", ModalRole::Default),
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
    select_pending: Option<u64>,
    add_local: bool,
    add_git: bool,
    create_local: bool,
    initialize: bool,
    refresh: Option<LibraryId>,
    check_updates: Option<LibraryId>,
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

/// Which step of the two-step Add Git dialog is showing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum GitDialogStep {
    Url,
    Branches,
}

/// The open Add Git Repository dialog. All of it is disposable panel state.
#[derive(Default)]
struct AddGitDialog {
    /// The URL step's field, preserved when walking Back from the branch step.
    url: String,
    /// The branch step is only reached after this dialog receives a branch
    /// probe for the URL it explicitly fetched.
    step: GitDialogStep,
    /// True after Fetch Branches was issued for `requested_url`.
    awaiting_branches: bool,
    /// The URL for which this dialog issued Fetch Branches. A probe left over
    /// from an earlier dialog cannot match because this starts as `None`.
    requested_url: Option<String>,
    /// Inline validation error for the URL step.
    error: Option<String>,
    /// The field that should take (or keep) keyboard focus on the next frame.
    focus_url: bool,
    /// The chosen branch on the branch step.
    selected_branch: Option<String>,
    /// Set when Add is pressed without a branch selection.
    branch_error: bool,
}

impl Default for GitDialogStep {
    fn default() -> Self {
        Self::Url
    }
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
    /// The selected pending Git add, when the detail pane describes an add in
    /// flight instead of a real binding. Cleared as soon as that request leaves
    /// `AssetLibrariesState::pending_git_adds`.
    selected_pending: Option<u64>,
    /// Where the selected row sat, so a removal can pick its neighbour.
    selected_index: usize,
    /// The LibraryIds the previous pass saw. An id that appears on a later
    /// pass is a completed Add/Create and becomes the selection, so the new
    /// library's detail is immediately visible.
    known: Vec<LibraryId>,
    /// The Create Local Library dialog, while one is open.
    create_local: Option<CreateLocalDialog>,
    /// The Add Git Repository dialog, while one is open.
    add_git: Option<AddGitDialog>,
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
            selected_pending: None,
            selected_index: 0,
            known: Vec::new(),
            create_local: None,
            add_git: None,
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
        self.sync_selection(&state.libraries, &state.pending_git_adds);
        let selected_pending = self.selected_pending;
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

                list_section(
                    ui,
                    &style,
                    frame,
                    state,
                    selected,
                    selected_pending,
                    &mut commands,
                );

                let pending_selected = selected_pending.and_then(|request| {
                    state
                        .pending_git_adds
                        .iter()
                        .find(|pending| pending.request == request)
                });
                let selected_library = selected.and_then(|library| state.library(library));
                if pending_selected.is_some() || selected_library.is_some() {
                    ui.add_space(style.section_gap);
                    ui.add(
                        Divider::horizontal()
                            .thickness(1.0)
                            .color(style.divider.to_egui()),
                    );
                    ui.add_space(style.section_gap);
                    if let Some(pending) = pending_selected {
                        pending_detail_section(ui, &style, pending);
                    } else if let Some(row) = selected_library {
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
                }
            });

        self.apply_commands(state, commands, out);

        initialize::show(ui, frame, out);
        if self.create_local.is_some() {
            self.create_local_dialog(ui, frame, out);
        }
        if self.add_git.is_some() {
            self.add_git_dialog(ui, frame, out);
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
    /// Keep the selection pointing at a live library or a live pending add
    /// without ever inventing one from nothing. A missing library id falls
    /// back to its old index (the next row, or the last row when the list
    /// shrank); a pending request that left the state is forgotten so the
    /// real library selection (or the newly installed library) takes over.
    fn sync_selection(
        &mut self,
        libraries: &[LibraryBindingState],
        pending_git_adds: &[PendingLibraryAdd],
    ) {
        if let Some(request) = self.selected_pending
            && !pending_git_adds
                .iter()
                .any(|pending| pending.request == request)
        {
            self.selected_pending = None;
        }

        let added = libraries
            .iter()
            .map(|row| row.binding.id)
            .filter(|id| !self.known.contains(id))
            .collect::<Vec<_>>();
        self.known = libraries.iter().map(|row| row.binding.id).collect();

        // A pending add owns the detail pane while it exists. Its completion
        // clears that selection above, then the normal real-library rules
        // below (including selecting a just-installed library) run.
        if self.selected_pending.is_some() {
            if let Some(selected) = self.selected
                && let Some(index) = libraries.iter().position(|row| row.binding.id == selected)
            {
                self.selected_index = index;
            }
            return;
        }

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
        if let Some(request) = commands.select_pending {
            self.selected_pending = Some(request);
        }
        if let Some(library) = commands.select {
            self.selected_pending = None;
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
        if commands.initialize {
            out.push(Action::AssetLibraries(AssetLibrariesAction::Initialize(
                kairos_editor_core::asset_libraries::InitializeAction::Choose,
            )));
        }
        if commands.create_local {
            self.create_local = Some(CreateLocalDialog {
                focus: true,
                ..CreateLocalDialog::default()
            });
        }
        if commands.add_git {
            self.add_git = Some(AddGitDialog {
                focus_url: true,
                ..AddGitDialog::default()
            });
        }
        if let Some(library) = commands.refresh {
            out.push(Action::AssetLibraries(
                AssetLibrariesAction::RefreshRequested { library },
            ));
        }
        if let Some(library) = commands.check_updates {
            out.push(Action::AssetLibraries(
                AssetLibrariesAction::CheckForUpdatesRequested { library },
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

    /// Draw the two-step Add Git Repository dialog.
    ///
    /// Step one validates the repository URL locally and asks the host for the
    /// remote's branches. Only a probe this dialog requested for its current
    /// URL can advance it to step two; leaving and reopening the dialog starts
    /// at the URL step even when the slice still remembers an older probe.
    /// Step two selects one returned branch and hands the final shared Git
    /// binding request to the host. Cancel, Escape and the title close circle
    /// dismiss the disposable view state without an action.
    fn add_git_dialog(&mut self, ui: &mut Ui, frame: &Frame, out: &mut UiOut) {
        let Some(mut dialog) = self.add_git.take() else {
            return;
        };
        let state = &frame.state.asset_libraries;
        let style = self.style.clone();
        let modal_style = frame.modal_style();
        let mut field_style = frame.field_style();
        // Match the Create dialog's measured field height so the egui caret
        // fits inside the field instead of being clipped.
        let field_font = field_style.text.font_id(ui.style());
        let field_row_height = ui.fonts_mut(|fonts| fonts.row_height(&field_font));
        field_style.height = field_style.height.max(field_row_height.ceil() + 8.0);

        let url_id = git_url_id();
        let url_had_focus = ui.memory(|memory| memory.has_focus(url_id));
        let enter_pressed = ui.input(|input| input.key_pressed(Key::Enter));

        // Only a probe requested by this dialog instance for this exact URL
        // can advance it. A loaded probe left by an earlier dialog is ignored.
        let probe_matches_request = |dialog: &AddGitDialog| {
            dialog.step == GitDialogStep::Url
                && dialog.awaiting_branches
                && dialog.requested_url.as_deref() == Some(dialog.url.as_str())
        };
        if probe_matches_request(&dialog)
            && let Some(probe) = state.git_branches.as_ref()
            && probe.url == dialog.url
            && !probe.loading
            && probe.error.is_none()
        {
            dialog.step = GitDialogStep::Branches;
            let ordered = ordered_branch_names(&probe.branches, probe.default_branch.as_deref());
            dialog.selected_branch = probe
                .default_branch
                .clone()
                .filter(|default| ordered.iter().any(|branch| branch == default))
                .or_else(|| ordered.first().cloned());
            dialog.branch_error = false;
            dialog.error = None;
        }

        let matching_probe = if probe_matches_request(&dialog) {
            state
                .git_branches
                .as_ref()
                .filter(|probe| probe.url == dialog.url)
        } else {
            None
        };
        let fetching = matching_probe.is_some_and(|probe| probe.loading);
        let probe_error = matching_probe.and_then(|probe| probe.error.as_deref());
        let mut fetch = false;
        let mut add = false;

        let choice = match dialog.step {
            GitDialogStep::Url => {
                Modal::new("asset-libraries-add-git", "Add Git Repository", "")
                    .buttons(&ADD_GIT_URL_BUTTONS)
                    .show_ui(ui, &modal_style, |ui| {
                        ui.add(
                            egui::Label::new(style.body().rich(
                                "Bind a Git Asset Library from a repository URL. First fetch its \
                                 branches, then choose the branch to use. The editor reads only \
                                 the manifest and metadata index; authentication uses your Git \
                                 configuration.",
                            ))
                            .wrap(),
                        );

                        ui.add_space(10.0);
                        ui.label(
                            style
                                .secondary()
                                .strong()
                                .rich("Repository URL (HTTPS or SSH)"),
                        );
                        ui.add_space(3.0);
                        if dialog.focus_url {
                            ui.memory_mut(|memory| memory.request_focus(url_id));
                        }
                        let (url_rect, _) = ui.allocate_exact_size(
                            vec2(ui.available_width(), field_style.height),
                            Sense::hover(),
                        );
                        let url_field = TextField::new(url_id, &mut dialog.url, &field_style)
                            .show(ui, url_rect);
                        ui.add_space(4.0);
                        if let Some(error) = &dialog.error {
                            warning_line(ui, &style, error);
                            ui.add_space(3.0);
                        } else if let Some(error) = probe_error {
                            warning_line(ui, &style, error);
                            ui.add_space(3.0);
                        }
                        ui.add(
                            egui::Label::new(style.secondary().rich(
                                "HTTPS, SSH (git@host:owner/repo.git), or a local Git path.",
                            ))
                            .wrap(),
                        );
                        if fetching {
                            ui.add_space(8.0);
                            ui.horizontal(|ui| {
                                ui.spinner();
                                ui.label(style.secondary().rich("Fetching branches…"));
                            });
                        }

                        // Enter in the focused URL field fetches branches.
                        // Consume it before the shared modal's button row
                        // would press Cancel, its first non-danger button.
                        let url_has_focus = url_had_focus || url_field.response.has_focus();
                        if dialog.focus_url && url_has_focus {
                            dialog.focus_url = false;
                        }
                        if enter_pressed && url_has_focus {
                            ui.input_mut(|input| {
                                input.consume_key(egui::Modifiers::NONE, Key::Enter);
                            });
                            fetch = true;
                        }
                    })
            }
            GitDialogStep::Branches => {
                let (branches, default_branch) = state
                    .git_branches
                    .as_ref()
                    .filter(|probe| probe.url == dialog.url)
                    .map(|probe| {
                        (
                            ordered_branch_names(&probe.branches, probe.default_branch.as_deref()),
                            probe.default_branch.clone(),
                        )
                    })
                    .unwrap_or_default();
                Modal::new("asset-libraries-add-git", "Add Git Repository", "")
                    .buttons(&ADD_GIT_BRANCH_BUTTONS)
                    .show_ui(ui, &modal_style, |ui| {
                        ui.add(
                            egui::Label::new(style.body().rich(
                                "Choose the branch to bind. The Git library is read-only and \
                                 shared with this project once added; a branch binding can \
                                 publish commits while the Library Browser stays read-only.",
                            ))
                            .wrap(),
                        );
                        ui.add_space(10.0);
                        ui.label(style.secondary().strong().rich("Repository URL"));
                        ui.add_space(3.0);
                        ui.add(egui::Label::new(style.body().rich(dialog.url.clone())).wrap());
                        ui.add_space(10.0);
                        ui.label(style.secondary().strong().rich("Branch"));
                        ui.add_space(3.0);
                        if branches.is_empty() {
                            warning_line(
                                ui,
                                &style,
                                "No branches were returned by this repository.",
                            );
                        } else if branch_dropdown(
                            ui,
                            &field_style,
                            &branches,
                            default_branch.as_deref(),
                            &mut dialog.selected_branch,
                        ) {
                            dialog.branch_error = false;
                        }
                        if dialog.branch_error {
                            ui.add_space(4.0);
                            warning_line(ui, &style, "Select a branch before adding the library.");
                        }

                        // A form dialog's Enter submits the branch choice
                        // instead of letting the modal press Cancel.
                        if enter_pressed {
                            ui.input_mut(|input| {
                                input.consume_key(egui::Modifiers::NONE, Key::Enter);
                            });
                            if dialog.selected_branch.is_some() {
                                add = true;
                            } else {
                                dialog.branch_error = true;
                            }
                        }
                    })
            }
        };

        let mut back = false;
        match dialog.step {
            GitDialogStep::Url => match choice {
                Some(ModalChoice::Button(1)) => fetch = true,
                Some(_) => return,
                None => {}
            },
            GitDialogStep::Branches => match choice {
                Some(ModalChoice::Button(1)) => back = true,
                Some(ModalChoice::Button(2)) => add = true,
                Some(_) => return,
                None => {}
            },
        }

        if back {
            dialog.step = GitDialogStep::Url;
            dialog.awaiting_branches = false;
            dialog.requested_url = None;
            dialog.selected_branch = None;
            dialog.branch_error = false;
            dialog.error = None;
            dialog.focus_url = true;
            self.add_git = Some(dialog);
            return;
        }

        if fetch {
            if fetching {
                // The branch lookup is already in flight; keep the dialog
                // open without issuing a duplicate request.
                self.add_git = Some(dialog);
                return;
            }
            let url = dialog.url.trim().to_owned();
            if let Err(message) = validate_git_url(&url) {
                dialog.error = Some(message);
                dialog.focus_url = true;
                self.add_git = Some(dialog);
            } else {
                dialog.url = url.clone();
                dialog.error = None;
                dialog.awaiting_branches = true;
                dialog.requested_url = Some(url.clone());
                dialog.selected_branch = None;
                dialog.branch_error = false;
                out.push(Action::AssetLibraries(
                    AssetLibrariesAction::ListGitBranchesRequested { url },
                ));
                self.add_git = Some(dialog);
            }
            return;
        }

        if add {
            let Some(branch) = dialog.selected_branch.clone() else {
                dialog.branch_error = true;
                self.add_git = Some(dialog);
                return;
            };
            out.push(Action::AssetLibraries(
                AssetLibrariesAction::AddGitRepositoryRequested {
                    url: dialog.url.trim().to_owned(),
                    reference: Some(branch),
                },
            ));
            return;
        }

        self.add_git = Some(dialog);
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

/// The immediate validation line of an Asset Libraries form. Operation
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
    selected_pending: Option<u64>,
    commands: &mut Commands,
) {
    let libraries = &state.libraries;
    let pending_git_adds = &state.pending_git_adds;

    ui.label(style.body().strong().rich("Libraries"));
    ui.add_space(4.0);

    let cap = (ui.available_height() * style.list_max_fraction)
        .min(style.list_max_height)
        .max(style.list_min_height);
    let row_count = libraries.len() + pending_git_adds.len();
    let viewport = (row_count as f32 * style.row_height + 2.0)
        .max(style.list_min_height)
        .min(cap);
    let list_width = ui.available_width();
    let field_style = frame.field_style();
    let menu_style = field_style.menu.clone();
    let chrome = frame.list_style().tokens(&field_style);
    let selected_real = if selected_pending.is_some() {
        None
    } else {
        selected
    };
    let remove_enabled = selected_real.is_some_and(|id| {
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
                    if libraries.is_empty() && pending_git_adds.is_empty() {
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
                                    let selected_here = selected_pending.is_none()
                                        && Some(row.binding.id) == selected;
                                    let response = library_row(ui, style, row, selected_here);
                                    if response.clicked() {
                                        commands.select = Some(row.binding.id);
                                    }
                                }
                                for pending in pending_git_adds {
                                    let selected_here = selected_pending == Some(pending.request);
                                    let response =
                                        pending_git_row(ui, style, pending, selected_here);
                                    if response.clicked() {
                                        commands.select_pending = Some(pending.request);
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
            selected_real,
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
            if menu::menu_item(ui, "Add Git Repository…").clicked() {
                commands.add_git = true;
            }
            menu::menu_separator(ui);
            if menu::menu_item(ui, "Create Local Library…").clicked() {
                commands.create_local = true;
            }
            if menu::menu_item(ui, "Initialize as Library…").clicked() {
                commands.initialize = true;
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

/// Branch names in display order: the remote default first when it is in the
/// returned list, then the remaining branches in the host's order, de-duplicated.
fn ordered_branch_names(branches: &[String], default_branch: Option<&str>) -> Vec<String> {
    let mut ordered = Vec::with_capacity(branches.len());
    if let Some(default) = default_branch
        && branches.iter().any(|branch| branch == default)
    {
        ordered.push(default.to_owned());
    }
    for branch in branches {
        if !ordered.iter().any(|existing| existing == branch) {
            ordered.push(branch.clone());
        }
    }
    ordered
}

/// The full-width branch dropdown in the Add Git dialog's second step. Its
/// trigger and popup reuse the shared EditorField/Menu look: the trigger shows
/// the current branch and a caret, and the popup rows carry the selected check
/// with the remote default branch labelled `(Default)`.
fn branch_dropdown(
    ui: &mut Ui,
    field: &FieldStyle,
    branches: &[String],
    default_branch: Option<&str>,
    selected: &mut Option<String>,
) -> bool {
    let id = git_branch_trigger_id();
    let open = egui::Popup::is_id_open(ui.ctx(), id.with("popup"));
    let (rect, _) =
        ui.allocate_exact_size(vec2(ui.available_width(), field.height), Sense::hover());
    let hovered = ui.rect_contains_pointer(rect);
    let outline = if open {
        field.accent
    } else if hovered {
        field.edge_hover
    } else {
        field.menu_button_edge
    };
    let current = selected.as_deref().unwrap_or("");
    let response = ui
        .put(
            rect,
            Button::new(current, &field.menu_button_style(outline))
                .id(id)
                .width(rect.width())
                .height(rect.height())
                .caret()
                .selected(open),
        )
        .on_hover_cursor(egui::CursorIcon::PointingHand);

    let selected_now = selected.clone();
    let mut chosen = None;
    egui::Popup::menu(&response)
        .style(field.menu.style_modifier())
        .gap(1.0)
        .width(rect.width().max(field.menu.popup_min_width))
        .show(|ui| {
            egui::ScrollArea::vertical()
                .id_salt("kairos.asset-libraries.git.branch-menu")
                .max_height(220.0)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    for branch in branches {
                        let is_default = default_branch == Some(branch.as_str());
                        let is_selected = selected_now.as_deref() == Some(branch.as_str());
                        if branch_menu_choice(ui, &field.menu, branch, is_default, is_selected) {
                            chosen = Some(branch.clone());
                            ui.close();
                        }
                    }
                });
        });
    if let Some(branch) = chosen {
        *selected = Some(branch);
        true
    } else {
        false
    }
}

/// One branch row in the dropdown popup, with the shared menu checks and
/// sizing. The selected current branch paints a vector check in the leading
/// column; the menu label reserves that column for every choice.
fn branch_menu_choice(
    ui: &mut Ui,
    menu: &menu::MenuStyle,
    branch: &str,
    is_default: bool,
    selected: bool,
) -> bool {
    let label = if is_default {
        format!("{branch}  (Default)")
    } else {
        branch.to_owned()
    };
    let height = menu.item_height;
    let width = ui.available_width();
    let (row, _) = ui.allocate_exact_size(vec2(width, height), Sense::hover());
    let hovered = ui.rect_contains_pointer(row);
    let color = if selected || hovered {
        Color32::WHITE
    } else {
        menu.text
    };
    let style = ButtonStyle::new(TextStyle::sized(color, menu.text_size))
        .fills(menu.item_fill, menu.item_hover_fill, menu.item_active_fill)
        .corner_radius(menu.item_corner_radius)
        .padding(vec2(menu.item_padding.x + 14.0, menu.item_padding.y))
        .height(height);
    let response = ui.put(
        row,
        Button::new(&label, &style)
            .id(git_branch_item_id(branch))
            .width(width)
            .height(height)
            .selected(selected),
    );
    if selected {
        paint_check(
            ui,
            pos2(row.left() + menu.item_padding.x + 4.0, row.center().y),
            10.0,
            color,
        );
    }
    response.clicked()
}

/// Draw the popup's selected check mark as two vector segments because the
/// editor fonts have no check glyph.
fn paint_check(ui: &Ui, center: egui::Pos2, size: f32, colour: Color32) {
    let stroke = Stroke::new((size * 0.16).max(1.2), colour);
    let left = pos2(center.x - size * 0.45, center.y + size * 0.02);
    let low = pos2(center.x - size * 0.1, center.y + size * 0.32);
    let right = pos2(center.x + size * 0.45, center.y - size * 0.32);
    ui.painter().line_segment([left, low], stroke);
    ui.painter().line_segment([low, right], stroke);
}

/// The repository name shown for a pending Git add: the last `/` or `:` path
/// segment without a `.git` suffix, falling back to `Git Library`.
fn pending_library_name(url: &str) -> String {
    let segment = url
        .rsplit(|character| character == '/' || character == ':')
        .next()
        .unwrap_or("");
    let name = segment.strip_suffix(".git").unwrap_or(segment);
    if name.is_empty() {
        String::from("Git Library")
    } else {
        name.to_owned()
    }
}

/// Paint one skin-coloured indeterminate progress track. The accent segment
/// travels left-to-right and back while the editor keeps repainting; callers
/// choose the geometry so the same animation works inside a row or a detail.
fn paint_indeterminate_progress(ui: &Ui, track: Rect, style: &AssetLibrariesPanelStyle) {
    if track.width() <= 1.0 || track.height() <= 0.0 {
        return;
    }
    let radius = CornerRadius::same((track.height() * 0.5).round().max(1.0) as u8);
    ui.painter()
        .rect_filled(track, radius, style.list_border.to_egui());
    let segment_width = (track.width() * 0.28).max(18.0).min(track.width());
    let travel = (track.width() - segment_width).max(0.0);
    let phase = ((ui.input(|input| input.time) / 1.3) % 1.0) as f32;
    let triangle = if phase < 0.5 {
        phase * 2.0
    } else {
        (1.0 - phase) * 2.0
    };
    let segment = Rect::from_min_size(
        pos2(track.left() + travel * triangle, track.top()),
        vec2(segment_width, track.height()),
    );
    ui.painter()
        .rect_filled(segment, radius, style.accent.to_egui());
    ui.ctx()
        .request_repaint_after(std::time::Duration::from_millis(16));
}

/// One selectable library row: library icon and name at the left, source
/// (plus a warning glyph when the last scan failed or the index is stale) at
/// the right.
fn library_row(
    ui: &mut Ui,
    style: &AssetLibrariesPanelStyle,
    row: &LibraryBindingState,
    selected: bool,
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

    // A scanning row reserves the same bottom strip for its progress track as
    // a pending Git add, so the shared 24 px row stays balanced.
    let content_center_y = if row.scanning {
        rect.center().y - 1.0
    } else {
        rect.center().y
    };
    let icon_rect = Rect::from_min_size(
        pos2(
            rect.left() + style.row_inset,
            content_center_y - style.icon_size * 0.5,
        ),
        vec2(style.icon_size, style.icon_size),
    );
    paint_library_icon(ui, icon_rect, style, row);

    let (meta, warning) = row_meta(row);
    let meta_style = if warning {
        style.secondary().color(style.warning.to_egui())
    } else {
        style.secondary()
    };
    let meta_galley = meta_style.layout(ui, &meta);
    let meta_left = rect.right() - style.row_inset - meta_galley.size().x;
    let meta_top = content_center_y - meta_galley.size().y * 0.5;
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
    let name_top = content_center_y - name_galley.size().y * 0.5;
    ui.painter()
        .with_clip_rect(name_clip.intersect(ui.clip_rect()))
        .galley(
            pos2(text_left, name_top),
            name_galley,
            name_style.text_color(),
        );

    if row.scanning {
        let track = Rect::from_min_max(
            pos2(rect.left() + style.row_inset, rect.bottom() - 4.0),
            pos2(rect.right() - style.row_inset, rect.bottom() - 1.0),
        );
        paint_indeterminate_progress(ui, track, style);
    }

    response
}

/// One in-flight Add Git Library row: default icon, derived repository name,
/// `Git · Adding…` at the right and an indeterminate progress track along the
/// bottom edge so it stays readable within the shared 24 px row height.
fn pending_git_row(
    ui: &mut Ui,
    style: &AssetLibrariesPanelStyle,
    pending: &PendingLibraryAdd,
    selected: bool,
) -> Response {
    let (rect, _) =
        ui.allocate_exact_size(vec2(ui.available_width(), style.row_height), Sense::hover());
    let response = ui.interact(rect, pending_row_id(pending.request), Sense::click());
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

    let content_center_y = rect.center().y - 1.0;
    let icon_rect = Rect::from_min_size(
        pos2(
            rect.left() + style.row_inset,
            content_center_y - style.icon_size * 0.5,
        ),
        vec2(style.icon_size, style.icon_size),
    );
    ui_image::paint(ui, icon_rect, &style.default_icon, Color32::WHITE);

    let meta = "Git · Adding…";
    let meta_style = style.secondary();
    let meta_galley = meta_style.layout(ui, meta);
    let meta_left = rect.right() - style.row_inset - meta_galley.size().x;
    let meta_top = content_center_y - meta_galley.size().y * 0.5;
    painter.galley(
        pos2(meta_left, meta_top),
        meta_galley,
        meta_style.text_color(),
    );

    let name = pending_library_name(&pending.url);
    let name_style = if selected {
        style.body().strong().color(style.title_text.to_egui())
    } else {
        style.body().strong()
    };
    let name_galley = name_style.layout(ui, &name);
    let text_left = icon_rect.right() + style.icon_gap;
    let name_clip = Rect::from_min_max(
        pos2(text_left, rect.top()),
        pos2((meta_left - 8.0).max(text_left), rect.bottom()),
    );
    let name_top = content_center_y - name_galley.size().y * 0.5;
    ui.painter()
        .with_clip_rect(name_clip.intersect(ui.clip_rect()))
        .galley(
            pos2(text_left, name_top),
            name_galley,
            name_style.text_color(),
        );

    let track = Rect::from_min_max(
        pos2(rect.left() + style.row_inset, rect.bottom() - 4.0),
        pos2(rect.right() - style.row_inset, rect.bottom() - 1.0),
    );
    paint_indeterminate_progress(ui, track, style);
    response
}

/// Use only the host decision. Drawing a list and its details must not
/// probe an unavailable disk or re-resolve a symlink on each frame.
fn library_icon_path(row: &LibraryBindingState) -> Option<&str> {
    row.snapshot.as_ref()?.resolved_icon.as_deref()?.to_str()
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
) {
    let path = library_icon_path(row).unwrap_or(style.default_icon.as_str());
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
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = style.icon_gap;
        let (icon_rect, _) =
            ui.allocate_exact_size(vec2(style.icon_size, style.icon_size), Sense::hover());
        paint_library_icon(ui, icon_rect, style, row);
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
            if row.snapshot.is_some() {
                let updates = ui.add(
                    Button::new("Check for Updates…", &style.button_style())
                        .id(check_updates_button_id(row.binding.id))
                        .enabled(!row.scanning)
                        .height(style.button_height)
                        .align(ButtonAlign::Center),
                );
                if updates.clicked() {
                    commands.check_updates = Some(row.binding.id);
                }
            }
            if row
                .snapshot
                .as_ref()
                .is_some_and(|snapshot| snapshot.is_stale())
                && matches!(row.binding.source, LibrarySource::Local { .. })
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

    // Keep project selection independent of the embedded library browser.
    let selection = &frame.state.project.view.selection;
    let reason = if selection.is_empty() || selection.iter().all(|path| path.is_root()) {
        Some("Select project assets or folders to publish.")
    } else {
        frame
            .state
            .asset_libraries
            .publish_selection_blocker(row.binding.id)
    };
    ui.horizontal_wrapped(|ui| {
        let publish = ui.add(
            Button::new("Publish Selection…", &style.button_style())
                .id(publish_selection_button_id(row.binding.id))
                .height(style.button_height)
                .enabled(reason.is_none())
                .tooltip(
                    reason.unwrap_or("Review publishing the Project selection to this library."),
                ),
        );
        if publish.clicked() {
            out.push(Action::AssetLibraries(
                AssetLibrariesAction::PublishSelectionRequested {
                    library: row.binding.id,
                },
            ));
        }
        let label = match reason {
            Some(message) => message.to_owned(),
            None => format!("{} selected in Project", selection.len()),
        };
        ui.label(style.secondary().rich(label));
    });
    ui.add_space(style.detail_row_gap);

    if matches!(row.binding.source, LibrarySource::Git { .. }) {
        if let Some(revision) = frame
            .state
            .asset_libraries
            .pending_publishes
            .get(&row.binding.id)
        {
            ui.horizontal_wrapped(|ui| {
                let recover = ui.add(Button::new("Recover Origins", &style.button_style())
                    .id(recover_origins_button_id(row.binding.id))
                    .enabled(!row.scanning)
                    .height(style.button_height)
                    .tooltip("Resume local project origin updates without creating or pushing another commit."));
                if recover.clicked() {
                    out.push(Action::AssetLibraries(AssetLibrariesAction::RecoverPublishRequested { library: row.binding.id }));
                }
                ui.label(style.secondary().rich(format!("Pending project origins for {revision}")));
            });
            ui.add_space(style.detail_row_gap);
        }
        ui.add(
            egui::Label::new(style.secondary().rich(
                "The Library Browser is read-only for Git libraries and shows the metadata \
                 index. Check for Updates reads the fetched revision; Publish creates a \
                 commit and pushes it to the bound branch (fast-forward only).",
            ))
            .wrap(),
        );
        ui.add_space(style.detail_row_gap);
    }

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
        ui.add_space(4.0);
        let (track, _) = ui.allocate_exact_size(vec2(ui.available_width(), 3.0), Sense::hover());
        paint_indeterminate_progress(ui, track, style);
    }
    if row.snapshot.is_none() && !row.scanning && row.error.is_none() {
        ui.add(egui::Label::new(style.secondary().rich("No snapshot has been read yet.")).wrap());
    }

    if row.snapshot.is_some() {
        ui.add_space(style.section_gap);
        browser.show(ui, frame, row, project_style, style, out);
    }
}

/// Detail for the selected pending Git add: what is being fetched, where from,
/// the selected reference when one was chosen, and progress. It deliberately
/// has no Refresh/Reload controls and no local Library Browser.
fn pending_detail_section(
    ui: &mut Ui,
    style: &AssetLibrariesPanelStyle,
    pending: &PendingLibraryAdd,
) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = style.icon_gap;
        let (icon_rect, _) =
            ui.allocate_exact_size(vec2(style.icon_size, style.icon_size), Sense::hover());
        ui_image::paint(ui, icon_rect, &style.default_icon, Color32::WHITE);
        ui.label(style.title().strong().rich("Adding Git Library"));
    });
    ui.add_space(style.section_gap);
    detail_row(ui, style, "Name", pending_library_name(&pending.url));
    detail_row(ui, style, "URL", pending.url.clone());
    if let Some(reference) = &pending.reference {
        detail_row(ui, style, "Reference", reference.clone());
    }
    ui.add(
        egui::Label::new(style.secondary().rich(
            "The editor is fetching this repository's manifest and metadata index. \
             The library appears in the list when the add finishes.",
        ))
        .wrap(),
    );
    ui.add_space(style.detail_row_gap + 4.0);
    let (track, _) = ui.allocate_exact_size(vec2(ui.available_width(), 4.0), Sense::hover());
    paint_indeterminate_progress(ui, track, style);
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
    use kairos_editor_core::{EditorState, GitBranchProbe, LibraryBindingState, reduce};
    use kairos_editor_widgets::style::Style;

    struct NoHost;
    impl HostView for NoHost {}

    fn snapshot(id: LibraryId, name: &str) -> LibrarySnapshot {
        LibrarySnapshot::new(kairos_editor_asset_library::SnapshotData {
            resolved_icon: None,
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
        })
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

    fn add_git_library(state: &mut EditorState, name: &str, url: &str) -> LibraryId {
        let id = add_library(state, name, "");
        let row = state
            .asset_libraries
            .libraries
            .iter_mut()
            .find(|row| row.binding.id == id)
            .expect("the added library row exists");
        row.binding.source = LibrarySource::Git {
            url: url.into(),
            reference: Some("main".into()),
        };
        row.scope = BindingScope::Shared;
        id
    }

    const GIT_TEST_URL: &str = "https://github.com/WhitePetal/Kairos-Harbor-Kit.git";

    fn git_probe(
        url: &str,
        loading: bool,
        branches: &[&str],
        default_branch: Option<&str>,
        error: Option<&str>,
    ) -> GitBranchProbe {
        GitBranchProbe {
            request: 1,
            url: url.into(),
            loading,
            branches: branches.iter().map(|branch| (*branch).into()).collect(),
            default_branch: default_branch.map(str::to_owned),
            error: error.map(str::to_owned),
        }
    }

    fn pending_add(request: u64, url: &str, reference: Option<&str>) -> PendingLibraryAdd {
        PendingLibraryAdd {
            request,
            url: url.into(),
            reference: reference.map(str::to_owned),
        }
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

    fn state_with_git_browser_library() -> (EditorState, LibraryId) {
        let mut state = EditorState::new();
        let id = add_git_library(&mut state, "Harbor Kit Remote", GIT_TEST_URL);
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

    /// How many painted line segments lie wholly inside `area`. The popup's
    /// selected check mark is two vector segments and no other popup row paints
    /// lines, so this measures whether the current branch is checked.
    fn line_segments_inside(output: &egui::FullOutput, area: Rect) -> usize {
        fn walk(shape: &egui::Shape, area: Rect, count: &mut usize) {
            match shape {
                egui::Shape::LineSegment { points, .. }
                    if points.iter().all(|point| area.contains(*point)) =>
                {
                    *count += 1;
                }
                egui::Shape::Vec(shapes) => {
                    shapes.iter().for_each(|shape| walk(shape, area, count));
                }
                _ => {}
            }
        }
        let mut count = 0;
        for clipped in &output.shapes {
            walk(&clipped.shape, area, &mut count);
        }
        count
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

        /// Hover `center` with the tooltip delay removed and collect every
        /// painted text once the tooltip appears.
        fn hover_texts(&mut self, center: Pos2) -> Vec<String> {
            self.ctx.all_styles_mut(|style| {
                style.interaction.tooltip_delay = 0.0;
                style.interaction.show_tooltips_only_when_still = false;
            });
            let mut texts = text_rects(&self.frame(vec![Event::PointerMoved(center)]))
                .into_iter()
                .map(|(text, _)| text)
                .collect::<Vec<_>>();
            for _ in 0..12 {
                if texts.iter().any(|text| text.contains("Library: ")) {
                    break;
                }
                texts = text_rects(&self.frame(Vec::new()))
                    .into_iter()
                    .map(|(text, _)| text)
                    .collect();
            }
            texts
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

        fn open_add_git_dialog(&mut self) {
            self.open_add_menu();
            let _ = self.click_text("Add Git Repository…");
            let _ = self.frame(Vec::new());
        }

        /// Deliver an asynchronous branch-probe answer through the same state
        /// slot the core reducer fills, then draw the resulting frame.
        fn inject_git_probe(&mut self, probe: GitBranchProbe) {
            self.state.asset_libraries.git_branches = Some(probe);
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
    fn the_add_menu_offers_local_git_and_create_actions_directly() {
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
            texts.iter().any(|text| text == "Add Git Repository…"),
            "{texts:?}"
        );
        assert!(
            texts.iter().any(|text| text == "Create Local Library…"),
            "{texts:?}"
        );
        let add_local_y = rects
            .iter()
            .find(|(text, _)| text == "Add Local Library…")
            .expect("Add action")
            .1
            .center()
            .y;
        let add_git_y = rects
            .iter()
            .find(|(text, _)| text == "Add Git Repository…")
            .expect("Add Git action")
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
            add_git_y - add_local_y > 16.0,
            "the two Add actions are adjacent 22 px rows: {add_local_y} -> {add_git_y}"
        );
        assert!(
            create_y - add_git_y > 24.0,
            "a full-width rule separates the Add actions from Create: {add_git_y} -> {create_y}"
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
    fn the_add_menu_opens_the_add_git_repository_dialog() {
        let (state, _) = state_with_library();
        let mut harness = Harness::new(state);
        harness.open_add_git_dialog();
        assert!(harness.panel.add_git.is_some(), "the dialog opens");
        let texts = harness.texts();
        for expected in [
            "Add Git Repository",
            "Repository URL (HTTPS or SSH)",
            "Fetch Branches",
            "Cancel",
        ] {
            assert!(
                texts.iter().any(|text| text == expected),
                "missing {expected:?}: {texts:?}"
            );
        }
        assert!(
            !texts.iter().any(|text| text == "Reference (optional)"),
            "the URL step does not ask for a free-form reference: {texts:?}"
        );
    }

    #[test]
    fn inspector_shows_origin_checks_one_entry_and_distinguishes_cached_and_unbound() {
        use crate::panels::inspector::InspectorPanel;
        use kairos_editor_core::ImportedAssetLocation;
        let (mut state, library) = state_with_library();
        let entry = kairos_editor_asset_library::AssetGuid::new();
        let path = "res/brick.mat";
        use kairos_editor_core::project::{NodeKind, ScanEntry, ScanReason, SelectMode};
        use kairos_editor_core::{
            ProjectAction,
            asset_database::{AssetAction, AssetIdentity, FileFacts, RecordUpdate},
            inspector::InspectorAction,
            reduce,
        };
        let id = state.layout.open(crate::panels::INSPECTOR);
        let picked = RelPath::parse(path).unwrap();
        let dir = RelPath::parse("res").unwrap();
        reduce(
            &mut state,
            Action::Project(ProjectAction::ScanRequested {
                reason: ScanReason::Startup,
                focus: None,
            }),
        );
        let generation = state.project.scan.generation;
        reduce(
            &mut state,
            Action::Project(ProjectAction::Scanned {
                generation,
                entries: vec![
                    ScanEntry {
                        path: dir.clone(),
                        kind: NodeKind::Folder,
                    },
                    ScanEntry {
                        path: picked.clone(),
                        kind: NodeKind::File,
                    },
                ],
                elapsed_ms: 0,
                truncated: false,
                library_nodes: 0,
                errors: vec![],
            }),
        );
        reduce(
            &mut state,
            Action::Assets(AssetAction::RecordsLoaded {
                generation,
                result: Ok(vec![
                    (dir, RecordUpdate::default()),
                    (
                        picked.clone(),
                        RecordUpdate {
                            facts: FileFacts {
                                asset: Some(AssetIdentity {
                                    guid: entry,
                                    asset_type: "material".into(),
                                }),
                                ..Default::default()
                            },
                            ..Default::default()
                        },
                    ),
                ]),
            }),
        );
        reduce(
            &mut state,
            Action::Project(ProjectAction::Select {
                paths: vec![picked],
                mode: SelectMode::Replace,
            }),
        );
        let binding = state.inspector.binding(id, &state);
        reduce(
            &mut state,
            Action::Inspector(InspectorAction::ToggleLock(binding)),
        );
        reduce(
            &mut state,
            Action::Project(ProjectAction::Select {
                paths: vec![],
                mode: SelectMode::Replace,
            }),
        );
        assert!(state.inspector.locked(id));
        state
            .asset_libraries
            .imported_assets
            .push(ImportedAssetLocation {
                library,
                entry,
                path: path.into(),
                library_name: "Harbor Kit".into(),
            });
        let ctx = Context::default();
        let styles = SharedStyles::default();
        let mut out = UiOut::new();
        let mut panel = InspectorPanel::default();
        let mut draw = |state: &EditorState, events: Vec<Event>| {
            let frame = Frame::new(state, &NoHost, &styles).for_instance(id);
            let input = RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(400., 600.))),
                events,
                ..Default::default()
            };
            let output = kairos_editor_widgets::test_util::run_ui(&ctx, input, |ui| {
                panel.ui(ui, &frame, &mut out)
            });
            (text_rects(&output), out.take())
        };
        let (texts, _) = draw(&state, vec![]);
        for part in ["Harbor Kit", path, "Not checked", &entry.to_string()] {
            assert!(
                texts.iter().any(|(text, _)| text.contains(part)),
                "{texts:?}"
            );
        }
        let pos = texts
            .iter()
            .find(|(label, _)| label == "Check for Updates…")
            .unwrap()
            .1
            .center();
        let click = |pressed| Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        draw(&state, vec![Event::PointerMoved(pos), click(true)]);
        let (_, actions) = draw(&state, vec![click(false)]);
        assert_eq!(
            actions,
            vec![Action::Inspector(InspectorAction::CheckForUpdates(
                state.inspector.binding(id, &state)
            ))]
        );
        let stale = actions[0].clone();
        let previous = state.inspector.binding(id, &state);
        reduce(
            &mut state,
            Action::Inspector(InspectorAction::ToggleLock(previous)),
        );
        assert!(reduce(&mut state, stale).is_empty());
        assert!(state.asset_libraries.update_dialog.is_none());
        reduce(
            &mut state,
            Action::Project(ProjectAction::Select {
                paths: vec![RelPath::parse(path).unwrap()],
                mode: SelectMode::Replace,
            }),
        );
        let current = state.inspector.binding(id, &state);
        reduce(
            &mut state,
            Action::Inspector(InspectorAction::ToggleLock(current)),
        );
        state.asset_libraries.libraries[0].error = Some("offline".into());
        assert!(
            draw(&state, vec![])
                .0
                .iter()
                .any(|(t, _)| t.contains("cached library"))
        );
        state.asset_libraries.libraries.clear();
        let (texts, _) = draw(&state, vec![]);
        assert!(texts.iter().any(|(t, _)| t.contains("no longer bound")));
        assert!(!texts.iter().any(|(t, _)| t.contains("Check for Updates")));
    }

    #[test]
    fn manager_publish_button_uses_the_selected_library_and_project_selection() {
        let (state, first, second) = state_with_two_libraries();
        let mut harness = Harness::new(state);
        assert!(
            harness
                .click_id(publish_selection_button_id(first))
                .is_empty()
        );
        harness
            .state
            .project
            .view
            .selection
            .insert(kairos_editor_core::project::RelPath::parse("res/material.mat").unwrap());
        harness.click_id(row_id(second));
        let _ = harness.frame(Vec::new());
        assert_eq!(
            harness.click_id(publish_selection_button_id(second)),
            vec![Action::AssetLibraries(
                AssetLibrariesAction::PublishSelectionRequested { library: second }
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
    fn refreshing_a_library_paints_an_animated_progress_bar_in_its_row_and_detail() {
        let (mut state, id) = state_with_library();
        state.asset_libraries.libraries[0].scanning = true;
        let mut harness = Harness::new(state);
        let style = harness.panel.style.clone();
        let output = harness.frame(Vec::new());
        let row_rect = harness.rect_of(row_id(id));
        let painted = painted_rects(&output);
        let accent = style.accent.to_egui();
        let is_progress_segment = |painted: &PaintedRect| {
            painted.fill == accent
                && painted.rect.height() <= 4.0
                && painted.rect.width() > style.accent_width + 2.0
        };
        let row_segment = painted
            .iter()
            .find(|painted| {
                is_progress_segment(painted) && row_rect.contains(painted.rect.center())
            })
            .expect("the scanning library row paints an animated progress segment");
        let before = row_segment.rect.center().x;
        assert!(
            painted.iter().any(|painted| {
                painted.fill == style.list_border.to_egui()
                    && painted.rect.height() <= 4.0
                    && painted.rect.width() > 20.0
                    && row_rect.contains(painted.rect.center())
            }),
            "the scanning row has the same progress track as a pending add"
        );
        assert!(
            painted
                .iter()
                .filter(|painted| is_progress_segment(painted))
                .any(|painted| !row_rect.contains(painted.rect.center())),
            "the selected library's detail also paints a progress bar"
        );

        harness.time += 0.4;
        let output = harness.frame(Vec::new());
        let row_rect = harness.rect_of(row_id(id));
        let after = painted_rects(&output)
            .into_iter()
            .find(|painted| {
                painted.fill == accent
                    && painted.rect.height() <= 4.0
                    && painted.rect.width() > style.accent_width + 2.0
                    && row_rect.contains(painted.rect.center())
            })
            .expect("the row progress segment stays painted")
            .rect
            .center()
            .x;
        assert!(
            (after - before).abs() > 0.5,
            "the indeterminate segment moves with the frame time: {before} -> {after}"
        );
    }

    #[test]
    fn initialize_menu_previews_index_and_requires_separate_confirmation() {
        use kairos_editor_core::asset_libraries::{InitializationPlan, InitializeAction as I};
        let (state, _) = state_with_library();
        let mut harness = Harness::new(state);
        harness.open_add_menu();
        let action = |a| Action::AssetLibraries(AssetLibrariesAction::Initialize(a));
        assert_eq!(
            harness.click_text("Initialize as Library…"),
            vec![action(I::Choose)]
        );
        let directory = std::path::PathBuf::from("/external/Existing");
        reduce(
            &mut harness.state,
            action(I::Open {
                directory: directory.clone(),
            }),
        );
        harness.frame(vec![]);
        harness.frame(vec![]);
        assert!(harness.click_text("Initialize").is_empty());
        assert_eq!(harness.click_text("Preview"), vec![action(I::Preview)]);
        reduce(&mut harness.state, action(I::Preview));
        let dialog = harness
            .state
            .asset_libraries
            .initialization
            .as_ref()
            .unwrap();
        let request = dialog.phase.request();
        let mut snapshot = snapshot(dialog.id, "Existing");
        snapshot.manifest.content_root = LibraryPath::parse("res").unwrap();
        let result = Ok(InitializationPlan {
            directory,
            snapshot,
        });
        reduce(&mut harness.state, action(I::Reviewed { request, result }));
        harness.frame(vec![]);
        let texts = harness.texts();
        assert!(
            texts.iter().any(|s| s.contains("Index preview")),
            "{texts:?}"
        );
        assert_eq!(harness.click_text("Initialize"), vec![action(I::Confirm)]);
        assert_eq!(harness.click_text("Cancel"), vec![action(I::Cancel)]);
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
    fn the_add_git_dialog_fetches_branches_then_adds_the_selected_branch() {
        let (state, _) = state_with_library();
        let mut harness = Harness::new(state);
        harness.open_add_git_dialog();
        assert!(
            harness.ctx.memory(|memory| memory.has_focus(git_url_id())),
            "the URL field takes focus when the dialog opens"
        );

        let raw_url = format!("  {GIT_TEST_URL}  ");
        let _ = harness.frame(vec![Event::Text(raw_url)]);
        let actions = harness.click_text("Fetch Branches");
        assert_eq!(
            actions,
            vec![Action::AssetLibraries(
                AssetLibrariesAction::ListGitBranchesRequested {
                    url: GIT_TEST_URL.into(),
                }
            )]
        );
        let dialog = harness.panel.add_git.as_ref().unwrap();
        assert_eq!(dialog.url, GIT_TEST_URL, "the submitted URL is trimmed");
        assert_eq!(dialog.step, GitDialogStep::Url);
        assert!(dialog.awaiting_branches);
        assert_eq!(dialog.requested_url.as_deref(), Some(GIT_TEST_URL));

        harness.inject_git_probe(git_probe(GIT_TEST_URL, true, &[], None, None));
        let texts = harness.texts();
        assert!(
            texts.iter().any(|text| text == "Fetching branches…"),
            "loading shows an explicit fetching status: {texts:?}"
        );
        assert_eq!(
            harness.panel.add_git.as_ref().unwrap().step,
            GitDialogStep::Url,
            "loading keeps the dialog on the URL step"
        );
        let actions = harness.click_text("Fetch Branches");
        assert!(
            actions.is_empty(),
            "Fetch Branches is disabled while the same lookup is in flight: {actions:?}"
        );

        harness.inject_git_probe(git_probe(
            GIT_TEST_URL,
            false,
            &["feature/x", "main", "release/1.0"],
            Some("main"),
            None,
        ));
        let dialog = harness.panel.add_git.as_ref().unwrap();
        assert_eq!(dialog.step, GitDialogStep::Branches);
        assert_eq!(
            dialog.selected_branch.as_deref(),
            Some("main"),
            "the remote default branch is selected by default"
        );

        // Let the modal's new branch-step geometry settle before clicking its
        // stable widget ids.
        let _ = harness.frame(Vec::new());
        let output = harness.frame(Vec::new());
        let trigger_rect = harness.rect_of(git_branch_trigger_id());
        assert!(
            trigger_rect.width() > 300.0,
            "the branch trigger is a full-width field: {trigger_rect:?}"
        );
        let carets: Vec<Rect> = painted_polygons(&output)
            .into_iter()
            .filter(|(rect, _)| {
                trigger_rect.contains(rect.center()) && rect.width() <= 12.0 && rect.height() <= 8.0
            })
            .map(|(rect, _)| rect)
            .collect();
        assert!(
            carets
                .iter()
                .any(|rect| (rect.width() - 7.0).abs() < 0.5 && (rect.height() - 4.0).abs() < 0.5),
            "the trigger paints the shared 7x4 dropdown caret: {carets:?} in {trigger_rect:?}"
        );
        let texts: Vec<String> = text_rects(&output)
            .into_iter()
            .map(|(text, _)| text)
            .collect();
        for expected in [GIT_TEST_URL, "main", "Back", "Add", "Cancel"] {
            assert!(
                texts.iter().any(|text| text == expected),
                "missing {expected:?} on the branch step: {texts:?}"
            );
        }
        for closed in [
            "feature/x",
            "release/1.0",
            "main  (Default)",
            "Fetch Branches",
        ] {
            assert!(
                !texts.iter().any(|text| text == closed),
                "the closed dropdown only shows the current branch ({closed:?}): {texts:?}"
            );
        }

        let _ = harness.click_id(git_branch_trigger_id());
        let _ = harness.frame(Vec::new());
        let output = harness.frame(Vec::new());
        let rects = text_rects(&output);
        let menu_texts: Vec<String> = rects.iter().map(|(text, _)| text.clone()).collect();
        for expected in ["main  (Default)", "feature/x", "release/1.0"] {
            assert!(
                menu_texts.iter().any(|text| text == expected),
                "the opened dropdown lists {expected:?}: {menu_texts:?}"
            );
        }
        let branch_y = |name: &str| {
            rects
                .iter()
                .find(|(text, _)| text == name)
                .unwrap_or_else(|| panic!("missing menu item {name:?}"))
                .1
                .center()
                .y
        };
        assert!(
            branch_y("main  (Default)") < branch_y("feature/x"),
            "the default branch is listed first and marked Default"
        );
        let main_item_rect = harness.rect_of(git_branch_item_id("main"));
        assert!(
            line_segments_inside(&output, main_item_rect) >= 2,
            "the selected menu item paints its check mark: item {main_item_rect:?}"
        );

        let actions = harness.click_id(git_branch_item_id("feature/x"));
        assert!(
            actions.is_empty(),
            "selecting a branch from the menu emits no action: {actions:?}"
        );
        let _ = harness.frame(Vec::new());
        assert_eq!(
            harness
                .panel
                .add_git
                .as_ref()
                .unwrap()
                .selected_branch
                .as_deref(),
            Some("feature/x")
        );
        assert!(
            !egui::Popup::is_id_open(&harness.ctx, git_branch_trigger_id().with("popup")),
            "selecting a branch closes the dropdown"
        );
        let trigger_texts = harness.texts();
        assert!(
            trigger_texts.iter().any(|text| text == "feature/x"),
            "the trigger displays the newly selected branch: {trigger_texts:?}"
        );
        assert!(
            !trigger_texts
                .iter()
                .any(|text| text == "release/1.0" || text == "main  (Default)"),
            "the menu contents disappear after selection: {trigger_texts:?}"
        );
        let actions = harness.click_text("Add");
        assert_eq!(
            actions,
            vec![Action::AssetLibraries(
                AssetLibrariesAction::AddGitRepositoryRequested {
                    url: GIT_TEST_URL.into(),
                    reference: Some("feature/x".into()),
                }
            )]
        );
        assert!(
            harness.panel.add_git.is_none(),
            "the dialog closes once Add emits its request"
        );
    }

    #[test]
    fn the_add_git_dialog_selects_the_first_branch_when_no_default_is_reported() {
        let (state, _) = state_with_library();
        let mut harness = Harness::new(state);
        harness.open_add_git_dialog();
        let _ = harness.frame(vec![Event::Text(GIT_TEST_URL.into())]);
        let _ = harness.click_text("Fetch Branches");
        harness.inject_git_probe(git_probe(
            GIT_TEST_URL,
            false,
            &["zeta", "alpha"],
            None,
            None,
        ));

        let dialog = harness.panel.add_git.as_ref().unwrap();
        assert_eq!(dialog.step, GitDialogStep::Branches);
        assert_eq!(dialog.selected_branch.as_deref(), Some("zeta"));
        let texts = harness.texts();
        assert!(
            !texts.iter().any(|text| text == "Default"),
            "no branch is falsely labelled Default: {texts:?}"
        );
        let actions = harness.click_text("Add");
        assert_eq!(
            actions,
            vec![Action::AssetLibraries(
                AssetLibrariesAction::AddGitRepositoryRequested {
                    url: GIT_TEST_URL.into(),
                    reference: Some("zeta".into()),
                }
            )]
        );
    }

    #[test]
    fn the_add_git_dialog_cannot_add_without_a_selected_branch() {
        let (state, _) = state_with_library();
        let mut harness = Harness::new(state);
        harness.open_add_git_dialog();
        let _ = harness.frame(vec![Event::Text(GIT_TEST_URL.into())]);
        let _ = harness.click_text("Fetch Branches");
        harness.inject_git_probe(git_probe(GIT_TEST_URL, false, &[], None, None));
        assert_eq!(
            harness.panel.add_git.as_ref().unwrap().selected_branch,
            None
        );

        let actions = harness.click_text("Add");
        assert!(
            actions.is_empty(),
            "Add cannot request a binding with no selected branch: {actions:?}"
        );
        assert!(
            harness.ctx.read_response(git_branch_trigger_id()).is_none(),
            "no empty branch dropdown is drawn when the repository returned no branches"
        );
        assert!(harness.panel.add_git.is_some(), "the dialog stays open");
        let texts = harness.texts();
        assert!(
            texts
                .iter()
                .any(|text| text.contains("Select a branch before adding the library.")),
            "the form explains the blocked Add: {texts:?}"
        );
    }

    #[test]
    fn the_add_git_dialog_rejects_empty_and_invalid_urls_without_fetching() {
        let (state, _) = state_with_library();
        let mut harness = Harness::new(state);
        harness.open_add_git_dialog();

        let empty_url_error = validate_git_url("").unwrap_err();
        let actions = harness.click_text("Fetch Branches");
        assert!(
            actions.is_empty(),
            "an empty URL cannot ask for branches: {actions:?}"
        );
        assert!(harness.panel.add_git.is_some(), "the dialog stays open");
        let texts = harness.texts();
        assert!(
            texts.iter().any(|text| text.contains(&empty_url_error)),
            "the form shows the empty URL error inline: {texts:?}"
        );
        let _ = harness.frame(Vec::new());

        let invalid_url = "--upload-pack=evil";
        let invalid_url_error = validate_git_url(invalid_url).unwrap_err();
        let _ = harness.frame(vec![Event::Text(invalid_url.into())]);
        let actions = harness.click_text("Fetch Branches");
        assert!(
            actions.is_empty(),
            "an invalid URL cannot ask for branches: {actions:?}"
        );
        assert!(harness.panel.add_git.is_some(), "the dialog stays open");
        let texts = harness.texts();
        assert!(
            texts.iter().any(|text| text.contains(&invalid_url_error)),
            "the form shows the invalid URL error inline: {texts:?}"
        );
    }

    #[test]
    fn the_add_git_dialog_enter_fetches_and_a_probe_error_can_be_retried() {
        let (state, _) = state_with_library();
        let mut harness = Harness::new(state);
        harness.open_add_git_dialog();
        let _ = harness.frame(vec![Event::Text(GIT_TEST_URL.into())]);
        let actions = harness.key(egui::Key::Enter);
        assert_eq!(
            actions,
            vec![Action::AssetLibraries(
                AssetLibrariesAction::ListGitBranchesRequested {
                    url: GIT_TEST_URL.into(),
                }
            )],
            "Enter in the focused URL field fetches branches instead of pressing Cancel"
        );
        assert!(harness.panel.add_git.is_some());

        let failure = "could not resolve host: example.invalid";
        harness.inject_git_probe(git_probe(GIT_TEST_URL, false, &[], None, Some(failure)));
        let texts = harness.texts();
        assert!(
            texts.iter().any(|text| text.contains(failure)),
            "the branch-probe failure is shown inline under the URL: {texts:?}"
        );
        assert_eq!(
            harness.panel.add_git.as_ref().unwrap().step,
            GitDialogStep::Url
        );

        let actions = harness.click_text("Fetch Branches");
        assert_eq!(
            actions,
            vec![Action::AssetLibraries(
                AssetLibrariesAction::ListGitBranchesRequested {
                    url: GIT_TEST_URL.into(),
                }
            )],
            "Fetch Branches retries after the probe failure"
        );
    }

    #[test]
    fn the_add_git_dialog_back_cancel_and_escape_dismiss_without_adding() {
        let (state, _) = state_with_library();
        let mut harness = Harness::new(state);
        harness.open_add_git_dialog();
        let _ = harness.frame(vec![Event::Text(GIT_TEST_URL.into())]);
        let _ = harness.click_text("Fetch Branches");
        harness.inject_git_probe(git_probe(
            GIT_TEST_URL,
            false,
            &["main"],
            Some("main"),
            None,
        ));
        assert_eq!(
            harness.panel.add_git.as_ref().unwrap().step,
            GitDialogStep::Branches
        );

        let actions = harness.click_text("Back");
        assert!(actions.is_empty(), "Back emits no action: {actions:?}");
        let dialog = harness.panel.add_git.as_ref().unwrap();
        assert_eq!(dialog.step, GitDialogStep::Url);
        assert_eq!(dialog.url, GIT_TEST_URL, "Back keeps the URL");
        assert!(!dialog.awaiting_branches);
        assert_eq!(dialog.selected_branch, None);
        for _ in 0..4 {
            let _ = harness.frame(Vec::new());
        }
        assert_eq!(
            harness.panel.add_git.as_ref().unwrap().step,
            GitDialogStep::Url,
            "the old loaded probe cannot pull the dialog back to the branch step"
        );
        let texts = harness.texts();
        assert!(
            texts.iter().any(|text| text == "Fetch Branches")
                && !texts.iter().any(|text| text == "Default"),
            "Back returns to the URL step without branch rows: {texts:?}"
        );

        let _ = harness.click_text("Fetch Branches");
        let actions = harness.click_text("Cancel");
        assert!(actions.is_empty(), "Cancel emits no action: {actions:?}");
        assert!(harness.panel.add_git.is_none());

        harness.open_add_git_dialog();
        let _ = harness.frame(vec![Event::Text(GIT_TEST_URL.into())]);
        let actions = harness.key(egui::Key::Escape);
        assert!(actions.is_empty(), "Escape emits no action: {actions:?}");
        assert!(harness.panel.add_git.is_none());
    }

    #[test]
    fn a_residual_loaded_branch_probe_does_not_advance_a_new_dialog() {
        let (mut state, _) = state_with_library();
        state.asset_libraries.git_branches = Some(git_probe(
            GIT_TEST_URL,
            false,
            &["main"],
            Some("main"),
            None,
        ));
        let mut harness = Harness::new(state);
        harness.open_add_git_dialog();

        let dialog = harness.panel.add_git.as_ref().unwrap();
        assert_eq!(dialog.step, GitDialogStep::Url);
        assert!(!dialog.awaiting_branches);
        let texts = harness.texts();
        assert!(
            texts.iter().any(|text| text == "Fetch Branches"),
            "the dialog starts on the URL step: {texts:?}"
        );
        assert!(
            !texts.iter().any(|text| text == "main" || text == "Default"),
            "a probe left by an earlier dialog is not shown before Fetch Branches: {texts:?}"
        );
    }

    #[test]
    fn git_recovery_button_requests_only_local_origin_repair() {
        let (mut state, id) = state_with_git_browser_library();
        state
            .asset_libraries
            .pending_publishes
            .insert(id, "abc123".into());
        let mut harness = Harness::new(state);
        let actions = harness.click_id(recover_origins_button_id(id));
        assert_eq!(
            actions,
            vec![Action::AssetLibraries(
                AssetLibrariesAction::RecoverPublishRequested { library: id }
            )]
        );
    }

    #[test]
    fn a_git_library_shows_a_read_only_metadata_browser() {
        let (state, _) = state_with_git_browser_library();
        let mut harness = Harness::new(state);
        assert!(
            harness.panel.browser.test_is_read_only(),
            "a Git binding opens the browser in read-only mode"
        );

        let texts = harness.texts();
        assert!(
            texts
                .iter()
                .any(|text| text.contains("The Library Browser is read-only for Git libraries")),
            "Git details explain the read-only browser and branch publish/update: {texts:?}"
        );
        assert!(
            texts.iter().any(|text| text == "Git" || text == "⚠ Git"),
            "the row still labels the source: {texts:?}"
        );
        assert!(
            texts.iter().any(|text| text == "Read-only"),
            "the browser toolbar carries a read-only label: {texts:?}"
        );
        assert!(
            texts.iter().any(|text| text == "materials")
                && texts.iter().any(|text| text == "shaders"),
            "the metadata snapshot's folders are browsable: {texts:?}"
        );
        assert!(
            texts.iter().any(|text| text == "2 items · read-only"),
            "the status bar names the read-only item count: {texts:?}"
        );
        let _ = harness.browser_group_rect();

        // The Create trigger is not drawn: clicking its old geometry opens no
        // menu and emits no Asset Libraries action.
        let create = harness.browser_create_rect();
        let actions = harness.click_at(create.center());
        assert!(
            actions.is_empty(),
            "there is no Create command: {actions:?}"
        );
        let texts = harness.texts();
        assert!(
            !texts
                .iter()
                .any(|text| text == "Folder" || text == "Create"),
            "the read-only browser opens no create menu: {texts:?}"
        );

        let _ = harness.click_text("Library details");
        for _ in 0..12 {
            let _ = harness.frame(Vec::new());
        }
        let texts = harness.texts();
        for expected in [
            &format!("{GIT_TEST_URL} @ main"),
            "Revision",
            "Snapshot",
            "Project shared · kairos.libraries.toml",
        ] {
            assert!(
                texts.iter().any(|text| text == expected),
                "Git details keep {expected:?}: {texts:?}"
            );
        }
    }

    #[test]
    fn a_git_browser_searches_navigates_and_copies_paths_without_editing() {
        let (state, _) = state_with_git_browser_library();
        let mut harness = Harness::new(state);

        harness.panel.browser.test_set_search("brick");
        let texts = harness.texts();
        assert!(
            texts.iter().any(|text| text == "Whole library"),
            "search scopes are available read-only: {texts:?}"
        );
        assert!(
            texts.iter().any(|text| text == "2 results · read-only"),
            "search reads the metadata snapshot: {texts:?}"
        );
        harness.panel.browser.test_set_search("");
        let _ = harness.frame(Vec::new());

        let _ = harness.double_click_text("materials");
        let _ = harness.frame(Vec::new());
        assert_eq!(
            harness.panel.browser.test_view().active,
            Some(RelPath::parse("materials").unwrap()),
            "double-clicking a folder navigates in the remote browser"
        );
        assert!(
            harness.texts().iter().any(|text| text == "brick"),
            "the folder's metadata files are listed"
        );

        harness.panel.browser.test_set_active("");
        let _ = harness.frame(Vec::new());
        let _ = harness.secondary_click_text("shaders");
        harness.time += 2.0;
        let texts = harness.texts();
        for label in ["Open", "Copy Path"] {
            assert!(
                texts.iter().any(|text| text == label),
                "the remote folder menu keeps {label:?}: {texts:?}"
            );
        }
        for label in ["Open With", "Create", "Tag", "Rename", "Reveal", "Delete"] {
            assert!(
                !texts.iter().any(|text| text == label),
                "the remote folder menu never offers {label:?}: {texts:?}"
            );
        }
        let _ = harness.key(egui::Key::Escape);
        let _ = harness.frame(Vec::new());

        harness.panel.browser.test_set_active("materials");
        let _ = harness.frame(Vec::new());
        let _ = harness.secondary_click_text("brick");
        harness.time += 2.0;
        let texts = harness.texts();
        assert!(
            texts.iter().any(|text| text == "Copy Path"),
            "a remote file still offers Copy Path: {texts:?}"
        );
        for label in [
            "Open",
            "Open With",
            "Create",
            "Tag",
            "Rename",
            "Reveal",
            "Delete",
        ] {
            assert!(
                !texts.iter().any(|text| text == label),
                "a remote file menu never offers {label:?}: {texts:?}"
            );
        }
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
            "Copy Path writes the library-relative path: {:?}",
            output.platform_output.commands
        );
    }

    #[test]
    fn a_git_browser_refuses_content_opens_file_edits_and_drags() {
        let (state, _) = state_with_git_browser_library();
        let mut harness = Harness::new(state);
        harness.panel.browser.test_set_active("materials");
        let _ = harness.frame(Vec::new());

        let actions = harness.double_click_text("brick");
        assert!(
            actions.is_empty(),
            "double-clicking an uncached remote file asks the host for nothing: {actions:?}"
        );
        assert!(
            harness
                .panel
                .browser
                .test_status_error()
                .is_some_and(|message| message.contains("not cached")),
            "the status bar says why the remote file did not open"
        );

        let _ = harness.click_content_text("brick");
        let actions = harness.key(egui::Key::Enter);
        assert!(
            actions.is_empty(),
            "Enter on a remote file emits no OpenRequested: {actions:?}"
        );

        let actions = harness.key(egui::Key::F2);
        assert!(
            actions.is_empty(),
            "F2 emits no rename request: {actions:?}"
        );
        assert_eq!(
            harness.panel.browser.test_rename_buffer(),
            None,
            "no inline rename editor is armed in a remote browser"
        );

        let actions = harness.key(egui::Key::Delete);
        assert!(
            actions.is_empty(),
            "Delete emits no delete request: {actions:?}"
        );
        let texts = harness.texts();
        assert!(
            !texts.iter().any(|text| {
                text == "Delete Asset Library Entry" || text == "Delete Asset Library Entries"
            }),
            "no delete confirmation opens for a remote library: {texts:?}"
        );

        harness.time += 1.0;
        harness.panel.browser.test_set_active("materials");
        let _ = harness.frame(Vec::new());
        let brick = harness.text_center_rightmost("brick");
        let shaders = harness.text_center_leftmost("shaders");
        let actions = harness.drag_pointer(brick, shaders);
        assert!(
            actions.is_empty(),
            "dragging a remote entry emits no move or drag-out: {actions:?}"
        );
        assert!(
            !harness.panel.browser.test_drag_in_flight(),
            "no drag session starts in a read-only remote browser"
        );

        let create = harness.browser_create_rect();
        let actions = harness.click_at(create.center());
        assert!(
            actions.is_empty(),
            "the removed Create trigger emits no action: {actions:?}"
        );
        assert!(
            !harness.texts().iter().any(|text| text == "Folder"),
            "the removed Create trigger opens no menu"
        );
    }

    #[test]
    fn switching_between_local_and_git_libraries_changes_browser_mode() {
        let (mut state, local) = state_with_browser_library();
        let git = add_git_library(&mut state, "Harbor Kit Remote", GIT_TEST_URL);
        state.asset_libraries.libraries[1].snapshot = Some(snapshot_with_browser_files(git));
        let mut harness = Harness::new(state);
        assert!(
            !harness.panel.browser.test_is_read_only(),
            "the local library keeps its editable browser"
        );

        let _ = harness.click_id(row_id(git));
        let _ = harness.frame(Vec::new());
        assert!(
            harness.panel.browser.test_is_read_only(),
            "selecting the Git library switches the browser to read-only"
        );

        let _ = harness.click_id(row_id(local));
        let _ = harness.frame(Vec::new());
        assert!(
            !harness.panel.browser.test_is_read_only(),
            "returning to the local library restores edit commands"
        );
    }

    #[test]
    fn browser_file_tooltips_name_the_owning_library_and_keep_tags() {
        let (mut state, _) = state_with_git_browser_library();
        let snapshot = state.asset_libraries.libraries[0]
            .snapshot
            .as_mut()
            .unwrap();
        for file in &mut snapshot.files {
            if file.path.as_str() == "materials/brick.mat" {
                file.tags = vec![String::from("Architecture/Walls")];
            }
        }
        let mut harness = Harness::new(state);
        harness.panel.browser.test_set_active("materials");
        let _ = harness.frame(Vec::new());

        let brick_cell = harness.text_center_rightmost("brick");
        let texts = harness.hover_texts(brick_cell);
        assert!(
            texts.iter().any(|text| {
                text.contains("Library: Harbor Kit") && text.contains("Tags\nArchitecture / Walls")
            }),
            "a grid file tooltip names the Library ahead of its Tags: {texts:?}"
        );

        for _ in 0..3 {
            let _ = harness.frame(vec![Event::PointerMoved(Pos2::ZERO)]);
        }
        let brick_tree = harness.text_center_leftmost("brick");
        let texts = harness.hover_texts(brick_tree);
        assert!(
            texts.iter().any(|text| {
                text.contains("Library: Harbor Kit") && text.contains("Tags\nArchitecture / Walls")
            }),
            "a tree file tooltip names the Library ahead of its Tags: {texts:?}"
        );
    }

    #[test]
    fn pending_git_adds_render_names_progress_and_select_into_their_own_detail() {
        assert_eq!(
            pending_library_name("https://github.com/WhitePetal/Kairos-Harbor-Kit.git"),
            "Kairos-Harbor-Kit"
        );
        assert_eq!(
            pending_library_name("git@github.com:WhitePetal/Other.git"),
            "Other"
        );
        assert_eq!(pending_library_name("https://example.com/"), "Git Library");

        let (mut state, real_id) = state_with_library();
        state.asset_libraries.pending_git_adds = vec![
            pending_add(7, GIT_TEST_URL, Some("main")),
            pending_add(8, "git@github.com:WhitePetal/Other.git", None),
            pending_add(9, "https://example.com/", None),
        ];
        let mut harness = Harness::new(state);
        let texts = harness.texts();
        for expected in ["Kairos-Harbor-Kit", "Other", "Git Library"] {
            assert!(
                texts.iter().any(|text| text == expected),
                "pending rows derive the repository name {expected:?}: {texts:?}"
            );
        }
        assert_eq!(
            texts.iter().filter(|text| *text == "Git · Adding…").count(),
            3,
            "every pending row carries its busy label: {texts:?}"
        );
        let real_rect = harness.rect_of(row_id(real_id));
        let first_pending = harness.rect_of(pending_row_id(7));
        assert!(
            first_pending.top() >= real_rect.bottom() - 0.5,
            "pending rows follow the real libraries: {real_rect:?} -> {first_pending:?}"
        );

        let actions = harness.click_id(pending_row_id(7));
        assert!(
            actions.is_empty(),
            "selecting a pending row emits no domain action: {actions:?}"
        );
        let _ = harness.frame(Vec::new());
        assert_eq!(harness.panel.selected_pending, Some(7));
        assert_eq!(
            harness.panel.selected,
            Some(real_id),
            "the real selection is retained as the fallback when the pending add clears"
        );
        let texts = harness.texts();
        for expected in [
            "Adding Git Library",
            "Kairos-Harbor-Kit",
            GIT_TEST_URL,
            "main",
        ] {
            assert!(
                texts.iter().any(|text| text == expected),
                "pending detail shows {expected:?}: {texts:?}"
            );
        }
        assert!(
            texts
                .iter()
                .any(|text| text.contains("fetching this repository's manifest")),
            "pending detail explains what is in flight: {texts:?}"
        );
        for forbidden in ["Refresh", "Reload", "materials", "2 items"] {
            assert!(
                !texts.iter().any(|text| text == forbidden),
                "pending detail has no real-library controls or browser: {texts:?}"
            );
        }

        let remove = harness
            .ctx
            .read_response(remove_button_id())
            .expect("the − control is allocated");
        assert!(
            !remove.enabled(),
            "− is disabled while a pending Git add is selected"
        );
        let actions = harness.click_id(remove_button_id());
        assert!(
            actions.is_empty(),
            "clicking the disabled − cannot remove anything: {actions:?}"
        );

        let style = harness.panel.style.clone();
        let output = harness.frame(Vec::new());
        let row_rect = harness.rect_of(pending_row_id(7));
        let painted = painted_rects(&output);
        let accent = style.accent.to_egui();
        let is_progress_segment = |painted: &PaintedRect| {
            painted.fill == accent
                && painted.rect.height() <= 4.0
                && painted.rect.width() > style.accent_width + 2.0
                && row_rect.contains(painted.rect.center())
        };
        let before = painted
            .iter()
            .find(|painted| is_progress_segment(painted))
            .expect("the selected pending row paints its animated accent segment")
            .rect
            .center()
            .x;
        assert!(
            painted.iter().any(|painted| {
                painted.fill == style.list_border.to_egui()
                    && painted.rect.height() <= 4.0
                    && painted.rect.width() > 20.0
                    && row_rect.contains(painted.rect.center())
            }),
            "the progress track follows the panel skin"
        );
        assert!(
            painted.iter().any(|painted| {
                painted.fill == style.row_selected.to_egui()
                    && painted.rect.intersects(row_rect)
                    && painted.rect.width() >= row_rect.width() - 1.0
            }),
            "the pending row itself is highlighted"
        );
        let real_rect = harness.rect_of(row_id(real_id));
        let real_selected: Vec<_> = painted
            .iter()
            .filter(|painted| {
                painted.fill == style.row_selected.to_egui()
                    && real_rect.contains(painted.rect.center())
                    && painted.rect.width() >= real_rect.width() - 1.0
                    && painted.rect.height() >= real_rect.height() - 1.0
            })
            .collect();
        assert!(
            real_selected.is_empty(),
            "selecting a pending row suppresses the real row's highlight: \
             real {real_rect:?}, painted {real_selected:?}"
        );
        assert!(
            !painted
                .iter()
                .any(|painted| painted.fill == style.browser_group_background.to_egui()),
            "pending detail does not paint the local Library Browser group"
        );

        harness.time += 0.4;
        let output = harness.frame(Vec::new());
        let row_rect = harness.rect_of(pending_row_id(7));
        let after = painted_rects(&output)
            .into_iter()
            .find(|painted| {
                painted.fill == accent
                    && painted.rect.height() <= 4.0
                    && painted.rect.width() > style.accent_width + 2.0
                    && row_rect.contains(painted.rect.center())
            })
            .expect("the progress segment is still painted")
            .rect
            .center()
            .x;
        assert!(
            (after - before).abs() > 0.5,
            "the indeterminate segment moves with the frame time: {before} -> {after}"
        );

        // A pending add without a reference hides the Reference row.
        let _ = harness.click_id(pending_row_id(8));
        let _ = harness.frame(Vec::new());
        assert_eq!(harness.panel.selected_pending, Some(8));
        let texts = harness.texts();
        assert!(texts.iter().any(|text| text == "Other"), "{texts:?}");
        assert!(
            !texts.iter().any(|text| text == "Reference"),
            "Reference is only shown when the pending add has one: {texts:?}"
        );

        // Selecting a real library clears the pending selection and restores −.
        let _ = harness.click_id(row_id(real_id));
        let _ = harness.frame(Vec::new());
        let _ = harness.frame(Vec::new());
        assert_eq!(harness.panel.selected_pending, None);
        assert_eq!(harness.panel.selected, Some(real_id));
        let remove = harness.ctx.read_response(remove_button_id()).unwrap();
        assert!(
            remove.enabled(),
            "− is enabled again once a real library is selected"
        );
    }

    #[test]
    fn clearing_pending_git_adds_restores_the_real_selection_or_selects_the_added_library() {
        // Removal/failure with a real library present: fall back to that library.
        let (mut state, real_id) = state_with_library();
        state
            .asset_libraries
            .pending_git_adds
            .push(pending_add(11, GIT_TEST_URL, Some("main")));
        let mut harness = Harness::new(state);
        let _ = harness.click_id(pending_row_id(11));
        let _ = harness.frame(Vec::new());
        assert_eq!(harness.panel.selected_pending, Some(11));

        harness.state.asset_libraries.pending_git_adds.clear();
        let _ = harness.frame(Vec::new());
        assert_eq!(harness.panel.selected_pending, None);
        assert_eq!(
            harness.panel.selected,
            Some(real_id),
            "the real library selection returns when the pending request disappears"
        );
        let texts = harness.texts();
        assert!(
            !texts.iter().any(|text| text == "Adding Git Library"),
            "the pending detail disappears with its request: {texts:?}"
        );
        assert!(
            harness
                .ctx
                .read_response(remove_button_id())
                .unwrap()
                .enabled(),
            "− returns with the real library selection"
        );

        // Successful add with a real library present: the new real id wins,
        // preserving the existing "newly added library is selected" rule.
        let (mut state, _) = state_with_library();
        state
            .asset_libraries
            .pending_git_adds
            .push(pending_add(12, GIT_TEST_URL, Some("main")));
        let mut harness = Harness::new(state);
        let _ = harness.click_id(pending_row_id(12));
        let _ = harness.frame(Vec::new());
        assert_eq!(harness.panel.selected_pending, Some(12));

        harness.state.asset_libraries.pending_git_adds.clear();
        let new_id = add_git_library(&mut harness.state, "Harbor Kit", GIT_TEST_URL);
        let _ = harness.frame(Vec::new());
        assert_eq!(harness.panel.selected_pending, None);
        assert_eq!(
            harness.panel.selected,
            Some(new_id),
            "the just-installed real library becomes selected"
        );
        let texts = harness.texts();
        assert!(
            texts.iter().any(|text| {
                text.contains("The Library Browser is read-only for Git libraries")
                    && text.contains("Check for Updates reads the fetched revision")
            }),
            "the successful library's real detail is shown: {texts:?}"
        );
    }

    #[test]
    fn pending_only_lists_use_the_scroll_viewport_instead_of_the_empty_state() {
        let mut state = EditorState::new();
        for index in 0..8u64 {
            state.asset_libraries.pending_git_adds.push(pending_add(
                index + 1,
                &format!("https://example.com/repo-{index}.git"),
                None,
            ));
        }
        let mut harness = Harness::new(state);
        let texts = harness.texts();
        assert!(
            !texts
                .iter()
                .any(|text| text == "No Asset Libraries in this project."),
            "pending rows are list content, not the empty state: {texts:?}"
        );
        assert!(
            texts.iter().any(|text| text == "repo-7"),
            "all pending rows are listed: {texts:?}"
        );

        let output = harness.frame(Vec::new());
        let style = harness.panel.style.clone();
        let list_rect = painted_rects(&output)
            .into_iter()
            .filter(|painted| painted.fill == style.list_background.to_egui())
            .max_by(|left, right| left.rect.height().total_cmp(&right.rect.height()))
            .expect("the list frame is painted")
            .rect;
        assert!(
            list_rect.height() >= 190.0,
            "the list viewport height includes all pending rows (8 * 24 + 2): {list_rect:?}"
        );
        let last_row = harness.rect_of(pending_row_id(8));
        assert!(
            last_row.bottom() <= list_rect.bottom() + 0.5,
            "the last pending row sits inside the scroll viewport: {last_row:?} in {list_rect:?}"
        );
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
        assert!(
            harness
                .texts()
                .iter()
                .any(|text| text == "Add Git Repository…")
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
    fn library_icon_paint_uses_only_the_last_host_resolution() {
        let mut state = EditorState::new();
        let id = add_library(&mut state, "Harbor Kit", "/unmounted/slow/volume");
        let row = &mut state.asset_libraries.libraries[0];
        row.snapshot.as_mut().unwrap().manifest.icon =
            Some(LibraryPath::parse("icon.png").unwrap());
        assert_eq!(library_icon_path(row), None);
        let cached = "/unmounted/slow/volume/icon.png";
        row.snapshot.as_mut().unwrap().resolved_icon = Some(cached.into());
        assert_eq!(library_icon_path(row), Some(cached));
        let mut harness = Harness::new(state);
        for _ in 0..3 {
            let texts = harness.texts();
            assert!(texts.iter().any(|text| text == "Harbor Kit"), "{texts:?}");
            assert!(texts.iter().any(|text| text == "Refresh"), "{texts:?}");
            assert_eq!(harness.panel.selected, Some(id));
        }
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

        // Land the create rescan. Only a subsequent refresh may drop the row
        // under the editor. A duplicate terminal event must leave it alone.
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
                result: Ok(gone.clone()),
            }),
        );
        let _ = harness.frame(Vec::new());
        assert_eq!(
            harness.panel.browser.test_rename_buffer(),
            Some("New Folder")
        );
        let _ = reduce(
            &mut harness.state,
            Action::AssetLibraries(AssetLibrariesAction::RefreshRequested { library: id }),
        );
        let next = harness.state.asset_libraries.libraries[0].generation;
        assert_ne!(generation, next);
        let _ = reduce(
            &mut harness.state,
            Action::AssetLibraries(AssetLibrariesAction::Scanned {
                library: id,
                generation: next,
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

    #[test]
    fn browser_remote_file_menu_imports_the_underlying_library_entry() {
        use kairos_editor_asset_library::{AssetGuid, LibraryEntry};
        let (mut state, id) = state_with_git_browser_library();
        let guid = AssetGuid::new();
        state.asset_libraries.libraries[0]
            .snapshot
            .as_mut()
            .unwrap()
            .entries
            .push(LibraryEntry {
                guid,
                asset_type: kairos_asset::project::AssetTypeId::new("material"),
                path: LibraryPath::parse("materials/brick.mat").unwrap(),
                digest: None,
                dependencies: Vec::new(),
                source_family: None,
                importable: true,
            });
        state.project.view.active = Some(RelPath::parse("res/env").unwrap());
        let mut harness = Harness::new(state);
        harness.panel.browser.test_set_active("materials");
        let _ = harness.frame(Vec::new());

        let _ = harness.secondary_click_text("brick");
        harness.time += 2.0;
        let texts = harness.texts();
        assert!(
            texts.iter().any(|text| text == "Import to Project…"),
            "a remote file menu offers Import even though it is otherwise read-only: {texts:?}"
        );
        let actions = harness.click_text("Import to Project…");
        assert_eq!(
            actions,
            vec![Action::AssetLibraries(
                AssetLibrariesAction::ImportDialogRequested {
                    library: id,
                    guids: vec![guid],
                    destination: String::from("res/env"),
                }
            )]
        );
    }
}
