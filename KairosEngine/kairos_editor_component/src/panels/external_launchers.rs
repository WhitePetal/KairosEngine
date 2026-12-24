//! External Launchers panel: which program opens each file family.
//!
//! The panel is a view over `EditorState::external_launchers` (the user-level
//! opening policy) and `state.project.file_types` (the family table). It never
//! holds a copy of the settings: an edit leaves as an
//! [`ExternalLaunchersAction`] through [`UiOut`], the reducer records it, and the
//! app persists the user-level file (debounced). Reopening the panel or
//! restarting the editor therefore shows what the reducer holds, and a settings
//! file that failed to write is still live in memory.
//!
//! # What it draws
//!
//! * **Detected applications**: the host's sniffing result, read-only, plus the
//!   `Detect` button. Sniffing runs on a worker thread (`DetectionState::Running`)
//!   and the button is disabled until it answers — a second pass would race the
//!   first.
//! * **One row per file family** plus the trailing `Other files` row (unknown
//!   extensions). A row shows the family and its extensions, the effective
//!   target, the rule that picked it ([`LauncherSource`](kairos_editor_core::LauncherSource))
//!   and a `✓`/`⚠` status.
//!   Companion types (`.meta`) are not openable on their own and are skipped.
//! * **A row menu** on the target: every detected application, `System default`,
//!   `Ask every time`, `Choose program…` and — when the row has an override —
//!   `Follow default`, which drops it. Choosing applies immediately; persistence
//!   is the app's job.
//! * **An arguments box** under a custom-program row: one argv element per line,
//!   `$FILE` replaced at launch, an empty line meaning no argument. An `.app`
//!   bundle target has no box (v1 launches it through `open -a`, which takes the
//!   file as the only argument).
//! * **`Reset all`**, which asks first (the only destructive action) and then
//!   clears every override; `Follow default` on one row does not ask.
//! * **A bottom status line**: the last error, a failed detection, the first
//!   missing configured program, or the detection count.
//!
//! # What lives where
//!
//! The settings, the detected applications, the detection state and the pending
//! chooser are core state. This instance owns only what affects a frame: the row
//! menu (which row, where, still open) and the reset confirmation dialog (plus
//! its remembered drag offset). A menu or a half-open confirmation must not
//! survive closing the tab.
//!
//! The chooser itself is [`ask`], not a panel: a pending open belongs to the
//! app's UI pass, so the app calls [`ask::show`] itself (see that module).

pub mod ask;
pub mod style;

use std::path::Path;

use egui::{
    Align, Align2, Context, CornerRadius, Id, Layout, Margin, Pos2, Rect, Response, Sense, Ui,
    Vec2, WidgetText, pos2, vec2,
};
use kairos_editor_core::external_launchers::{LauncherProgram, effective_launcher};
use kairos_editor_core::project::FileTypeRegistry;
use kairos_editor_core::{
    Action, DetectionState, ExternalLaunchersAction, ExternalLaunchersState, LauncherKey,
    LauncherTarget, ResolvedTarget,
};
use kairos_editor_widgets::button::{Button, ButtonStyle};
use kairos_editor_widgets::color::ColorExt;
use kairos_editor_widgets::divider::Divider;
use kairos_editor_widgets::menu::{self, MenuStyle};
use kairos_editor_widgets::modal::{Modal, ModalButton, ModalChoice, ModalRole};
use kairos_editor_widgets::style::StyleFile;
use kairos_editor_widgets::text::TextStyle;

use crate::frame::{Frame, UiOut};
use crate::panel::Panel;

use self::style::ExternalLaunchersPanelStyle;

/// The reset confirmation's buttons. The safe choice is first because Enter
/// presses the first non-danger button: clearing every override is only ever a
/// click or a Tab + Enter on the danger button.
const RESET_BUTTONS: [ModalButton<'static>; 2] = [
    ModalButton::new("Cancel", ModalRole::Default),
    ModalButton::new("Reset all", ModalRole::Danger),
];

/// Stable id of the Detect button; tests click the real widget through it.
fn detect_button_id() -> Id {
    Id::unique("kairos.external-launchers.detect")
}

/// Stable id of the Reset all button.
fn reset_all_button_id() -> Id {
    Id::unique("kairos.external-launchers.reset-all")
}

/// Stable id of one row's target trigger; the id doubles as the menu's anchor
/// lookup in tests.
fn target_button_id(key: &LauncherKey) -> Id {
    Id::unique(("kairos.external-launchers.target", key))
}

/// Stable id of one row's argv text box.
fn args_edit_id(key: &LauncherKey) -> Id {
    Id::unique(("kairos.external-launchers.args", key))
}

/// The row menu: the row it targets, where it opened and whether it is still up.
///
/// Panel view state: a menu must not survive closing the tab, and reopening a
/// tab must not pop a menu for a row nobody clicked.
struct RowMenu {
    key: LauncherKey,
    pos: Pos2,
    open: bool,
}

/// The reset confirmation and where its title strip has been dragged.
///
/// The offset is the caller's (a dialog position is view state): opening the
/// dialog again starts at the screen centre rather than at the last drag.
struct ResetAllDialog {
    offset: Vec2,
}

/// One table row: the settings key plus the display text the panel paints.
struct RowSpec {
    key: LauncherKey,
    label: String,
    /// The family's extensions, dotted and separated by spaces (".ttf .otf");
    /// empty for the unknown-types row.
    extensions: String,
}

/// What a picked row-menu item asks for.
///
/// The menu callback runs while the popup owns the draw, so it records one
/// command instead of mutating panel state mid-popup; the panel applies it once
/// the menu has closed.
enum MenuCommand {
    SetTarget(LauncherTarget),
    ClearTarget,
    Browse,
}

