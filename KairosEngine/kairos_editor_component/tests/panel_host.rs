//! Headless tests for the panel framework: registry, instance reconciliation,
//! the dock viewer adapter and the close-as-intent path. No window, no GPU.

use egui::{Context, Pos2, RawInput, Rect, Vec2};
use kairos_editor_component::panels::ConsoleStyle;
use kairos_editor_component::skin::SkinId;
use kairos_editor_component::{
    ConsoleLine, EditorInfo, Frame, HostView, PanelContext, PanelHost, PanelId, PanelInstanceId,
    UiOut, panels, shared_style::SharedStyles,
};
use kairos_editor_core::style::Skin;
use kairos_editor_core::{EditorState, LayoutState};
use kairos_editor_docking::viewer::TabViewer;
use kairos_log::Level;
use kairos_profile::profiling;

/// The identity the composition root would inject; the real one lives in
/// `kairos_editor_app`, which this crate cannot depend on.
fn test_info() -> EditorInfo {
    EditorInfo::new("KairosEngine", "9.9.9-test")
}

/// The attribute expands to `profiling::function_scope!()`; the re-export above
/// is the only `profiling` path this crate has, so compiling this function
/// proves the documented usage works without a direct facade dependency.
#[kairos_profile::function]
fn profiled_probe() {}

#[test]
fn function_attribute_uses_the_profiling_reexport() {
    profiled_probe();
}

fn default_host() -> PanelHost {
    // `PanelHost::sync` calls `Panel::init`, which seeds missing style files.
    // Keep that write out of the crate directory: tests use a scratch root.
    static DIR: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();
    let root = DIR.get_or_init(|| {
        let root =
            std::env::temp_dir().join(format!("kairos-panel-host-styles-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::create_dir_all(&root);
        root
    });
    kairos_editor_widgets::style::set_style_root(root);

    PanelHost::new(panels::catalog(), PanelContext::new(test_info()))
}

/// Run one headless UI pass: exactly what the dock does with its viewer.
fn draw_with(
    host: &mut PanelHost,
    host_resources: &dyn HostView,
    state: &EditorState,
    shared_styles: &SharedStyles,
    ids: &[PanelInstanceId],
) -> UiOut {
    let mut out = UiOut::new();
    let ctx = Context::default();
    let mut input = RawInput::default();
    input.screen_rect = Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 820.0)));
    {
        let frame = Frame::new(state, host_resources, shared_styles);
        let mut viewer = host.viewer(&mut out, frame);
        let _ = kairos_editor_widgets::test_util::run_ui(&ctx, input, |ui| {
            for id in ids {
                let _ = viewer.title(*id);
                viewer.ui(ui, *id);
            }
        });
    }
    out
}

#[test]
fn the_catalog_declares_every_builtin_panel_once() {
    let context = PanelContext::new(test_info());
    let mut kinds = Vec::new();

    let catalog = panels::catalog();
    for kind in catalog.kinds() {
        assert!(!kinds.contains(&kind), "duplicate id {kind}");
        kinds.push(kind);
        let panel = catalog.create(kind, &context).expect("catalog factory");
        assert_eq!(panel.kind(), kind);
    }

    assert_eq!(kinds.len(), 11);
    for kind in [
        panels::SCENE,
        panels::GAME,
        panels::INSPECTOR,
        panels::CONSOLE,
        panels::HIERARCHY,
        panels::PROJECT,
        panels::PROFILER,
        panels::ABOUT,
        panels::PREFERENCES,
        panels::EXTERNAL_LAUNCHERS,
        panels::ASSET_LIBRARIES,
    ] {
        assert!(kinds.contains(&kind), "missing {kind}");
    }
}

#[test]
fn console_renders_the_host_log_snapshot() {
    struct TestHost {
        lines: Vec<ConsoleLine>,
    }

    impl HostView for TestHost {
        fn console_lines(&self, f: &mut dyn FnMut(&[ConsoleLine])) {
            f(&self.lines);
        }
    }

    let mut state = EditorState::new();
    state.layout.open(panels::CONSOLE);
    let shared_styles = SharedStyles::default();
    let mut host = default_host();
    host.sync(&state.layout, &Context::default());
    let ids: Vec<PanelInstanceId> = host.ids().collect();

    let host_view = TestHost {
        lines: vec![
            ConsoleLine::new(Level::Info, "editor booted"),
            ConsoleLine::new(Level::Warning, "toggle panel: console"),
        ],
    };
    let out = draw_with(&mut host, &host_view, &state, &shared_styles, &ids);

    assert!(out.is_empty());
    // The console owns no history: it just rendered the host snapshot.
    assert_eq!(host_view.lines.len(), 2);
}

