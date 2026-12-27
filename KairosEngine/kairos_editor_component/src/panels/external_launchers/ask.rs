//! The editor's "open with" chooser.
//!
//! When a file resolves to [`ResolvedTarget::Ask`](kairos_editor_core::ResolvedTarget::Ask)
//! — an unknown extension's default, or a family the user set to `Ask every
//! time` — the project reducer records a [`PendingAsk`] instead of opening. The
//! app calls [`show`] at the end of its UI pass; while a pending open exists the
//! chooser is drawn over the editor and turns the answer into an
//! [`ExternalLaunchersAction`]: `AskResolved` (open with this target once),
//! `AskBrowseRequested` (open the native picker) or `AskCancelled` (open nothing).
//!
//! # Why this is app-level UI, not a panel
//!
//! A pending open is not owned by a panel instance: the user can close the
//! External Launchers tab, or trigger the chooser from the Project panel's double
//! click, and the question must still be answerable. It is also the one piece of
//! launcher UI the app must drive (the reducer owns the pending state), so the
//! function takes the whole [`Frame`] and lives beside the panel in this module.
//!
//! # What it draws
//!
//! The shared modal skin (`SharedStyles::modal_style`) carries the dim, the
//! body, the title strip and the button look, so the chooser reads as one of the
//! editor's own dialogs. Candidates are [`ask_candidates`]: `System default`, the
//! sniffed applications, and the programs the user configured in the panel. v1
//! deliberately does **not** enumerate every application the OS associates with
//! the extension (a documented limitation); the footer says the choice applies to
//! this open only, so the panel stays the place to change a default.
//!
//! Escape cancels and the Cancel button cancels; a click on the dim backdrop does
//! not answer, the same rule the editor's confirm dialogs follow.

use egui::{Align2, Context, CornerRadius, Id, Key, Margin, Rect, Sense, Vec2, pos2, vec2};
use kairos_editor_core::external_launchers::ask_candidates;
use kairos_editor_core::{Action, AskCandidate, ExternalLaunchersAction};
use kairos_editor_widgets::button::Button;
use kairos_editor_widgets::modal::{ModalRole, ModalStyle};
use kairos_editor_widgets::text::TextStyle;

use crate::frame::{Frame, UiOut};

/// The chooser's area id.
fn modal_id() -> Id {
    Id::unique("kairos.external-launchers.ask")
}

/// Stable id of one candidate button: `ask_candidates` order.
fn candidate_id(index: usize) -> Id {
    Id::unique(("kairos.external-launchers.ask.candidate", index))
}

/// Stable id of the `Choose program…` entry.
fn browse_id() -> Id {
    Id::unique("kairos.external-launchers.ask.browse")
}

/// Stable id of the Cancel entry.
fn cancel_id() -> Id {
    Id::unique("kairos.external-launchers.ask.cancel")
}

/// Draw the chooser when a file open is waiting on one; otherwise draw nothing.
///
/// The app calls this once per UI pass, after the panels. Every answer is pushed
/// into `out` as an [`ExternalLaunchersAction`]; the app does not act on the
/// chooser itself.
pub fn show(ctx: &Context, frame: &Frame, out: &mut UiOut) {
    let state = &frame.state.external_launchers;
    let Some(pending) = &state.pending_ask else {
        return;
    };
    // `None` only for a registry without the shared modal skin (a headless
    // embedder that attached a partial catalog); the code default keeps the
    // chooser usable instead of panicking on a missing style.
    let style = frame.shared_styles.modal_style().unwrap_or_default();
    let candidates = ask_candidates(state);

    let mut choice: Option<ExternalLaunchersAction> = None;
    let _ = egui::Modal::new(modal_id())
        .backdrop_color(style.backdrop)
        .frame(
            egui::Frame::NONE
                .fill(style.fill)
                .stroke(style.stroke)
                .corner_radius(style.corner_radius)
                .shadow(style.shadow)
                .inner_margin(Margin::ZERO),
        )
        .show(ctx, |ui| {
            ui.set_min_width(style.width);
            ui.set_max_width(style.width);
            ui.spacing_mut().item_spacing = Vec2::ZERO;

            title_strip(ui, &style);
            body(
                ui,
                &style,
                pending.file.path().name(),
                &candidates,
                &mut choice,
            );
        });

    // Escape is the keyboard's Cancel. A backdrop click is not an answer: the
    // question must be answered with a button (or Escape), not a stray click.
    if choice.is_none() && ctx.input(|input| input.key_pressed(Key::Escape)) {
        choice = Some(ExternalLaunchersAction::AskCancelled);
    }
    if let Some(action) = choice {
        out.push(Action::ExternalLaunchers(action));
    }
}