/// Panel view state. Everything here is disposable: closing the tab drops it and
/// reopening rebuilds it from core state.
pub(crate) struct ExternalLaunchersPanel {
    /// Loaded from `Preferences/Styles/ExternalLaunchersPanel.ron` in [`Panel::init`].
    style: ExternalLaunchersPanelStyle,
    /// The row menu, while one is open.
    menu: Option<RowMenu>,
    /// The reset confirmation dialog; `Some` means it is open.
    reset_confirm: Option<ResetAllDialog>,
}

impl Default for ExternalLaunchersPanel {
    fn default() -> Self {
        Self {
            style: ExternalLaunchersPanelStyle::default(),
            menu: None,
            reset_confirm: None,
        }
    }
}

#[crate::panel(EXTERNAL_LAUNCHERS = "external_launchers", skin = ExternalLaunchersPanelStyle)]
impl Panel for ExternalLaunchersPanel {
    /// No tab artwork in v1 (plan §12): the tab is text-only, like Preferences.
    fn icon(&self) -> Option<&'static str> {
        None
    }

    fn title(&self, _frame: &Frame) -> WidgetText {
        "External Launchers".into()
    }

    /// The panel skin, editable from Preferences like any other panel's.
    fn init(&mut self, ctx: &Context) {
        match StyleFile::<ExternalLaunchersPanelStyle>::load_or_default() {
            Ok(file) => {
                self.style = if ctx.theme() == egui::Theme::Light {
                    file.light
                } else {
                    file.dark
                };
            }
            Err(error) => {
                kairos_log::warn!(target: "kairos_editor", "external launchers style: {error}");
            }
        }
    }

    fn ui(&mut self, ui: &mut Ui, frame: &Frame, out: &mut UiOut) {
        let state = &frame.state.external_launchers;
        let registry = frame.state.project.file_types;
        let Self {
            style,
            menu,
            reset_confirm,
        } = self;

        // The panel draws text labels for values the user cannot select: a stray
        // drag across the table must not start a selection.
        ui.style_mut().interaction.selectable_labels = false;
        // The dock paints a body colour behind every tab; a floating window uses
        // the body's own. Painting it here keeps the two cases identical.
        ui.painter().rect_filled(
            ui.max_rect(),
            CornerRadius::ZERO,
            style.background.to_egui(),
        );

        egui::Frame::NONE
            .inner_margin(Margin::same(style.padding.round() as i8))
            .show(ui, |ui| {
                detected_section(ui, style, state, out);
                rule(ui, style);

                let button = style.button_style();
                let reset_enabled = !state.settings.overrides.is_empty();
                let header = section_header(ui, style, "Open with");
                let reset = place_right(
                    ui,
                    style,
                    header,
                    reset_enabled,
                    &button,
                    "Reset all",
                    reset_all_button_id(),
                );
                if reset.clicked() {
                    *reset_confirm = Some(ResetAllDialog { offset: Vec2::ZERO });
                }

                table_header(ui, style);
                rule(ui, style);
                for spec in rows(&registry) {
                    row(ui, style, state, &registry, &spec, menu, out);
                }

                rule(ui, style);
                status_line(ui, style, state);
            });

        row_menu(ui, frame, menu, out);
        reset_all_dialog(ui, frame, reset_confirm, out);
    }
}

/// The panel's table rows: one per non-companion family, then unknown types.
fn rows(registry: &FileTypeRegistry) -> Vec<RowSpec> {
    let mut rows: Vec<RowSpec> = registry
        .types()
        .filter(|kind| !kind.companion)
        .map(|kind| RowSpec {
            key: LauncherKey::Type(kind.id),
            label: family_label(kind.id),
            extensions: extension_list(kind.extensions),
        })
        .collect();
    rows.push(RowSpec {
        key: LauncherKey::Unknown,
        label: String::from("Other files"),
        extensions: String::new(),
    });
    rows
}

/// "script" -> "Script": ids are the stable vocabulary, the capitalised form is
/// the display label. A table that adds a family needs no label column.
fn family_label(id: &str) -> String {
    let mut chars = id.chars();
    match chars.next() {
        Some(first) => format!("{}{}", first.to_ascii_uppercase(), chars.as_str()),
        None => String::new(),
    }
}

