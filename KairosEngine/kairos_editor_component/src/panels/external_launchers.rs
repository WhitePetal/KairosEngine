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
//! * **External Launchers** — the page title and the one `Detect` button. A
//!   detection pass refreshes every detected-editor group; the headings come
//!   from `DetectedAppKind::iter()` (`Script Editor`, `3D Editor`, `Image
//!   Editor`, `Audio Editor`), never from a second list here.
//! * **Visibility refresh** — the first visible frame and a return after the
//!   panel was hidden (or after the app window regains focus) ask for a fresh
//!   detection pass, so uninstalling an app outside the editor does not leave
//!   a stale snapshot until the next manual `Detect`. A continuously visible
//!   panel does not poll.
//! * **One block per editor group** — its sniffed applications with their real
//!   icons, the `Default for Sniffed` choice (the first detected editor until
//!   the user picks another; the chosen row marks `Default`), and rows for
//!   catalog apps not installed yet (`Not installed` + `Install…`). A group
//!   without a detected editor keeps its installable entries and explains the
//!   file families' own fallback policy.
//! * **One row per file family** plus the trailing `Other files` row (unknown
//!   extensions), each with the family's icon. A row shows the family and its
//!   extensions, the effective target, the rule that picked it
//!   ([`LauncherSource`](kairos_editor_core::LauncherSource)) and a status: a
//!   painted check mark when the target is usable, `⚠` when a configured
//!   program is missing and a fallback is being shown. Companion types
//!   (`.meta`) are not openable on their own and are skipped.
//! * **A row menu** on the target: the detected applications grouped in one
//!   submenu per `DetectedAppKind`, `System default`, `Ask every time`,
//!   `Choose program…` and — when the row has an override — `Follow default`.
//!   Choosing applies immediately; persistence is the app's.
//! * **An arguments box** under a custom-program row: one argv element per line,
//!   `$FILE` replaced at launch, an empty line meaning no argument. An `.app`
//!   bundle target has no box (v1 launches it through `NSWorkspace`, which takes
//!   the file as the only argument).
//! * **`Reset all`**, which asks first (the only destructive action) and then
//!   clears every override and every default-editor choice.
//! * **A problem line** — the last error, a failed detection or the first
//!   missing configured program. The old idle "N detected applications" count
//!   is gone; the detected lists already answer that question.
//!
//! # What lives where
//!
//! The settings, the detected applications, the detection state, the pending
//! chooser and the install flow are core state. This instance owns only what
//! affects a frame: the row menu (which row, where, still open), the reset
//! confirmation dialog (plus its remembered drag offset) and the last visible
//! frame that decides when to request a fresh detection. A menu or a half-open
//! confirmation must not survive closing the tab; an install task does, because
//! its state is not stored here.
//!
//! The chooser itself is [`ask`], not a panel: a pending open belongs to the
//! app's UI pass, so the app calls [`ask::show`] itself (see that module).
//!
//! # Painting conventions
//!
//! The panel draws its own rows (the table geometry is not an egui layout), but
//! every control the user can press comes from the editor's shared widgets and
//! skins: the `Detect`/`Reset all` buttons use the Preferences-style filled
//! chrome from this panel's skin; the dropdowns (`Default for Sniffed` and
//! the per-row target) use the shared `EditorFieldStyle` and its shared menu,
//! so a Preferences edit restyles them along with every other dropdown. The
//! file-family icons come from the same folder the Project panel uses
//! (`FileType::icon`), and the application icons are the host's OS extraction
//! through `HostView::application_icon`.

pub mod ask;
pub mod style;

use std::path::Path;

use egui::text::{LayoutJob, TextWrapping};
use egui::{
    Align, Align2, Color32, Context, CornerRadius, Id, Key, Layout, Margin, Modifiers, Pos2, Rect,
    Response, Sense, Ui, Vec2, WidgetText, pos2, vec2,
};
use kairos_editor_core::external_launchers::{
    InstallPhase, InstallPreparation, InstallState, InstallTask, InstallableApp, LauncherProgram,
    effective_launcher, install_supported, installable_app, installable_apps, installable_path,
    sniffed_editor,
};
use kairos_editor_core::project::{FileTypeRegistry, OpenDefault, OpenFallback};
use kairos_editor_core::{
    Action, DetectedApp, DetectedAppKind, DetectionState, ExternalLaunchersAction,
    ExternalLaunchersState, LauncherKey, LauncherTarget, ResolvedTarget,
};
use kairos_editor_widgets::button::{Button, ButtonAlign, ButtonStyle};
use kairos_editor_widgets::color::ColorExt;
use kairos_editor_widgets::divider::Divider;
use kairos_editor_widgets::field::FieldStyle;
use kairos_editor_widgets::menu::{self, MenuStyle};
use kairos_editor_widgets::modal::{Modal, ModalButton, ModalChoice, ModalRole, ModalStyle};
use kairos_editor_widgets::progress::ProgressBar;
use kairos_editor_widgets::style::StyleFile;
use kairos_editor_widgets::text::TextStyle;
use kairos_editor_widgets::ui_image;
use strum::IntoEnumIterator;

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

/// Stable id of the default-editor dropdown for `kind`.
fn default_editor_field_id(kind: DetectedAppKind) -> Id {
    Id::unique(("kairos.external-launchers.default-editor", kind))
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

/// Stable id of the "Default for Sniffed" label's tooltip target.
fn default_editor_label_id(kind: DetectedAppKind) -> Id {
    Id::unique(("kairos.external-launchers.default-editor-label", kind))
}

/// Stable id of one catalog app's `Install…` control.
fn install_button_id(app_id: &'static str) -> Id {
    Id::unique(("kairos.external-launchers.install", app_id))
}

fn install_cancel_button_id() -> Id {
    Id::unique("kairos.external-launchers.install.cancel")
}

fn install_retry_button_id() -> Id {
    Id::unique("kairos.external-launchers.install.retry")
}

fn install_dismiss_button_id() -> Id {
    Id::unique("kairos.external-launchers.install.dismiss")
}

fn install_choose_button_id() -> Id {
    Id::unique("kairos.external-launchers.install.choose")
}

fn install_confirm_button_id() -> Id {
    Id::unique("kairos.external-launchers.install.confirm")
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
    /// The row icon file, resolved against the skin's `type_icon_root`;
    /// `None` draws no glyph (a family whose table entry has no artwork).
    icon: Option<String>,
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
    /// The last committed frame in which this panel body was drawn.
    ///
    /// `None` is a fresh panel instance. A draw after a gap means the tab or
    /// window became visible again, which is the cue to re-enumerate installed
    /// apps. Continuous frames do not poll: the snapshot may stay stale while
    /// the panel stays open, and `Detect` is still the explicit refresh.
    last_visible_frame: Option<u64>,
}

impl Default for ExternalLaunchersPanel {
    fn default() -> Self {
        Self {
            style: ExternalLaunchersPanelStyle::default(),
            menu: None,
            reset_confirm: None,
            last_visible_frame: None,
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

        // The family icons are the Project panel's, named by the type table and
        // rooted by this skin. Preload is best-effort: the image loader also
        // starts lazily on the first paint.
        for kind in FileTypeRegistry::builtin().types() {
            if !kind.icon.is_empty() {
                ui_image::preload(ctx, &format!("{}/{}", self.style.type_icon_root, kind.icon));
            }
        }
        if !self.style.file_icon.is_empty() {
            ui_image::preload(ctx, &self.style.file_icon);
        }
    }

    fn ui(&mut self, ui: &mut Ui, frame: &Frame, out: &mut UiOut) {
        let state = &frame.state.external_launchers;
        let registry = frame.state.project.file_types;
        let frame_nr = ui.ctx().cumulative_frame_nr();
        let visible_after_gap = self
            .last_visible_frame
            .is_none_or(|last| frame_nr > last.saturating_add(1));
        let window_activated = ui.input(|input| {
            input
                .events
                .iter()
                .any(|event| matches!(event, egui::Event::WindowFocused(true)))
        });
        let Self {
            style,
            menu,
            reset_confirm,
            last_visible_frame,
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
                // Every block below places its own rows; egui's item spacing would
                // add an invisible band between each and double the row pitch.
                ui.spacing_mut().item_spacing = Vec2::ZERO;
                egui::ScrollArea::vertical()
                    .id_salt("kairos.external-launchers.body")
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        page_header(ui, style, state, out);
                        ui.add_space(style.section_gap);

                        for kind in DetectedAppKind::iter() {
                            editor_section(ui, style, frame, out, kind);
                        }
                        open_with_section(ui, style, frame, &registry, menu, out, reset_confirm);
                    });
            });

        row_menu(ui, frame, menu, out);
        reset_all_dialog(ui, frame, reset_confirm, out);
        install_dialogs(ui, style, frame, out);

        // A discarded egui pass must not consume the one-shot cue. The host
        // only commits actions from a pass that is not discarded, so record
        // the frame and push the request only on the stable pass.
        if !ui.will_discard() {
            *last_visible_frame = Some(frame_nr);
            if (visible_after_gap || window_activated) && state.detection != DetectionState::Running
            {
                out.push(Action::ExternalLaunchers(
                    ExternalLaunchersAction::DetectRequested,
                ));
            }
        }
    }
}

/// The page title, its one-line orientation and the detection control.
fn page_header(
    ui: &mut Ui,
    style: &ExternalLaunchersPanelStyle,
    state: &ExternalLaunchersState,
    out: &mut UiOut,
) {
    let running = state.detection == DetectionState::Running;
    let button = style.button_style();
    let width = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(vec2(width, style.header_height), Sense::hover());
    TextStyle::sized(style.title_text.to_egui(), style.title_size)
        .strong()
        .paint(
            ui,
            pos2(rect.left() + style.padding, rect.center().y),
            Align2::LEFT_CENTER,
            "External Launchers",
        );
    let detect = place_right(
        ui,
        style,
        rect,
        !running,
        &button,
        if running { "Detecting…" } else { "Detect" },
        detect_button_id(),
    )
    .on_hover_text("Scan for installed editors");
    if detect.clicked() {
        out.push(Action::ExternalLaunchers(
            ExternalLaunchersAction::DetectRequested,
        ));
    }

    let (hint_rect, _) = ui.allocate_exact_size(vec2(width, 18.0), Sense::hover());
    TextStyle::sized(style.secondary_text.to_egui(), style.secondary_text_size).paint(
        ui,
        pos2(hint_rect.left() + style.padding, hint_rect.center().y),
        Align2::LEFT_CENTER,
        "Choose which application opens each file type.",
    );
}