#[test]
fn default_layout_reconciles_with_the_host() {
    // The app builds its dock from the ids the host created; the host's id set
    // must be exactly the open kinds, not the registry.
    let mut state = EditorState::new();
    state.layout.open(panels::SCENE);
    state.layout.open(panels::INSPECTOR);

    let mut host = default_host();
    host.sync(&state.layout, &Context::default());

    let ids: Vec<PanelInstanceId> = host.ids().collect();
    assert_eq!(ids.len(), 2);
    assert!(ids.iter().all(|id| state.layout.is_open(id.kind)));
    assert_eq!(host.kinds().count(), 11);
    assert_eq!(
        host.id_of(panels::SCENE).map(|id| id.kind),
        Some(panels::SCENE)
    );
    assert_eq!(host.id_of(panels::CONSOLE), None);
    assert_eq!(LayoutState::default().focus(), None);
}

#[test]
fn profiler_panel_renders_without_a_host_capture() {
    struct NoProfilerHost;
    impl HostView for NoProfilerHost {}

    let mut state = EditorState::new();
    state.layout.open(panels::PROFILER);
    let shared_styles = SharedStyles::default();
    let mut host = default_host();
    host.sync(&state.layout, &Context::default());
    let ids: Vec<PanelInstanceId> = host.ids().collect();

    let out = draw_with(&mut host, &NoProfilerHost, &state, &shared_styles, &ids);

    // The panel explains that the host is missing instead of panicking; it
    // never owns a capture of its own.
    assert!(out.is_empty());
}

#[test]
fn profiler_panel_renders_a_captured_frame() {
    // The host owns the recorder; the panel only borrows it (there is no
    // global profiler to reach for any more).
    struct ProfilingHost {
        profiler: kairos_profile::Profiler,
    }
    impl HostView for ProfilingHost {
        fn profiler(&self) -> Option<&kairos_profile::Profiler> {
            Some(&self.profiler)
        }
    }

    let host_view = ProfilingHost {
        profiler: kairos_profile::Profiler::new(),
    };
    let profiler = &host_view.profiler;
    profiler.set_recording(true);
    profiler.begin_frame();
    {
        kairos_profile::scope!(kairos_profile::Category::Others, "panel.test.outer");
        {
            kairos_profile::scope!(kairos_profile::Category::Others, "panel.test.inner", "data");
        }
    }
    profiler.end_frame(true);
    profiler.begin_frame();
    assert!(
        !profiler.session().is_empty(),
        "the fixture captured one committed frame"
    );

    let mut state = EditorState::new();
    state.layout.open(panels::PROFILER);
    let shared_styles = SharedStyles::default();
    let mut host = default_host();
    host.sync(&state.layout, &Context::default());
    let ids: Vec<PanelInstanceId> = host.ids().collect();

    let out = draw_with(&mut host, &host_view, &state, &shared_styles, &ids);

    assert!(out.is_empty());
    profiler.set_recording(false);
    profiler.clear();
}

#[test]
fn viewer_bridges_the_panel_icon_path_to_a_file_uri() {
    struct NoHost;
    impl HostView for NoHost {}

    let mut state = EditorState::new();
    state.layout.open(panels::CONSOLE);
    let shared_styles = SharedStyles::default();
    let mut host = default_host();
    host.sync(&state.layout, &Context::default());
    let id = host.id_of(panels::CONSOLE).expect("console instance");

    let mut out = UiOut::new();
    let frame = Frame::new(&state, &NoHost, &shared_styles);
    let mut viewer = host.viewer(&mut out, frame);
    let icon = viewer.icon(id).expect("console tab icon");
    let uri = icon.uri().expect("URI image source");

    // The panel owns the editor-relative appearance path; the viewer is the
    // only place that turns it into something egui's loaders accept.
    assert!(uri.starts_with("file://"), "{uri}");
    assert!(
        uri.ends_with("Preferences/Textures/tab_icons/console.png"),
        "{uri}"
    );
}

#[test]
fn every_builtin_panel_with_a_tab_icon_points_at_an_existing_file() {
    let workspace = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let context = PanelContext::new(test_info());

    for kind in [
        panels::SCENE,
        panels::INSPECTOR,
        panels::CONSOLE,
        panels::HIERARCHY,
        panels::PROJECT,
        panels::PROFILER,
        panels::ABOUT,
    ] {
        let panel = panels::catalog()
            .create(kind, &context)
            .expect("catalog factory");
        let path = panel
            .icon()
            .unwrap_or_else(|| panic!("{kind} returns no tab icon"));
        assert!(
            workspace.join(path).is_file(),
            "missing tab icon {path} for {kind}"
        );
    }
}