/// [".rs"] -> ".rs", [".ttf", ".otf"] -> ".ttf .otf".
fn extension_list(extensions: &[&'static str]) -> String {
    extensions
        .iter()
        .map(|extension| format!(".{extension}"))
        .collect::<Vec<_>>()
        .join(" ")
}

/// The panel's word for a resolved target. `Internal` has no type today (v1 has
/// no internal open), but the match is exhaustive so a future type gets a row.
fn target_label(target: &ResolvedTarget) -> String {
    match target {
        ResolvedTarget::Program(program) => program.label.clone(),
        ResolvedTarget::SystemDefault => String::from("System default"),
        ResolvedTarget::Ask => String::from("Ask every time"),
        ResolvedTarget::Internal(_) => String::from("Internal view"),
    }
}

/// The `Detected applications` block: the read-only sniffing result and the
/// button that refreshes it.
fn detected_section(
    ui: &mut Ui,
    style: &ExternalLaunchersPanelStyle,
    state: &ExternalLaunchersState,
    out: &mut UiOut,
) {
    let running = state.detection == DetectionState::Running;
    let label = if running { "Detecting…" } else { "Detect" };
    let button = style.button_style();

    let header = section_header(ui, style, "Detected applications");
    let detect = place_right(
        ui,
        style,
        header,
        !running,
        &button,
        label,
        detect_button_id(),
    );
    if detect.clicked() {
        out.push(Action::ExternalLaunchers(
            ExternalLaunchersAction::DetectRequested,
        ));
    }

    if state.detected.is_empty() {
        hint_row(
            ui,
            style,
            "(none detected — script/shader/document will ask which app to use)",
        );
    } else {
        for app in &state.detected {
            detected_row(ui, style, app.label, &app.program.path.to_string_lossy());
        }
    }
}

/// One detected application: display name, then the program path.
fn detected_row(ui: &mut Ui, style: &ExternalLaunchersPanelStyle, label: &str, path: &str) {
    let width = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(vec2(width, style.row_height), Sense::hover());
    let y = rect.center().y;
    let left = rect.left() + style.padding;
    TextStyle::sized(style.row_text.to_egui(), style.text_size).paint(
        ui,
        pos2(left, y),
        Align2::LEFT_CENTER,
        label,
    );
    TextStyle::sized(style.secondary_text.to_egui(), style.secondary_text_size).paint(
        ui,
        pos2(left + style.type_width, y),
        Align2::LEFT_CENTER,
        path,
    );
}

/// The "nothing detected" explanation, in the secondary colour.
fn hint_row(ui: &mut Ui, style: &ExternalLaunchersPanelStyle, hint: &str) {
    let width = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(vec2(width, style.row_height), Sense::hover());
    TextStyle::sized(style.secondary_text.to_egui(), style.secondary_text_size).paint(
        ui,
        pos2(rect.left() + style.padding, rect.center().y),
        Align2::LEFT_CENTER,
        hint,
    );
}

/// The column captions over the rows table.
fn table_header(ui: &mut Ui, style: &ExternalLaunchersPanelStyle) {
    let width = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(vec2(width, style.header_height), Sense::hover());
    let text = TextStyle::sized(style.table_header.to_egui(), style.secondary_text_size);
    let y = rect.center().y;
    let left = rect.left() + style.padding;
    text.paint(ui, pos2(left, y), Align2::LEFT_CENTER, "Type");
    text.paint(
        ui,
        pos2(left + style.type_width, y),
        Align2::LEFT_CENTER,
        "Open with",
    );
    text.paint(
        ui,
        pos2(
            rect.right() - style.padding - style.status_width - style.source_width,
            y,
        ),
        Align2::LEFT_CENTER,
        "Source",
    );
    text.paint(
        ui,
        pos2(rect.right() - style.padding, y),
        Align2::RIGHT_CENTER,
        "Status",
    );
}

/// One file-family row: the fixed cell text, the target trigger, and (for a
/// custom program) its argv box underneath.
fn row(
    ui: &mut Ui,
    style: &ExternalLaunchersPanelStyle,
    state: &ExternalLaunchersState,
    registry: &FileTypeRegistry,
    spec: &RowSpec,
    menu: &mut Option<RowMenu>,
    out: &mut UiOut,
) {
    let key = spec.key.clone();
    let effective = effective_launcher(state, registry, key.clone());
    let override_target = state.settings.overrides.get(&key);
    let menu_open = menu
        .as_ref()
        .is_some_and(|menu| menu.open && menu.key == key);
    let button = style.button_style();
    let target = target_label(&effective.target);

    let width = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(vec2(width, style.row_height), Sense::hover());
    let y = rect.center().y;
    let left = rect.left() + style.padding;

    TextStyle::sized(style.row_text.to_egui(), style.text_size).paint(
        ui,
        pos2(left, y),
        Align2::LEFT_CENTER,
        &spec.label,
    );
    if !spec.extensions.is_empty() {
        TextStyle::sized(style.secondary_text.to_egui(), style.secondary_text_size).paint(
            ui,
            pos2(left + style.type_width - 8.0, y),
            Align2::RIGHT_CENTER,
            &spec.extensions,
        );
    }

    // The target cell is a button: it opens the row menu. It is drawn in a child
    // ui confined to its own cell, so the trigger cannot push the table's rows
    // around (the row rect was already allocated).
    let open_width =
        (width - 2.0 * style.padding - style.type_width - style.source_width - style.status_width)
            .max(80.0);
    let cell = Rect::from_min_max(
        pos2(left + style.type_width, rect.top() + 2.0),
        pos2(left + style.type_width + open_width, rect.bottom() - 2.0),
    );
    let mut target_ui = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(cell)
            .layout(Layout::left_to_right(Align::Center)),
    );
    let trigger = target_ui.add(
        Button::new(&target, &button)
            .id(target_button_id(&key))
            .selected(menu_open)
            .caret()
            .width(open_width)
            .height(style.row_height - 4.0)
            .padding(vec2(6.0, 0.0)),
    );
    if trigger.clicked() {
        *menu = Some(RowMenu {
            key: key.clone(),
            pos: trigger.rect.left_bottom(),
            open: true,
        });
    }

    // Source badge and status glyph. The status cell is interactive on purpose:
    // its tooltip is the missing-program message.
    TextStyle::sized(style.secondary_text.to_egui(), style.secondary_text_size).paint(
        ui,
        pos2(
            rect.right() - style.padding - style.status_width - style.source_width,
            y,
        ),
        Align2::LEFT_CENTER,
        effective.source.label(),
    );
    let warning = effective.warning.as_deref();
    let (glyph, colour) = if warning.is_some() {
        ("⚠", style.warning.to_egui())
    } else {
        ("✓", style.secondary_text.to_egui())
    };
    let status_cell = Rect::from_min_max(
        pos2(
            rect.right() - style.padding - style.status_width,
            rect.top(),
        ),
        pos2(rect.right() - style.padding, rect.bottom()),
    );
    let status = ui.interact(
        status_cell,
        target_button_id(&key).with("status"),
        Sense::hover(),
    );
    if let Some(warning) = warning {
        status.on_hover_text(warning);
    }
    TextStyle::sized(colour, style.text_size).paint(
        ui,
        pos2(status_cell.right(), y),
        Align2::RIGHT_CENTER,
        glyph,
    );

    if let Some(LauncherTarget::Program(program)) = override_target
        && !is_app_bundle(&program.path)
    {
        arguments_row(ui, style, &key, program, out);
    }
}