/// One editor-group block. The groups come from `DetectedAppKind::iter()`,
/// so there is no second list of section titles to update when a kind is
/// added. A catalog app that was not detected still has a row with `Install…`.
fn editor_section(
    ui: &mut Ui,
    style: &ExternalLaunchersPanelStyle,
    frame: &Frame,
    out: &mut UiOut,
    kind: DetectedAppKind,
) {
    let state = &frame.state.external_launchers;
    let registry = frame.state.project.file_types;
    section_header(ui, style, &kind.to_string());

    let editors: Vec<&DetectedApp> = state
        .detected
        .iter()
        .filter(|app| app.kind == kind)
        .collect();
    if editors.is_empty() {
        let hint = if state.detection == DetectionState::Running {
            format!("Detecting {}s…", editor_group_name(kind))
        } else {
            no_editor_hint(&registry, kind)
        };
        hint_row(ui, style, &hint);
    } else {
        let default_id = sniffed_editor(state, kind).map(|app| app.id);
        for app in &editors {
            detected_app_row(ui, style, frame, app, default_id == Some(app.id));
        }
    }

    for app in installable_apps().iter().filter(|app| app.kind == kind) {
        if state.detected.iter().any(|detected| detected.id == app.id) {
            continue;
        }
        installable_app_row(ui, style, frame, out, app);
    }

    if !editors.is_empty() {
        ui.add_space(4.0);
        default_editor_row(ui, style, frame, out, kind);
    }
    ui.add_space(style.section_gap);
}

/// The lowercase display noun of an editor group ("script editor", "3D editor").
fn editor_group_name(kind: DetectedAppKind) -> String {
    kind.to_string().to_lowercase().replace("3d ", "3D ")
}

/// The empty-group explanation comes from the file families' own open policy:
/// if a `sniffed(kind, ...)` family falls back to the system association, say
/// so; the fallback that asks every time gets the other wording.
fn no_editor_hint(registry: &FileTypeRegistry, kind: DetectedAppKind) -> String {
    let fallback = registry.types().find_map(|family| match family.open {
        OpenDefault::Sniffed {
            kind: family_kind,
            fallback,
        } if family_kind == kind => Some(fallback),
        _ => None,
    });
    let label = editor_group_name(kind);
    match fallback {
        Some(OpenFallback::SystemDefault) => {
            format!("No {label}s detected — Sniffed file types will use the system default.")
        }
        Some(OpenFallback::Ask) | None => {
            format!("No {label}s detected — Sniffed file types will ask every time.")
        }
    }
}

/// One detected application: the OS icon, its name, its program path, and —
/// for the editor its group's `Sniffed` families resolve to — a `Default` mark.
fn detected_app_row(
    ui: &mut Ui,
    style: &ExternalLaunchersPanelStyle,
    frame: &Frame,
    app: &DetectedApp,
    is_default: bool,
) {
    let width = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(vec2(width, style.row_height), Sense::hover());
    let y = rect.center().y;
    let left = rect.left() + style.padding;
    let icon = Rect::from_min_size(
        pos2(left, y - style.icon_size * 0.5),
        vec2(style.icon_size, style.icon_size),
    );
    paint_application_icon(ui, style, frame, app, icon);

    let text_left = icon.right() + style.icon_gap;
    TextStyle::sized(style.row_text.to_egui(), style.text_size).paint(
        ui,
        pos2(text_left, y),
        Align2::LEFT_CENTER,
        app.label,
    );

    let path_left = left + style.type_width;
    let mut path_right = rect.right() - style.padding;
    if is_default {
        let badge = TextStyle::sized(style.accent.to_egui(), style.secondary_text_size).strong();
        let badge_width = badge.layout(ui, "Default").size().x;
        badge.paint(
            ui,
            pos2(rect.right() - style.padding, y),
            Align2::RIGHT_CENTER,
            "Default",
        );
        path_right -= badge_width + 8.0;
    }
    if path_right > path_left + 8.0 {
        paint_clipped(
            ui,
            Rect::from_min_max(pos2(path_left, rect.top()), pos2(path_right, rect.bottom())),
            pos2(path_left, y),
            Align2::LEFT_CENTER,
            &app.program.path.to_string_lossy(),
            &TextStyle::sized(style.secondary_text.to_egui(), style.secondary_text_size),
        );
    }
}

/// The application's real icon when the host has extracted it, else a neutral
/// tile with its initial (while the worker runs, or for an extraction the host
/// does not support). The tile keeps the list from jumping when the icon lands.
fn paint_application_icon(
    ui: &Ui,
    style: &ExternalLaunchersPanelStyle,
    frame: &Frame,
    app: &DetectedApp,
    rect: Rect,
) {
    if let Some(texture) = frame
        .host
        .application_icon(ui.ctx(), &app.program.path.to_string_lossy())
    {
        ui.painter().image(
            texture,
            rect,
            Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
            Color32::WHITE,
        );
        return;
    }
    ui.painter()
        .rect_filled(rect, CornerRadius::same(3), style.hover.to_egui());
    let initial = app
        .label
        .chars()
        .next()
        .map(|first| first.to_ascii_uppercase().to_string())
        .unwrap_or_default();
    TextStyle::sized(style.secondary_text.to_egui(), style.secondary_text_size).paint(
        ui,
        rect.center(),
        Align2::CENTER_CENTER,
        initial,
    );
}

/// The neutral tile for an app that has no installed path yet (so the host
/// cannot extract its real icon).
fn paint_installable_icon(ui: &Ui, style: &ExternalLaunchersPanelStyle, label: &str, rect: Rect) {
    ui.painter()
        .rect_filled(rect, CornerRadius::same(3), style.hover.to_egui());
    let initial = label
        .chars()
        .next()
        .map(|first| first.to_ascii_uppercase().to_string())
        .unwrap_or_default();
    TextStyle::sized(style.secondary_text.to_egui(), style.secondary_text_size).paint(
        ui,
        rect.center(),
        Align2::CENTER_CENTER,
        initial,
    );
}

/// A catalog app that the host did not detect: its row stays in the group and
/// offers `Install…`. When this app owns the install flow, the row changes to
/// the appropriate state instead (progress or failure); the setup/complete
/// dialog itself is drawn by [`install_dialogs`].
fn installable_app_row(
    ui: &mut Ui,
    style: &ExternalLaunchersPanelStyle,
    frame: &Frame,
    out: &mut UiOut,
    app: &InstallableApp,
) {
    let state = &frame.state.external_launchers;
    match &state.install {
        InstallState::Preparing(preparation) if preparation.app_id == app.id => return,
        InstallState::Active(task) if task.app_id == app.id => {
            install_progress_row(ui, style, out, task);
            return;
        }
        InstallState::Failed { task, message } if task.app_id == app.id => {
            install_failed_row(ui, style, out, task, message);
            return;
        }
        InstallState::Completed { app_id, .. } if *app_id == app.id => return,
        _ => {}
    }

    let width = ui.available_width();
    let (rect, response) = ui.allocate_exact_size(vec2(width, style.row_height), Sense::hover());
    if response.hovered() {
        ui.painter()
            .rect_filled(rect, CornerRadius::ZERO, style.hover.to_egui());
    }
    let y = rect.center().y;
    let left = rect.left() + style.padding;
    let icon = Rect::from_min_size(
        pos2(left, y - style.icon_size * 0.5),
        vec2(style.icon_size, style.icon_size),
    );
    paint_installable_icon(ui, style, app.label, icon);
    TextStyle::sized(style.row_text.to_egui(), style.text_size).paint(
        ui,
        pos2(icon.right() + style.icon_gap, y),
        Align2::LEFT_CENTER,
        app.label,
    );

    let running = state.detection == DetectionState::Running;
    let status = if running {
        "Checking…"
    } else if install_supported() {
        "Not installed"
    } else {
        "Not installed — installer unavailable on this platform"
    };
    let show_install = install_supported() && !running;
    let status_left = left + style.type_width;
    let status_right = if show_install {
        rect.right() - style.padding - 80.0
    } else {
        rect.right() - style.padding
    };
    if status_right > status_left + 4.0 {
        paint_clipped(
            ui,
            Rect::from_min_max(
                pos2(status_left, rect.top()),
                pos2(status_right, rect.bottom()),
            ),
            pos2(status_left, y),
            Align2::LEFT_CENTER,
            status,
            &TextStyle::sized(style.secondary_text.to_egui(), style.secondary_text_size),
        );
    }

    if show_install {
        let busy = state.install.is_busy();
        let response = place_right(
            ui,
            style,
            rect,
            !busy,
            &style.button_style(),
            "Install…",
            install_button_id(app.id),
        );
        if response.clicked() {
            out.push(Action::ExternalLaunchers(
                ExternalLaunchersAction::InstallRequested { app_id: app.id },
            ));
        }
    }
}

/// The inline progress surface for one active install. It replaces that app's
/// missing row; the task lives in `EditorState`, so closing the panel (or this
/// tab) does not stop it.
fn install_progress_row(
    ui: &mut Ui,
    style: &ExternalLaunchersPanelStyle,
    out: &mut UiOut,
    task: &InstallTask,
) {
    let label = installable_app(task.app_id).map_or("Installing", |app| app.label);
    let width = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(vec2(width, style.row_height), Sense::hover());
    let y = rect.center().y;
    let left = rect.left() + style.padding;
    let icon = Rect::from_min_size(
        pos2(left, y - style.icon_size * 0.5),
        vec2(style.icon_size, style.icon_size),
    );
    paint_installable_icon(ui, style, label, icon);
    TextStyle::sized(style.row_text.to_egui(), style.text_size).paint(
        ui,
        pos2(icon.right() + style.icon_gap, y),
        Align2::LEFT_CENTER,
        label,
    );

    let text_left = left + style.type_width;
    let text_right = (rect.right() - style.padding - 78.0).max(text_left + 1.0);
    let (status, ratio) = match task.phase {
        InstallPhase::Downloading => {
            let ratio = match task.total.filter(|total| *total > 0) {
                Some(total) => (task.downloaded.min(total) as f32 / total as f32).clamp(0.0, 1.0),
                None => 0.0,
            };
            let text = match task.total.filter(|total| *total > 0) {
                Some(total) => format!(
                    "Downloading {}% · {} / {}",
                    (ratio * 100.0).floor() as u32,
                    format_bytes(task.downloaded),
                    format_bytes(total)
                ),
                None => format!("Downloading… · {}", format_bytes(task.downloaded)),
            };
            (text, Some(ratio))
        }
        InstallPhase::Verifying => (String::from("Verifying…"), None),
        InstallPhase::Installing => (String::from("Installing…"), None),
    };
    if let Some(ratio) = ratio {
        let track = Rect::from_min_max(
            pos2(text_left, rect.bottom() - 4.0),
            pos2(text_right, rect.bottom() - 1.0),
        );
        ui.place(
            track,
            ProgressBar::new(ratio)
                .track(style.divider.to_egui())
                .fill(style.accent.to_egui())
                .height(track.height())
                .corner_radius(1),
        );
    }
    paint_clipped(
        ui,
        Rect::from_min_max(pos2(text_left, rect.top()), pos2(text_right, rect.bottom())),
        pos2(text_left, y),
        Align2::LEFT_CENTER,
        &status,
        &TextStyle::sized(style.row_text.to_egui(), style.text_size),
    );

    let cancel = place_right(
        ui,
        style,
        rect,
        true,
        &style.button_style(),
        "Cancel",
        install_cancel_button_id(),
    );
    if cancel.clicked() {
        out.push(Action::ExternalLaunchers(
            ExternalLaunchersAction::InstallCancelRequested {
                app_id: task.app_id,
                generation: task.generation,
            },
        ));
    }
}

