//! The editor's top menu bar: host chrome, not a docked panel.
//!
//! It is the production counterpart of the prototype's `toolbar` component
//! (`prototypes/editor-ui/crates/editor-components`): it reads the read-only
//! [`Frame`], draws with the widget kit, and pushes [`Action`]s into [`UiOut`].
//! It never mutates `EditorState` and never performs IO at draw time.
//!
//! Appearance comes from [`ToolBarStyle`], a shared style the app loads once
//! from `Preferences/Styles/ToolBar.ron` and hands down through [`Frame`]. The
//! toolbar never owns the skin, so a Preferences edit is visible on the next
//! pass. The tokens are projected onto reusable widget styles
//! (`ButtonStyle` / `MenuStyle`); the drawing itself is done by
//! `kairos_editor_widgets::button` and `kairos_editor_widgets::menu`, so this
//! file only wires labels, actions and the two style projections.

use egui::{Panel, Ui};
use kairos_editor_core::project::ScanReason;
use kairos_editor_core::{
    Action, AppAction, LayoutAction, PanelId, ProjectAction, SourceSyncAction,
};
use kairos_editor_widgets::color::ColorExt;
use kairos_editor_widgets::menu;
use kairos_profile::Category;

use crate::{Frame, UiOut, panels};

pub mod style;

#[derive(Default)]
pub struct ToolBar;

impl ToolBar {
    pub fn new() -> Self {
        Self
    }

    pub fn ui(&mut self, ui: &mut Ui, frame: &Frame, out: &mut UiOut) {
        kairos_profile::scope!(Category::Editor, "Kairos.Editor.ToolBar");

        // The style lives in the app's shared-style registry, so a Preferences
        // edit is visible on the next pass without telling the toolbar to
        // reload anything.
        let style = frame.toolbar_style();
        let button = style.button_style();
        let menu_style = style.menu_style();

        Panel::top("toolbar")
            .exact_size(style.height)
            .frame(egui::Frame::NONE.fill(style.background_color.to_egui()))
            .show(ui, |ui| {
                // Unity's menu bar is a row of adjacent buttons: the button's
                // own padding creates the gap, so no item spacing is added.
                ui.spacing_mut().item_spacing = egui::Vec2::ZERO;
                ui.horizontal(|ui| {
                    menu::image_menu_button(
                        ui,
                        &menu_style,
                        &button,
                        &style.icons.about,
                        style.icon_size,
                        "Kairos",
                        |ui| {
                            if menu::menu_item(ui, "About Kairos").clicked() {
                                // An ordinary panel toggle: the layout reducer
                                // opens it, and `ShowPanel` floats a panel that
                                // has no dock tab yet. About is not special-cased
                                // anywhere (that is the point of the panel API).
                                out.push(Action::Layout(LayoutAction::ShowPanel {
                                    panel: panels::ABOUT,
                                }));
                            }
                            menu::menu_separator(ui);
                            if menu::menu_item(ui, "Quit").clicked() {
                                // Host work, not a panel toggle: the reducer
                                // answers this request with an app effect and the
                                // app closes the window at the next frame
                                // boundary. The toolbar never touches the event
                                // loop, so the exit protocol has one home.
                                out.push(Action::App(AppAction::QuitRequested));
                            }
                        },
                    );

                    menu::menu_button(ui, &menu_style, &button, "Edit", |ui| {
                        if menu::menu_item(ui, "Preferences").clicked() {
                            // A panel toggle like About: the layout reducer opens
                            // it, and `ShowPanel` floats a panel that has no dock
                            // tab yet. Preferences is not special-cased.
                            out.push(Action::Layout(LayoutAction::ShowPanel {
                                panel: panels::PREFERENCES,
                            }));
                        }
                        if menu::menu_item(ui, "External Launchers").clicked() {
                            // The same ordinary panel toggle: which program opens
                            // a file family is editor state like any other, so the
                            // toolbar only asks the layout to show the panel.
                            out.push(Action::Layout(LayoutAction::ShowPanel {
                                panel: panels::EXTERNAL_LAUNCHERS,
                            }));
                        }
                    });

                    // The Project panel's four top-bar buttons live here now
                    // (content-toolbar.md §1.1): Unity's Project browser does
                    // not show them, but the domain actions stay reachable
                    // from the main menu.
                    menu::menu_button(ui, &menu_style, &button, "Assets", |ui| {
                        if menu::menu_item(ui, "Refresh").clicked() {
                            out.push(Action::Project(ProjectAction::ScanRequested {
                                reason: ScanReason::Manual,
                                focus: None,
                            }));
                        }
                        if menu::menu_item(ui, "Collapse All").clicked() {
                            out.push(Action::Project(ProjectAction::CollapseAll));
                        }
                        menu::menu_separator(ui);
                        if menu::menu_item(ui, "Sync Sources").clicked() {
                            out.push(Action::SourceSync(SourceSyncAction::ReimportRequested));
                        }
                        if menu::menu_item(ui, "Export Changes").clicked() {
                            out.push(Action::SourceSync(SourceSyncAction::ExportRequested));
                        }
                    });

                    menu::menu_button(ui, &menu_style, &button, "World", |ui| {
                        if menu::menu_item(ui, "New World").clicked() {
                            todo!("需要实现 UiOut 发送 创建新世界/场景逻辑")
                        }
                    });

                    menu::menu_button(ui, &menu_style, &button, "Window", |ui| {
                        menu::submenu(ui, "General", |ui| {
                            window_item(ui, out, "Inspector", panels::INSPECTOR);
                            if menu::menu_item(ui, "New Inspector").clicked() {
                                out.push(Action::Layout(LayoutAction::NewInspector));
                            }
                            window_item(ui, out, "Hierarchy", panels::HIERARCHY);
                            window_item(ui, out, "Project", panels::PROJECT);
                            window_item(ui, out, "Console", panels::CONSOLE);
                            window_item(ui, out, "Scene", panels::SCENE);
                            window_item(ui, out, "Game", panels::GAME);
                        });
                        menu::submenu(ui, "Analysis", |ui| {
                            window_item(ui, out, "Profiler", panels::PROFILER);
                        });
                        menu::submenu(ui, "Asset", |ui| {
                            window_item(ui, out, "Asset Libraries", panels::ASSET_LIBRARIES);
                        })
                    });
                });
            });
    }
}