/// The argv template of a custom program: one element per line.
///
/// The box is a controlled input: the text comes from core's `args` each pass and
/// every edit emits `SetArgs`, so the panel never keeps a second copy of the
/// settings. The 500 ms write debounce is the app's (a keystroke must not write
/// the user-level file).
fn arguments_row(
    ui: &mut Ui,
    style: &ExternalLaunchersPanelStyle,
    key: &LauncherKey,
    program: &LauncherProgram,
    out: &mut UiOut,
) {
    let mut text = program.args.join("\n");
    let text_style = TextStyle::sized(style.row_text.to_egui(), style.text_size);
    let width = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(vec2(width, style.args_height + 8.0), Sense::hover());
    let left = rect.left() + style.padding + style.type_width;
    let cell = Rect::from_min_max(
        pos2(left, rect.top() + 4.0),
        pos2(
            (rect.right() - style.padding).max(left + 40.0),
            rect.top() + 4.0 + style.args_height,
        ),
    );
    let mut args_ui = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(cell)
            .layout(Layout::left_to_right(Align::Center)),
    );
    let response = args_ui.add_sized(
        cell.size(),
        egui::TextEdit::multiline(&mut text)
            .id(args_edit_id(key))
            .font(text_style.font_id(args_ui.style()))
            .text_color(style.row_text.to_egui())
            .hint_text("Arguments — one per line; $FILE is the file path")
            .margin(egui::Margin::symmetric(4, 2)),
    );
    if response.changed() {
        out.push(Action::ExternalLaunchers(
            ExternalLaunchersAction::SetArgs {
                key: key.clone(),
                args: parse_args(&text),
            },
        ));
    }
}

/// The argv box's text -> argv template.
///
/// One element per line, and an empty box is no arguments (not one empty
/// argument). `split('\n')` rather than `lines()` keeps a trailing newline as the
/// empty element the user is typing, so `join` round-trips the box exactly.
fn parse_args(text: &str) -> Vec<String> {
    if text.is_empty() {
        return Vec::new();
    }
    text.split('\n').map(str::to_owned).collect()
}

/// Whether a program is a macOS `.app` bundle, which v1 launches through
/// `open -a` and therefore has no argv template to edit.
fn is_app_bundle(path: &Path) -> bool {
    path.extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("app"))
}

/// The row menu, drawn where the target trigger sits.
///
/// The entries are the host's detected applications (the only ones the editor
/// knows about), the two non-program targets, the native picker and the row's
/// own `Follow default` when it has an override. Every entry applies
/// immediately; there is no Apply step.
fn row_menu(ui: &mut Ui, frame: &Frame, menu: &mut Option<RowMenu>, out: &mut UiOut) {
    let Some(open_menu) = menu.as_mut() else {
        return;
    };
    let key = open_menu.key.clone();
    let pos = open_menu.pos;
    let state = &frame.state.external_launchers;
    let has_override = state.settings.overrides.contains_key(&key);
    let mut command: Option<MenuCommand> = None;
    let mut open = open_menu.open;
    let menu_style = MenuStyle::default();

    let _ = menu::context_menu(ui, &menu_style, &key, pos, &mut open, |ui| {
        for app in &state.detected {
            if menu::menu_item(ui, app.label).clicked() {
                command = Some(MenuCommand::SetTarget(LauncherTarget::Program(
                    app.program.clone(),
                )));
            }
        }
        if !state.detected.is_empty() {
            menu::menu_separator(ui);
        }
        if menu::menu_item(ui, "System default").clicked() {
            command = Some(MenuCommand::SetTarget(LauncherTarget::SystemDefault));
        }
        if menu::menu_item(ui, "Ask every time").clicked() {
            command = Some(MenuCommand::SetTarget(LauncherTarget::Ask));
        }
        if menu::menu_item(ui, "Choose program…").clicked() {
            command = Some(MenuCommand::Browse);
        }
        if has_override {
            menu::menu_separator(ui);
            if menu::menu_item(ui, "Follow default").clicked() {
                command = Some(MenuCommand::ClearTarget);
            }
        }
    });

    // A picked item closes the menu; so does egui (outside click, Escape), which
    // writes false through the open flag.
    open_menu.open = open && command.is_none();
    if !open_menu.open {
        *menu = None;
    }
    match command {
        Some(MenuCommand::SetTarget(target)) => out.push(Action::ExternalLaunchers(
            ExternalLaunchersAction::SetTarget { key, target },
        )),
        Some(MenuCommand::ClearTarget) => out.push(Action::ExternalLaunchers(
            ExternalLaunchersAction::ClearTarget { key },
        )),
        Some(MenuCommand::Browse) => out.push(Action::ExternalLaunchers(
            ExternalLaunchersAction::BrowseRequested { key },
        )),
        None => {}
    }
}

/// The `Reset all` confirmation: every override goes back to its detected
/// default. It asks first because it is the one destructive action in the panel;
/// a single row's `Follow default` does not.
fn reset_all_dialog(
    ui: &mut Ui,
    frame: &Frame,
    reset_confirm: &mut Option<ResetAllDialog>,
    out: &mut UiOut,
) {
    let Some(dialog) = reset_confirm.as_mut() else {
        return;
    };
    let count = frame.state.external_launchers.settings.overrides.len();
    let plural = if count == 1 { "y" } else { "ies" };
    let body = format!(
        "Clear the opening target for {count} file famil{plural} and follow the detected default again?\n\nThe program choices are removed; nothing else is changed."
    );
    let style = frame.modal_style();
    let choice = Modal::new("external-launchers-reset", "Reset all", &body)
        .buttons(&RESET_BUTTONS)
        .show_draggable(ui, &style, &mut dialog.offset);
    match choice {
        Some(ModalChoice::Button(1)) => {
            let keys: Vec<LauncherKey> = frame
                .state
                .external_launchers
                .settings
                .overrides
                .keys()
                .cloned()
                .collect();
            *reset_confirm = None;
            for key in keys {
                out.push(Action::ExternalLaunchers(
                    ExternalLaunchersAction::ClearTarget { key },
                ));
            }
        }
        Some(_) => *reset_confirm = None,
        None => {}
    }
}