/// A text-only tab is allowed by the trait, but it has to be a decision, not a
/// forgotten asset: this test names every panel without artwork.
#[test]
fn the_text_only_tabs_are_named() {
    let context = PanelContext::new(test_info());
    let text_only: Vec<PanelId> = panels::catalog()
        .kinds()
        .filter(|kind| {
            panels::catalog()
                .create(*kind, &context)
                .expect("catalog factory")
                .icon()
                .is_none()
        })
        .collect();

    // External Launchers ships without tab artwork in v1 (plan §12); the
    // Asset Libraries manager is also text-only in its minimal M1 form. The
    // tabs are sorted by id.
    assert_eq!(
        text_only,
        vec![
            panels::ASSET_LIBRARIES,
            panels::EXTERNAL_LAUNCHERS,
            panels::PREFERENCES
        ]
    );
}

/// The Preferences editor reads live panels' self-drawing pages through the
/// host, and the page's whole value lands in the panel that owns the style.
#[test]
fn pages_are_listed_and_replaced_through_the_host() {
    let mut state = EditorState::new();
    state.layout.open(panels::CONSOLE);
    state.layout.open(panels::PROFILER);
    let shared_styles = SharedStyles::default();
    let mut host = default_host();
    host.sync(&state.layout, &Context::default());

    let pages = host.pages(&state, &shared_styles);
    let console = pages
        .iter()
        .find(|page| page.id == SkinId::Panel(panels::CONSOLE))
        .expect("console page");
    assert_eq!(console.file, "ConsoleStyle.ron");
    assert_eq!(
        console.title, "Console",
        "the generated page is titled by Panel::title"
    );
    let style = console
        .page
        .as_any()
        .downcast_ref::<ConsoleStyle>()
        .expect("the page holds the console's own style type");
    assert!(style.toolbar_height > 0.0);

    // The metadata the app compares every frame copies no style value, and the
    // one-page copy it takes on demand is the same page.
    let metas = host.page_metas(&state, &shared_styles);
    let console_meta = metas
        .iter()
        .find(|meta| meta.id == SkinId::Panel(panels::CONSOLE))
        .expect("console page metadata");
    assert_eq!(console_meta.file, "ConsoleStyle.ron");
    assert_eq!(console_meta.title, "Console");
    assert!(
        !metas
            .iter()
            .any(|meta| meta.id == SkinId::Panel(panels::ABOUT)),
        "a panel that is not open has no page"
    );
    let page = host.page(panels::CONSOLE).expect("console page copy");
    assert!(
        page.as_any().downcast_ref::<ConsoleStyle>().is_some(),
        "the per-page copy is the panel's own style type"
    );
    assert!(host.page(panels::ABOUT).is_none());

    // A whole value from the page lands in the owning panel; a box of another
    // type, or a panel that is not open, is a no-op.
    let mut next = style.clone();
    next.toolbar_height = 30.0;
    assert!(host.replace_skin(panels::CONSOLE, Box::new(next.clone())));
    assert!(!host.replace_skin(panels::CONSOLE, Box::new(0u8)));
    assert!(!host.replace_skin(panels::ABOUT, Box::new(next.clone())));

    let updated = host.pages(&state, &shared_styles);
    let console = updated
        .iter()
        .find(|page| page.id == SkinId::Panel(panels::CONSOLE))
        .expect("console page");
    assert_eq!(
        console
            .page
            .as_any()
            .downcast_ref::<ConsoleStyle>()
            .map(|style| style.toolbar_height),
        Some(30.0),
        "the next page is the value the host accepted"
    );

    // The style type also crosses the boundary through `Skin`, the shape an
    // action and an effect carry.
    let skin = Skin::new(next.clone());
    assert!(host.replace_skin(panels::CONSOLE, skin.into_any()));
}