/// A Window-menu entry for a built-in panel: shows it through the reducer. The
/// app focuses an existing tab or opens a floating window when the panel has no
/// tab yet, so the toolbar never manipulates the dock itself.
fn window_item(ui: &mut Ui, out: &mut UiOut, label: &str, panel: PanelId) {
    if menu::menu_item(ui, label).clicked() {
        out.push(Action::Layout(LayoutAction::ShowPanel { panel }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Context, Event, PointerButton, Pos2, RawInput, Rect, Vec2, vec2};
    use kairos_editor_core::EditorState;

    use crate::{frame::HostView, shared_style::SharedStyles};

    struct EmptyHost;

    impl HostView for EmptyHost {}

    fn raw_input() -> RawInput {
        RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(960.0, 240.0))),
            ..Default::default()
        }
    }

    #[test]
    fn toolbar_draws_the_menu_bar_without_panicking() {
        let ctx = Context::default();
        let mut toolbar = ToolBar::new();
        let state = EditorState::new();
        let host = EmptyHost;
        let shared_styles = SharedStyles::default();
        let frame = Frame::new(&state, &host, &shared_styles);
        let mut out = UiOut::new();

        let output = kairos_editor_widgets::test_util::run_ui(&ctx, raw_input(), |ui| {
            toolbar.ui(ui, &frame, &mut out)
        });

        // The bar paints at least the menu buttons' labels and the engine logo.
        assert!(!output.shapes.is_empty());
        assert!(out.is_empty(), "the toolbar only emits actions on click");
    }

    const CANVAS: Vec2 = vec2(960.0, 240.0);

    fn press(pos: Pos2) -> Vec<Event> {
        vec![
            Event::PointerMoved(pos),
            Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            },
        ]
    }

    fn release(pos: Pos2) -> Vec<Event> {
        vec![Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        }]
    }

    struct Harness {
        ctx: Context,
        state: EditorState,
        shared_styles: SharedStyles,
        toolbar: ToolBar,
        out: UiOut,
        time: f64,
    }

    impl Harness {
        fn new() -> Self {
            let mut harness = Self {
                ctx: Context::default(),
                state: EditorState::new(),
                shared_styles: SharedStyles::default(),
                toolbar: ToolBar::new(),
                out: UiOut::new(),
                time: 0.0,
            };
            // egui hit-tests against the previous pass's widget rects.
            let _ = harness.frame_output(Vec::new());
            harness
        }

        fn frame_output(&mut self, events: Vec<Event>) -> egui::FullOutput {
            self.time += 0.016;
            let mut input = RawInput::default();
            input.screen_rect = Some(Rect::from_min_size(Pos2::ZERO, CANVAS));
            input.time = Some(self.time);
            input.events = events;
            let Self {
                ctx,
                state,
                shared_styles,
                toolbar,
                out,
                ..
            } = self;
            let frame = Frame::new(state, &EmptyHost, shared_styles);
            kairos_editor_widgets::test_util::run_ui(&ctx, input, |ui| toolbar.ui(ui, &frame, out))
        }

        fn actions(&mut self, events: Vec<Event>) -> Vec<Action> {
            let _ = self.frame_output(events);
            self.out.take()
        }

        fn click(&mut self, at: Pos2) -> Vec<Action> {
            let mut actions = self.actions(press(at));
            actions.extend(self.actions(release(at)));
            actions
        }

        /// The rect of the first text run equal to `label`.
        fn text_rect(&mut self, label: &str) -> Option<Rect> {
            fn walk(shape: &egui::Shape, label: &str, out: &mut Option<Rect>) {
                match shape {
                    egui::Shape::Text(text) if text.galley.text() == label && out.is_none() => {
                        *out = Some(Rect::from_min_size(text.pos, text.galley.size()));
                    }
                    egui::Shape::Vec(shapes) => {
                        shapes.iter().for_each(|shape| walk(shape, label, out));
                    }
                    _ => {}
                }
            }
            let output = self.frame_output(Vec::new());
            let mut rect = None;
            for clipped in &output.shapes {
                walk(&clipped.shape, label, &mut rect);
            }
            rect
        }
    }

    /// The Edit menu's `External Launchers` entry is an ordinary panel toggle:
    /// the menu emits `ShowPanel` and carries no layout logic of its own.
    #[test]
    fn the_edit_menu_opens_the_external_launchers_panel() {
        let mut harness = Harness::new();

        let edit = harness.text_rect("Edit").expect("the Edit menu label");
        let _ = harness.click(edit.center());
        // egui fades a popup in; jump past the fade so the item is painted.
        harness.time += 2.0;
        let item = harness
            .text_rect("External Launchers")
            .expect("the Edit menu item is painted");
        let actions = harness.click(item.center());

        assert_eq!(
            actions,
            vec![Action::Layout(LayoutAction::ShowPanel {
                panel: panels::EXTERNAL_LAUNCHERS,
            })]
        );
    }

    /// Open the `Assets` menu and click one of its entries; returns what the
    /// toolbar emitted. Each test gets a fresh harness so one entry's popup
    /// closing cannot leak into the next.
    fn click_assets_item(item: &str) -> Vec<Action> {
        let mut harness = Harness::new();
        let assets = harness.text_rect("Assets").expect("the Assets menu label");
        let _ = harness.click(assets.center());
        // egui fades a popup in; jump past the fade so the item is painted.
        harness.time += 2.0;
        let item = harness
            .text_rect(item)
            .expect("the Assets menu item is painted");
        harness.click(item.center())
    }

    /// `Assets` sits in the main bar between `Edit` and `World`, and holds the
    /// four Project commands the panel's top bar used to show.
    #[test]
    fn the_assets_menu_sits_between_edit_and_world_with_the_project_commands() {
        let mut harness = Harness::new();
        let edit = harness.text_rect("Edit").expect("the Edit menu label");
        let assets = harness.text_rect("Assets").expect("the Assets menu label");
        let world = harness.text_rect("World").expect("the World menu label");
        assert!(
            edit.right() <= assets.left(),
            "Assets should follow Edit: {edit:?} vs {assets:?}"
        );
        assert!(
            assets.right() <= world.left(),
            "World should follow Assets: {assets:?} vs {world:?}"
        );

        let _ = harness.click(assets.center());
        harness.time += 2.0;
        for label in ["Refresh", "Collapse All", "Sync Sources", "Export Changes"] {
            assert!(
                harness.text_rect(label).is_some(),
                "the Assets menu should paint {label:?}"
            );
        }
    }

    #[test]
    fn assets_refresh_requests_a_manual_scan() {
        assert_eq!(
            click_assets_item("Refresh"),
            vec![Action::Project(ProjectAction::ScanRequested {
                reason: ScanReason::Manual,
                focus: None,
            })]
        );
    }

    #[test]
    fn assets_collapse_all_collapses_the_project_tree() {
        assert_eq!(
            click_assets_item("Collapse All"),
            vec![Action::Project(ProjectAction::CollapseAll)]
        );
    }

    #[test]
    fn assets_sync_sources_requests_a_source_reimport() {
        assert_eq!(
            click_assets_item("Sync Sources"),
            vec![Action::SourceSync(SourceSyncAction::ReimportRequested)]
        );
    }

    #[test]
    fn assets_export_changes_requests_a_source_export() {
        assert_eq!(
            click_assets_item("Export Changes"),
            vec![Action::SourceSync(SourceSyncAction::ExportRequested)]
        );
    }

    #[test]
    fn the_window_menu_opens_the_asset_libraries_manager() {
        let mut harness = Harness::new();
        let window = harness.text_rect("Window").expect("the Window menu label");
        let _ = harness.click(window.center());
        harness.time += 2.0;
        let asset = harness
            .text_rect("Asset")
            .expect("the Window menu Asset submenu is painted");
        // egui opens a submenu when its entry is hovered.
        let _ = harness.actions(vec![Event::PointerMoved(asset.center())]);
        let item = harness
            .text_rect("Asset Libraries")
            .expect("the Asset submenu item is painted");
        assert_eq!(
            harness.click(item.center()),
            vec![Action::Layout(LayoutAction::ShowPanel {
                panel: panels::ASSET_LIBRARIES,
            })]
        );
    }
}