/// The bottom line: the most recent visible problem, or the detection count.
///
/// Error, then a failed detection pass, then the first missing program, then the
/// idle summary. A failure is state (core keeps it), not a log line, so it
/// cannot scroll away before the user reads it.
fn status_line(ui: &mut Ui, style: &ExternalLaunchersPanelStyle, state: &ExternalLaunchersState) {
    let width = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(vec2(width, style.status_height), Sense::hover());
    ui.painter()
        .rect_filled(rect, CornerRadius::ZERO, style.status_bar.to_egui());
    let (message, colour) = status_message(state, style);
    TextStyle::sized(colour, style.secondary_text_size).paint(
        ui,
        pos2(rect.left() + style.padding, rect.center().y),
        Align2::LEFT_CENTER,
        message,
    );
}

fn status_message(
    state: &ExternalLaunchersState,
    style: &ExternalLaunchersPanelStyle,
) -> (String, egui::Color32) {
    if let Some(error) = &state.error {
        return (error.clone(), style.error.to_egui());
    }
    if let DetectionState::Failed(message) = &state.detection {
        return (
            format!("Detection failed: {message}"),
            style.error.to_egui(),
        );
    }
    if let Some((_, message)) = state.missing.iter().next() {
        return (format!("⚠ {message}"), style.warning.to_egui());
    }
    let plural = if state.detected.len() == 1 { "" } else { "s" };
    (
        format!("{} detected application{plural}", state.detected.len()),
        style.secondary_text.to_egui(),
    )
}

/// A section header strip: the title at the leading edge, the strip's rect back so
/// the caller can place its control at the trailing edge.
fn section_header(ui: &mut Ui, style: &ExternalLaunchersPanelStyle, title: &str) -> Rect {
    let width = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(vec2(width, style.header_height), Sense::hover());
    ui.painter()
        .rect_filled(rect, CornerRadius::ZERO, style.section_bar.to_egui());
    TextStyle::sized(style.section_text.to_egui(), style.text_size)
        .strong()
        .paint(
            ui,
            pos2(rect.left() + style.padding, rect.center().y),
            Align2::LEFT_CENTER,
            title,
        );
    rect
}

/// Place a chrome button at the trailing edge of an already-allocated header
/// strip, without touching the panel's layout cursor.
fn place_right(
    ui: &mut Ui,
    style: &ExternalLaunchersPanelStyle,
    strip: Rect,
    enabled: bool,
    button_style: &ButtonStyle,
    label: &str,
    id: Id,
) -> Response {
    let cell = Rect::from_min_max(
        pos2(strip.left() + style.padding, strip.top() + 2.0),
        pos2(strip.right() - style.padding, strip.bottom() - 2.0),
    );
    let mut control_ui = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(cell)
            .layout(Layout::right_to_left(Align::Center)),
    );
    control_ui.add(
        Button::new(label, button_style)
            .id(id)
            .enabled(enabled)
            .height(style.header_height - 6.0)
            .padding(vec2(10.0, 0.0)),
    )
}