/// The Ask chooser is app-level UI, not a panel: the composition root calls
/// `panels::external_launchers::ask::show` with a [`Frame`] and collects the
/// answer as an action, without going through any panel instance.
#[test]
fn the_ask_chooser_is_reachable_from_outside_the_crate() {
    struct NoHost;

    impl HostView for NoHost {}

    let mut state = EditorState::new();
    state.external_launchers.pending_ask = Some(kairos_editor_core::PendingAsk {
        key: kairos_editor_core::LauncherKey::Unknown,
        file: kairos_editor_core::OpenFileRef::Project {
            path: kairos_editor_core::project::RelPath::parse("res/notes.unknown")
                .expect("test path"),
        },
    });
    let shared_styles = SharedStyles::default();
    let mut out = UiOut::new();
    let ctx = Context::default();
    let mut input = RawInput::default();
    input.screen_rect = Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(640.0, 480.0)));
    let frame = Frame::new(&state, &NoHost, &shared_styles);

    let output = kairos_editor_widgets::test_util::run_ui(&ctx, input, |ui| {
        kairos_editor_component::panels::external_launchers::ask::show(ui.ctx(), &frame, &mut out);
    });

    assert!(
        !output.shapes.is_empty(),
        "the chooser draws while a file open is pending"
    );
    assert!(out.is_empty(), "a plain pass emits nothing");
}

use kairos_engine as _;

#[test]
fn close_intent_is_deferred_and_does_not_remove_another_inspector() {
    use kairos_editor_core::{Action, LayoutAction, reduce};
    use kairos_editor_docking::viewer::CloseResponse;
    struct Empty;
    impl HostView for Empty {}
    let mut state = EditorState::new();
    let first = state.layout.open(panels::INSPECTOR);
    reduce(&mut state, Action::Layout(LayoutAction::NewInspector));
    let second = state.layout.instances().find(|id| *id != first).unwrap();
    let mut host = default_host();
    let ctx = Context::default();
    host.sync(&state.layout, &ctx);
    let styles = SharedStyles::default();
    let mut out = UiOut::new();
    let frame = Frame::new(&state, &Empty, &styles);
    assert_eq!(
        host.viewer(&mut out, frame).on_close(second),
        CloseResponse::Ignore
    );
    assert_eq!(host.ids().count(), 2);
    assert_eq!(
        out.as_slice(),
        &[Action::Layout(LayoutAction::CloseInstance { id: second })]
    );
    reduce(&mut state, out.take().pop().unwrap());
    host.sync(&state.layout, &ctx);
    assert_eq!(host.ids().collect::<Vec<_>>(), vec![first]);
}