/// The full-bleed title strip, the shared dialog's window bar with the title
/// centred in it (the traffic lights are not drawn: the chooser has a Cancel
/// button and Escape, and a second close affordance would only duplicate them).
fn title_strip(ui: &mut egui::Ui, style: &ModalStyle) {
    if style.title_height <= 0.0 {
        return;
    }
    let (rect, _) =
        ui.allocate_exact_size(Vec2::new(style.width, style.title_height), Sense::hover());
    ui.painter().rect_filled(
        rect,
        CornerRadius {
            nw: style.corner_radius.nw,
            ne: style.corner_radius.ne,
            sw: 0,
            se: 0,
        },
        style.title_bar,
    );
    TextStyle::sized(style.title, style.title_size)
        .strong()
        .paint(ui, rect.center(), Align2::CENTER_CENTER, "Open with");
    if style.rule.width > 0.0 {
        ui.painter().rect_filled(
            Rect::from_min_size(
                pos2(rect.left(), rect.bottom() - style.rule.width),
                vec2(rect.width(), style.rule.width),
            ),
            CornerRadius::ZERO,
            style.rule.color,
        );
    }
}

/// The dialog body: which file, then one full-width button per candidate, the
/// native picker and Cancel, then the "this open only" note.
fn body(
    ui: &mut egui::Ui,
    style: &ModalStyle,
    file_name: &str,
    candidates: &[AskCandidate],
    choice: &mut Option<ExternalLaunchersAction>,
) {
    let padding = style.padding;
    let width = (style.width - f32::from(padding.left) - f32::from(padding.right)).max(1.0);
    egui::Frame::NONE.inner_margin(padding).show(ui, |ui| {
        ui.set_min_width(width);
        ui.set_max_width(width);

        let text = TextStyle::sized(style.text, style.text_size);
        text.label(ui, format!("Open \"{file_name}\"?"));
        ui.add_space(style.body_gap);

        let button = style.button_style(ModalRole::Default);
        for (index, candidate) in candidates.iter().enumerate() {
            let response = ui.add(
                Button::new(&candidate.label, &button)
                    .id(candidate_id(index))
                    .width(width),
            );
            if response.clicked() {
                *choice = Some(ExternalLaunchersAction::AskResolved {
                    target: candidate.target.clone(),
                });
            }
            ui.add_space(style.button_gap);
        }

        if ui
            .add(
                Button::new("Choose program…", &button)
                    .id(browse_id())
                    .width(width),
            )
            .clicked()
        {
            *choice = Some(ExternalLaunchersAction::AskBrowseRequested);
        }
        ui.add_space(style.button_gap);
        if ui
            .add(Button::new("Cancel", &button).id(cancel_id()).width(width))
            .clicked()
        {
            *choice = Some(ExternalLaunchersAction::AskCancelled);
        }

        ui.add_space(style.footer_gap);
        TextStyle::sized(style.text, style.text_size - 1.0).label(
            ui,
            "This choice opens the file once. Set a default in External Launchers.",
        );
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frame::HostView;
    use crate::shared_style::SharedStyles;
    use egui::{Event, FullOutput, Modifiers, PointerButton, Pos2, RawInput, Rect};
    use kairos_editor_core::external_launchers::{
        DetectedApp, DetectedAppKind, LauncherProgram, PendingAsk,
    };
    use kairos_editor_core::project::RelPath;
    use kairos_editor_core::{EditorState, LauncherKey, OpenFileRef, ResolvedTarget};

    struct EmptyHost;

    impl HostView for EmptyHost {}

    const CANVAS: egui::Vec2 = egui::vec2(900.0, 700.0);

    fn cursor() -> DetectedApp {
        DetectedApp {
            id: "cursor",
            label: "Cursor",
            kind: DetectedAppKind::ScriptEditor,
            program: LauncherProgram::new("Cursor", "/Applications/Cursor.app"),
        }
    }

    /// A file open waiting on the chooser, with one sniffed application.
    fn pending_state() -> EditorState {
        let mut state = EditorState::new();
        state.external_launchers.detected = vec![cursor()];
        state.external_launchers.pending_ask = Some(PendingAsk {
            key: LauncherKey::Unknown,
            file: OpenFileRef::Project {
                path: RelPath::parse("res/notes.unknown").expect("test path"),
            },
        });
        state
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
        shared_styles: SharedStyles,
        out: UiOut,
        time: f64,
    }

    impl Harness {
        fn new(state: EditorState) -> Self {
            let mut harness = Self {
                ctx: egui::Context::default(),
                state,
                shared_styles: SharedStyles::default(),
                out: UiOut::new(),
                time: 0.0,
            };
            // A new modal area measures itself before it settles at its final
            // centred position, and egui hit-tests against the previous pass's
            // widget rects: warm up until the dialog's geometry is stable.
            for _ in 0..4 {
                let _ = harness.frame_output(Vec::new());
            }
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
                shared_styles,
                out,
                ..
            } = self;
            let frame = Frame::new(state, &EmptyHost, shared_styles);
            kairos_editor_widgets::test_util::run_ui(&ctx, input, |ui| show(ui.ctx(), &frame, out))
        }

        fn actions(&mut self, events: Vec<Event>) -> Vec<Action> {
            let _ = self.frame_output(events);
            self.out.take()
        }

        fn click_id(&mut self, id: Id) -> Vec<Action> {
            let rect = self
                .ctx
                .read_response(id)
                .unwrap_or_else(|| panic!("no widget {id:?} was laid out"))
                .rect;
            let mut actions = self.actions(press(rect.center()));
            actions.extend(self.actions(release(rect.center())));
            actions
        }

        fn painted_text(&mut self, events: Vec<Event>) -> Vec<String> {
            fn walk(shape: &egui::Shape, out: &mut Vec<String>) {
                match shape {
                    egui::Shape::Text(text) => out.push(text.galley.text().to_owned()),
                    egui::Shape::Vec(shapes) => {
                        shapes.iter().for_each(|shape| walk(shape, out));
                    }
                    _ => {}
                }
            }
            let output = self.frame_output(events);
            let mut texts = Vec::new();
            for clipped in &output.shapes {
                walk(&clipped.shape, &mut texts);
            }
            texts
        }
    }

    #[test]
    fn without_a_pending_ask_nothing_is_drawn() {
        let mut harness = Harness::new(EditorState::new());

        let texts = harness.painted_text(Vec::new());

        assert!(texts.is_empty(), "no pending open, no chooser: {texts:?}");
        assert!(harness.out.is_empty());
    }

    #[test]
    fn the_chooser_names_the_file_and_every_candidate() {
        let mut harness = Harness::new(pending_state());

        let texts = harness.painted_text(Vec::new());

        for expected in [
            "Open with",
            "Open \"notes.unknown\"?",
            "System default",
            "Cursor",
            "Choose program…",
            "Cancel",
        ] {
            assert!(
                texts.iter().any(|text| text == expected),
                "missing {expected:?}: {texts:?}"
            );
        }
        assert!(
            texts
                .iter()
                .any(|text| text.contains("Set a default in External Launchers")),
            "the footer explains the one-shot semantics: {texts:?}"
        );
    }

    #[test]
    fn choosing_a_candidate_resolves_the_pending_open() {
        let mut harness = Harness::new(pending_state());

        // `ask_candidates` puts System default first, so index 1 is Cursor.
        let actions = harness.click_id(candidate_id(1));

        assert_eq!(
            actions,
            vec![Action::ExternalLaunchers(
                ExternalLaunchersAction::AskResolved {
                    target: ResolvedTarget::Program(cursor().program),
                }
            )]
        );
    }

    #[test]
    fn choosing_system_default_resolves_to_the_os_association() {
        let mut harness = Harness::new(pending_state());

        let actions = harness.click_id(candidate_id(0));

        assert_eq!(
            actions,
            vec![Action::ExternalLaunchers(
                ExternalLaunchersAction::AskResolved {
                    target: ResolvedTarget::SystemDefault,
                }
            )]
        );
    }

    #[test]
    fn choose_program_asks_the_app_for_the_native_picker() {
        let mut harness = Harness::new(pending_state());

        let actions = harness.click_id(browse_id());

        assert_eq!(
            actions,
            vec![Action::ExternalLaunchers(
                ExternalLaunchersAction::AskBrowseRequested
            )]
        );
    }

    #[test]
    fn cancel_opens_nothing() {
        let mut harness = Harness::new(pending_state());

        let actions = harness.click_id(cancel_id());

        assert_eq!(
            actions,
            vec![Action::ExternalLaunchers(
                ExternalLaunchersAction::AskCancelled
            )]
        );
    }

    #[test]
    fn escape_cancels_the_chooser() {
        let mut harness = Harness::new(pending_state());

        let actions = harness.actions(vec![Event::Key {
            key: Key::Escape,
            physical_key: Some(Key::Escape),
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        }]);

        assert_eq!(
            actions,
            vec![Action::ExternalLaunchers(
                ExternalLaunchersAction::AskCancelled
            )]
        );
    }

    /// The chooser is drawn with the shared modal skin, so a Preferences edit of
    /// the dialog is what it draws with.
    #[test]
    fn the_chooser_uses_the_shared_modal_skin() {
        let style = kairos_editor_widgets::modal::ModalStyle::dark();
        let mut harness = Harness::new(pending_state());
        // Jump past the area's fade-in so the painted colours are the skin's,
        // not the skin dimmed by the fade.
        harness.time += 2.0;
        let output = harness.frame_output(Vec::new());

        let mut painted = Vec::new();
        fn flatten(shape: &egui::Shape, out: &mut Vec<egui::Color32>) {
            match shape {
                egui::Shape::Rect(rect) => out.push(rect.fill),
                egui::Shape::Vec(shapes) => {
                    shapes.iter().for_each(|shape| flatten(shape, out));
                }
                _ => {}
            }
        }
        for clipped in &output.shapes {
            flatten(&clipped.shape, &mut painted);
        }

        assert!(
            painted.contains(&style.backdrop),
            "the dim comes from the shared modal skin"
        );
        assert!(
            painted.contains(&style.fill),
            "the dialog body comes from the shared modal skin"
        );
    }
}
