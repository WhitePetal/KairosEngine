//! Asset Libraries manager: the minimal list for the local-library milestone.
//!
//! The panel is a view over `EditorState::asset_libraries`; it never touches a
//! library file. Adding a local folder opens the host's native picker, Refresh
//! asks the host for a rescan, and Remove deletes the binding declaration (never
//! an imported asset — there are none yet in M1).
//!
//! What is visible per binding: the library name (from the snapshot when
//! available), its LibraryId and source, the snapshot revision, entry and
//! importable counts, the diagnostic list and the scan state. The list is not a
//! project tree and does not create a second asset catalog.

use egui::{RichText, Ui, WidgetText};

use kairos_editor_core::{Action, AssetLibrariesAction};

use crate::frame::{Frame, UiOut};
use crate::panel::Panel;

/// The manager panel.
#[derive(Default)]
pub struct AssetLibrariesPanel;

#[crate::panel(ASSET_LIBRARIES = "asset-libraries")]
impl Panel for AssetLibrariesPanel {
    fn title(&self, _frame: &Frame) -> WidgetText {
        "Asset Libraries".into()
    }

    fn ui(&mut self, ui: &mut Ui, frame: &Frame, out: &mut UiOut) {
        let state = &frame.state.asset_libraries;

        ui.horizontal(|ui| {
            ui.heading("Asset Libraries");
            if ui.button("Add Local Folder…").clicked() {
                out.push(Action::AssetLibraries(
                    AssetLibrariesAction::AddLocalFolderRequested,
                ));
            }
        });
        ui.small(
            "Bind an external library to browse its metadata. A binding copies no assets and \
             adds no runtime dependency.",
        );
        ui.separator();

        if let Some(notice) = &state.notice {
            ui.colored_label(ui.visuals().warn_fg_color, notice);
        }
        if !state.problems.is_empty() {
            for problem in &state.problems {
                ui.colored_label(ui.visuals().warn_fg_color, format!("⚠ {problem}"));
            }
            ui.separator();
        }

        if state.libraries.is_empty() {
            ui.label("No Asset Libraries are bound to this project.");
            ui.small(
                "Use “Add Local Folder…” and pick a directory with a kairos.library.toml manifest.",
            );
            return;
        }

        egui::ScrollArea::vertical().show(ui, |ui| {
            for row in &state.libraries {
                let library = row.binding.id;
                ui.group(|ui| {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(row.display_name()).strong());
                        ui.small(row.scope.file());
                    });
                    ui.small(format!("LibraryId: {library}"));
                    match &row.binding.source {
                        kairos_editor_asset_library::LibrarySource::Local { path } => {
                            ui.small(format!("Local: {}", path.display()));
                        }
                        kairos_editor_asset_library::LibrarySource::Git { url, reference } => {
                            let reference = reference
                                .as_deref()
                                .map(|reference| format!(" @ {reference}"))
                                .unwrap_or_default();
                            ui.small(format!("Git: {url}{reference}"));
                        }
                    }

                    if row.scanning {
                        ui.small(if row.snapshot.is_some() {
                            "Refreshing the library metadata… (showing the last successful snapshot)"
                        } else {
                            "Scanning the library metadata…"
                        });
                    }
                    if let Some(message) = &row.error {
                        let prefix = if row.snapshot.is_some() { "Not updated" } else { "Scan failed" };
                        ui.colored_label(
                            ui.visuals().warn_fg_color,
                            format!("{prefix}: {message}"),
                        );
                    }
                    if let Some(snapshot) = &row.snapshot {
                        ui.small(format!(
                            "Revision {} · {} entries · {} importable · {} diagnostics",
                            snapshot.revision.short(),
                            snapshot.entries.len(),
                            snapshot.importable_count(),
                            snapshot.diagnostics.len()
                        ));
                        if snapshot.is_stale() {
                            ui.colored_label(
                                ui.visuals().warn_fg_color,
                                "The checked-in index is stale; importability is disabled.",
                            );
                        }
                        if !snapshot.diagnostics.is_empty() {
                            egui::CollapsingHeader::new(format!(
                                "Diagnostics ({})",
                                snapshot.diagnostics.len()
                            ))
                            .id_salt(("kairos.asset-libraries.diagnostics", library))
                            .show(ui, |ui| {
                                for diagnostic in &snapshot.diagnostics {
                                    ui.small(format!(
                                        "[{}] {}",
                                        diagnostic.kind.as_str(),
                                        diagnostic.message
                                    ));
                                }
                            });
                        }
                        if !snapshot.entries.is_empty() {
                            egui::CollapsingHeader::new(format!(
                                "Entries ({})",
                                snapshot.entries.len()
                            ))
                            .id_salt(("kairos.asset-libraries.entries", library))
                            .show(ui, |ui| {
                                for entry in &snapshot.entries {
                                    let mark = if snapshot.entry_is_importable(entry) {
                                        "✓"
                                    } else {
                                        "⚠"
                                    };
                                    ui.small(format!(
                                        "{mark} {} · {} · {}",
                                        entry.path, entry.asset_type, entry.guid
                                    ));
                                }
                            });
                        }
                    }

                    ui.horizontal(|ui| {
                        let refresh = ui.button("Refresh");
                        if refresh.clicked() {
                            out.push(Action::AssetLibraries(
                                AssetLibrariesAction::RefreshRequested { library },
                            ));
                        }
                        let remove = ui.button("Remove");
                        if remove.clicked() {
                            out.push(Action::AssetLibraries(
                                AssetLibrariesAction::RemoveRequested { library },
                            ));
                        }
                    });
                });
                ui.add_space(8.0);
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frame::HostView;
    use crate::shared_style::SharedStyles;
    use egui::{Context, Event, Modifiers, PointerButton, Pos2, RawInput, Rect, vec2};
    use kairos_editor_asset_library::{
        BindingScope, DiagnosticKind, IndexState, LibraryBinding, LibraryDiagnostic, LibraryId,
        LibraryManifest, LibraryPath, LibraryRevision, LibrarySnapshot, LibrarySource,
    };
    use kairos_editor_core::{EditorState, LibraryBindingState};

    struct NoHost;
    impl HostView for NoHost {}

    fn snapshot(id: LibraryId) -> LibrarySnapshot {
        LibrarySnapshot {
            manifest: LibraryManifest {
                format_version: 1,
                id,
                name: "Harbor Kit".into(),
                description: None,
                content_root: LibraryPath::parse("assets").unwrap(),
                authors: vec![],
                license: None,
            },
            revision: LibraryRevision::new("0123456789abcdef"),
            entries: vec![],
            source_families: vec![],
            files: vec![],
            diagnostics: vec![LibraryDiagnostic::new(
                None,
                DiagnosticKind::IndexStale,
                "index is stale",
            )],
            index_state: IndexState::Stale,
        }
    }

    fn state_with_library() -> (EditorState, LibraryId) {
        let mut state = EditorState::new();
        let id = LibraryId::new();
        state.asset_libraries.next_generation = 1;
        state.asset_libraries.libraries.push(LibraryBindingState {
            binding: LibraryBinding {
                id,
                source: LibrarySource::Local {
                    path: "/tmp/harbor-kit".into(),
                },
            },
            scope: BindingScope::Local,
            snapshot: Some(snapshot(id)),
            scanning: false,
            error: None,
            generation: 1,
        });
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

    struct Harness {
        ctx: Context,
        state: EditorState,
        panel: AssetLibrariesPanel,
        shared: SharedStyles,
        out: UiOut,
        time: f64,
    }

    impl Harness {
        fn new(state: EditorState) -> Self {
            let mut harness = Self {
                ctx: Context::default(),
                state,
                panel: AssetLibrariesPanel,
                shared: SharedStyles::default(),
                out: UiOut::new(),
                time: 0.0,
            };
            let _ = harness.frame(Vec::new());
            harness
        }

        fn frame(&mut self, events: Vec<Event>) -> egui::FullOutput {
            self.time += 0.016;
            let input = RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(980.0, 720.0))),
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

        fn texts(&mut self) -> Vec<String> {
            text_rects(&self.frame(Vec::new()))
                .into_iter()
                .map(|(text, _)| text)
                .collect()
        }

        fn click_text(&mut self, label: &str) -> Vec<Action> {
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
            }]);
            self.out.take()
        }
    }

    #[test]
    fn it_draws_the_library_and_its_counts() {
        let (state, _) = state_with_library();
        let mut harness = Harness::new(state);
        let texts = harness.texts();
        assert!(texts.iter().any(|text| text == "Harbor Kit"), "{texts:?}");
        assert!(
            texts.iter().any(|text| text.contains("0 entries")),
            "{texts:?}"
        );
        assert!(texts.iter().any(|text| text.contains("stale")), "{texts:?}");
        assert!(
            texts.iter().any(|text| text.contains("index is stale")),
            "{texts:?}"
        );
        assert!(
            texts.iter().any(|text| text == "Add Local Folder…"),
            "{texts:?}"
        );
    }

    #[test]
    fn clicking_refresh_and_remove_emits_the_slice_actions() {
        let (state, id) = state_with_library();
        let mut harness = Harness::new(state);
        let actions = harness.click_text("Refresh");
        assert_eq!(
            actions,
            vec![Action::AssetLibraries(
                AssetLibrariesAction::RefreshRequested { library: id }
            )]
        );
        let actions = harness.click_text("Remove");
        assert_eq!(
            actions,
            vec![Action::AssetLibraries(
                AssetLibrariesAction::RemoveRequested { library: id }
            )]
        );
    }

    #[test]
    fn the_empty_state_offers_the_local_folder_action() {
        let mut harness = Harness::new(EditorState::new());
        let texts = harness.texts();
        assert!(
            texts
                .iter()
                .any(|text| text.contains("No Asset Libraries are bound"))
        );
        let actions = harness.click_text("Add Local Folder…");
        assert_eq!(
            actions,
            vec![Action::AssetLibraries(
                AssetLibrariesAction::AddLocalFolderRequested
            )]
        );
    }
}