/// A hairline rule with the style's small breathing room.
fn rule(ui: &mut Ui, style: &ExternalLaunchersPanelStyle) {
    ui.add_space(2.0);
    ui.add(Divider::horizontal().color(style.divider.to_egui()));
    ui.add_space(2.0);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frame::HostView;
    use crate::shared_style::SharedStyles;
    use egui::{Event, FullOutput, Modifiers, PointerButton, RawInput};
    use kairos_editor_core::EditorState;
    use kairos_editor_core::external_launchers::{DetectedApp, LauncherProgram};

    struct EmptyHost;

    impl HostView for EmptyHost {}

    const CANVAS: egui::Vec2 = egui::vec2(880.0, 720.0);

    fn cursor() -> DetectedApp {
        DetectedApp {
            id: "cursor",
            label: "Cursor",
            program: LauncherProgram::new("Cursor", "/Applications/Cursor.app"),
        }
    }

    fn detected_state() -> EditorState {
        let mut state = EditorState::new();
        state.external_launchers.detected = vec![cursor()];
        state
    }

    fn override_program(state: &mut EditorState, key: LauncherKey, program: LauncherProgram) {
        state
            .external_launchers
            .settings
            .overrides
            .insert(key, LauncherTarget::Program(program));
    }

    /// One filled rect a frame painted, for the dialog-button assertions.
    #[derive(Clone, Copy, Debug)]
    struct PaintedRect {
        rect: Rect,
        fill: egui::Color32,
    }

    fn flatten(shape: &egui::Shape, out: &mut Vec<PaintedRect>) {
        match shape {
            egui::Shape::Rect(rect) => out.push(PaintedRect {
                rect: rect.rect,
                fill: rect.fill,
            }),
            egui::Shape::Vec(shapes) => shapes.iter().for_each(|shape| flatten(shape, out)),
            _ => {}
        }
    }

    /// Every text run a frame painted, with the rect it occupies.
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

    fn press(pos: Pos2) -> Vec<Event> {
        vec![
            Event::PointerMoved(pos),
            Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed: true,
                modifiers: Modifiers::NONE,
            },
        ]
    }

    fn release(pos: Pos2) -> Vec<Event> {
        vec![Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed: false,
            modifiers: Modifiers::NONE,
        }]
    }

    struct Harness {
        ctx: egui::Context,
        state: EditorState,
        panel: ExternalLaunchersPanel,
        shared_styles: SharedStyles,
        out: UiOut,
        time: f64,
    }

    impl Harness {
        fn new(state: EditorState) -> Self {
            let mut harness = Self {
                ctx: egui::Context::default(),
                state,
                panel: ExternalLaunchersPanel::default(),
                shared_styles: SharedStyles::default(),
                out: UiOut::new(),
                time: 0.0,
            };
            // egui hit-tests against the previous pass's widget rects, so the
            // first pointer event needs a frame of layout behind it.
            let _ = harness.frame_output(Vec::new());
            harness
        }

        fn frame_output(&mut self, events: Vec<Event>) -> FullOutput {
            self.time += 0.016;
            let mut input = RawInput::default();
            input.screen_rect = Some(Rect::from_min_size(Pos2::ZERO, CANVAS));
            input.time = Some(self.time);
            input.events = events;
            let Self {
                ctx,
                state,
                panel,
                shared_styles,
                out,
                ..
            } = self;
            let frame = Frame::new(state, &EmptyHost, shared_styles);
            kairos_editor_widgets::test_util::run_ui(&ctx, input, |ui| panel.ui(ui, &frame, out))
        }

        /// One frame's actions.
        fn actions(&mut self, events: Vec<Event>) -> Vec<Action> {
            let _ = self.frame_output(events);
            self.out.take()
        }

        fn painted_text(&mut self, events: Vec<Event>) -> Vec<String> {
            text_rects(&self.frame_output(events))
                .into_iter()
                .map(|(text, _)| text)
                .collect()
        }

        fn painted_rects(&mut self, events: Vec<Event>) -> Vec<PaintedRect> {
            let output = self.frame_output(events);
            let mut painted = Vec::new();
            for clipped in &output.shapes {
                flatten(&clipped.shape, &mut painted);
            }
            painted
        }

        /// A primary click spread over the press and release frames.
        fn click(&mut self, at: Pos2) -> Vec<Action> {
            let mut actions = self.actions(press(at));
            actions.extend(self.actions(release(at)));
            actions
        }

        /// Click a widget the panel gave a stable id.
        fn click_id(&mut self, id: Id) -> Vec<Action> {
            let rect = self
                .ctx
                .read_response(id)
                .unwrap_or_else(|| panic!("no widget {id:?} was laid out"))
                .rect;
            self.click(rect.center())
        }

        /// Open one row's menu and settle its fade-in; returns nothing — read the
        /// items back through [`Self::menu_item`].
        fn open_row_menu(&mut self, key: &LauncherKey) {
            let actions = self.click_id(target_button_id(key));
            assert!(
                actions.is_empty(),
                "opening a menu is view state, not an action: {actions:?}"
            );
            self.time += 2.0;
            let _ = self.frame_output(Vec::new());
        }

        /// The open row menu's painted text runs, in paint order.
        ///
        /// The popup paints its fill first and its items after it, so only the
        /// text runs that follow the popup fill belong to the menu. The table
        /// under the popup paints before it and would otherwise answer for the
        /// same label: "System default" is both a row's target and a menu item.
        fn menu_texts(&mut self) -> Vec<(String, Rect)> {
            enum Painted {
                Fill(egui::Color32),
                Text(String, Rect),
            }
            fn walk(shape: &egui::Shape, out: &mut Vec<Painted>) {
                match shape {
                    egui::Shape::Rect(rect) => out.push(Painted::Fill(rect.fill)),
                    egui::Shape::Text(text) => out.push(Painted::Text(
                        text.galley.text().to_owned(),
                        Rect::from_min_size(text.pos, text.galley.size()),
                    )),
                    egui::Shape::Vec(shapes) => shapes.iter().for_each(|shape| walk(shape, out)),
                    _ => {}
                }
            }
            let output = self.frame_output(Vec::new());
            let mut painted = Vec::new();
            for clipped in &output.shapes {
                walk(&clipped.shape, &mut painted);
            }
            let popup_fill = MenuStyle::default().popup_fill;
            let start = painted
                .iter()
                .rposition(|item| matches!(item, Painted::Fill(fill) if *fill == popup_fill))
                .expect("the row menu is painted");
            painted
                .into_iter()
                .skip(start + 1)
                .filter_map(|item| match item {
                    Painted::Text(text, rect) => Some((text, rect)),
                    Painted::Fill(_) => None,
                })
                .collect()
        }

        /// The rect of one item inside the open row menu.
        fn menu_item(&mut self, label: &str) -> Rect {
            self.menu_texts()
                .into_iter()
                .find(|(text, _)| text == label)
                .map(|(_, rect)| rect)
                .unwrap_or_else(|| panic!("no {label:?} item in the row menu"))
        }
    }

    impl Harness {
        fn title_of(&self) -> String {
            let host = EmptyHost;
            let frame = Frame::new(&self.state, &host, &self.shared_styles);
            self.panel.title(&frame).text().to_owned()
        }
    }

    #[test]
    fn the_title_is_external_launchers() {
        let harness = Harness::new(EditorState::new());
        assert_eq!(harness.title_of(), "External Launchers");
    }

    #[test]
    fn the_panel_has_no_tab_icon() {
        let harness = Harness::new(EditorState::new());
        assert_eq!(harness.panel.icon(), None, "v1 ships no tab artwork");
    }

    /// One row per openable family, the trailing unknown-types row, the current
    /// target and the source that picked it — all read from core, none stored.
    #[test]
    fn every_file_family_has_a_row_with_its_effective_target() {
        let mut harness = Harness::new(detected_state());
        let texts = harness.painted_text(Vec::new());

        for label in [
            "Script",
            "Shader",
            "Document",
            "Texture",
            "Mesh_asset",
            "Material",
            "Audio",
            "Font",
            "Other files",
        ] {
            assert!(
                texts.iter().any(|text| text == label),
                "missing {label}: {texts:?}"
            );
        }
        assert!(
            !texts.iter().any(|text| text == "Companion"),
            "companion types are not openable rows: {texts:?}"
        );
        assert!(
            texts.iter().any(|text| text == ".rs"),
            "the family's extensions are shown: {texts:?}"
        );

        // Sniffed families show the detected app, system families the OS default,
        // unknown types the chooser. The sources name the rules.
        assert!(texts.iter().any(|text| text == "Cursor"), "{texts:?}");
        assert!(
            texts.iter().any(|text| text == "System default"),
            "{texts:?}"
        );
        assert!(
            texts.iter().any(|text| text == "Ask every time"),
            "{texts:?}"
        );
        assert!(texts.iter().any(|text| text == "Sniffed"), "{texts:?}");
        assert!(texts.iter().any(|text| text == "Type default"), "{texts:?}");
        assert!(texts.iter().any(|text| text == "✓"), "{texts:?}");
    }

    #[test]
    fn an_empty_detection_list_explains_the_consequence() {
        let mut harness = Harness::new(EditorState::new());
        let texts = harness.painted_text(Vec::new());

        assert!(
            texts.iter().any(|text| text.contains("none detected")),
            "{texts:?}"
        );
        assert!(
            texts.iter().any(|text| text == "0 detected applications"),
            "the status line still reports the count: {texts:?}"
        );
    }

    #[test]
    fn the_detect_button_requests_a_detection_pass() {
        let mut harness = Harness::new(EditorState::new());

        let actions = harness.click_id(detect_button_id());

        assert_eq!(
            actions,
            vec![Action::ExternalLaunchers(
                ExternalLaunchersAction::DetectRequested
            )]
        );
    }

    #[test]
    fn the_detect_button_is_disabled_while_detection_runs() {
        let mut state = EditorState::new();
        state.external_launchers.detection = DetectionState::Running;
        let mut harness = Harness::new(state);

        let texts = harness.painted_text(Vec::new());
        assert!(
            texts.iter().any(|text| text == "Detecting…"),
            "the label says the pass is running: {texts:?}"
        );
        assert!(!texts.iter().any(|text| text == "Detect"), "{texts:?}");
        assert!(
            harness.click_id(detect_button_id()).is_empty(),
            "a second pass would race the running one"
        );
    }

    #[test]
    fn choosing_a_detected_application_sets_that_program() {
        let mut harness = Harness::new(detected_state());
        harness.open_row_menu(&LauncherKey::Type("script"));

        let item = harness.menu_item("Cursor");
        let actions = harness.click(item.center());

        assert_eq!(
            actions,
            vec![Action::ExternalLaunchers(
                ExternalLaunchersAction::SetTarget {
                    key: LauncherKey::Type("script"),
                    target: LauncherTarget::Program(cursor().program),
                }
            )]
        );
    }

    #[test]
    fn choosing_system_default_sets_the_type_association() {
        let mut harness = Harness::new(detected_state());
        harness.open_row_menu(&LauncherKey::Type("texture"));

        let item = harness.menu_item("System default");
        let actions = harness.click(item.center());

        assert_eq!(
            actions,
            vec![Action::ExternalLaunchers(
                ExternalLaunchersAction::SetTarget {
                    key: LauncherKey::Type("texture"),
                    target: LauncherTarget::SystemDefault,
                }
            )]
        );
    }

    #[test]
    fn choosing_ask_sets_the_editor_chooser() {
        let mut harness = Harness::new(detected_state());
        harness.open_row_menu(&LauncherKey::Unknown);

        let item = harness.menu_item("Ask every time");
        let actions = harness.click(item.center());

        assert_eq!(
            actions,
            vec![Action::ExternalLaunchers(
                ExternalLaunchersAction::SetTarget {
                    key: LauncherKey::Unknown,
                    target: LauncherTarget::Ask,
                }
            )]
        );
    }

    #[test]
    fn choose_program_asks_the_app_for_the_native_picker() {
        let mut harness = Harness::new(detected_state());
        harness.open_row_menu(&LauncherKey::Type("script"));

        let item = harness.menu_item("Choose program…");
        let actions = harness.click(item.center());

        assert_eq!(
            actions,
            vec![Action::ExternalLaunchers(
                ExternalLaunchersAction::BrowseRequested {
                    key: LauncherKey::Type("script"),
                }
            )]
        );
    }

    #[test]
    fn follow_default_clears_the_row_override() {
        let mut state = detected_state();
        override_program(
            &mut state,
            LauncherKey::Type("script"),
            LauncherProgram::new("My Editor", "/opt/my-editor/editor"),
        );
        let mut harness = Harness::new(state);
        harness.open_row_menu(&LauncherKey::Type("script"));

        let item = harness.menu_item("Follow default");
        let actions = harness.click(item.center());

        assert_eq!(
            actions,
            vec![Action::ExternalLaunchers(
                ExternalLaunchersAction::ClearTarget {
                    key: LauncherKey::Type("script"),
                }
            )]
        );
    }

    /// A row without an override must not offer `Follow default`: there is
    /// nothing to drop.
    #[test]
    fn follow_default_is_absent_without_an_override() {
        let mut harness = Harness::new(detected_state());
        harness.open_row_menu(&LauncherKey::Type("script"));

        let items: Vec<String> = harness
            .menu_texts()
            .into_iter()
            .map(|(text, _)| text)
            .collect();

        assert!(items.iter().any(|text| text == "Cursor"), "{items:?}");
        assert!(
            items.iter().any(|text| text == "Ask every time"),
            "{items:?}"
        );
        assert!(
            !items.iter().any(|text| text == "Follow default"),
            "no override, nothing to follow the default from: {items:?}"
        );
    }

    #[test]
    fn a_custom_program_row_shows_its_arguments_box() {
        let mut state = detected_state();
        let key = LauncherKey::Type("script");
        override_program(
            &mut state,
            key.clone(),
            LauncherProgram::new("My Editor", "/opt/my-editor/editor"),
        );
        let mut harness = Harness::new(state);

        let _ = harness.frame_output(Vec::new());
        assert!(
            harness.ctx.read_response(args_edit_id(&key)).is_some(),
            "a custom program's argv template is editable"
        );
    }

    #[test]
    fn an_app_bundle_row_hides_the_arguments_box() {
        let mut state = detected_state();
        let key = LauncherKey::Type("script");
        override_program(
            &mut state,
            key.clone(),
            LauncherProgram::new("Cursor", "/Applications/Cursor.app"),
        );
        let mut harness = Harness::new(state);

        let _ = harness.frame_output(Vec::new());
        assert!(
            harness.ctx.read_response(args_edit_id(&key)).is_none(),
            "v1 launches a bundle through `open -a`: no argv template to edit"
        );
    }

    /// Editing the argv box emits `SetArgs`; the app owns the write debounce.
    #[test]
    fn typing_arguments_emits_a_set_args_action() {
        let mut state = detected_state();
        let key = LauncherKey::Type("script");
        override_program(
            &mut state,
            key.clone(),
            LauncherProgram::new("My Editor", "/opt/my-editor/editor"),
        );
        let mut harness = Harness::new(state);

        let rect = harness
            .ctx
            .read_response(args_edit_id(&key))
            .expect("the argv box is laid out")
            .rect;
        let _ = harness.actions(press(rect.center()));
        let _ = harness.actions(release(rect.center()));
        let actions = harness.actions(vec![Event::Text(String::from("--wait"))]);

        assert!(
            actions.iter().any(|action| matches!(
                action,
                Action::ExternalLaunchers(ExternalLaunchersAction::SetArgs { key: emitted, args })
                    if *emitted == key && args == &vec![String::from("--wait")]
            )),
            "the box is a controlled input: {actions:?}"
        );
    }

    #[test]
    fn the_argv_text_round_trips_one_element_per_line() {
        assert_eq!(parse_args(""), Vec::<String>::new());
        assert_eq!(parse_args("--wait"), vec!["--wait"]);
        assert_eq!(parse_args("-g\n$FILE:1"), vec!["-g", "$FILE:1"]);
        assert_eq!(parse_args("a\n"), vec!["a", ""]);
        for text in ["", "a", "a\n", "a\nb", "$FILE\n--wait\n"] {
            assert_eq!(parse_args(text).join("\n"), text);
        }
    }

    #[test]
    fn reset_all_confirms_before_clearing_every_override() {
        let mut state = detected_state();
        override_program(
            &mut state,
            LauncherKey::Type("script"),
            LauncherProgram::new("My Editor", "/opt/my-editor/editor"),
        );
        state
            .external_launchers
            .settings
            .overrides
            .insert(LauncherKey::Type("texture"), LauncherTarget::SystemDefault);
        let mut harness = Harness::new(state);

        let _ = harness.click_id(reset_all_button_id());
        assert!(
            harness.panel.reset_confirm.is_some(),
            "Reset all must ask before touching every row"
        );
        harness.time += 2.0;
        let _ = harness.frame_output(Vec::new());

        let danger_fill = kairos_editor_widgets::modal::ModalStyle::dark().danger_fill;
        let button = harness
            .painted_rects(Vec::new())
            .into_iter()
            .rev()
            .find(|painted| painted.fill == danger_fill)
            .map(|painted| painted.rect)
            .expect("the dialog paints its danger button");
        let actions = harness.click(button.center());

        assert_eq!(
            actions,
            vec![
                Action::ExternalLaunchers(ExternalLaunchersAction::ClearTarget {
                    key: LauncherKey::Type("script"),
                }),
                Action::ExternalLaunchers(ExternalLaunchersAction::ClearTarget {
                    key: LauncherKey::Type("texture"),
                }),
            ],
            "one ClearTarget per override row, in key order"
        );
        assert!(harness.panel.reset_confirm.is_none());
    }

    #[test]
    fn reset_all_is_disabled_without_overrides() {
        let mut harness = Harness::new(detected_state());

        assert!(
            harness.click_id(reset_all_button_id()).is_empty(),
            "nothing to reset, so the button cannot open the dialog"
        );
        assert!(harness.panel.reset_confirm.is_none());
    }

    #[test]
    fn the_status_line_reports_the_error_detection_failure_and_missing_program() {
        let mut state = EditorState::new();
        state.external_launchers.error =
            Some(String::from("failed to save external_launchers.toml"));
        let mut harness = Harness::new(state);
        assert!(
            harness
                .painted_text(Vec::new())
                .iter()
                .any(|text| text.contains("failed to save")),
            "a write failure must stay visible"
        );

        let mut state = detected_state();
        override_program(
            &mut state,
            LauncherKey::Type("script"),
            LauncherProgram::new("Gone", "/nonexistent/editor"),
        );
        state.external_launchers.missing.insert(
            LauncherKey::Type("script"),
            String::from("configured program not found: /nonexistent/editor"),
        );
        let mut harness = Harness::new(state);
        let texts = harness.painted_text(Vec::new());
        assert!(
            texts
                .iter()
                .any(|text| text.contains("configured program not found")),
            "a missing program must be visible, not silently replaced: {texts:?}"
        );
        assert!(
            texts.iter().any(|text| text == "⚠"),
            "the affected row carries the warning glyph: {texts:?}"
        );
        assert!(
            texts.iter().any(|text| text == "Fallback"),
            "the source badge names the fallback rule: {texts:?}"
        );

        let mut state = EditorState::new();
        state.external_launchers.detection =
            DetectionState::Failed(String::from("permission denied"));
        let mut harness = Harness::new(state);
        assert!(
            harness
                .painted_text(Vec::new())
                .iter()
                .any(|text| text.contains("Detection failed: permission denied")),
            "a failed sniffing pass is not silent"
        );
    }
}