/// A failed install stays in its group with the error text and explicit
/// `Retry` / `Dismiss` controls. The button action carries the same generation
/// so an obsolete failure cannot restart a different attempt.
fn install_failed_row(
    ui: &mut Ui,
    style: &ExternalLaunchersPanelStyle,
    out: &mut UiOut,
    task: &InstallTask,
    message: &str,
) {
    let label = installable_app(task.app_id).map_or("Installation", |app| app.label);
    let width = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(vec2(width, style.row_height), Sense::hover());
    let y = rect.center().y;
    let left = rect.left() + style.padding;
    let icon = Rect::from_min_size(
        pos2(left, y - style.icon_size * 0.5),
        vec2(style.icon_size, style.icon_size),
    );
    paint_installable_icon(ui, style, label, icon);
    TextStyle::sized(style.row_text.to_egui(), style.text_size).paint(
        ui,
        pos2(icon.right() + style.icon_gap, y),
        Align2::LEFT_CENTER,
        label,
    );
    paint_clipped(
        ui,
        Rect::from_min_max(
            pos2(left + style.type_width, rect.top()),
            pos2(
                (rect.right() - style.padding - 130.0).max(left + style.type_width + 1.0),
                rect.bottom(),
            ),
        ),
        pos2(left + style.type_width, y),
        Align2::LEFT_CENTER,
        "Install failed",
        &TextStyle::sized(style.error.to_egui(), style.secondary_text_size),
    );

    let mut buttons = place_right_buttons(
        ui,
        style,
        rect,
        &style.button_style(),
        &[
            ("Dismiss", install_dismiss_button_id(), true),
            ("Retry", install_retry_button_id(), true),
        ],
    );
    if buttons.get(1).is_some_and(Response::clicked) {
        out.push(Action::ExternalLaunchers(
            ExternalLaunchersAction::InstallRetryRequested {
                app_id: task.app_id,
                generation: task.generation,
            },
        ));
    }
    if buttons.get(0).is_some_and(Response::clicked) {
        out.push(Action::ExternalLaunchers(
            ExternalLaunchersAction::InstallDismissed {
                generation: task.generation,
            },
        ));
    }
    buttons.clear();

    let error_text = format!("{label} could not be installed: {message}");
    let galley = TextStyle::sized(style.error.to_egui(), style.secondary_text_size).layout_wrapped(
        ui,
        &error_text,
        (width - 2.0 * style.padding).max(40.0),
    );
    let (error_rect, _) = ui.allocate_exact_size(galley.size(), Sense::hover());
    ui.painter().galley(
        pos2(error_rect.left() + style.padding, error_rect.top()),
        galley,
        style.error.to_egui(),
    );
    ui.add_space(4.0);
}

/// The two modal surfaces owned by the install flow. The setup dialog closes
/// the moment `Download and Install` starts the worker; the active task is
/// shown only in its row. `Completed` is the only post-download modal.
fn install_dialogs(
    ui: &mut Ui,
    style: &ExternalLaunchersPanelStyle,
    frame: &Frame,
    out: &mut UiOut,
) {
    let state = &frame.state.external_launchers;
    match &state.install {
        InstallState::Preparing(preparation) => {
            install_setup_dialog(ui, style, frame, out, preparation)
        }
        InstallState::Completed {
            generation,
            app_id,
            version,
            destination,
        } => install_completed_dialog(ui, frame, out, *generation, app_id, version, destination),
        _ => {}
    }
}

/// The setup dialog: resolve the latest official release, show version, size,
/// license and destination, and only then start the background worker.
fn install_setup_dialog(
    ui: &mut Ui,
    style: &ExternalLaunchersPanelStyle,
    frame: &Frame,
    out: &mut UiOut,
    preparation: &InstallPreparation,
) {
    let Some(app) = installable_app(preparation.app_id) else {
        return;
    };
    let modal_style = frame.modal_style();
    let ctx = ui.ctx().clone();
    let id = Id::unique((
        "kairos.external-launchers.install-setup",
        preparation.generation,
    ));
    let area = egui::Modal::default_area(id).anchor(Align2::CENTER_CENTER, Vec2::ZERO);
    let window = egui::Frame::NONE
        .fill(modal_style.fill)
        .stroke(modal_style.stroke)
        .corner_radius(modal_style.corner_radius)
        .shadow(modal_style.shadow)
        .inner_margin(modal_style.padding);
    let mut cancel_clicked = false;
    let mut choose_clicked = false;
    let mut confirm_clicked = false;
    let mut retry_clicked = false;
    let mut escape = false;

    let response = egui::Modal::new(id)
        .area(area)
        .backdrop_color(modal_style.backdrop)
        .frame(window)
        .show(&ctx, |ui| {
            ui.set_width(470.0);
            ui.visuals_mut().override_text_color = Some(modal_style.text);
            ui.visuals_mut().hyperlink_color = style.accent.to_egui();
            ui.spacing_mut().item_spacing = vec2(0.0, 6.0);
            TextStyle::sized(modal_style.title, modal_style.title_size)
                .strong()
                .label(ui, format!("Install {}", app.label));
            TextStyle::sized(modal_style.text, modal_style.text_size).label(
                ui,
                format!("{} · official release from {}", app.kind, app.source_name),
            );

            if let Some(release) = &preparation.release {
                TextStyle::sized(modal_style.text, modal_style.text_size)
                    .label(ui, format!("Latest stable version: {}", release.version));
                TextStyle::sized(modal_style.text, modal_style.text_size).label(
                    ui,
                    format!(
                        "Download size: {}",
                        release
                            .size
                            .map(format_bytes)
                            .unwrap_or_else(|| String::from("reported when the download starts"))
                    ),
                );
                ui.hyperlink_to(format!("License: {}", app.license), app.license_url);
                ui.add_space(4.0);
                TextStyle::sized(modal_style.text, modal_style.text_size).label(ui, "Install to");
                let destination = installable_path(app, &preparation.destination_dir)
                    .display()
                    .to_string();
                if install_path_bar(ui, &modal_style, &destination) {
                    choose_clicked = true;
                }
                #[cfg(target_os = "windows")]
                if !app.windows_per_user {
                    TextStyle::sized(modal_style.text, modal_style.text_size).label(
                        ui,
                        "Windows will ask for administrator permission (UAC) before installing.",
                    );
                }
            } else if let Some(error) = &preparation.error {
                TextStyle::sized(style.error.to_egui(), modal_style.text_size).label(
                    ui,
                    format!("Could not get the latest official release: {error}"),
                );
            } else {
                TextStyle::sized(modal_style.text, modal_style.text_size).label(
                    ui,
                    format!(
                        "Checking {} for the latest stable release…",
                        app.source_name
                    ),
                );
            }

            ui.add_space(8.0);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let button_style = modal_style.button_style(ModalRole::Default);
                if preparation.release.is_some() {
                    let confirm = ui.add(
                        Button::new("Download and Install", &button_style)
                            .id(install_confirm_button_id())
                            .height(modal_style.button.y)
                            .width(150.0),
                    );
                    if confirm.clicked() {
                        confirm_clicked = true;
                    }
                    ui.add_space(modal_style.button_gap);
                } else if preparation.error.is_some() {
                    let retry = ui.add(
                        Button::new("Retry", &button_style)
                            .id(install_retry_button_id())
                            .height(modal_style.button.y),
                    );
                    if retry.clicked() {
                        retry_clicked = true;
                    }
                    ui.add_space(modal_style.button_gap);
                }
                let cancel = ui.add(
                    Button::new("Cancel", &button_style)
                        .id(install_cancel_button_id())
                        .height(modal_style.button.y),
                );
                if cancel.clicked() {
                    cancel_clicked = true;
                }
            });
        });

    if response.is_top_modal
        && ctx.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Escape))
    {
        escape = true;
    }

    if cancel_clicked || escape {
        out.push(Action::ExternalLaunchers(
            ExternalLaunchersAction::InstallCancelRequested {
                app_id: preparation.app_id,
                generation: preparation.generation,
            },
        ));
    } else if choose_clicked {
        out.push(Action::ExternalLaunchers(
            ExternalLaunchersAction::InstallLocationRequested {
                app_id: preparation.app_id,
                generation: preparation.generation,
            },
        ));
    } else if confirm_clicked {
        out.push(Action::ExternalLaunchers(
            ExternalLaunchersAction::InstallStartRequested {
                app_id: preparation.app_id,
                generation: preparation.generation,
            },
        ));
    } else if retry_clicked {
        out.push(Action::ExternalLaunchers(
            ExternalLaunchersAction::InstallRetryRequested {
                app_id: preparation.app_id,
                generation: preparation.generation,
            },
        ));
    }
}

/// Height of the install destination bar.
const INSTALL_PATH_BAR_HEIGHT: f32 = 28.0;