#[test]
fn two_docked_inspectors_lock_only_the_clicked_selection() {
    use egui::{Event, Modifiers, PointerButton, Shape};
    use kairos_editor_core::{
        Action, LayoutAction, ProjectAction,
        asset_database::{AssetAction, AssetIdentity, FileFacts, RecordUpdate},
        project::{NodeKind, RelPath, ScanEntry, ScanReason, SelectMode},
        reduce,
    };
    use kairos_editor_docking::{
        docker::{DockState, Docker},
        split::Fraction,
        tree::NodeIndex,
    };
    struct Empty;
    impl HostView for Empty {}
    let ctx = Context::default();
    let mut host = default_host();
    let mut state = EditorState::new();
    let first = state.layout.open(panels::INSPECTOR);
    reduce(&mut state, Action::Layout(LayoutAction::NewInspector));
    let second = state.layout.instances().find(|id| *id != first).unwrap();
    let mut dock = DockState::new();
    dock.append_tab(first);
    dock.main_surface_mut()
        .split_right(NodeIndex::root(), Fraction::new(0.5), vec![second]);
    host.sync(&state.layout, &ctx);
    let styles = SharedStyles::default();
    let a = RelPath::parse("a.mat").unwrap();
    let b = RelPath::parse("b.png").unwrap();
    let dir = RelPath::parse("folder").unwrap();
    let entries = [
        (&a, NodeKind::File),
        (&b, NodeKind::File),
        (&dir, NodeKind::Folder),
    ]
    .into_iter()
    .map(|(path, kind)| ScanEntry {
        path: path.clone(),
        kind,
    })
    .collect();
    reduce(
        &mut state,
        Action::Project(ProjectAction::ScanRequested {
            reason: ScanReason::Startup,
            focus: None,
        }),
    );
    reduce(
        &mut state,
        Action::Project(ProjectAction::Scanned {
            generation: 1,
            elapsed_ms: 0,
            truncated: false,
            library_nodes: 0,
            errors: vec![],
            entries,
        }),
    );
    let asset = |kind: &str| AssetIdentity {
        guid: kairos_editor_asset_library::AssetGuid::new(),
        asset_type: kind.into(),
    };
    let texture = asset("texture");
    reduce(
        &mut state,
        Action::Assets(AssetAction::RecordsLoaded {
            generation: 1,
            result: Ok(vec![
                (
                    a.clone(),
                    RecordUpdate {
                        facts: FileFacts {
                            asset: Some(asset("material")),
                            dependencies: [texture.clone()].into(),
                            ..Default::default()
                        },
                        ..Default::default()
                    },
                ),
                (
                    b.clone(),
                    RecordUpdate {
                        facts: FileFacts {
                            asset: Some(texture),
                            ..Default::default()
                        },
                        ..Default::default()
                    },
                ),
                (dir.clone(), RecordUpdate::default()),
            ]),
        }),
    );
    state.assets.tags.ready = true;
    let select = |paths| {
        Action::Project(ProjectAction::SelectContent {
            paths,
            mode: SelectMode::Replace,
        })
    };
    reduce(&mut state, select(vec![a.clone()]));
    let mut draw = |state: &mut EditorState, events: Vec<Event>| {
        let mut out = UiOut::new();
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(620., 430.))),
            events,
            ..Default::default()
        };
        let output = kairos_editor_widgets::test_util::run_ui(&ctx, input, |ui| {
            let frame = Frame::new(state, &Empty, &styles);
            Docker::new("test", &mut dock).show(ui, &mut host.viewer(&mut out, frame));
        });
        for action in out.take() {
            reduce(state, action);
        }
        fn walk(shape: &Shape, runs: &mut Vec<(String, Pos2)>) {
            match shape {
                Shape::Text(t) => runs.push((
                    t.galley.text().to_owned(),
                    Rect::from_min_size(t.pos, t.galley.size()).center(),
                )),
                Shape::Vec(parts) => parts.iter().for_each(|p| walk(p, runs)),
                _ => {}
            }
        }
        let mut runs = vec![];
        for clipped in &output.shapes {
            walk(&clipped.shape, &mut runs);
        }
        runs
    };
    draw(&mut state, vec![]);
    draw(&mut state, vec![]);
    let lock = |id| {
        ctx.read_response(egui::Id::unique(("inspector-lock", id)))
            .unwrap()
            .rect
    };
    let pos = lock(first).center();
    assert!(pos.x < 310. && lock(second).center().x > 310.);
    let click = |pos, pressed| Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    draw(&mut state, vec![Event::PointerMoved(pos), click(pos, true)]);
    draw(&mut state, vec![click(pos, false)]);
    assert!(state.inspector.locked(first));
    assert!(!state.inspector.locked(second));
    let runs = draw(&mut state, vec![]);
    let pos = runs
        .iter()
        .find(|(label, pos)| label == "b (Texture)" && pos.x < 310.)
        .unwrap()
        .1;
    let selection = state.project.view.selection.clone();
    draw(&mut state, vec![Event::PointerMoved(pos), click(pos, true)]);
    draw(&mut state, vec![click(pos, false)]);
    assert_eq!(state.project.ping.as_ref().map(|(_, path)| path), Some(&b));
    assert_eq!(state.project.view.selection, selection);
    assert!(state.inspector.locked(first));
    assert!(!egui::Popup::is_any_open(&ctx));

    // Referenced By has a passive lock glyph. The full row still reveals
    // its source without changing either Inspector or opening a picker.
    reduce(&mut state, select(vec![b.clone()]));
    let runs = draw(&mut state, vec![]);
    let pos = runs
        .iter()
        .find(|(label, pos)| label == "a (Material)" && pos.x > 310.)
        .unwrap()
        .1;
    let selection = state.project.view.selection.clone();
    draw(&mut state, vec![Event::PointerMoved(pos), click(pos, true)]);
    draw(&mut state, vec![click(pos, false)]);
    assert_eq!(state.project.ping.as_ref().map(|(_, path)| path), Some(&a));
    assert_eq!(state.project.view.selection, selection);
    assert!(!state.inspector.locked(second));
    assert!(!egui::Popup::is_any_open(&ctx));

    reduce(&mut state, select(vec![b, dir]));
    let runs = draw(&mut state, vec![]);
    assert!(
        runs.iter()
            .any(|(label, pos)| label == "a.mat" && pos.x < 310.),
        "{runs:?}"
    );
    assert!(
        runs.iter()
            .any(|(label, pos)| label == "2 selected" && pos.x > 310.),
        "{runs:?}"
    );
    assert_eq!(runs.iter().filter(|(label, _)| label == "Tags").count(), 2);
    let pos = runs
        .iter()
        .find(|(label, pos)| label == "Tags" && pos.x > 310.)
        .unwrap()
        .1;
    draw(&mut state, vec![Event::PointerMoved(pos), click(pos, true)]);
    draw(&mut state, vec![click(pos, false)]);
    let runs = draw(&mut state, vec![]);
    assert!(
        runs.iter().any(|(name, _)| name == "Create Tag…"),
        "{runs:?}"
    );
}