/// The installer's path bar: the destination and its `Choose…` control share
/// one dark recessed strip. The button sits inside the bar's right end, flush
/// with the edge, so the pair reads as a single control group. A destination
/// longer than the strip is elided with an ellipsis; hovering shows it in full.
///
/// Returns whether `Choose…` was clicked this pass.
fn install_path_bar(ui: &mut Ui, modal_style: &ModalStyle, path: &str) -> bool {
    let width = ui.available_width();
    let (rect, response) =
        ui.allocate_exact_size(vec2(width, INSTALL_PATH_BAR_HEIGHT), Sense::hover());
    let bar_radius = CornerRadius::same(modal_style.button_radius);
    // A darker opaque shade of the dialog body: gamma_multiply also dims the
    // alpha, which would let the body show through the bar.
    let shaded = modal_style.fill.gamma_multiply(0.72);
    let bar_fill = Color32::from_rgb(shaded.r(), shaded.g(), shaded.b());
    ui.painter().rect_filled(rect, bar_radius, bar_fill);
    ui.painter().rect_stroke(
        rect,
        bar_radius,
        modal_style.stroke,
        egui::StrokeKind::Inside,
    );

    // The embedded button is inset by the bar's 1 px border so its hover fill
    // never paints over the outline; its right corners follow the bar's.
    let choose_label = "Choose…";
    let label_layout = TextStyle::sized(modal_style.button_text, modal_style.button_text_size);
    let choose_width = (label_layout.layout(ui, choose_label).size().x + 24.0).max(68.0);
    let inner_radius = modal_style.button_radius.saturating_sub(1);
    let choose_style = ButtonStyle::new(label_layout)
        .fills(
            Color32::TRANSPARENT,
            modal_style.button_fill,
            modal_style.button_fill,
        )
        .corner_radius(CornerRadius {
            nw: 0,
            ne: inner_radius,
            sw: 0,
            se: inner_radius,
        })
        .padding(vec2(12.0, 0.0))
        .height(INSTALL_PATH_BAR_HEIGHT - 2.0);
    let button_rect = Rect::from_min_max(
        pos2(rect.right() - 1.0 - choose_width, rect.top() + 1.0),
        pos2(rect.right() - 1.0, rect.bottom() - 1.0),
    );

    // The path is one line, elided before the button; the tooltip carries the
    // full destination for a truncated path.
    let path_rect = Rect::from_min_max(
        pos2(rect.left() + 10.0, rect.top() + 1.0),
        pos2(button_rect.left() - 8.0, rect.bottom() - 1.0),
    );
    let path_style = TextStyle::sized(modal_style.button_text, modal_style.text_size);
    let mut job = LayoutJob::simple(
        path.to_owned(),
        path_style.font_id(ui.style()),
        modal_style.button_text,
        path_rect.width(),
    );
    job.wrap = TextWrapping {
        max_width: path_rect.width(),
        max_rows: 1,
        break_anywhere: true,
        overflow_character: Some('…'),
    };
    let galley = ui.painter().layout_job(job);
    ui.painter().galley(
        pos2(path_rect.left(), rect.center().y - galley.size().y * 0.5),
        galley,
        modal_style.button_text,
    );

    // A hairline separates the path from the embedded control's hover fill.
    ui.painter().line_segment(
        [
            pos2(button_rect.left(), rect.top() + 6.0),
            pos2(button_rect.left(), rect.bottom() - 6.0),
        ],
        egui::Stroke::new(1.0, modal_style.stroke.color),
    );

    let choose = ui.put(
        button_rect,
        Button::new(choose_label, &choose_style)
            .id(install_choose_button_id())
            .width(choose_width)
            .height(button_rect.height())
            .align(ButtonAlign::Center),
    );
    if !choose.hovered() {
        let _ = response.on_hover_text(path);
    }
    choose.clicked()
}

/// The post-install confirmation. The task is already done here; dismissing
/// this dialog is the only remaining user action.
fn install_completed_dialog(
    ui: &mut Ui,
    frame: &Frame,
    out: &mut UiOut,
    generation: u64,
    app_id: &'static str,
    version: &str,
    destination: &Path,
) {
    let label = installable_app(app_id).map_or("Application", |app| app.label);
    let title = format!("{label} installed");
    let body = format!(
        "{label} {version} was installed to {}.\n\nDetected applications are being refreshed.",
        destination.display()
    );
    let buttons = [ModalButton::new("Done", ModalRole::Default)];
    let choice = Modal::new("kairos.external-launchers.install-completed", &title, &body)
        .buttons(&buttons)
        .show(ui, &frame.modal_style());
    if choice.is_some() {
        out.push(Action::ExternalLaunchers(
            ExternalLaunchersAction::InstallDismissed { generation },
        ));
    }
}

/// `447.0 MB`, `59.8 MB`, `500 KB` — decimal units, matching the download
/// pages. Zero is a valid first frame of a task, so it says `0 B`.
fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1_000.0;
    const MB: f64 = 1_000_000.0;
    const GB: f64 = 1_000_000_000.0;
    let value = bytes as f64;
    if value >= GB {
        format!("{:.1} GB", value / GB)
    } else if value >= MB {
        format!("{:.1} MB", value / MB)
    } else if value >= KB {
        format!("{:.0} KB", value / KB)
    } else {
        format!("{bytes} B")
    }
}

/// The `Default for Sniffed` field of one editor group: which detected editor
/// that group's `Sniffed` families open with. Choosing an application stores
/// its id; until then the first detected editor of the group is the default.
fn default_editor_row(
    ui: &mut Ui,
    style: &ExternalLaunchersPanelStyle,
    frame: &Frame,
    out: &mut UiOut,
    kind: DetectedAppKind,
) {
    let state = &frame.state.external_launchers;
    let field = frame.field_style();
    let width = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(vec2(width, style.row_height), Sense::hover());
    let y = rect.center().y;
    let left = rect.left() + style.padding;

    TextStyle::sized(style.row_text.to_egui(), style.text_size).paint(
        ui,
        pos2(left, y),
        Align2::LEFT_CENTER,
        "Default for Sniffed",
    );
    let label = ui.interact(
        Rect::from_min_max(pos2(left, rect.top()), pos2(left + 120.0, rect.bottom())),
        default_editor_label_id(kind),
        Sense::hover(),
    );
    // The tooltip is derived from the file-family declarations, not another
    // list of "which types belong to this group": adding a `sniffed(Kind, ..)`
    // family updates this description automatically.
    let families: Vec<String> = frame
        .state
        .project
        .file_types
        .types()
        .filter(|family| {
            matches!(
                family.open,
                OpenDefault::Sniffed { kind: family_kind, .. } if family_kind == kind
            )
        })
        .map(|family| {
            format!(
                "{} ({})",
                family_label(family.id),
                extension_list(family.extensions)
            )
        })
        .collect();
    let tooltip = if families.is_empty() {
        format!("No file type currently uses the {kind} default.")
    } else {
        format!(
            "File types that open with the {kind} default: {}",
            families.join(", ")
        )
    };
    label.on_hover_text(tooltip);

    let field_width = style
        .field_width
        .min((width - 2.0 * style.padding - 120.0).max(80.0));
    let field_rect = Rect::from_min_size(
        pos2(
            rect.right() - style.padding - field_width,
            y - field.height * 0.5,
        ),
        vec2(field_width, field.height),
    );
    if let Some(choice) = default_editor_dropdown(ui, &field, field_rect, state, kind) {
        out.push(Action::ExternalLaunchers(
            ExternalLaunchersAction::SetDefaultEditor {
                kind,
                id: Some(choice),
            },
        ));
    }
}

/// The shared-field-look dropdown for one group's `Sniffed` default. Returns
/// the newly chosen candidate id, or `None` when nothing was picked this pass.
///
/// There is no "automatic" entry: the field always names the concrete editor
/// the group currently resolves to — the chosen one, else the first detected
/// one.
fn default_editor_dropdown(
    ui: &mut Ui,
    field: &FieldStyle,
    rect: Rect,
    state: &ExternalLaunchersState,
    kind: DetectedAppKind,
) -> Option<String> {
    let editors: Vec<&DetectedApp> = state
        .detected
        .iter()
        .filter(|app| app.kind == kind)
        .collect();
    let selected = sniffed_editor(state, kind);
    let current = selected.map_or("", |app| app.label);

    let id = default_editor_field_id(kind);
    let open = egui::Popup::is_id_open(ui.ctx(), id.with("popup"));
    let hovered = ui.rect_contains_pointer(rect);
    let outline = if open {
        field.accent
    } else if hovered {
        field.edge_hover
    } else {
        field.menu_button_edge
    };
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

    let mut chosen = None;
    egui::Popup::menu(&response)
        .style(field.menu.style_modifier())
        .gap(1.0)
        .width(rect.width().max(field.menu.popup_min_width))
        .show(|ui| {
            for app in &editors {
                if menu_choice(
                    ui,
                    &field.menu,
                    app.label,
                    selected.is_some_and(|editor| editor.id == app.id),
                ) {
                    chosen = Some(app.id.to_owned());
                    ui.close();
                }
            }
        });
    chosen
}

/// One row of a popup menu, with a painted check mark for the current choice.
///
/// The check is a vector, not a text glyph: the editor's default fonts have no
/// check character, so a prefixed glyph renders as two dashes. Every row
/// reserves the same leading column, so selected and unselected labels line up.
fn menu_choice(ui: &mut Ui, menu: &MenuStyle, label: &str, selected: bool) -> bool {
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
        Button::new(label, &style)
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

/// The `Open with` block: the per-family rows plus the reset control.
fn open_with_section(
    ui: &mut Ui,
    style: &ExternalLaunchersPanelStyle,
    frame: &Frame,
    registry: &FileTypeRegistry,
    menu: &mut Option<RowMenu>,
    out: &mut UiOut,
    reset_confirm: &mut Option<ResetAllDialog>,
) {
    let state = &frame.state.external_launchers;
    let button = style.button_style();
    let reset_enabled =
        !state.settings.overrides.is_empty() || !state.settings.default_editors.is_empty();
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
    for spec in rows(registry, style) {
        row(ui, style, frame, registry, &spec, menu, out);
    }

    if let Some((message, colour)) = status_message(state, style) {
        ui.add_space(6.0);
        status_line(ui, style, &message, colour);
    }
}

/// The panel's table rows: one per non-companion family, then unknown types.
fn rows(registry: &FileTypeRegistry, style: &ExternalLaunchersPanelStyle) -> Vec<RowSpec> {
    let mut rows: Vec<RowSpec> = registry
        .types()
        .filter(|kind| !kind.companion)
        .map(|kind| RowSpec {
            key: LauncherKey::Type(kind.id),
            label: family_label(kind.id),
            extensions: extension_list(kind.extensions),
            icon: (!kind.icon.is_empty())
                .then(|| format!("{}/{}", style.type_icon_root, kind.icon)),
        })
        .collect();
    rows.push(RowSpec {
        key: LauncherKey::Unknown,
        label: String::from("Other files"),
        extensions: String::new(),
        icon: (!style.file_icon.is_empty()).then(|| style.file_icon.clone()),
    });
    rows
}

/// "script" -> "Script", "audio_source" -> "Audio Source": ids are the stable
/// vocabulary, their capitalised words are the display label. A table that
/// adds a family needs no label column.
fn family_label(id: &str) -> String {
    id.split('_')
        .filter(|word| !word.is_empty())
        .map(|word| {
            let mut chars = word.chars();
            match chars.next() {
                Some(first) => format!("{}{}", first.to_ascii_uppercase(), chars.as_str()),
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// [".rs"] -> ".rs", [".ttf", ".otf"] -> ".ttf .otf".
fn extension_list(extensions: &[&'static str]) -> String {
    extensions
        .iter()
        .map(|extension| format!(".{extension}"))
        .collect::<Vec<_>>()
        .join(" ")
}

/// The panel's word for a resolved target. A family can declare an internal
/// view (`.audio` does); actually rendering that view belongs to its type task,
/// so the open path still reports that no internal view has landed yet.
fn target_label(target: &ResolvedTarget) -> String {
    match target {
        ResolvedTarget::Program(program) => program.label.clone(),
        ResolvedTarget::SystemDefault => String::from("System default"),
        ResolvedTarget::Ask => String::from("Ask every time"),
        ResolvedTarget::Internal(_) => String::from("Internal view"),
    }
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
    text.paint(
        ui,
        pos2(left + style.icon_size + style.icon_gap, y),
        Align2::LEFT_CENTER,
        "Type",
    );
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
    let status_header = Rect::from_min_max(
        pos2(
            rect.right() - style.padding - style.status_width,
            rect.top(),
        ),
        pos2(rect.right() - style.padding, rect.bottom()),
    );
    ui.interact(
        status_header,
        Id::unique("kairos.external-launchers.status-header"),
        Sense::hover(),
    )
    .on_hover_text(
        "Whether the row's effective target is usable: a check mark means it is ready; \
         ⚠ means the configured program is missing and the fallback is shown.",
    );
}

/// One file-family row: the icon, the fixed cell text, the target trigger, and
/// (for a custom program) its argv box underneath.
fn row(
    ui: &mut Ui,
    style: &ExternalLaunchersPanelStyle,
    frame: &Frame,
    registry: &FileTypeRegistry,
    spec: &RowSpec,
    menu: &mut Option<RowMenu>,
    out: &mut UiOut,
) {
    let state = &frame.state.external_launchers;
    let field = frame.field_style();
    let key = spec.key.clone();
    let effective = effective_launcher(state, registry, key.clone());
    let override_target = state.settings.overrides.get(&key);
    let menu_open = menu
        .as_ref()
        .is_some_and(|menu| menu.open && menu.key == key);
    let target = target_label(&effective.target);

    let width = ui.available_width();
    let (rect, response) = ui.allocate_exact_size(vec2(width, style.row_height), Sense::hover());
    if menu_open {
        ui.painter()
            .rect_filled(rect, CornerRadius::ZERO, style.selected.to_egui());
    } else if response.hovered() {
        ui.painter()
            .rect_filled(rect, CornerRadius::ZERO, style.hover.to_egui());
    }
    let y = rect.center().y;
    let left = rect.left() + style.padding;

    let icon = Rect::from_min_size(
        pos2(left, y - style.icon_size * 0.5),
        vec2(style.icon_size, style.icon_size),
    );
    if let Some(path) = &spec.icon {
        ui_image::paint(ui, icon, path, Color32::WHITE);
    }

    let text_left = icon.right() + style.icon_gap;
    TextStyle::sized(style.row_text.to_egui(), style.text_size).paint(
        ui,
        pos2(text_left, y),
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

    // The target cell is a shared-looking dropdown: it opens the row menu. It
    // is drawn in a child ui confined to its own cell, so the trigger cannot
    // push the table's rows around (the row rect was already allocated).
    let open_width =
        (width - 2.0 * style.padding - style.type_width - style.source_width - style.status_width)
            .max(80.0);
    let cell = Rect::from_min_max(
        pos2(left + style.type_width, y - field.height * 0.5),
        pos2(left + style.type_width + open_width, y + field.height * 0.5),
    );
    let hovered = ui.rect_contains_pointer(cell);
    let outline = if menu_open {
        field.accent
    } else if hovered {
        field.edge_hover
    } else {
        field.menu_button_edge
    };
    let mut target_ui = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(cell)
            .layout(Layout::left_to_right(Align::Center)),
    );
    let trigger = target_ui
        .add(
            Button::new(&target, &field.menu_button_style(outline))
                .id(target_button_id(&key))
                .selected(menu_open)
                .caret()
                .width(open_width)
                .height(field.height),
        )
        .on_hover_cursor(egui::CursorIcon::PointingHand);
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
    status.on_hover_text(warning.unwrap_or("The target is available."));
    if warning.is_some() {
        TextStyle::sized(style.warning.to_egui(), style.text_size).paint(
            ui,
            pos2(status_cell.right(), y),
            Align2::RIGHT_CENTER,
            "⚠",
        );
    } else {
        // The check is a vector, not a font glyph: the default text fonts have
        // no U+2713, and a missing glyph reads as two dashes (not a check).
        paint_check(
            ui,
            pos2(status_cell.right() - style.icon_size * 0.55, y),
            style.icon_size * 0.65,
            style.secondary_text.to_egui(),
        );
    }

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
/// `NSWorkspace` and therefore has no argv template to edit.
fn is_app_bundle(path: &Path) -> bool {
    path.extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("app"))
}

/// The row menu, drawn where the target trigger sits.
///
/// The entries are the host's detected applications (the only ones the editor
/// knows about), under one submenu per detected `DetectedAppKind`, the two
/// non-program targets, the native picker and the row's own `Follow default`
/// when it has an override. Every entry applies immediately; there is no Apply
/// step.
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
    let menu_style = frame.field_style().menu;

    let _ = menu::context_menu(ui, &menu_style, &key, pos, &mut open, |ui| {
        // The detected applications live one level down, grouped the same way
        // the panel's two "Detected … Editor" sections group them. The submenu
        // labels are the group names without the "Detected" prefix.
        for kind in DetectedAppKind::iter() {
            let editors: Vec<&DetectedApp> = state
                .detected
                .iter()
                .filter(|app| app.kind == kind)
                .collect();
            if editors.is_empty() {
                continue;
            }
            let label = kind.to_string();
            let _ = menu::submenu(ui, &label, |ui| {
                for app in editors {
                    if menu::menu_item(ui, app.label).clicked() {
                        command = Some(MenuCommand::SetTarget(LauncherTarget::Program(
                            app.program.clone(),
                        )));
                    }
                }
            });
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

/// The `Reset all` confirmation: every override and the default-editor choice
/// go back to their untouched state. It asks first because it is the one
/// destructive action in the panel; a single row's `Follow default` does not.
fn reset_all_dialog(
    ui: &mut Ui,
    frame: &Frame,
    reset_confirm: &mut Option<ResetAllDialog>,
    out: &mut UiOut,
) {
    let Some(dialog) = reset_confirm.as_mut() else {
        return;
    };
    let settings = &frame.state.external_launchers.settings;
    let overrides = settings.overrides.len();
    let has_default = !settings.default_editors.is_empty();
    let families = if overrides == 1 { "family" } else { "families" };
    let body = if has_default && overrides > 0 {
        format!(
            "Clear the opening target for {overrides} file {families} and the default editor choices, then follow the detected defaults again?\n\nThe choices are removed; nothing else is changed."
        )
    } else if has_default {
        String::from(
            "Clear the default editor choices and follow the first detected editors again?\n\nThe choices are removed; nothing else is changed.",
        )
    } else {
        format!(
            "Clear the opening target for {overrides} file {families} and follow the detected default again?\n\nThe program choices are removed; nothing else is changed."
        )
    };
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
            for kind in DetectedAppKind::iter() {
                if settings.default_editors.contains_key(&kind) {
                    out.push(Action::ExternalLaunchers(
                        ExternalLaunchersAction::SetDefaultEditor { kind, id: None },
                    ));
                }
            }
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

/// The bottom problem line: the most recent visible problem. The idle
/// "N detected applications" summary is gone; the detected lists above show
/// the same facts.
///
/// Error, then a failed detection pass, then the first missing program.
fn status_message(
    state: &ExternalLaunchersState,
    style: &ExternalLaunchersPanelStyle,
) -> Option<(String, Color32)> {
    if let Some(error) = &state.error {
        return Some((error.clone(), style.error.to_egui()));
    }
    if let DetectionState::Failed(message) = &state.detection {
        return Some((
            format!("Detection failed: {message}"),
            style.error.to_egui(),
        ));
    }
    if let Some((_, message)) = state.missing.iter().next() {
        return Some((format!("⚠ {message}"), style.warning.to_egui()));
    }
    None
}

/// The painted problem strip. Only drawn when [`status_message`] has something
/// to say.
fn status_line(ui: &mut Ui, style: &ExternalLaunchersPanelStyle, message: &str, colour: Color32) {
    let width = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(vec2(width, style.status_height), Sense::hover());
    ui.painter()
        .rect_filled(rect, CornerRadius::ZERO, style.status_bar.to_egui());
    TextStyle::sized(colour, style.secondary_text_size).paint(
        ui,
        pos2(rect.left() + style.padding, rect.center().y),
        Align2::LEFT_CENTER,
        message,
    );
}

/// A section header strip: the title at the leading edge, the strip's rect back
/// so the caller can place its control at the trailing edge.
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
    control_ui.add(Button::new(label, button_style).id(id).enabled(enabled))
}

/// Place several chrome buttons at the trailing edge, preserving `buttons`
/// order from left to right. The first add is the rightmost because the child
/// ui lays out right-to-left; the results stay indexed in input order.
fn place_right_buttons(
    ui: &mut Ui,
    style: &ExternalLaunchersPanelStyle,
    strip: Rect,
    button_style: &ButtonStyle,
    buttons: &[(&str, Id, bool)],
) -> Vec<Response> {
    let cell = Rect::from_min_max(
        pos2(strip.left() + style.padding, strip.top() + 2.0),
        pos2(strip.right() - style.padding, strip.bottom() - 2.0),
    );
    let mut control_ui = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(cell)
            .layout(Layout::right_to_left(Align::Center)),
    );
    let mut slots: Vec<Option<Response>> = std::iter::repeat_with(|| None)
        .take(buttons.len())
        .collect();
    for (index, (label, id, enabled)) in buttons.iter().enumerate().rev() {
        slots[index] =
            Some(control_ui.add(Button::new(label, button_style).id(*id).enabled(*enabled)));
        if index > 0 {
            control_ui.add_space(6.0);
        }
    }
    slots
        .into_iter()
        .map(|response| response.expect("every button was laid out"))
        .collect()
}

/// A hairline rule with the style's small breathing room.
fn rule(ui: &mut Ui, style: &ExternalLaunchersPanelStyle) {
    ui.add_space(2.0);
    ui.add(Divider::horizontal().color(style.divider.to_egui()));
    ui.add_space(2.0);
}

/// Draw the "available" check mark as two stroked segments. It is a vector
/// because the editor's default fonts do not contain a check glyph; a missing
/// glyph would paint as two dashes and read as a minus, not as a check.
fn paint_check(ui: &Ui, center: Pos2, size: f32, colour: Color32) {
    let stroke = egui::Stroke::new((size * 0.16).max(1.2), colour);
    let left = pos2(center.x - size * 0.45, center.y + size * 0.02);
    let low = pos2(center.x - size * 0.1, center.y + size * 0.32);
    let right = pos2(center.x + size * 0.45, center.y - size * 0.32);
    ui.painter().line_segment([left, low], stroke);
    ui.painter().line_segment([low, right], stroke);
}

/// Paint `text` inside `rect`, clipped to the cell. The program path and the
/// extensions can be longer than the column; clipping keeps them from running
/// into the next column instead of resizing the table.
fn paint_clipped(ui: &Ui, rect: Rect, pos: Pos2, anchor: Align2, text: &str, style: &TextStyle) {
    let painter = ui.painter().with_clip_rect(rect);
    painter.text(
        pos,
        anchor,
        text,
        style.font_id(ui.style()),
        style.text_color(),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frame::HostView;
    use crate::shared_style::SharedStyles;
    use egui::{Event, FullOutput, Modifiers, PointerButton, RawInput};
    use kairos_editor_core::EditorState;
    use kairos_editor_core::external_launchers::{DetectedApp, InstallRelease, LauncherProgram};
    use kairos_editor_widgets::style::Style;

    struct EmptyHost;

    impl HostView for EmptyHost {}

    const CANVAS: egui::Vec2 = egui::vec2(880.0, 1600.0);

    fn cursor() -> DetectedApp {
        DetectedApp {
            id: "cursor",
            label: "Cursor",
            kind: DetectedAppKind::ScriptEditor,
            program: LauncherProgram::new("Cursor", "/Applications/Cursor.app"),
        }
    }

    fn code() -> DetectedApp {
        DetectedApp {
            id: "code",
            label: "VS Code",
            kind: DetectedAppKind::ScriptEditor,
            program: LauncherProgram::new("VS Code", "/Applications/Visual Studio Code.app"),
        }
    }

    fn blender() -> DetectedApp {
        DetectedApp {
            id: "blender",
            label: "Blender",
            kind: DetectedAppKind::ArtEditor,
            program: LauncherProgram::new("Blender", "/Applications/Blender.app"),
        }
    }

    fn detected_state() -> EditorState {
        let mut state = EditorState::new();
        state.external_launchers.detected = vec![cursor(), code(), blender()];
        state
    }

    /// The y centre of the unique painted text with this exact content.
    fn text_y(harness: &mut Harness, label: &str) -> f32 {
        let rects = text_rects(&harness.frame_output(Vec::new()));
        rects
            .into_iter()
            .find(|(text, _)| text == label)
            .map(|(_, rect)| rect.center().y)
            .unwrap_or_else(|| panic!("no painted text {label:?}"))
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

    /// Whether the painted run whose source text starts with `prefix` was
    /// elided to fit its wrap width.
    fn text_is_elided(output: &FullOutput, prefix: &str) -> bool {
        fn walk(shape: &egui::Shape, prefix: &str) -> bool {
            match shape {
                egui::Shape::Text(text) => {
                    text.galley.text().starts_with(prefix) && text.galley.elided
                }
                egui::Shape::Vec(shapes) => shapes.iter().any(|shape| walk(shape, prefix)),
                _ => false,
            }
        }
        output
            .shapes
            .iter()
            .any(|clipped| walk(&clipped.shape, prefix))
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
        /// A harness with no frame drawn yet; tests of the initial visible
        /// session use this instead of [`Self::new`].
        fn raw(state: EditorState) -> Self {
            Self {
                ctx: egui::Context::default(),
                state,
                panel: ExternalLaunchersPanel::default(),
                shared_styles: SharedStyles::default(),
                out: UiOut::new(),
                time: 0.0,
            }
        }

        fn new(state: EditorState) -> Self {
            let mut harness = Self::raw(state);
            // A new modal area measures itself before it settles at its final
            // centred position, and egui hit-tests against the previous pass's
            // widget rects: warm up until the dialog geometry is stable. This
            // matches the Ask chooser's harness.
            for _ in 0..4 {
                let _ = harness.frame_output(Vec::new());
            }
            // The first warm-up frame is the panel becoming visible and queues
            // its automatic Detect once. Tests of individual controls start
            // after that cue has been consumed.
            let _ = harness.out.take();
            harness
        }

        /// One frame in which another tab is active, so this panel is not drawn.
        fn hidden_frame(&mut self) {
            self.time += 0.016;
            let mut input = RawInput::default();
            input.screen_rect = Some(Rect::from_min_size(Pos2::ZERO, CANVAS));
            input.time = Some(self.time);
            let _ = kairos_editor_widgets::test_util::run_ui(&self.ctx, input, |_| {});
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

        /// Hover a submenu entry of the open row menu and let its child popup
        /// settle. `menu_texts` then reads the submenu's items.
        fn open_row_submenu(&mut self, label: &str) {
            let rect = self.menu_item(label);
            let _ = self.actions(vec![Event::PointerMoved(rect.center())]);
            self.time += 2.0;
            let _ = self.frame_output(Vec::new());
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
    fn opening_the_panel_requests_fresh_detection_once_per_visible_session() {
        let request = vec![Action::ExternalLaunchers(
            ExternalLaunchersAction::DetectRequested,
        )];
        let mut harness = Harness::raw(EditorState::new());

        assert_eq!(
            harness.actions(Vec::new()),
            request,
            "the first visible frame refreshes a snapshot that may be stale"
        );
        assert!(
            harness.actions(Vec::new()).is_empty(),
            "a continuously visible panel does not poll every frame"
        );

        harness.hidden_frame();
        assert_eq!(
            harness.actions(Vec::new()),
            request,
            "showing the panel again starts another detection pass"
        );
    }

    #[test]
    fn returning_to_the_app_refreshes_a_visible_panel() {
        let mut harness = Harness::new(EditorState::new());
        assert_eq!(
            harness.actions(vec![Event::WindowFocused(true)]),
            vec![Action::ExternalLaunchers(
                ExternalLaunchersAction::DetectRequested
            )],
            "another app may have changed while this panel was visible"
        );
        assert!(harness.actions(Vec::new()).is_empty());
    }

    #[test]
    fn a_visible_session_does_not_supersede_a_running_detection() {
        let mut state = EditorState::new();
        state.external_launchers.detection = DetectionState::Running;
        let mut harness = Harness::raw(state);
        assert!(
            harness.actions(Vec::new()).is_empty(),
            "the startup or explicit Detect is already scanning"
        );
    }

    #[test]
    fn the_panel_has_no_tab_icon() {
        let harness = Harness::new(EditorState::new());
        assert_eq!(harness.panel.icon(), None, "v1 ships no tab artwork");
    }

    #[test]
    fn family_labels_title_case_each_underscore_word() {
        assert_eq!(family_label("audio_source"), "Audio Source");
        assert_eq!(family_label("mesh_asset"), "Mesh Asset");
        assert_eq!(family_label("script"), "Script");
        assert_eq!(family_label(""), "");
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
            "Mesh Asset",
            "Material",
            "Audio",
            "Audio Source",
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

        let model = texts
            .iter()
            .position(|text| text == "Model")
            .expect("the .glb family has a row");
        assert_eq!(texts[model + 1], ".glb");
        assert_eq!(texts[model + 2], "Blender", "the 3D default answers .glb");
        assert_eq!(texts[model + 3], "Sniffed", "the .glb source is Sniffed");

        let audio = texts
            .iter()
            .position(|text| text == "Audio")
            .expect("the .audio asset family has a row");
        assert_eq!(texts[audio + 1], ".audio");
        assert_eq!(
            texts[audio + 2],
            "Internal view",
            "the serialized .audio asset is not handed to Audacity"
        );
        assert_eq!(texts[audio + 3], "Internal");
    }

    #[test]
    fn an_empty_detection_list_explains_the_consequence() {
        let mut harness = Harness::new(EditorState::new());
        let texts = harness.painted_text(Vec::new());

        assert!(
            texts
                .iter()
                .any(|text| text.contains("No script editors detected")),
            "{texts:?}"
        );
        assert!(
            texts
                .iter()
                .any(|text| text.contains("No 3D editors detected")),
            "{texts:?}"
        );
        assert!(
            !texts
                .iter()
                .any(|text| text.contains("detected application")),
            "the idle detected-applications count row is gone: {texts:?}"
        );
    }

    #[test]
    fn the_detected_list_is_split_into_script_and_3d_editor_groups() {
        let mut harness = Harness::new(detected_state());
        let texts = harness.painted_text(Vec::new());

        for expected in ["Script Editor", "3D Editor", "Image Editor", "Audio Editor"] {
            assert!(texts.iter().any(|text| text == expected), "{texts:?}");
        }
        assert!(
            !texts.iter().any(|text| text == "Detected applications"),
            "the vague old section name is gone: {texts:?}"
        );

        let script = text_y(&mut harness, "Script Editor");
        let cursor = text_y(&mut harness, "Cursor");
        let art = text_y(&mut harness, "3D Editor");
        let blender = text_y(&mut harness, "Blender");
        assert!(script < cursor, "Cursor belongs to the script group");
        assert!(cursor < art, "the 3D group follows the script group");
        assert!(art < blender, "Blender belongs to the 3D group");
    }

    #[test]
    fn the_default_mark_follows_the_chosen_default_script_editor() {
        let mut state = detected_state();
        state
            .external_launchers
            .settings
            .default_editors
            .insert(DetectedAppKind::ScriptEditor, String::from("code"));
        let mut harness = Harness::new(state);

        let default_y = text_y(&mut harness, "Default");
        let code_y = text_y(&mut harness, "VS Code");
        let cursor_y = text_y(&mut harness, "Cursor");
        assert!(
            (default_y - code_y).abs() < 1.0,
            "the chosen editor carries the Default mark: {default_y} vs {code_y}"
        );
        assert!(
            (default_y - cursor_y).abs() > 4.0,
            "the unchosen editor does not: {default_y} vs {cursor_y}"
        );
    }

    #[test]
    fn choosing_a_default_script_editor_emits_the_set_action() {
        let mut harness = Harness::new(detected_state());

        let actions = harness.click_id(default_editor_field_id(DetectedAppKind::ScriptEditor));
        assert!(actions.is_empty(), "opening the picker is view state");
        harness.time += 2.0;
        let _ = harness.frame_output(Vec::new());

        let item = harness
            .menu_texts()
            .into_iter()
            .find(|(text, _)| text.trim_start_matches('✔').trim() == "VS Code")
            .expect("the picker lists every detected script editor")
            .1;
        let actions = harness.click(item.center());

        assert_eq!(
            actions,
            vec![Action::ExternalLaunchers(
                ExternalLaunchersAction::SetDefaultEditor {
                    kind: DetectedAppKind::ScriptEditor,
                    id: Some(String::from("code")),
                }
            )]
        );
    }

    #[test]
    fn the_default_picker_has_no_automatic_option() {
        let mut harness = Harness::new(detected_state());
        let texts = harness.painted_text(Vec::new());
        assert!(
            !texts.iter().any(|text| text.contains("First detected")),
            "the field shows the concrete first editor, not an automatic label: {texts:?}"
        );

        let _ = harness.click_id(default_editor_field_id(DetectedAppKind::ScriptEditor));
        harness.time += 2.0;
        let _ = harness.frame_output(Vec::new());
        let labels: Vec<String> = harness
            .menu_texts()
            .into_iter()
            .map(|(text, _)| text.trim_start_matches('✔').trim().to_owned())
            .collect();
        assert!(
            !labels.iter().any(|label| label == "First detected"),
            "there is no automatic menu entry: {labels:?}"
        );
        assert!(labels.iter().any(|label| label == "VS Code"), "{labels:?}");
        assert!(
            !labels.iter().any(|label| label == "Blender"),
            "the script picker lists only script editors: {labels:?}"
        );
    }

    #[test]
    fn the_3d_editor_has_its_own_default_picker() {
        let mut harness = Harness::new(detected_state());

        let actions = harness.click_id(default_editor_field_id(DetectedAppKind::ArtEditor));
        assert!(actions.is_empty(), "opening the picker is view state");
        harness.time += 2.0;
        let _ = harness.frame_output(Vec::new());

        let labels: Vec<String> = harness
            .menu_texts()
            .into_iter()
            .map(|(text, _)| text.trim_start_matches('✔').trim().to_owned())
            .collect();
        assert!(labels.iter().any(|label| label == "Blender"), "{labels:?}");
        assert!(
            !labels.iter().any(|label| label == "VS Code"),
            "the 3D picker lists only 3D editors: {labels:?}"
        );
        let item = harness
            .menu_texts()
            .into_iter()
            .find(|(text, _)| text.trim_start_matches('✔').trim() == "Blender")
            .expect("the 3D picker lists Blender")
            .1;
        let actions = harness.click(item.center());

        assert_eq!(
            actions,
            vec![Action::ExternalLaunchers(
                ExternalLaunchersAction::SetDefaultEditor {
                    kind: DetectedAppKind::ArtEditor,
                    id: Some(String::from("blender")),
                }
            )]
        );
    }

    #[test]
    fn reset_all_also_clears_the_default_script_editor_choice() {
        let mut state = detected_state();
        state
            .external_launchers
            .settings
            .default_editors
            .insert(DetectedAppKind::ScriptEditor, String::from("code"));
        state
            .external_launchers
            .settings
            .overrides
            .insert(LauncherKey::Type("script"), LauncherTarget::SystemDefault);
        let mut harness = Harness::new(state);

        let _ = harness.click_id(reset_all_button_id());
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
                Action::ExternalLaunchers(ExternalLaunchersAction::SetDefaultEditor {
                    kind: DetectedAppKind::ScriptEditor,
                    id: None,
                }),
                Action::ExternalLaunchers(ExternalLaunchersAction::ClearTarget {
                    key: LauncherKey::Type("script"),
                }),
            ]
        );
    }

    struct IconHost;

    impl HostView for IconHost {
        fn application_icon(&self, _ctx: &Context, path: &str) -> Option<egui::TextureId> {
            path.ends_with("Cursor.app")
                .then_some(egui::TextureId::Managed(77))
        }
    }

    #[test]
    fn the_detected_rows_paint_the_host_application_icon() {
        let mut state = EditorState::new();
        state.external_launchers.detected = vec![cursor()];
        let ctx = egui::Context::default();
        let mut panel = ExternalLaunchersPanel::default();
        let shared = SharedStyles::default();
        let mut out = UiOut::new();
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, CANVAS)),
            ..Default::default()
        };
        let frame = Frame::new(&state, &IconHost, &shared);
        let output = kairos_editor_widgets::test_util::run_ui(&ctx, input, |ui| {
            panel.ui(ui, &frame, &mut out)
        });

        fn uses_texture(shape: &egui::Shape, texture: egui::TextureId) -> bool {
            match shape {
                egui::Shape::Mesh(mesh) => mesh.texture_id == texture,
                egui::Shape::Vec(shapes) => shapes.iter().any(|shape| uses_texture(shape, texture)),
                _ => false,
            }
        }
        assert!(
            output
                .shapes
                .iter()
                .any(|clipped| uses_texture(&clipped.shape, egui::TextureId::Managed(77))),
            "the host's application icon texture is painted in the detected row"
        );
    }

    #[test]
    fn file_family_rows_carry_the_project_icons() {
        let style = ExternalLaunchersPanelStyle::dark();
        let registry = FileTypeRegistry::builtin();
        let specs = rows(&registry, &style);

        let script = specs
            .iter()
            .find(|row| row.key == LauncherKey::Type("script"))
            .expect("the script family has a row");
        assert_eq!(
            script.icon.as_deref(),
            Some(format!("{}/script.png", style.type_icon_root).as_str())
        );
        let other = specs
            .iter()
            .find(|row| row.key == LauncherKey::Unknown)
            .expect("the unknown-type row exists");
        assert_eq!(other.icon.as_deref(), Some(style.file_icon.as_str()));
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
        harness.open_row_submenu("Script Editor");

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
    fn the_row_menu_groups_3d_editors_under_their_submenu() {
        let mut harness = Harness::new(detected_state());
        harness.open_row_menu(&LauncherKey::Type("script"));
        harness.open_row_submenu("3D Editor");

        let item = harness.menu_item("Blender");
        let actions = harness.click(item.center());

        assert_eq!(
            actions,
            vec![Action::ExternalLaunchers(
                ExternalLaunchersAction::SetTarget {
                    key: LauncherKey::Type("script"),
                    target: LauncherTarget::Program(blender().program),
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

        for expected in ["Script Editor", "3D Editor", "Ask every time"] {
            assert!(
                items.iter().any(|text| text == expected),
                "missing {expected:?}: {items:?}"
            );
        }
        assert!(
            !items.iter().any(|text| text == "Cursor"),
            "detected applications live in the Script Editor submenu: {items:?}"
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
            "v1 launches a bundle through NSWorkspace: no argv template to edit"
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

    // --- Installable software rows and the background install flow ---------

    fn sample_release() -> InstallRelease {
        InstallRelease {
            version: String::from("1.33.0"),
            download_url: String::from(
                "https://github.com/zed-industries/zed/releases/download/v1.33.0/Zed-aarch64.dmg",
            ),
            sha256: "5d80497d046a802b9b9f418a35a3ff6ff31ccb691bcbba4328a8f0168e626938".into(),
            size: Some(50_000_000),
        }
    }

    fn sample_task(generation: u64) -> InstallTask {
        InstallTask {
            generation,
            app_id: "zed",
            destination_dir: std::path::PathBuf::from("/Applications"),
            release: sample_release(),
            phase: InstallPhase::Downloading,
            downloaded: 21_000_000,
            total: Some(50_000_000),
        }
    }

    #[test]
    fn catalog_apps_not_detected_keep_their_row_and_offer_install() {
        let mut harness = Harness::new(EditorState::new());
        let texts = harness.painted_text(Vec::new());
        for label in ["Zed", "Blender", "Krita", "Audacity"] {
            assert!(
                texts.iter().any(|text| text == label),
                "missing {label}: {texts:?}"
            );
        }
        assert!(texts.iter().filter(|text| *text == "Not installed").count() >= 4);
        assert!(texts.iter().filter(|text| *text == "Install…").count() >= 4);

        let actions = harness.click_id(install_button_id("zed"));
        assert_eq!(
            actions,
            vec![Action::ExternalLaunchers(
                ExternalLaunchersAction::InstallRequested { app_id: "zed" }
            )]
        );
    }

    #[test]
    fn a_detected_catalog_app_does_not_offer_a_second_install() {
        let mut harness = Harness::new(detected_state());
        let _ = harness.frame_output(Vec::new());
        assert!(
            harness
                .ctx
                .read_response(install_button_id("zed"))
                .is_some()
        );
        assert!(
            harness
                .ctx
                .read_response(install_button_id("krita"))
                .is_some()
        );
        assert!(
            harness
                .ctx
                .read_response(install_button_id("audacity"))
                .is_some()
        );
        assert!(
            harness
                .ctx
                .read_response(install_button_id("blender"))
                .is_none(),
            "Blender is already in the detected list"
        );
    }

    #[test]
    fn install_buttons_wait_for_the_detection_pass() {
        let mut state = EditorState::new();
        state.external_launchers.detection = DetectionState::Running;
        let mut harness = Harness::new(state);
        let _ = harness.frame_output(Vec::new());
        assert!(
            harness
                .ctx
                .read_response(install_button_id("zed"))
                .is_none()
        );
        assert!(
            harness
                .painted_text(Vec::new())
                .iter()
                .any(|text| text == "Checking…")
        );
    }

    #[test]
    fn the_install_setup_dialog_shows_release_details_and_emits_start() {
        let mut state = EditorState::new();
        state.external_launchers.install = InstallState::Preparing(InstallPreparation {
            generation: 7,
            app_id: "zed",
            destination_dir: std::path::PathBuf::from("/Applications"),
            release: Some(sample_release()),
            error: None,
        });
        let mut harness = Harness::new(state);
        let texts = harness.painted_text(Vec::new());
        let zed = installable_app("zed").expect("zed");
        let destination = installable_path(zed, std::path::Path::new("/Applications"))
            .display()
            .to_string();
        for expected in [
            "Install Zed",
            "Latest stable version: 1.33.0",
            "Download size: 50.0 MB",
            "License: GPL-3.0",
            destination.as_str(),
        ] {
            assert!(
                texts.iter().any(|text| text == expected),
                "missing {expected}: {texts:?}"
            );
        }
        let actions = harness.click_id(install_confirm_button_id());
        assert_eq!(
            actions,
            vec![Action::ExternalLaunchers(
                ExternalLaunchersAction::InstallStartRequested {
                    app_id: "zed",
                    generation: 7,
                }
            )]
        );
    }

    /// The install destination is a dark strip with the Choose control merged
    /// into its right end, not a bare path line beside a separate button.
    #[test]
    fn the_setup_dialog_shows_the_destination_as_a_dark_bar_with_choose_inside() {
        let mut state = EditorState::new();
        state.external_launchers.install = InstallState::Preparing(InstallPreparation {
            generation: 7,
            app_id: "zed",
            destination_dir: std::path::PathBuf::from("/Applications"),
            release: Some(sample_release()),
            error: None,
        });
        let mut harness = Harness::new(state);
        // Past the modal's fade-in so the painted fills are the settled
        // colours (the menu tests jump the clock for the same reason).
        harness.time += 2.0;
        let output = harness.frame_output(Vec::new());
        let modal_style = ModalStyle::dark();
        let shaded = modal_style.fill.gamma_multiply(0.72);
        let bar_fill = Color32::from_rgb(shaded.r(), shaded.g(), shaded.b());
        let painted = {
            let mut painted = Vec::new();
            for clipped in &output.shapes {
                flatten(&clipped.shape, &mut painted);
            }
            painted
        };
        let bar = *painted
            .iter()
            .find(|painted| painted.fill == bar_fill)
            .expect("the destination bar is painted as a dark strip");
        assert!(
            bar.fill.r() < modal_style.fill.r(),
            "the path bar must read darker than the dialog body"
        );

        let texts = text_rects(&output);
        let zed = installable_app("zed").expect("zed");
        let destination = installable_path(zed, std::path::Path::new("/Applications"))
            .display()
            .to_string();
        let (_, path_rect) = texts
            .iter()
            .find(|(text, _)| text == &destination)
            .cloned()
            .expect("the destination is painted");
        let (_, choose_rect) = texts
            .iter()
            .find(|(text, _)| text == "Choose…")
            .cloned()
            .expect("the choose label is painted");
        assert!(
            bar.rect.contains_rect(path_rect) && bar.rect.contains_rect(choose_rect),
            "both the path and the button belong to the bar: {bar:?}, {path_rect:?}, {choose_rect:?}"
        );
        assert!(
            path_rect.right() <= choose_rect.left(),
            "the path stops before the embedded button: {path_rect:?}, {choose_rect:?}"
        );
        assert!(
            (choose_rect.center().y - bar.rect.center().y).abs() < 1.0,
            "the button label is vertically centred in the bar"
        );
        let choose = harness
            .ctx
            .read_response(install_choose_button_id())
            .expect("the choose button is laid out");
        assert!(
            bar.rect.contains_rect(choose.rect),
            "the clickable button sits inside the bar: {bar:?}, {:?}",
            choose.rect
        );
    }

    /// A destination longer than the strip is elided with an ellipsis so it
    /// never runs under the Choose button.
    #[test]
    fn a_long_destination_is_elided_before_the_choose_button() {
        let long_destination = std::path::PathBuf::from(
            "/Users/someone/Projects/a-really-long-install-directory-name/Applications",
        );
        let mut state = EditorState::new();
        state.external_launchers.install = InstallState::Preparing(InstallPreparation {
            generation: 7,
            app_id: "zed",
            destination_dir: long_destination,
            release: Some(sample_release()),
            error: None,
        });
        let mut harness = Harness::new(state);
        let output = harness.frame_output(Vec::new());
        let texts = text_rects(&output);
        let (_, path_rect) = texts
            .iter()
            .find(|(text, _)| text.starts_with("/Users/someone/Projects"))
            .cloned()
            .expect("the long destination is painted");
        let (_, choose_rect) = texts
            .iter()
            .find(|(text, _)| text == "Choose…")
            .cloned()
            .expect("the choose label is painted");
        assert!(
            text_is_elided(&output, "/Users/someone/Projects"),
            "a destination wider than the bar is elided with an ellipsis"
        );
        assert!(
            path_rect.right() <= choose_rect.left(),
            "the elided path stays clear of the button: {path_rect:?}, {choose_rect:?}"
        );
    }

    #[test]
    fn the_setup_dialog_can_choose_a_folder_or_cancel() {
        let mut state = EditorState::new();
        state.external_launchers.install = InstallState::Preparing(InstallPreparation {
            generation: 7,
            app_id: "zed",
            destination_dir: std::path::PathBuf::from("/Applications"),
            release: Some(sample_release()),
            error: None,
        });
        let mut harness = Harness::new(state);
        assert_eq!(
            harness.click_id(install_choose_button_id()),
            vec![Action::ExternalLaunchers(
                ExternalLaunchersAction::InstallLocationRequested {
                    app_id: "zed",
                    generation: 7,
                }
            )]
        );
        let mut state = EditorState::new();
        state.external_launchers.install = InstallState::Preparing(InstallPreparation {
            generation: 7,
            app_id: "zed",
            destination_dir: std::path::PathBuf::from("/Applications"),
            release: Some(sample_release()),
            error: None,
        });
        let mut harness = Harness::new(state);
        assert_eq!(
            harness.click_id(install_cancel_button_id()),
            vec![Action::ExternalLaunchers(
                ExternalLaunchersAction::InstallCancelRequested {
                    app_id: "zed",
                    generation: 7,
                }
            )]
        );
    }

    #[test]
    fn a_release_lookup_failure_has_a_visible_retry() {
        let mut state = EditorState::new();
        state.external_launchers.install = InstallState::Preparing(InstallPreparation {
            generation: 3,
            app_id: "krita",
            destination_dir: std::path::PathBuf::from("/Applications"),
            release: None,
            error: Some(String::from("the vendor host timed out")),
        });
        let mut harness = Harness::new(state);
        let texts = harness.painted_text(Vec::new());
        assert!(
            texts
                .iter()
                .any(|text| text.contains("Could not get the latest official release")),
            "{texts:?}"
        );
        assert!(
            texts.iter().any(|text| text.contains("timed out")),
            "{texts:?}"
        );
        assert_eq!(
            harness.click_id(install_retry_button_id()),
            vec![Action::ExternalLaunchers(
                ExternalLaunchersAction::InstallRetryRequested {
                    app_id: "krita",
                    generation: 3,
                }
            )]
        );
    }

    #[test]
    fn an_active_install_has_an_inline_progress_row_and_cancel() {
        let mut state = EditorState::new();
        state.external_launchers.install = InstallState::Active(sample_task(9));
        let mut harness = Harness::new(state);
        let texts = harness.painted_text(Vec::new());
        assert!(
            texts
                .iter()
                .any(|text| text == "Downloading 42% · 21.0 MB / 50.0 MB"),
            "{texts:?}"
        );
        assert!(texts.iter().any(|text| text == "Cancel"), "{texts:?}");
        assert_eq!(
            harness.click_id(install_cancel_button_id()),
            vec![Action::ExternalLaunchers(
                ExternalLaunchersAction::InstallCancelRequested {
                    app_id: "zed",
                    generation: 9,
                }
            )]
        );
    }

    #[test]
    fn other_install_buttons_are_disabled_while_one_is_active() {
        let mut state = EditorState::new();
        state.external_launchers.install = InstallState::Active(sample_task(9));
        let mut harness = Harness::new(state);
        assert!(
            harness.click_id(install_button_id("krita")).is_empty(),
            "the disabled catalog button must not start another install"
        );
    }

    #[test]
    fn a_failed_install_has_its_error_and_retry_in_the_row() {
        let mut state = EditorState::new();
        state.external_launchers.install = InstallState::Failed {
            task: sample_task(4),
            message: String::from("download interrupted"),
        };
        let mut harness = Harness::new(state);
        let texts = harness.painted_text(Vec::new());
        assert!(
            texts
                .iter()
                .any(|text| text.contains("Zed could not be installed: download interrupted")),
            "{texts:?}"
        );
        assert_eq!(
            harness.click_id(install_retry_button_id()),
            vec![Action::ExternalLaunchers(
                ExternalLaunchersAction::InstallRetryRequested {
                    app_id: "zed",
                    generation: 4,
                }
            )]
        );
    }

    #[test]
    fn the_completed_dialog_reports_the_location_and_closes_on_done() {
        let mut state = EditorState::new();
        state.external_launchers.install = InstallState::Completed {
            generation: 5,
            app_id: "zed",
            version: String::from("1.33.0"),
            destination: std::path::PathBuf::from("/Applications/Zed.app"),
        };
        let mut harness = Harness::new(state);
        let texts = harness.painted_text(Vec::new());
        assert!(
            texts.iter().any(|text| text == "Zed installed"),
            "{texts:?}"
        );
        assert!(
            texts
                .iter()
                .any(|text| text.contains("/Applications/Zed.app")),
            "{texts:?}"
        );
        let done = text_rects(&harness.frame_output(Vec::new()))
            .into_iter()
            .find(|(text, _)| text == "Done")
            .map(|(_, rect)| rect.center())
            .expect("the completed dialog has a Done button");
        assert_eq!(
            harness.click(done),
            vec![Action::ExternalLaunchers(
                ExternalLaunchersAction::InstallDismissed { generation: 5 }
            )]
        );
    }
}
