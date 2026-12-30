use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use kairos_editor_component::{
    ConsoleLine, ConsoleLog, EditorInfo, Frame, HostView, PageSkin, PanelContext, PanelHost,
    PanelInstanceId, UiOut, panels, play_toolbar::PlayToolBar, shared_style::SharedStyles,
    shared_style::StyleCatalog, toolbar::ToolBar,
};
use kairos_editor_core::project::{RelPath, ScanReason, SelectMode};
use kairos_editor_core::{
    Action, AppAction, AssetLibrariesAction, EditorState, Effect, ExternalLaunchersAction,
    GameAction, LayoutAction, LayoutState, PanelId, PlayMode, ProjectAction, ProjectState,
    SharedStyleAction, SourceSyncAction, StyleAction, reduce,
};
use kairos_editor_docking::{
    docker::{DockState, Docker},
    split::Fraction,
    tree::NodeIndex,
};
use kairos_engine::{
    Engine,
    graphics::{
        graphics_graph::GraphicsCommand,
        view_port::{GameView, ViewportSize},
    },
    kairos_game::KairosGame,
    time::Time,
};
use kairos_log::SinkHandle;
use kairos_profile::{Category, Profiler};
use winit::window::Window;

use crate::asset_library::AssetLibrariesService;
use crate::consts;
use crate::effects::EffectExecutor;
use crate::external_launchers::{AppIcons, ExternalLaunchersService};
use crate::game_view::GameViewHost;
use crate::layout::{self, LayoutFile, LayoutPersist};
use crate::project::ProjectService;
use crate::project::thumbnail::Thumbnails;

/// Host-owned resources a panel may display but never own (the prototype's
/// `HostState`). The console history is a `kairos_log` sink: the process logger
/// writes into it, the Console panel reads it through `HostView`, and neither
/// owns it. It is not in `EditorState` because it is a host stream, not
/// serializable state.
///
/// The engine is the other, but the app does not own it: the engine's loop
/// (`kairos_engine::runtime`) does, and borrows it into each UI pass. A frame
/// sees it through [`HostScope`], which is the `HostView` handed to the panels.
/// `kairos_profile` has no process-global recorder, so the engine owns the one
/// this process uses; the app never creates a second.
struct AppHost {
    console: Arc<ConsoleLog>,
    /// Decoded previews for the Project panel's texture rows.
    ///
    /// Host-owned because a preview is a GPU texture and a file read, neither
    /// of which belongs to the UI state tree. Shared with each frame's
    /// `HostScope` by Arc so the UI can fill it while the app's other fields are
    /// borrowed.
    thumbnails: Arc<Thumbnails>,
    /// Extracted OS icons of the editors the External Launchers panel lists.
    app_icons: Arc<AppIcons>,
    /// Keeps the console attached to the process logger; dropping the app
    /// detaches the sink.
    _console_sink: SinkHandle,
}

impl AppHost {
    fn new() -> Self {
        let console = Arc::new(ConsoleLog::new());
        let console_sink = kairos_log::attach(console.clone());
        Self {
            console,
            thumbnails: Arc::new(Thumbnails::default()),
            app_icons: Arc::new(AppIcons::default()),
            _console_sink: console_sink,
        }
    }
}

/// The `HostView` one UI pass hands to the panels: the host's console history
/// plus the loop's engine recorder.
///
/// A separate short-lived value rather than a field on the app, because the
/// engine belongs to the loop, not to the app — this is where that borrow is
/// bounded.
struct HostScope<'a> {
    console: Arc<ConsoleLog>,
    thumbnails: Arc<Thumbnails>,
    app_icons: Arc<AppIcons>,
    profiler: Option<&'a Profiler>,
    game_view_texture: Option<egui::TextureId>,
}

impl HostView for HostScope<'_> {
    fn console_lines(&self, f: &mut dyn FnMut(&[ConsoleLine])) {
        self.console.with_lines(f);
    }

    fn profiler(&self) -> Option<&Profiler> {
        self.profiler
    }

    fn project_thumbnail(
        &self,
        ctx: &egui::Context,
        root: &str,
        relative: &str,
    ) -> Option<egui::TextureId> {
        self.thumbnails.get(ctx, root, relative)
    }

    fn application_icon(&self, ctx: &egui::Context, path: &str) -> Option<egui::TextureId> {
        self.app_icons.get(ctx, path)
    }

    fn game_view_texture(&self) -> Option<egui::TextureId> {
        self.game_view_texture
    }
}

/// The panels' construction context, built from this app's product constants.
///
/// The app owns what the editor calls itself; `kairos_editor_component` cannot
/// reach these constants without depending on this crate, so the identity is
/// injected through the `PanelContext` the host hands to every factory (see
/// `panels::catalog`). That keeps one source of truth for the version: the
/// title bar and About read the same constant.
fn editor_info() -> EditorInfo {
    EditorInfo {
        name: consts::APP_NAME,
        version: consts::VERSION,
        description: consts::DESCRIPTION,
        license: consts::LICENSE,
        repository: consts::REPOSITORY_URL,
        discussions: consts::DISCUSSIONS_URL,
        credits: consts::CREDITS_URL,
    }
}

/// The first-run open set: what a fresh project shows before a layout file
/// exists. Bootstrapping is the only code allowed to call `LayoutState::open`
/// directly; runtime opens go through `LayoutAction` so the reducer can return
/// a placement effect. This is app policy, not panel metadata: which panels a
/// fresh editor shows is a product decision, so it does not live in the
/// catalog.
const BOOT_PANELS: [PanelId; 7] = [
    panels::SCENE,
    panels::GAME,
    panels::INSPECTOR,
    panels::PROJECT,
    panels::CONSOLE,
    panels::PROFILER,
    panels::HIERARCHY,
];

/// The boot state: layout intent from the restored file (or the first-run set),
/// plus the project slice rooted at `root`.
///
/// This is also where the project slice learns its root. The working directory
/// is read in `with_root`, at the one IO boundary the app owns, and stored as
/// data: core never calls `current_dir` (D9 in `docs/plan/project-panel`), so
/// pointing the editor at another project later means replacing this value,
/// not the tree.
fn boot_state(
    root: PathBuf,
    open: Option<&[PanelInstanceId]>,
    tree_split: Option<f32>,
) -> EditorState {
    let mut state = EditorState::new();
    state.project = ProjectState::at(root);
    match open {
        Some(instances) => {
            for id in instances {
                state.layout.restore_instance(*id);
            }
        }
        None => {
            for kind in BOOT_PANELS {
                state.layout.open(kind);
            }
        }
    }
    if let Some(tree_split) = tree_split {
        // A bootstrapping write like `layout.open`: the layout file is host IO,
        // while every later split change goes through `SetTreeSplit`.
        state.project.view.tree_split = layout::clamp_tree_split(tree_split);
    }
    state
}

/// Build the first-run layout from the ids the host created for the default
/// panels. User drags/splits after this are pure dock-state changes.
fn default_dock(host: &PanelHost) -> DockState<PanelInstanceId> {
    let scene = host.id_of(panels::SCENE).expect("scene instance");
    let inspector = host.id_of(panels::INSPECTOR).expect("inspector instance");
    let project = host.id_of(panels::PROJECT).expect("project instance");
    let console = host.id_of(panels::CONSOLE).expect("console instance");
    let profiler = host.id_of(panels::PROFILER).expect("profiler instance");
    let hierarchy = host.id_of(panels::HIERARCHY).expect("hierarchy instance");
    let game = host.id_of(panels::GAME).expect("game instance");

    let mut dock: DockState<PanelInstanceId> = DockState::new();
    let [scene_leaf, _inspector_leaf] = dock.main_surface_mut().split_right(
        NodeIndex::root(),
        Fraction::new(0.78),
        vec![inspector],
    );
    dock.main_surface_mut()[scene_leaf].append_tab(scene);
    // Unity/Tuanjie's default layout puts Game beside Scene in the same tab
    // group and shows Game first. `append_tab` makes the tab it adds active, so
    // appending Game after Scene is exactly that default.
    dock.main_surface_mut()[scene_leaf].append_tab(game);
    let [top, _bottom] = dock.main_surface_mut().split_bottom(
        scene_leaf,
        Fraction::new(0.7),
        vec![project, console, profiler],
    );
    dock.main_surface_mut()
        .split_left(top, Fraction::new(0.22), vec![hierarchy]);
    dock
}

/// Reconcile the dock with the open panel instances: a panel the saved layout
/// does not mention (one added by a newer build, or a saved tab that was lost
/// with the panel) is appended to the current leaf instead of disappearing.
fn reconcile_dock(dock: &mut DockState<PanelInstanceId>, host: &PanelHost) {
    let tabs = dock.tabs();
    for id in host.ids() {
        if !tabs.contains(&id) {
            dock.append_tab(id);
        }
    }
}

/// The fallback when a saved layout cannot be rebuilt: the default open set and
/// the default arrangement. The next layout change rewrites the file.
fn default_layout(
    state: &mut EditorState,
    host: &mut PanelHost,
    ctx: &egui::Context,
) -> DockState<PanelInstanceId> {
    state.layout = LayoutState::default();
    for kind in BOOT_PANELS {
        state.layout.open(kind);
    }
    host.sync(&state.layout, ctx);
    default_dock(host)
}

pub struct EditorApp {
    state: EditorState,
    host: PanelHost,
    dock: DockState<PanelInstanceId>,
    host_view: AppHost,
    tool_bar: ToolBar,
    /// The Play / Pause / Next Frame row right below the menu bar.
    play_tool_bar: PlayToolBar,
    /// Host side of the Game view: the render pass and its egui texture.
    game_view: GameViewHost,
    /// The `state.game.step_requests` value the virtual clock has already been
    /// told about; a larger value means the user asked for a new step frame.
    applied_step_requests: u64,
    /// The `state.game.reset_requests` value whose scene reset has already run.
    applied_reset_requests: u64,
    /// Host work returned by the last reduce. Executed in the next frame's host
    /// phase, after the panel host has synced its instances.
    pending_effects: Vec<Effect>,
    /// The project records on disk changed since the runtime catalog was last
    /// built. Consumed at the start of the next UI pass, after file effects
    /// have completed, by rebuilding the shared [`ProjectAssets`] catalog.
    catalog_dirty: bool,
    /// Actions waiting to be applied to the state tree at the next frame's host
    /// phase (`begin_frame`). The reducer is the only writer, so host work
    /// (scan results, watcher rescans, file-operation completions) enters
    /// through here like any other action.
    inbox: VecDeque<Action>,
    /// Host side of the project slice: scanning, watching and file operations.
    /// It owns the file system so the state tree does not have to.
    project: ProjectService,
    /// Host side of the Asset Libraries slice: binding-file IO, local-folder
    /// scans and the folder picker. Just metadata; no imported asset lives here.
    asset_libraries: AssetLibrariesService,
    /// Host side of the external-launchers slice: the user-level settings file,
    /// installed-application sniffing, the native picker and launch dispatch
    /// (M5a). It owns the machine's programs, not the project's files.
    external_launchers: ExternalLaunchersService,
    /// Debounced writer for `Library/editor_layout.toml` (M4). The dock tree is
    /// host state and mutates itself while drawing, so the app observes it per
    /// frame instead of routing persistence through an effect (M4 L4).
    layout: LayoutPersist,
    /// The Preferences page snapshot: one self-drawing page per live skin (open
    /// panels, then shared styles), kept while the Preferences editor is open
    /// and empty otherwise.
    ///
    /// A page holds a typed copy of its owner's style. Copies are taken when the
    /// page list changes (Preferences opens, a panel opens or closes, a title
    /// changes) and when an effect replaces or resets an owner; a steady frame
    /// copies nothing. The panel takes its own copy of the page it shows.
    pages: Vec<PageSkin>,
    /// Appearance owned by the editor shell (toolbar, color picker). Loaded
    /// once at boot, edited live from the Preferences panel's shared pages.
    shared_styles: SharedStyles,
    /// The editor window, attached by the host layer once the engine's loop has
    /// created it. Host work that needs the native view (the Project panel's
    /// drag-out starts an OS drag session on it) reads it from here; the loop
    /// still owns the window.
    window: Option<Arc<Window>>,
    /// Set by host work that took a pointer gesture away from egui: a native
    /// drag session consumed the mouse-up, so egui never saw the release. The
    /// layer clears this and injects the release it missed (see
    /// `EditorLayer::render`), keeping the pointer from staying down.
    pointer_release: bool,
}

impl EditorApp {
    /// Builds the app on an existing egui context.
    ///
    /// The context comes from the engine's egui layer
    /// (`kairos_editor_egui::EguiLayer`), which owns it, installs the image
    /// loaders and wires the repaint callback. The engine belongs to the loop
    /// and is not passed here; it arrives with every UI pass.
    pub fn new(egui_ctx: &egui::Context) -> Self {
        Self::with_root(egui_ctx, std::env::current_dir().unwrap_or_default())
    }

    /// The editor for an explicit project root.
    ///
    /// `new` passes the working directory. Tests pass a temp directory: the boot
    /// scan and the watcher are real here, and they must not read the checkout
    /// the test binary happens to run from.
    pub(crate) fn with_root(egui_ctx: &egui::Context, root: PathBuf) -> Self {
        // The editor chrome is authored dark-only: the dock's `Style`, the
        // toolbar skin and the widget defaults are all dark, but each panel picks
        // its skin from `ctx.theme()`. Left to follow the desktop, a light system
        // theme paints a white panel inside the dark window (About is where that
        // showed up). Pin the theme before `PanelHost::sync` runs `Panel::init`,
        // which is where every component reads it. The per-component light skins
        // stay in their RON files, dormant until the dock gains one too.
        egui_ctx.set_theme(egui::Theme::Dark);

        // Shared styles are editor chrome, not panel instances: one load at
        // boot, before the first frame. `preload` installs what they point at —
        // the font list, the toolbar logo, the eyedropper icon — so the fonts no
        // longer need a boot call of their own. A missing file is seeded in
        // place, so the editor works on a fresh checkout without a build step.
        let shared_styles = SharedStyles::load(&StyleCatalog::builtin(), egui_ctx.theme());
        shared_styles.preload(egui_ctx);

        // The swatch book is a context-wide widget resource: the store only
        // records the project-relative path, and the first picker that opens
        // loads it. Installing it here keeps the path out of the widget and out
        // of the working directory.
        kairos_editor_widgets::color_picker::install_swatches(
            egui_ctx,
            root.join("Library/ColorSwatches.ron"),
        );

        // The layout file is read before the host is built, so the open set can
        // decide which panel instances to create; the dock itself is rebuilt
        // after `sync`, when the live instance ids exist.
        let mut host = PanelHost::new(panels::catalog(), PanelContext::new(editor_info()));
        let known: Vec<PanelId> = host.kinds().collect();
        let restored = match layout::load(&root) {
            Some(file) => match file.restore(&known) {
                Ok(restored) => Some(restored),
                Err(error) => {
                    kairos_log::warn!(
                        target: "kairos_editor",
                        "editor layout: {}: {error}; using the default layout",
                        layout::layout_path(&root).display()
                    );
                    None
                }
            },
            None => None,
        };
        let mut state = boot_state(
            root.clone(),
            restored.as_ref().map(|restored| restored.open()),
            restored.as_ref().map(|restored| restored.tree_split()),
        );
        host.sync(&state.layout, egui_ctx);
        let mut dock = match restored.as_ref() {
            Some(restored) => match restored.dock(&host) {
                Some(dock) => dock,
                None => {
                    kairos_log::warn!(
                        target: "kairos_editor",
                        "editor layout: a saved panel has no live instance; using the default layout"
                    );
                    default_layout(&mut state, &mut host, egui_ctx)
                }
            },
            None => default_dock(&host),
        };
        reconcile_dock(&mut dock, &host);
        state.layout.set_focus(dock.focused_tab());
        // Baseline = what is actually on screen now: a missing or invalid file
        // must not make the first frame rewrite a default file.
        let baseline = LayoutFile::capture(&dock, state.project.view.tree_split);
        let layout = LayoutPersist::new(layout::layout_path(&root), baseline);

        let host_view = AppHost::new();
        let tool_bar = ToolBar::new();

        // The project's host side, booted after the shared styles: seeding a
        // missing style file writes into the project, and the watcher must not
        // be running yet to report that as an external change. The two actions
        // it returns are the order the slice requires — the policy first, then
        // the first scan — so they enter the inbox as a pair.
        let (project, boot_actions) = ProjectService::boot(root);

        // The external launchers boot after the project: the project's actions
        // install the scan policy and ask for the first walk, while the
        // launchers read the machine-level settings file (outside the project
        // root) and then ask for a sniff. Both pairs enter the inbox in that
        // order, so the reducer owns the project policy before anything asks
        // for a walk and the launcher policy before any file can be opened.
        //
        // Unit tests must not read the developer's real user-level settings file
        // or start a sniffing thread (the path is outside the test's temp
        // project root), so they boot the in-memory service instead; its `Loaded`
        // carries the default settings an empty file gives.
        #[cfg(not(test))]
        let (external_launchers, launcher_actions) =
            ExternalLaunchersService::boot(&state.project.file_types);
        #[cfg(test)]
        let (external_launchers, launcher_actions) =
            ExternalLaunchersService::inline_boot(&state.project.file_types);
        let (asset_libraries, library_actions) =
            AssetLibrariesService::boot(state.project.root.clone());
        let mut inbox: VecDeque<Action> = boot_actions.into_iter().collect();
        inbox.extend(launcher_actions);
        inbox.extend(library_actions);
        // Check once after boot: a source whose import record and local
        // documents disagree asks the user through the source-sync dialog. A
        // missing store is a no-op.
        inbox.push_back(Action::SourceSync(SourceSyncAction::CheckRequested));

        // Reaches stderr, the run log and the console sink attached above.
        kairos_log::info!(target: "kairos_editor", "editor booted");

        Self {
            state,
            host,
            dock,
            host_view,
            tool_bar,
            play_tool_bar: PlayToolBar::new(),
            game_view: GameViewHost::new(),
            applied_step_requests: 0,
            applied_reset_requests: 0,
            pending_effects: Vec::new(),
            catalog_dirty: false,
            inbox,
            project,
            asset_libraries,
            external_launchers,
            layout,
            pages: Vec::new(),
            shared_styles,
            window: None,
            pointer_release: false,
        }
    }

    /// The host layer attaches the window once the engine's loop has created
    /// it. The app never creates or owns the window; it only borrows the handle
    /// for host work that needs the native view.
    pub(crate) fn attach_window(&mut self, window: Arc<Window>) {
        self.window = Some(window);
    }

    /// Whether the last host phase needs the layer to synthesize the pointer
    /// release egui missed (a native drag consumed the mouse-up). The call
    /// clears the request.
    pub(crate) fn take_pointer_release(&mut self) -> bool {
        std::mem::replace(&mut self.pointer_release, false)
    }

    /// Start one engine frame: settle host work, then make the live instances
    /// match the layout, before the UI pass draws.
    ///
    /// Called exactly once per engine frame by the host layer
    /// (`EditorLayer::render`), *outside* `Context::run_ui`: egui may run a UI
    /// pass more than once (a layout can request a discard), and host work must
    /// not depend on how many passes a frame happens to run. The frame boundary
    /// is the engine's, not egui's.
    ///
    /// The phase order is fixed:
    ///
    /// 1. host events that completed since the last frame (scan results, the
    ///    watcher, file operations) enter the inbox;
    /// 2. the inbox is applied through the reducer — the one entry point, shared
    ///    with the UI's own actions;
    /// 3. live instances and dock tabs are reconciled with `LayoutState`;
    /// 4. the effects the reducer queued are executed, after the instances
    ///    exist (a placement effect needs its panel to exist first).
    ///
    /// Actions an effect produces are *completions*. They are queued for the
    /// **next** frame's host phase instead of re-entering the reducer here, so an
    /// action/effect pair cannot cycle within a frame and the host phase needs no
    /// settle budget. The cost is one frame of latency for a completion the host
    /// produced synchronously; a completion delivered through `poll` (a scan
    /// thread finishing) is applied in the first frame that polls it.
    pub(crate) fn begin_frame(&mut self, ctx: &egui::Context) {
        kairos_profile::scope!(Category::Editor, "Kairos.Editor.BeginFrame");
        let now = Instant::now();

        // 1. Host work that completed since the last frame. It joins the
        // completions an effect produced last frame: both are actions waiting
        // for the reducer. A watcher report also names the project paths whose
        // previews may have changed; only those are invalidated, and they stay
        // painted until their background decode lands.
        let project_poll = self.project.poll(now);
        let mut events = project_poll.actions;
        let changed_paths = project_poll.changed_paths;
        events.extend(self.external_launchers.poll(now));
        events.extend(self.asset_libraries.poll());
        let external_change = events.iter().any(|action| {
            matches!(
                action,
                Action::Project(ProjectAction::ScanRequested {
                    reason: ScanReason::ExternalChange,
                    ..
                })
            )
        });
        self.inbox.extend(events);
        // An external change may have touched a source file. Re-check for
        // conflicts — this only prompts; a clean source change still waits for
        // the explicit "Sync Sources" action.
        if external_change {
            self.inbox
                .push_back(Action::SourceSync(SourceSyncAction::CheckRequested));
        }

        // 2. Apply everything queued; the reducer returns this frame's effects.
        let batch: Vec<Action> = self.inbox.drain(..).collect();
        if batch.iter().any(may_change_project_records) {
            self.catalog_dirty = true;
        }
        // A successful file operation reports where its entries went before
        // the follow-up scan replaces the tree. Carry the cached previews over
        // first so neither the old row (still drawn this frame) nor the new row
        // has to fall back to its type icon. The watcher's later report for the
        // same paths then refreshes the new path in the background.
        let root = self.state.project.root.to_string_lossy().into_owned();
        for action in &batch {
            if let Action::Project(ProjectAction::FsCompleted {
                result: Ok(outcome),
                ..
            }) = action
            {
                self.host_view
                    .thumbnails
                    .rename(&root, outcome.moved_pairs());
            }
        }
        if !changed_paths.is_empty() {
            self.host_view.thumbnails.invalidate(&root, &changed_paths);
        }
        let scanned = batch
            .iter()
            .any(|action| matches!(action, Action::Project(ProjectAction::Scanned { .. })));
        let imported = batch.iter().any(|action| {
            matches!(
                action,
                Action::AssetLibraries(AssetLibrariesAction::ImportCompleted { result: Ok(_), .. })
            )
        });
        let imported_focus = batch.iter().find_map(|action| match action {
            Action::AssetLibraries(AssetLibrariesAction::ImportCompleted {
                result: Ok(outcome),
                ..
            }) => outcome
                .locations
                .first()
                .and_then(|location| RelPath::parse(&location.path).ok()),
            _ => None,
        });
        // A refreshed icon may have different pixels at the same path.
        // Evict it once at scan completion, never while drawing either pane.
        for action in &batch {
            if let Action::AssetLibraries(
                AssetLibrariesAction::Scanned {
                    result: Ok(snapshot),
                    ..
                }
                | AssetLibrariesAction::AddLocalCompleted { snapshot, .. }
                | AssetLibrariesAction::CreateLocalLibraryCompleted { snapshot, .. },
            ) = action
                && let Some(path) = snapshot.resolved_icon.as_deref().and_then(|p| p.to_str())
            {
                ctx.forget_image(&kairos_editor_widgets::ui_image::file_uri(path));
            }
        }
        let records_changed = batch.iter().any(library_records_changed);
        self.apply_actions(batch);
        if imported || records_changed {
            self.inbox
                .push_back(Action::Project(ProjectAction::RecordsChanged(Vec::new())));
            // The project watcher may also report these files, but the import
            // completion explicitly asks for a rescan so the new rows and the
            // refreshed asset catalog appear without waiting for the debounce.
            self.inbox
                .push_back(Action::Project(ProjectAction::ScanRequested {
                    reason: ScanReason::ExternalChange,
                    focus: imported_focus,
                }));
        }
        if scanned && !self.state.project.scan.running {
            // The tree now names only paths that exist: release the old-path
            // aliases a completed rename kept alive for the preceding frames.
            // A stale scan (superseded by a newer request in the same batch)
            // leaves the tree unchanged, so only prune when no scan is running.
            self.host_view.thumbnails.prune_missing();
        }

        // 3. Instances and tabs must match the layout before effects run: a
        // placement effect for a panel whose instance does not exist yet would
        // otherwise find nothing to focus.
        self.sync_instances(ctx);

        // 4. Run this frame's effects. Their completions wait for the next
        // frame; see the doc comment above.
        let produced = self.execute_pending_effects(ctx, now);
        self.inbox.extend(produced);

        // The Preferences editor draws one page per live skin, each holding a
        // typed copy of the owner's style. The snapshot is kept, not rebuilt: a
        // frame copies a style only when the page list changed or an effect
        // replaced an owner (which the executor already refreshed). After the
        // effects, so a value written in this frame is already visible.
        self.refresh_pages();

        // The dock mutates itself while drawing (tab drags, splits, floating
        // window moves) without producing actions, so layout persistence
        // observes the host's own state here: a changed snapshot restarts the
        // debounce, and an unchanged frame costs one comparison.
        if self.layout.enabled() {
            let snapshot = LayoutFile::capture(&self.dock, self.state.project.view.tree_split);
            self.layout.observe(snapshot, now);
            self.layout.poll(now);
        }

        debug_assert!(
            self.host.ids().all(|id| self.dock.contains_tab(id)),
            "a live panel instance has no dock tab; opening a panel must return a layout effect"
        );
    }

    /// Bring the Preferences page snapshot in step with the live page set.
    ///
    /// One metadata entry per page costs no style copy, so this is cheap enough
    /// to run every frame: a steady frame compares and returns. The snapshot is
    /// rebuilt only when the list changed (Preferences opened, a panel opened or
    /// closed, a page heading changed), which is also the only time every style
    /// is copied. An owner replaced or reset by an effect is refreshed page by
    /// page in [`EffectExecutor`], so a page switch never reads a stale value.
    ///
    /// Empty while Preferences is closed: the pages exist for that panel only.
    fn refresh_pages(&mut self) {
        if !self.state.layout.is_open(panels::PREFERENCES) {
            self.pages.clear();
            return;
        }

        let mut metas = self.host.page_metas(&self.state, &self.shared_styles);
        metas.extend(self.shared_styles.page_metas());
        let unchanged = self.pages.len() == metas.len()
            && self.pages.iter().zip(&metas).all(|(page, meta)| {
                page.id == meta.id && page.title == meta.title && page.file == meta.file
            });
        if unchanged {
            return;
        }

        let mut pages = self.host.pages(&self.state, &self.shared_styles);
        pages.extend(self.shared_styles.pages());
        self.pages = pages;
    }

    /// Make the live panel instances and the dock tabs match `LayoutState`.
    ///
    /// Both are derived data: the state tree holds the intent, this is the
    /// reconciliation. It is cheap and idempotent, so the host phase can call it
    /// every frame and the dock cannot drift from the layout.
    fn sync_instances(&mut self, ctx: &egui::Context) {
        self.host.sync(&self.state.layout, ctx);

        let ids: Vec<PanelInstanceId> = self.host.ids().collect();
        for stale in self.dock.tabs().into_iter().filter(|id| !ids.contains(id)) {
            self.dock.remove_tab_by_id(stale);
        }
    }

    /// Run the effects queued by the reducer and return the actions they
    /// produced.
    ///
    /// Effects are the only source of new dock tabs: every action that opens a
    /// panel returns a placement effect (see `LayoutAction::reduce`). This
    /// replaces the old "append every live instance missing a tab" fallback,
    /// which silently invented a placement in the focused leaf.
    ///
    /// The returned actions are the host's answers (scan completions; later,
    /// file-operation results). The host phase queues them for the *next*
    /// frame's `begin_frame`, never re-entering the reducer in the frame that
    /// ran the effect: a completion is a new frame's input, which is what keeps
    /// action and effect from cycling.
    fn execute_pending_effects(&mut self, ctx: &egui::Context, now: Instant) -> Vec<Action> {
        let effects = std::mem::take(&mut self.pending_effects);
        if effects.is_empty() {
            return Vec::new();
        }
        let mut produced = Vec::new();
        {
            let Self {
                host,
                dock,
                shared_styles,
                project,
                asset_libraries,
                external_launchers,
                pages,
                window,
                pointer_release,
                ..
            } = self;
            let mut executor = EffectExecutor::new(
                host,
                dock,
                shared_styles,
                project,
                asset_libraries,
                external_launchers,
                pages,
                window.as_deref(),
                pointer_release,
                now,
            );
            for effect in effects {
                produced.extend(executor.apply(effect, ctx));
            }
        }
        produced
    }

    /// Apply one batch of actions to the state tree — the only write path.
    ///
    /// Logs the intent (except for gestures that fire every frame), calls the
    /// reducer and queues the effects it returns for the host phase.
    fn apply_actions(&mut self, actions: Vec<Action>) {
        for action in actions {
            if !is_quiet(&action) {
                kairos_log::info!(target: "kairos_editor", "{}", describe(&action));
            }
            let effects = reduce(&mut self.state, action);
            self.pending_effects.extend(effects);
        }
    }

    /// dispatch the actions collected during the UI pass, then let the host-side resources record what happened.
    ///
    /// Called only for a committed pass (`!Context::will_discard()`): egui may
    /// run the UI pass twice, and a discarded pass must not apply its actions.
    fn pump(&mut self, mut out: UiOut) {
        kairos_profile::scope!(Category::Editor, "Kairos.Editor.Pump");
        self.apply_actions(out.take());
    }

    /// The engine loop is shutting down (`Layer::on_exit`): write the pending
    /// layout and external-launcher settings, so a change made in the last
    /// debounce window is not lost.
    pub(crate) fn on_exit(&mut self) {
        self.layout.flush(Instant::now());
        self.external_launchers.flush();
    }
}

/// Human-readable form of an action, for the editor log (`kairos_log`).
fn describe(action: &Action) -> String {
    match action {
        Action::Inspector(action) => format!("inspector {action:?}"),
        Action::Layout(action) => match action {
            LayoutAction::NewInspector => "new inspector".into(),
            LayoutAction::CloseInstance { id } => format!("close {id:?}"),
            LayoutAction::FocusInstance { id } => format!("focus {id:?}"),
            LayoutAction::TogglePanel { panel } => format!("toggle panel: {panel}"),
            LayoutAction::ShowPanel { panel } => format!("show panel: {panel}"),
            LayoutAction::ClosePanel { panel } => format!("close panel: {panel}"),
            LayoutAction::FocusPanel { panel } => format!("focus panel: {panel}"),
        },
        Action::App(action) => match action {
            AppAction::QuitRequested => "quit editor".to_owned(),
        },
        Action::Project(action) => match action {
            ProjectAction::PolicyLoaded { policy } => format!(
                "project policy: {} system dirs, {} ignore rules",
                policy.system_dirs.len(),
                policy.ignore.len()
            ),
            ProjectAction::ScanRequested { reason, focus } => {
                let focus = focus
                    .as_ref()
                    .map(|path| format!(" -> {path}"))
                    .unwrap_or_default();
                format!("project scan requested ({reason:?}){focus}")
            }
            ProjectAction::RecordsChanged(paths) => format!("changed files {}", paths.len()),
            ProjectAction::RecordsLoaded { generation, .. } => {
                format!("indexed project {generation}")
            }
            ProjectAction::Scanned {
                generation,
                entries,
                truncated,
                elapsed_ms,
                library_nodes,
                errors,
            } => {
                let truncated = if *truncated { " (truncated)" } else { "" };
                let errors = if errors.is_empty() {
                    String::new()
                } else {
                    format!(", {} unreadable", errors.len())
                };
                format!(
                    "project scan #{generation}: {} nodes (library {library_nodes}) in {elapsed_ms} ms{truncated}{errors}",
                    entries.len()
                )
            }
            ProjectAction::Select { paths, mode } => match (mode, paths.len()) {
                (_, 0) => "project select: none".to_owned(),
                (SelectMode::Range, 2) => {
                    format!("project select range: {} .. {}", paths[0], paths[1])
                }
                (SelectMode::Toggle, count) => format!("project toggle selection: {count} paths"),
                (_, 1) => format!("project select: {}", paths[0]),
                (_, count) => format!("project select: {count} paths"),
            },
            ProjectAction::SelectContent { paths, mode } => match (mode, paths.len()) {
                (_, 0) => "project content select: none".to_owned(),
                (SelectMode::Toggle, count) => {
                    format!("project content toggle selection: {count} paths")
                }
                (_, 1) => format!("project content select: {}", paths[0]),
                (_, count) => format!("project content select: {count} paths"),
            },
            ProjectAction::Locate { path } => format!("project locate: {path}"),
            ProjectAction::ToggleFolder { path } => format!("project toggle folder: {path}"),
            ProjectAction::Navigate { path } => format!("project navigate: {path}"),
            ProjectAction::OpenRequested { path } => format!("project open: {path}"),
            ProjectAction::OpenWithRequested { path, target } => {
                format!("project open with {target:?}: {path}")
            }
            ProjectAction::OpenWithBrowseRequested { path } => {
                format!("project open with picker: {path}")
            }
            ProjectAction::SetShowHidden(show_hidden) => {
                format!("project show hidden: {show_hidden}")
            }
            ProjectAction::SetIncludeLibraries(include_libraries) => {
                format!("project include asset libraries: {include_libraries}")
            }
            ProjectAction::TagFilesChanged { files } => {
                format!("project tag metadata changed: {} files", files.len())
            }
            ProjectAction::SetTagRequested { paths, tag, attach } => format!(
                "project tag {} `{tag}` on {} files",
                if *attach { "attach" } else { "detach" },
                paths.len()
            ),
            ProjectAction::TagsLoaded {
                generation,
                files,
                errors,
            } => format!(
                "project tag index #{generation}: {} files, {} errors",
                files.len(),
                errors.len()
            ),
            ProjectAction::TagWriteCompleted {
                generation,
                updates,
                error,
            } => format!(
                "project tag write #{generation}: {} files{}",
                updates.len(),
                error
                    .as_ref()
                    .map(|error| format!(", failed: {error}"))
                    .unwrap_or_default()
            ),
            ProjectAction::CollapseAll => "project collapse all".to_owned(),
            ProjectAction::SetTreeSplit(tree_split) => format!("project tree split: {tree_split}"),
            ProjectAction::SetContentIconSize(size) => format!("project content icon size: {size}"),
            ProjectAction::Failed { message } => format!("project failed: {message}"),
            ProjectAction::CreateRequested { parent, name, kind } => {
                format!("project create {kind:?}: {parent}/{name}")
            }
            ProjectAction::RenameRequested { path, name } => {
                format!("project rename: {path} -> {name}")
            }
            ProjectAction::MoveRequested { paths, target } => {
                format!("project move: {} entries -> {target}", paths.len())
            }
            ProjectAction::DeleteRequested { paths } => {
                format!("project delete: {} entries", paths.len())
            }
            ProjectAction::FsCompleted { op, result } => match result {
                Ok(outcome) => format!("project {op} done: {outcome:?}"),
                Err(error) => format!("project {op} failed: {error}"),
            },
            ProjectAction::RevealRequested { path } => format!("project reveal: {path}"),
            ProjectAction::DragOutRequested { paths, .. } => {
                format!("project drag out: {} entries", paths.len())
            }
        },
        Action::ExternalLaunchers(action) => match action {
            ExternalLaunchersAction::Loaded { settings, missing } => format!(
                "external launchers loaded: {} overrides, {} missing programs",
                settings.overrides.len(),
                missing.len()
            ),
            ExternalLaunchersAction::Detected { apps } => {
                format!("external launchers detected: {} applications", apps.len())
            }
            ExternalLaunchersAction::DetectionFailed { message } => {
                format!("external launchers detection failed: {message}")
            }
            ExternalLaunchersAction::DetectRequested => {
                "external launchers detect requested".to_owned()
            }
            ExternalLaunchersAction::SetTarget { key, target } => {
                format!("external launchers set {}: {target:?}", key.persisted_id())
            }
            ExternalLaunchersAction::SetDefaultEditor { kind, id } => format!(
                "external launchers default editor for {kind:?}: {}",
                id.as_deref().unwrap_or("first detected")
            ),
            ExternalLaunchersAction::InstallRequested { app_id } => {
                format!("external launchers install requested: {app_id}")
            }
            ExternalLaunchersAction::InstallReleaseResolved {
                app_id,
                result: Ok(release),
                ..
            } => format!(
                "external launchers install release: {app_id} {}",
                release.version
            ),
            ExternalLaunchersAction::InstallReleaseResolved {
                app_id,
                result: Err(message),
                ..
            } => format!("external launchers release lookup failed for {app_id}: {message}"),
            ExternalLaunchersAction::InstallLocationRequested { app_id, .. } => {
                format!("external launchers choose install location for {app_id}")
            }
            ExternalLaunchersAction::InstallLocationChosen { directory, .. } => {
                format!(
                    "external launchers install location: {}",
                    directory.display()
                )
            }
            ExternalLaunchersAction::InstallStartRequested { app_id, .. } => {
                format!("external launchers install started: {app_id}")
            }
            ExternalLaunchersAction::InstallProgress {
                app_id,
                downloaded,
                total,
                ..
            } => format!(
                "external launchers install download {app_id}: {downloaded}/{}",
                total.unwrap_or(0)
            ),
            ExternalLaunchersAction::InstallStageChanged { app_id, phase, .. } => {
                format!("external launchers install {app_id}: {:?}", phase)
            }
            ExternalLaunchersAction::InstallSucceeded { app_id, .. } => {
                format!("external launchers installed: {app_id}")
            }
            ExternalLaunchersAction::InstallFailed {
                app_id, message, ..
            } => format!("external launchers install failed for {app_id}: {message}"),
            ExternalLaunchersAction::InstallRetryRequested { app_id, .. } => {
                format!("external launchers install retry: {app_id}")
            }
            ExternalLaunchersAction::InstallCancelRequested { app_id, .. } => {
                format!("external launchers install cancel: {app_id}")
            }
            ExternalLaunchersAction::InstallDismissed { .. } => {
                "external launchers install dialog dismissed".to_owned()
            }
            ExternalLaunchersAction::ClearTarget { key } => {
                format!("external launchers follow default: {}", key.persisted_id())
            }
            ExternalLaunchersAction::SetArgs { key, args } => format!(
                "external launchers set {} arguments: {} items",
                key.persisted_id(),
                args.len()
            ),
            ExternalLaunchersAction::BrowseRequested { key } => {
                format!("external launchers choose program: {}", key.persisted_id())
            }
            ExternalLaunchersAction::BrowseCompleted { key, program } => format!(
                "external launchers {} program: {}",
                key.persisted_id(),
                program.path.display()
            ),
            ExternalLaunchersAction::BrowseFailed { message } => {
                format!("external launchers picker failed: {message}")
            }
            ExternalLaunchersAction::PersistFailed { message } => {
                format!("external launchers save failed: {message}")
            }
            ExternalLaunchersAction::Validated { missing } => {
                format!(
                    "external launchers validated: {} missing programs",
                    missing.len()
                )
            }
            ExternalLaunchersAction::LaunchFailed { message } => {
                format!("external launchers launch failed: {message}")
            }
            ExternalLaunchersAction::AskResolved { target } => {
                format!("external launchers chooser resolved: {target:?}")
            }
            ExternalLaunchersAction::AskBrowseRequested => {
                "external launchers chooser: choose program".to_owned()
            }
            ExternalLaunchersAction::AskBrowseCompleted { program } => {
                format!(
                    "external launchers chooser program: {}",
                    program.path.display()
                )
            }
            ExternalLaunchersAction::OpenWithBrowseCompleted { file, program } => format!(
                "open with picker: {} -> {}",
                file.path(),
                program.path.display()
            ),
            ExternalLaunchersAction::AskCancelled => {
                "external launchers chooser cancelled".to_owned()
            }
        },
        Action::Style(action) => match action {
            StyleAction::Replace { panel, .. } => format!("replace {panel} skin"),
            StyleAction::Reset { panel } => format!("reset {panel} skin to defaults"),
            StyleAction::Commit { panel } => format!("save {panel} skin"),
        },
        Action::SharedStyle(action) => match action {
            SharedStyleAction::Replace { style, .. } => format!("replace {style} shared skin"),
            SharedStyleAction::Reset { style } => {
                format!("reset {style} shared skin to defaults")
            }
            SharedStyleAction::Commit { style } => format!("save {style} shared skin"),
        },
        Action::Game(action) => match action {
            GameAction::TogglePlay => "game toggle play".to_owned(),
            GameAction::TogglePause => "game toggle pause".to_owned(),
            GameAction::Step => "game next frame".to_owned(),
            GameAction::SetViewSize { width, height } => {
                format!("game view size: {width}x{height}")
            }
        },
        Action::AssetLibraries(action) => match action {
            AssetLibrariesAction::PendingPublishesLoaded { revisions } => {
                format!("{} pending library publishes", revisions.len())
            }
            AssetLibrariesAction::RecoverPublishRequested { library } => {
                format!("recover project origins for {library}")
            }
            AssetLibrariesAction::PublishRecoveryCompleted {
                library, result, ..
            } => format!(
                "project origins for {library} recovered = {}",
                result.is_ok()
            ),
            AssetLibrariesAction::Loaded { bindings, .. } => {
                format!("asset libraries loaded: {} binding(s)", bindings.len())
            }
            AssetLibrariesAction::Initialize(action) => {
                use kairos_editor_core::asset_libraries::InitializeAction as I;
                match action {
                    I::Choose | I::Open { .. } => "asset library initialization opened".into(),
                    I::Edit { .. } => "asset library initialization edited".into(),
                    I::Preview => "asset library initialization preview requested".into(),
                    I::Confirm => "asset library initialization confirmed".into(),
                    I::Cancel => "asset library initialization cancelled".into(),
                    I::Reviewed { request, result } => format!(
                        "asset library preview {request} succeeded={}",
                        result.is_ok()
                    ),
                    I::Completed { request, result } => format!(
                        "asset library initialization {request} succeeded={}",
                        result.is_ok()
                    ),
                }
            }
            AssetLibrariesAction::AddLocalFolderRequested => {
                "asset libraries: add local folder requested".to_owned()
            }
            AssetLibrariesAction::AddLocalCompleted { binding, .. } => {
                format!("asset library added: {}", binding.id)
            }
            AssetLibrariesAction::AddGitRepositoryRequested { url, reference } => {
                format!(
                    "asset libraries: add Git repository requested: {url}{}",
                    reference
                        .as_deref()
                        .map(|reference| format!(" @ {reference}"))
                        .unwrap_or_default()
                )
            }
            AssetLibrariesAction::AddGitCompleted { binding, .. } => {
                format!("asset library added from Git: {}", binding.id)
            }
            AssetLibrariesAction::AddGitFailed { message, .. } => {
                format!("asset libraries Git add failed: {message}")
            }
            AssetLibrariesAction::ListGitBranchesRequested { url } => {
                format!("asset libraries: list Git branches requested: {url}")
            }
            AssetLibrariesAction::GitBranchesLoaded { url, branches, .. } => {
                format!(
                    "asset libraries: listed {} branch(es) from {url}",
                    branches.len()
                )
            }
            AssetLibrariesAction::GitBranchesFailed { url, message, .. } => {
                format!("asset libraries: Git branch lookup failed for {url}: {message}")
            }
            AssetLibrariesAction::CreateLocalLibraryRequested { name } => {
                format!("asset libraries: create local library requested: {name}")
            }
            AssetLibrariesAction::CreateLocalLibraryCompleted { binding, .. } => {
                format!("asset library created: {}", binding.id)
            }
            AssetLibrariesAction::Failed { message } => {
                format!("asset libraries failed: {message}")
            }
            AssetLibrariesAction::RefreshRequested { library } => {
                format!("asset library refresh requested: {library}")
            }
            AssetLibrariesAction::RepairIndexRequested { library } => {
                format!("asset library index repair requested: {library}")
            }
            AssetLibrariesAction::Scanned { library, .. } => {
                format!("asset library scanned: {library}")
            }
            AssetLibrariesAction::RemoveRequested { library } => {
                format!("asset library remove requested: {library}")
            }
            AssetLibrariesAction::RemovalCompleted {
                library, result, ..
            } => match result {
                Ok(()) => format!("asset library removed: {library}"),
                Err(message) => format!("asset library removal failed: {message}"),
            },
            AssetLibrariesAction::CreateEntryRequested { library, .. } => {
                format!("asset library create entry requested: {library}")
            }
            AssetLibrariesAction::RenameEntryRequested { library, .. } => {
                format!("asset library rename entry requested: {library}")
            }
            AssetLibrariesAction::DeleteEntriesRequested { library, .. } => {
                format!("asset library delete entries requested: {library}")
            }
            AssetLibrariesAction::SetTagRequested {
                library,
                tag,
                attach,
                ..
            } => format!(
                "asset library tag {} `{tag}` requested: {library}",
                if *attach { "attach" } else { "detach" }
            ),
            AssetLibrariesAction::OpenRequested { library, path } => {
                format!("asset library open requested: {library}: {path}")
            }
            AssetLibrariesAction::OpenWithRequested {
                library,
                path,
                target,
            } => format!("asset library open with {target:?}: {library}: {path}"),
            AssetLibrariesAction::OpenWithBrowseRequested { library, path } => {
                format!("asset library open with picker: {library}: {path}")
            }
            AssetLibrariesAction::RevealRequested { library, path } => {
                format!("asset library reveal requested: {library}: {path}")
            }
            AssetLibrariesAction::MoveEntriesRequested {
                library,
                paths,
                target,
            } => format!(
                "asset library move requested: {} entries -> {library}: {target}",
                paths.len()
            ),
            AssetLibrariesAction::DragOutRequested { library, paths, .. } => format!(
                "asset library drag out: {} entries from {library}",
                paths.len()
            ),
            AssetLibrariesAction::FileOperationFailed {
                library, message, ..
            } => format!("asset library file operation failed: {library}: {message}"),
            AssetLibrariesAction::ImportDialogRequested { library, guids, .. } => format!(
                "asset library import dialog: {library} ({} selected)",
                guids.len()
            ),
            AssetLibrariesAction::ReimportRequested { entry } => {
                format!("asset library re-import requested for {entry}")
            }
            AssetLibrariesAction::ImportChoiceRequested { entry, choice } => {
                format!("asset library import choice for {entry}: {choice:?}")
            }
            AssetLibrariesAction::ImportFolderRequested => {
                "asset library import destination requested".into()
            }
            AssetLibrariesAction::ImportReplanRequested {
                guids,
                include_source_families,
            } => format!(
                "asset library import preview requested: {} selected (source families: {include_source_families})",
                guids.len()
            ),
            AssetLibrariesAction::ImportCancelRequested => {
                "asset library import cancelled".to_owned()
            }
            AssetLibrariesAction::ImportConfirmRequested => {
                "asset library import confirmed".to_owned()
            }
            AssetLibrariesAction::ImportDestinationChosen { request, result } => match result {
                Ok(Some(destination)) => {
                    format!("asset library import {request}: destination {destination}")
                }
                Ok(None) => format!("asset library import {request}: destination picker cancelled"),
                Err(message) => {
                    format!("asset library import {request}: destination failed: {message}")
                }
            },
            AssetLibrariesAction::ImportLocationsLoaded { imports } => format!(
                "asset library imported locations loaded: {} row(s)",
                imports.len()
            ),
            AssetLibrariesAction::ImportPlanLoaded { request, result } => match result {
                Ok(plan) => format!(
                    "asset library import plan {request}: {} entries, {} files, {} blockers",
                    plan.entries.len(),
                    plan.files.len(),
                    plan.blockers.len()
                ),
                Err(message) => format!("asset library import plan {request} failed: {message}"),
            },
            AssetLibrariesAction::ImportProgress {
                completed, total, ..
            } => format!("asset library import progress: {completed} / {total} files"),
            AssetLibrariesAction::ImportCompleted { request, result } => match result {
                Ok(outcome) => format!(
                    "asset library import {request} completed: {} entries, {} files",
                    outcome.copied_entries, outcome.copied_files
                ),
                Err(_) => format!("asset library import {request} failed"),
            },
            AssetLibrariesAction::CheckAssetUpdatesRequested { library, entry } => {
                format!("asset library check {library} for {entry}")
            }
            AssetLibrariesAction::PublishSelectionRequested { library } => {
                format!("asset library publish selection to {library}")
            }
            AssetLibrariesAction::CheckForUpdatesRequested { library } => {
                format!("asset library check for updates: {library}")
            }
            AssetLibrariesAction::UpdatePlanLoaded { request, result } => match result {
                Ok(plan) => format!(
                    "asset library update plan {request}: {} entries, {} blockers",
                    plan.entries.len(),
                    plan.blockers.len()
                ),
                Err(message) => format!("asset library update plan {request} failed: {message}"),
            },
            AssetLibrariesAction::UpdateChoiceChanged { entry, choice } => {
                format!("asset library update choice: {entry} -> {choice:?}")
            }
            AssetLibrariesAction::UpdateApplyRequested => {
                "asset library update apply requested".to_owned()
            }
            AssetLibrariesAction::UpdateCancelRequested => {
                "asset library update dialog cancelled".to_owned()
            }
            AssetLibrariesAction::UpdateCompleted { request, result } => match result {
                Ok(outcome) => format!(
                    "asset library update {request} completed: {} taken, {} advanced, {} cleared",
                    outcome.taken, outcome.advanced, outcome.cleared_origins
                ),
                Err(_) => format!("asset library update {request} failed"),
            },
            AssetLibrariesAction::PublishDialogRequested { paths } => format!(
                "asset library publish dialog: {} selected path(s)",
                paths.len()
            ),
            AssetLibrariesAction::PublishTargetChanged { library } => {
                format!("asset library publish target: {library}")
            }
            AssetLibrariesAction::PublishDestinationChanged { destination } => {
                format!("asset library publish destination: {destination:?}")
            }
            AssetLibrariesAction::PublishMessageChanged { message } => {
                format!("asset library publish message: {message:?}")
            }
            AssetLibrariesAction::PublishPreviewRequested => {
                "asset library publish preview requested".to_owned()
            }
            AssetLibrariesAction::PublishConfirmRequested => {
                "asset library publish confirmed".to_owned()
            }
            AssetLibrariesAction::PublishCancelRequested => {
                "asset library publish dialog cancelled".to_owned()
            }
            AssetLibrariesAction::PublishPlanLoaded { request, result } => match result {
                Ok(plan) => format!(
                    "asset library publish plan {request}: {} entries, {} files, {} blockers",
                    plan.entries.len(),
                    plan.files.len(),
                    plan.blockers.len()
                ),
                Err(message) => format!("asset library publish plan {request} failed: {message}"),
            },
            AssetLibrariesAction::PublishCompleted { request, result } => match result {
                Ok(outcome) => format!(
                    "asset library publish {request} completed: {} added, {} updated",
                    outcome.added, outcome.updated
                ),
                Err(kairos_editor_core::PublishFailure::Pushed { snapshot, .. }) => format!(
                    "asset library publish {request} pushed {}, local recovery pending",
                    snapshot.revision.as_str()
                ),
                Err(_) => format!("asset library publish {request} failed"),
            },
        },
        Action::SourceSync(action) => match action {
            SourceSyncAction::CheckRequested => "source sync check".to_owned(),
            SourceSyncAction::ReimportRequested => "source sync reimport".to_owned(),
            SourceSyncAction::ExportRequested => "source sync export".to_owned(),
            SourceSyncAction::Prompt(dialog) => format!("source sync prompt: {}", dialog.source),
            SourceSyncAction::Decided { source, .. } => {
                format!("source sync decision: {source}")
            }
            SourceSyncAction::Dismissed => "source sync dismissed".to_owned(),
            SourceSyncAction::Failed(message) => format!("source sync failed: {message}"),
        },
    }
}

/// A publish to another library may leave every project origin untouched.
fn library_records_changed(action: &Action) -> bool {
    match action {
        Action::AssetLibraries(AssetLibrariesAction::PublishRecoveryCompleted {
            result: Ok(_),
            ..
        }) => true,
        Action::AssetLibraries(AssetLibrariesAction::UpdateCompleted {
            result: Ok(outcome),
            ..
        }) => outcome.project_changed,
        Action::AssetLibraries(AssetLibrariesAction::PublishCompleted {
            result: Ok(outcome),
            ..
        }) => outcome.project_changed,
        _ => false,
    }
}

/// Whether handling this action may have changed files that carry project
/// records (or completed a filesystem operation that did).
///
/// The catalog is rebuilt before the next UI pass, never inside this predicate:
/// file effects run after the reducer, so the refresh must happen after them.
fn may_change_project_records(action: &Action) -> bool {
    library_records_changed(action)
        || matches!(
            action,
            Action::Project(ProjectAction::FsCompleted { result: Ok(_), .. })
                | Action::Project(ProjectAction::Scanned { .. })
                | Action::AssetLibraries(AssetLibrariesAction::ImportCompleted {
                    result: Ok(_),
                    ..
                })
                | Action::SourceSync(
                    SourceSyncAction::ReimportRequested
                        | SourceSyncAction::ExportRequested
                        | SourceSyncAction::Decided { .. }
                )
        )
}

/// Whether an action is too frequent to log.
///
/// A skin drag emits one `Replace` per frame; logging every frame of a gesture
/// would flood the console the way the legacy window did with its per-frame
/// style messages. The commit (the write) is logged; the value itself is
/// visible in the field.
///
/// An explicit function rather than a `matches!` inside the pump: adding the
/// next high-frequency action means editing this list, with a reason, instead of
/// scattering exceptions through the dispatch path.
fn is_quiet(action: &Action) -> bool {
    matches!(
        action,
        Action::Style(StyleAction::Replace { .. })
            | Action::SharedStyle(SharedStyleAction::Replace { .. })
            | Action::AssetLibraries(AssetLibrariesAction::ImportProgress { .. })
            | Action::AssetLibraries(AssetLibrariesAction::PublishDestinationChanged { .. })
            | Action::AssetLibraries(AssetLibrariesAction::PublishMessageChanged { .. })
            // The arguments field emits one edit action per keystroke; the write
            // it schedules is debounced, and typing noise carries no information
            // the resulting settings line does not.
            | Action::ExternalLaunchers(ExternalLaunchersAction::SetArgs { .. })
    )
}

impl EditorApp {
    /// One UI pass, independent of the window backend (also used by smoke tests).
    ///
    /// **The frame boundary is not here.** `kairos_engine::runtime::EngineRunner`
    /// ticks the engine once per redraw, before calling the layer; the pass this
    /// function draws belongs to the frame the loop just opened. So multi-pass
    /// egui layouts need no guard: the engine never ticks twice.
    ///
    /// Host work is settled by [`EditorApp::begin_frame`] before this function
    /// runs, once per engine frame. This function only draws the current state
    /// and pumps the committed pass's actions into the reducer; a discarded pass
    /// commits nothing.
    ///
    /// `Profiler::end_frame` carries egui's discard decision — a discarded pass
    /// must not store the frame, and for a second pass the committed one wins.
    ///
    /// The app asks egui for the next repaint immediately: an editor left alone
    /// keeps producing frames at the display rate. That is also what keeps the
    /// engine's wall-clock `Time` in step with the loop — the engine samples its
    /// own delta in `First`, so it only needs the frames to keep coming, never a
    /// timestamp handed in by the host.
    pub(crate) fn ui(&mut self, engine: &mut Engine, ui: &mut egui::Ui) {
        if self.catalog_dirty {
            self.catalog_dirty = false;
            let root = self.state.project.root.clone();
            if let Err(error) = kairos_engine::project_assets::install(&mut engine.world, root) {
                kairos_log::error!(
                    target: "kairos_editor",
                    "project asset catalog is invalid after a project change: {error}"
                );
            }
        }
        let committed = {
            kairos_profile::scope!(Category::Editor, "Kairos.Editor.Frame");

            // Editor chrome is not a text document; dragging tabs must not select
            // labels in the panel bodies.
            ui.style_mut().interaction.selectable_labels = false;

            let mut out = UiOut::new();

            // Capture is host policy: keep it tied to the visible Profiler tab
            // so closing the tab cannot leave the recorder running with no
            // control surface. Frames already captured stay in the store.
            if !self.state.layout.is_open(panels::PROFILER) && engine.profiler().is_recording() {
                engine.profiler().set_recording(false);
            }

            // The bind requested by the previous frame's present has arrived by
            // now; take it before the UI pass so the Game panel paints this
            // frame's texture.
            self.game_view.poll();
            let game_view_texture = self.game_view.texture_id();

            // Built before the destructure below: it borrows the engine, not the
            // app, so the dock pass can still take `self` apart by field.
            let host_scope = HostScope {
                console: self.host_view.console.clone(),
                thumbnails: self.host_view.thumbnails.clone(),
                app_icons: self.host_view.app_icons.clone(),
                profiler: Some(engine.profiler()),
                game_view_texture,
            };

            {
                kairos_profile::scope!(Category::Editor, "Kairos.Editor.Dock");
                let Self {
                    state,
                    host,
                    dock,
                    tool_bar,
                    play_tool_bar,
                    pages,
                    shared_styles,
                    ..
                } = self;
                let frame = Frame::new(state, &host_scope, shared_styles).with_pages(pages);
                tool_bar.ui(ui, &frame, &mut out);
                // The play controls sit on their own strip directly below the
                // menu bar, above the dock and every panel body.
                play_tool_bar.ui(ui, &frame, &mut out);
                let mut viewer = host.viewer(&mut out, frame);
                Docker::new("kairos_editor_docker", dock).show(ui, &mut viewer);

                // The open-with chooser is app-level UI: a pending open can
                // come from the Project panel's double-click while the
                // External Launchers tab is closed, so no panel instance can
                // own it. It draws over the dock and pushes only actions; the
                // pump below applies them through the one reducer.
                kairos_editor_component::panels::external_launchers::ask::show(
                    ui.ctx(),
                    &frame,
                    &mut out,
                );
                // Source-asset conflicts are app-level questions too: the panel
                // may be closed, and the answer is a host operation on the
                // source file. Draw it over the dock like the open-with chooser.
                kairos_editor_component::source_sync::show(ui, &frame, &mut out);
                // The import dialog is shared by the Project panel and the
                // Asset Libraries Browser, so it is drawn once above the dock.
                kairos_editor_component::panels::asset_libraries::import_dialog::show(
                    ui, &frame, &mut out,
                );
                // Check for Updates is opened from the Asset Libraries panel;
                // Publish is opened from the Project panel. Both are shared
                // app-level dialogs and must draw even when either panel is
                // hidden, so they sit above the dock beside Import.
                kairos_editor_component::panels::asset_libraries::update_dialog::show(
                    ui, &frame, &mut out,
                );
                kairos_editor_component::panels::asset_libraries::publish_dialog::show(
                    ui, &frame, &mut out,
                );
            }

            if !ui.ctx().will_discard() {
                self.pump(out);
                // Focus is instance-keyed in `LayoutState`; the dock owns the live
                // instance ids, so the committed frame mirrors them back.
                self.state.layout.set_focus(self.dock.focused_tab());
                // Play / pause / step and the Game view size are intents in the
                // state tree; this is where the committed pass hands them to
                // the engine's clock and view resource.
                self.sync_game(engine);
            }

            !ui.ctx().will_discard()
        };

        engine.profiler().end_frame(committed);

        // Keep the host loop turning whether or not the window receives input:
        // an idle editor must still produce frames (and, when the Profiler tab
        // is recording, record). This is the whole of the frame-pacing policy
        // for now — repaint every frame, capped by vsync.
        ui.ctx().request_repaint();
    }

    /// Hand the committed frame's game intent to the engine.
    ///
    /// `Play` / `Pause` / `Stopped` decide whether the virtual clock runs:
    /// [`PlayMode::Stopped`] and [`PlayMode::Paused`] freeze it through
    /// `Time::pause`, which stops fixed-step physics and every time-driven
    /// system while rendering, asset loading and the editor keep running.
    /// [`PlayMode::Playing`] resumes it. A new `step_requests` count queues
    /// that many single-frame updates: each reports `STEP_DELTA` while still
    /// paused, then the clock freezes again.
    ///
    /// The Game panel's requested pixel size becomes the engine's
    /// `GameView.size`. A closed Game panel asks for `0 × 0`, so the host
    /// builds no Game pass at all.
    fn sync_game(&mut self, engine: &mut Engine) {
        let play = self.state.game.play;
        {
            let mut time = engine.world.resource_mut::<Time>();
            match play {
                PlayMode::Playing => {
                    if time.is_paused() {
                        time.resume();
                    }
                }
                PlayMode::Stopped | PlayMode::Paused => {
                    if !time.is_paused() {
                        time.pause();
                    }
                }
            }
        }

        let requested = self.state.game.step_requests;
        if play == PlayMode::Paused {
            while self.applied_step_requests < requested {
                engine.world.resource_mut::<Time>().request_step();
                self.applied_step_requests += 1;
            }
        } else {
            // Play overtook a step request (both acted on in one pass): the
            // running clock advances on its own, so do not leave a step armed
            // to fire the next time the simulation pauses.
            self.applied_step_requests = requested;
        }

        // Steering Play off requests a reset: the demo goes back to its
        // pre-play ball poses, velocities, emblem clock and background track.
        let requested_resets = self.state.game.reset_requests;
        while self.applied_reset_requests < requested_resets {
            KairosGame::reset(&mut engine.world);
            self.applied_reset_requests += 1;
        }

        let wanted = if self.state.layout.is_open(panels::GAME) {
            let (width, height) = self.state.game.view_size;
            ViewportSize::new(width, height)
        } else {
            ViewportSize::new(0, 0)
        };
        let mut view = engine.world.resource_mut::<GameView>();
        if view.size != wanted {
            view.size = wanted;
        }
    }

    /// Build the Game panel's render pass for this frame.
    ///
    /// The host layer calls this after the UI pass and pushes the command
    /// *before* the egui command: the pass's `BindAttachmentToEgui` node must
    /// register the Game texture before the egui pass paints it. `None` means
    /// the Game view has no renderable size.
    pub(crate) fn game_view_command(&mut self, engine: &Engine) -> Option<GraphicsCommand> {
        self.game_view.command(engine)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::*;
    use kairos_editor_component::panels::ConsoleStyle;
    use kairos_editor_component::shared_style::color_picker::ColorPickerSkin;
    use kairos_editor_component::shared_style::{COLOR_PICKER, TOOLBAR};
    use kairos_editor_component::skin::SkinId;
    use kairos_editor_component::toolbar::style::ToolBarStyle;
    use kairos_editor_core::project::ScanReason;
    use kairos_editor_core::style::Skin;
    use kairos_editor_docking::viewer::TabViewer;
    use kairos_editor_widgets::style::Style;

    /// Puffin's frame collector is process-global even though each app owns its
    /// recorder, so only one capture test may run a UI pass while recording.
    static UI_LOCK: Mutex<()> = Mutex::new(());

    /// Skin-file tests share the process-wide style root; serialize the writes
    /// so one test cannot read another's edited value.
    static SKIN_FILE_LOCK: Mutex<()> = Mutex::new(());

    fn raw_input() -> egui::RawInput {
        let mut input = egui::RawInput::default();
        input.screen_rect = Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::Vec2::new(1280.0, 820.0),
        ));
        input
    }

    /// `PanelHost::sync` and `ToolBar::new` seed missing style files; keep them
    /// in a scratch root instead of the crate directory.
    fn scratch_style_root() -> &'static std::path::Path {
        static DIR: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();
        let root = DIR.get_or_init(|| {
            let root = std::env::temp_dir()
                .join(format!("kairos-editor-app-styles-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&root);
            let _ = std::fs::create_dir_all(&root);
            root
        });
        kairos_editor_widgets::style::set_style_root(root);
        root
    }

    /// Apply one action the way a committed UI pass does, then run the next
    /// frame's host phase so its effects execute.
    fn apply(app: &mut EditorApp, action: Action, ctx: &egui::Context) {
        app.pump({
            let mut out = UiOut::new();
            out.push(action);
            out
        });
        app.begin_frame(ctx);
    }

    /// A project root the tests own: the boot scan and the watcher are real,
    /// and they must not read the checkout the test binary happens to run from.
    fn tmp_project_root() -> std::path::PathBuf {
        let root =
            std::env::temp_dir().join(format!("kairos-editor-app-project-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&root);
        root
    }

    fn build() -> EditorApp {
        build_with_root(tmp_project_root())
    }

    fn build_with_root(root: std::path::PathBuf) -> EditorApp {
        scratch_style_root();

        let ctx = egui::Context::default();
        kairos_editor_widgets::color_picker::install_swatches(
            &ctx,
            root.join("Library/ColorSwatches.ron"),
        );
        let state = boot_state(root, None, None);
        let mut host = PanelHost::new(panels::catalog(), PanelContext::new(editor_info()));
        host.sync(&state.layout, &ctx);
        let dock = default_dock(&host);
        let tool_bar = ToolBar::new();
        let (asset_libraries, _) = AssetLibrariesService::boot(state.project.root.clone());
        EditorApp {
            state,
            host,
            dock,
            host_view: AppHost::new(),
            tool_bar,
            play_tool_bar: PlayToolBar::new(),
            game_view: GameViewHost::new(),
            applied_step_requests: 0,
            applied_reset_requests: 0,
            pending_effects: Vec::new(),
            catalog_dirty: false,
            inbox: VecDeque::new(),
            // Scans run on the calling thread here: the protocol is what these
            // tests assert, and a scheduler would only add timing to it.
            project: ProjectService::inline(),
            asset_libraries,
            // Nothing is read from or written to the developer's real user
            // settings file, and no sniffing thread starts (see `with_root`).
            external_launchers: ExternalLaunchersService::inline(),
            // These tests build the app by hand and drive frames themselves;
            // a disk-writing layout observer would only add timing.
            layout: LayoutPersist::disabled(),
            pages: Vec::new(),
            shared_styles: SharedStyles::default(),
            window: None,
            pointer_release: false,
        }
    }

    /// How many panels the layout has open. Count-based tests derive the number
    /// from app policy (`boot_state`) instead of pinning a literal, so the product
    /// opening another panel by default does not mean rewriting the suite.
    fn open_panel_count(app: &EditorApp) -> usize {
        app.host
            .kinds()
            .filter(|kind| app.state.layout.is_open(*kind))
            .count()
    }

    /// A light desktop must not paint a white panel inside the dark chrome: the
    /// app pins the egui theme before `PanelHost::sync` runs `Panel::init`, which
    /// is where each panel reads `ctx.theme()` to pick its skin.
    #[test]
    fn a_light_desktop_still_gets_the_dark_editor() {
        scratch_style_root();

        let ctx = egui::Context::default();
        ctx.set_theme(egui::Theme::Light);
        let _app = EditorApp::with_root(&ctx, tmp_project_root());

        assert_eq!(ctx.theme(), egui::Theme::Dark);
    }

    #[test]
    fn default_layout_opens_a_tab_for_every_boot_panel() {
        let app = build();
        let expected = open_panel_count(&app);

        assert!(expected > 0, "boot opens at least one panel");
        assert_eq!(app.host.ids().count(), expected);
        assert_eq!(app.dock.tabs().len(), expected);
    }

    /// The project root is data the app reads at boot: the working directory
    /// today (D9). Core never calls `current_dir`; this is that boundary, so the
    /// test pins it here instead of inside the state tree.
    #[test]
    fn the_project_slice_starts_at_the_supplied_root() {
        let root = tmp_project_root();
        let app = build_with_root(root.clone());

        assert_eq!(app.state.project.root, root);
        assert_eq!(
            app.state.project.name,
            root.file_name()
                .expect("the project root has a name")
                .to_string_lossy()
                .into_owned()
        );
    }

    /// The boot path as the product runs it: read/seed `.kairosignore`, load the
    /// policy, then walk the project — all through the real background scanner.
    /// The loop is the test's frame loop, so this covers the same seam the editor
    /// uses (R1): policy before request, completion through `poll`.
    #[test]
    fn boot_loads_the_policy_and_completes_the_first_scan() {
        let root = tmp_project_root().join("boot-case");
        std::fs::create_dir_all(&root).expect("the boot case directory");
        std::fs::write(root.join("res-scan-test.md"), "hello").expect("a project file");
        scratch_style_root();
        let ctx = egui::Context::default();
        let mut app = EditorApp::with_root(&ctx, root.clone());

        app.begin_frame(&ctx);

        assert!(
            app.state.project.scan.running,
            "the boot actions land on the first host phase"
        );
        assert_eq!(
            app.state.project.policy.system_dirs,
            vec![String::from("Library")],
            "the policy reached the state tree before the walk"
        );
        assert!(
            root.join(".kairosignore").is_file(),
            "boot seeds the ignore file in place"
        );

        for _ in 0..500 {
            app.begin_frame(&ctx);
            if !app.state.project.scan.running {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }

        assert!(
            !app.state.project.scan.running,
            "the background scan completes through poll"
        );
        assert!(
            app.state
                .project
                .tree
                .find(
                    &kairos_editor_core::project::RelPath::parse("res-scan-test.md")
                        .expect("test path"),
                )
                .is_some(),
            "the tree holds what the walk found"
        );
    }

    #[test]
    fn a_completed_rename_keeps_the_cached_texture_thumbnail() {
        use kairos_editor_core::project::{FsOpId, FsOutcome, NodeKind, ScanEntry};

        scratch_style_root();
        let dir = tempfile::tempdir().expect("temp project");
        let root = dir.path().to_path_buf();
        let old_path = root.join("a.png");
        let new_path = root.join("b.png");
        image::RgbaImage::from_pixel(32, 32, image::Rgba([200, 40, 40, 255]))
            .save(&old_path)
            .expect("write texture fixture");
        let ctx = egui::Context::default();
        let mut app = build_with_root(root.clone());
        let old_relative =
            kairos_editor_core::project::RelPath::parse("a.png").expect("fixture path");
        let new_relative =
            kairos_editor_core::project::RelPath::parse("b.png").expect("fixture path");
        app.state.project.tree.assemble(
            &[ScanEntry {
                path: old_relative.clone(),
                kind: NodeKind::File,
            }],
            &[],
            false,
        );

        let root_text = root.to_string_lossy().into_owned();
        let mut old_id = None;
        for _ in 0..200 {
            if let Some(id) = app.host_view.thumbnails.get(&ctx, &root_text, "a.png") {
                old_id = Some(id);
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let old_id = old_id.expect("the texture preview is ready before the rename");

        std::fs::rename(&old_path, &new_path).expect("rename the fixture");
        app.inbox
            .push_back(Action::Project(ProjectAction::FsCompleted {
                op: FsOpId::default(),
                result: Ok(FsOutcome::Moved(vec![(
                    old_relative.clone(),
                    new_relative.clone(),
                )])),
            }));
        app.begin_frame(&ctx);

        assert_eq!(
            app.host_view.thumbnails.get(&ctx, &root_text, "b.png"),
            Some(old_id),
            "the renamed texture keeps its ready preview instead of falling back and decoding again"
        );
        assert_eq!(
            app.host_view.thumbnails.get(&ctx, &root_text, "a.png"),
            Some(old_id),
            "the old path stays painted until the follow-up scan replaces the tree"
        );

        app.begin_frame(&ctx);
        assert!(
            app.state.project.tree.find(&new_relative).is_some(),
            "the completed rename's follow-up scan lands"
        );
        assert_eq!(
            app.host_view.thumbnails.get(&ctx, &root_text, "b.png"),
            Some(old_id),
            "the new tree's row still paints the same ready preview"
        );
        assert_eq!(
            app.host_view.thumbnails.get(&ctx, &root_text, "a.png"),
            None,
            "the scan drops the old path's alias now that the tree no longer names it"
        );
    }

    /// The About entry is an ordinary `ShowPanel`: it floats where there is no
    /// dock tab, focuses the same instance when there is one, and closing it
    /// takes the floating surface away again.
    #[test]
    fn about_opens_as_a_floating_window_and_comes_back() {
        let mut app = build();
        let ctx = egui::Context::default();
        let workspace_tabs = open_panel_count(&app);

        let mut out = UiOut::new();
        out.push(Action::Layout(LayoutAction::ShowPanel {
            panel: panels::ABOUT,
        }));
        app.pump(out);
        app.begin_frame(&ctx);

        let about = app.host.id_of(panels::ABOUT).expect("about instance");
        assert!(app.dock.contains_tab(about));
        assert_eq!(
            app.dock.valid_surface_indices().len(),
            2,
            "About floats instead of splitting the dock"
        );
        assert_eq!(
            app.dock.main_surface().tabs_count(),
            workspace_tabs,
            "the workspace layout is untouched"
        );
        assert_eq!(app.dock.focused_tab(), Some(about));

        // A second Show focuses the open instance instead of stacking windows.
        let mut out = UiOut::new();
        out.push(Action::Layout(LayoutAction::ShowPanel {
            panel: panels::ABOUT,
        }));
        app.pump(out);
        app.begin_frame(&ctx);
        assert_eq!(app.dock.valid_surface_indices().len(), 2);
        assert_eq!(app.host.id_of(panels::ABOUT), Some(about));

        // Closing drops the instance's tab; the empty window is removed with it.
        let mut out = UiOut::new();
        out.push(Action::Layout(LayoutAction::ClosePanel {
            panel: panels::ABOUT,
        }));
        app.pump(out);
        app.begin_frame(&ctx);
        assert_eq!(app.host.id_of(panels::ABOUT), None);
        assert_eq!(app.dock.valid_surface_indices().len(), 1);
    }

    #[test]
    fn draw_pipeline_runs_end_to_end() {
        let _guard = UI_LOCK.lock().unwrap_or_else(|error| error.into_inner());
        let mut app = build();
        let mut engine = Engine::headless();
        let ctx = egui::Context::default();

        let expected = open_panel_count(&app);
        app.begin_frame(&ctx);
        let _ = kairos_editor_widgets::test_util::run_ui(&ctx, raw_input(), |ui| {
            app.ui(&mut engine, ui)
        });

        assert_eq!(app.host.ids().count(), expected);
        assert_eq!(app.dock.tabs().len(), expected);
    }

    #[test]
    fn editor_frames_are_captured_when_recording() {
        let _guard = UI_LOCK.lock().unwrap_or_else(|error| error.into_inner());
        let mut app = build();
        let mut engine = Engine::headless();
        engine.profiler().set_recording(true);

        let ctx = egui::Context::default();
        // The loop ticks the engine and then draws: `update` opens the frame,
        // the UI pass below belongs to it, and the next `update` flushes it
        // into the store.
        engine.update();
        app.begin_frame(&ctx);
        let _ = kairos_editor_widgets::test_util::run_ui(&ctx, raw_input(), |ui| {
            app.ui(&mut engine, ui)
        });
        engine.update();

        let profiler = engine.profiler();
        let session = profiler.session();
        assert!(
            !session.frames.is_empty(),
            "a committed editor pass is flushed at the next frame boundary"
        );
        let has_scope = |name: &str| {
            session.frames.iter().any(|frame| {
                frame.threads.iter().any(|thread| {
                    thread
                        .samples
                        .iter()
                        .any(|sample| session.scope_name(sample.scope) == name)
                })
            })
        };
        assert!(
            has_scope("Kairos.Engine.Frame"),
            "the shell ticks the engine inside the recorded frame"
        );
        assert!(
            has_scope("Kairos.Stage"),
            "the engine's schedule stages are captured too"
        );
        assert!(
            has_scope("Kairos.Editor.Frame"),
            "the UI pass belongs to the same engine frame"
        );

        engine.profiler().set_recording(false);
        engine.profiler().clear();
    }

    #[test]
    fn pump_applies_layout_actions() {
        let mut app = build();

        let mut out = UiOut::new();
        out.push(Action::Layout(LayoutAction::TogglePanel {
            panel: panels::CONSOLE,
        }));
        app.pump(out);

        assert!(!app.state.layout.is_open(panels::CONSOLE));

        app.begin_frame(&egui::Context::default());
        let expected = open_panel_count(&app);
        assert_eq!(app.host.ids().count(), expected);
        assert_eq!(app.dock.tabs().len(), expected);
    }

    #[test]
    fn actions_have_human_readable_log_lines() {
        assert_eq!(
            describe(&Action::Layout(LayoutAction::TogglePanel {
                panel: panels::CONSOLE
            })),
            "toggle panel: console"
        );
        assert_eq!(
            describe(&Action::Layout(LayoutAction::ClosePanel {
                panel: panels::SCENE
            })),
            "close panel: scene"
        );
        assert_eq!(
            describe(&Action::App(AppAction::QuitRequested)),
            "quit editor"
        );
        assert_eq!(
            describe(&Action::Style(StyleAction::Replace {
                panel: panels::CONSOLE,
                skin: Skin::new(ConsoleStyle::dark()),
            })),
            "replace console skin"
        );
        assert_eq!(
            describe(&Action::Style(StyleAction::Reset {
                panel: panels::CONSOLE
            })),
            "reset console skin to defaults"
        );
        assert_eq!(
            describe(&Action::Style(StyleAction::Commit {
                panel: panels::CONSOLE
            })),
            "save console skin"
        );
        assert_eq!(
            describe(&Action::SharedStyle(SharedStyleAction::Replace {
                style: COLOR_PICKER,
                skin: Skin::new(ColorPickerSkin::dark()),
            })),
            "replace color_picker shared skin"
        );
        assert_eq!(
            describe(&Action::SharedStyle(SharedStyleAction::Reset {
                style: COLOR_PICKER
            })),
            "reset color_picker shared skin to defaults"
        );
        assert_eq!(
            describe(&Action::SharedStyle(SharedStyleAction::Commit {
                style: COLOR_PICKER
            })),
            "save color_picker shared skin"
        );
        assert_eq!(
            describe(&Action::Project(ProjectAction::ScanRequested {
                reason: ScanReason::Manual,
                focus: None,
            })),
            "project scan requested (Manual)"
        );
        assert_eq!(
            describe(&Action::Project(ProjectAction::ScanRequested {
                reason: ScanReason::Manual,
                focus: Some(
                    kairos_editor_core::project::RelPath::parse("res/models").expect("test path"),
                ),
            })),
            "project scan requested (Manual) -> res/models"
        );
        assert_eq!(
            describe(&Action::Project(ProjectAction::Scanned {
                generation: 3,
                entries: Vec::new(),
                truncated: true,
                elapsed_ms: 12,
                library_nodes: 0,
                errors: Vec::new(),
            })),
            "project scan #3: 0 nodes (library 0) in 12 ms (truncated)"
        );
        assert_eq!(
            describe(&Action::Project(ProjectAction::PolicyLoaded {
                policy: kairos_editor_core::project::ScanPolicy::default(),
            })),
            "project policy: 1 system dirs, 2 ignore rules"
        );
    }

    /// A shared style lives in the app registry, so the effect executor writes
    /// it there rather than on a panel instance.
    #[test]
    fn a_shared_skin_edit_reaches_the_registry() {
        let mut app = build();
        let ctx = egui::Context::default();

        let mut skin = ColorPickerSkin::dark();
        skin.border_width = 0.9;
        apply(
            &mut app,
            Action::SharedStyle(SharedStyleAction::Replace {
                style: COLOR_PICKER,
                skin: Skin::new(skin),
            }),
            &ctx,
        );

        assert_eq!(
            app.shared_styles
                .color_picker()
                .expect("the color picker skin is registered")
                .border_width,
            0.9
        );
    }

    /// The separate Commit path writes the shared file, not a panel's.
    #[test]
    fn a_shared_skin_commit_writes_its_file() {
        let _guard = SKIN_FILE_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let root = scratch_style_root();
        let mut app = build();
        let ctx = egui::Context::default();
        let path = root.join("ColorPicker.ron");
        let _ = std::fs::remove_file(&path);

        let mut skin = ColorPickerSkin::dark();
        skin.border_width = 0.9;
        apply(
            &mut app,
            Action::SharedStyle(SharedStyleAction::Replace {
                style: COLOR_PICKER,
                skin: Skin::new(skin),
            }),
            &ctx,
        );
        apply(
            &mut app,
            Action::SharedStyle(SharedStyleAction::Commit {
                style: COLOR_PICKER,
            }),
            &ctx,
        );

        let text = std::fs::read_to_string(&path).expect("the shared style file was written");
        assert!(text.contains("border_width: 0.9"), "{text}");
    }

    /// Quit is host work: the toolbar only *requests* it, the reducer answers
    /// with an app effect, and the effect executor turns that into the close
    /// command the backend reads as `FrameOutput::close_requested`.
    #[test]
    fn quitting_asks_the_window_to_close() {
        let _guard = UI_LOCK.lock().unwrap_or_else(|error| error.into_inner());
        let mut app = build();
        let mut engine = Engine::headless();

        let mut out = UiOut::new();
        out.push(Action::App(AppAction::QuitRequested));
        app.pump(out);

        // Effects run in the next frame's host phase, before the pass; the
        // close request therefore belongs to that frame's viewport output.
        let ctx = egui::Context::default();
        app.begin_frame(&ctx);
        let output = kairos_editor_widgets::test_util::run_ui(&ctx, raw_input(), |ui| {
            app.ui(&mut engine, ui)
        });

        let close_requested = output
            .viewport_output
            .get(&egui::ViewportId::ROOT)
            .is_some_and(|viewport| {
                viewport
                    .commands
                    .iter()
                    .any(|command| matches!(command, egui::ViewportCommand::Close))
            });
        assert!(
            close_requested,
            "the quit action must reach the backend as a close request"
        );
    }

    #[test]
    fn host_view_exposes_the_engine_profiler() {
        let engine = Engine::headless();
        let host = AppHost::new();
        let scope = HostScope {
            console: host.console.clone(),
            thumbnails: host.thumbnails.clone(),
            app_icons: host.app_icons.clone(),
            profiler: Some(engine.profiler()),
            game_view_texture: None,
        };
        assert!(
            scope.profiler().is_some(),
            "the pass borrows the loop engine's recorder"
        );
    }

    #[test]
    fn host_view_exposes_the_console_history() {
        let host = AppHost::new();
        let scope = HostScope {
            console: host.console.clone(),
            thumbnails: host.thumbnails.clone(),
            app_icons: host.app_icons.clone(),
            profiler: None,
            game_view_texture: None,
        };
        host.console.push(&kairos_log::Record::new(
            kairos_log::Level::Info,
            "test",
            "hello console",
        ));

        let mut seen = Vec::new();
        scope.console_lines(&mut |lines| seen = lines.to_vec());

        assert_eq!(seen.len(), 1);
        assert_eq!(seen[0].message, "hello console");
        assert_eq!(seen[0].target, "test");
    }

    #[test]
    fn closing_the_profiler_tab_stops_recording() {
        let _guard = UI_LOCK.lock().unwrap_or_else(|error| error.into_inner());
        let mut app = build();
        let mut engine = Engine::headless();
        engine.profiler().set_recording(true);

        let ctx = egui::Context::default();
        app.begin_frame(&ctx);
        let _ = kairos_editor_widgets::test_util::run_ui(&ctx, raw_input(), |ui| {
            app.ui(&mut engine, ui)
        });
        assert!(
            engine.profiler().is_recording(),
            "the first pass starts the capture"
        );

        app.state.layout.close(panels::PROFILER);
        app.begin_frame(&ctx);
        let _ = kairos_editor_widgets::test_util::run_ui(&ctx, raw_input(), |ui| {
            app.ui(&mut engine, ui)
        });

        assert!(
            !engine.profiler().is_recording(),
            "closing the Profiler tab stops the host capture"
        );
        engine.profiler().clear();
    }

    #[test]
    fn scene_panel_can_be_detached_into_a_window() {
        let mut app = build();
        let id = app.host.id_of(panels::SCENE).expect("scene instance");
        let engine = Engine::headless();
        let host_scope = HostScope {
            console: app.host_view.console.clone(),
            thumbnails: app.host_view.thumbnails.clone(),
            app_icons: app.host_view.app_icons.clone(),
            profiler: Some(engine.profiler()),
            game_view_texture: None,
        };

        let mut out = UiOut::new();
        {
            let EditorApp {
                state,
                host,
                shared_styles,
                ..
            } = &mut app;
            let frame = Frame::new(state, &host_scope, shared_styles);
            let mut viewer = host.viewer(&mut out, frame);
            assert!(
                viewer.allowed_in_windows(id),
                "Scene must be draggable into a floating window"
            );
        }
        assert!(out.is_empty());
    }

    #[test]
    fn showing_a_docked_panel_focuses_its_tab() {
        let mut app = build();
        let ctx = egui::Context::default();
        let scene = app.host.id_of(panels::SCENE).expect("scene instance");
        let console = app.host.id_of(panels::CONSOLE).expect("console instance");

        assert!(app.dock.focus_tab(scene));
        assert_eq!(app.dock.focused_tab(), Some(scene));

        let mut out = UiOut::new();
        out.push(Action::Layout(LayoutAction::ShowPanel {
            panel: panels::CONSOLE,
        }));
        app.pump(out);
        app.begin_frame(&ctx);

        assert_eq!(app.dock.focused_tab(), Some(console));
        assert_eq!(
            app.dock.valid_surface_indices().len(),
            1,
            "a panel that already has a tab must not become a second window"
        );
    }

    #[test]
    fn showing_a_panel_without_a_dock_tab_floats_it() {
        let mut app = build();
        let ctx = egui::Context::default();
        let profiler = app.host.id_of(panels::PROFILER).expect("profiler instance");

        app.state.layout.close(panels::PROFILER);
        app.begin_frame(&ctx);
        let closed_tabs = open_panel_count(&app);
        assert_eq!(app.dock.tabs().len(), closed_tabs);
        assert_eq!(app.dock.valid_surface_indices().len(), 1);

        let mut out = UiOut::new();
        out.push(Action::Layout(LayoutAction::ShowPanel {
            panel: panels::PROFILER,
        }));
        app.pump(out);
        app.begin_frame(&ctx);

        let reopened = app.host.id_of(panels::PROFILER).expect("profiler reopened");
        assert_ne!(reopened, profiler, "reopening creates a new instance");
        assert_eq!(app.dock.tabs().len(), closed_tabs + 1);
        assert_eq!(app.dock.valid_surface_indices().len(), 2);
        assert_eq!(app.dock.focused_tab(), Some(reopened));
        assert_eq!(
            app.dock.main_surface().tabs_count(),
            closed_tabs,
            "the reopened panel is a floating window, not a tab in the main surface"
        );
    }

    #[test]
    fn focusing_a_panel_without_a_dock_tab_docks_it() {
        let mut app = build();
        let ctx = egui::Context::default();

        app.state.layout.close(panels::PROFILER);
        app.begin_frame(&ctx);

        let mut out = UiOut::new();
        out.push(Action::Layout(LayoutAction::FocusPanel {
            panel: panels::PROFILER,
        }));
        app.pump(out);
        app.begin_frame(&ctx);

        let reopened = app.host.id_of(panels::PROFILER).expect("profiler reopened");
        let expected = open_panel_count(&app);
        assert_eq!(app.dock.tabs().len(), expected);
        assert_eq!(
            app.dock.valid_surface_indices().len(),
            1,
            "Focus docks a missing panel instead of opening a window"
        );
        assert_eq!(app.dock.focused_tab(), Some(reopened));
        assert_eq!(app.dock.main_surface().tabs_count(), expected);
    }

    #[test]
    fn close_and_reopen_a_panel_converges_instance_and_tab() {
        let mut app = build();
        let ctx = egui::Context::default();

        app.state.layout.close(panels::CONSOLE);
        app.begin_frame(&ctx);
        let closed = open_panel_count(&app);
        assert_eq!(app.host.ids().count(), closed);
        assert_eq!(app.dock.tabs().len(), closed);

        let mut out = UiOut::new();
        out.push(Action::Layout(LayoutAction::TogglePanel {
            panel: panels::CONSOLE,
        }));
        app.pump(out);
        app.begin_frame(&ctx);

        let expected = open_panel_count(&app);
        assert_eq!(app.host.ids().count(), expected);
        assert_eq!(app.dock.tabs().len(), expected);
        assert_eq!(
            app.dock.focused_tab(),
            app.host.id_of(panels::CONSOLE),
            "opening via Toggle docks and focuses the panel"
        );
    }

    /// Preferences is an ordinary panel: the layout reducer opens it and
    /// ShowPanel floats it, exactly like About.
    #[test]
    fn preferences_opens_as_a_floating_window() {
        let mut app = build();
        let ctx = egui::Context::default();

        apply(
            &mut app,
            Action::Layout(LayoutAction::ShowPanel {
                panel: panels::PREFERENCES,
            }),
            &ctx,
        );

        let id = app
            .host
            .id_of(panels::PREFERENCES)
            .expect("preferences instance");
        assert!(app.dock.contains_tab(id));
        assert_eq!(app.dock.valid_surface_indices().len(), 2);
        assert_eq!(app.dock.focused_tab(), Some(id));
    }

    /// Opening Preferences makes the app collect one self-drawing page per live
    /// skin; the panels' pages come first, then the shell's shared styles.
    #[test]
    fn opening_preferences_snapshots_the_live_pages() {
        let mut app = build();
        let ctx = egui::Context::default();
        assert!(app.pages.is_empty(), "nothing to draw while closed");

        apply(
            &mut app,
            Action::Layout(LayoutAction::ShowPanel {
                panel: panels::PREFERENCES,
            }),
            &ctx,
        );

        assert!(
            app.pages
                .iter()
                .any(|page| page.id == SkinId::Panel(panels::CONSOLE)),
            "the open console is editable"
        );
        assert!(
            app.pages
                .iter()
                .any(|page| page.id == SkinId::Panel(panels::PREFERENCES)),
            "the editor can edit its own skin"
        );
        assert!(
            !app.pages
                .iter()
                .any(|page| page.id == SkinId::Panel(panels::ABOUT)),
            "About is not open, so it has no live style to edit"
        );
        assert!(
            app.pages
                .iter()
                .any(|page| page.id == SkinId::Shared(TOOLBAR)),
            "the shell's styles are always editable"
        );
    }

    /// One page's value from the app's snapshot, copied and typed.
    fn snapshot_page<T: Clone + 'static>(app: &EditorApp, id: SkinId) -> Option<T> {
        app.pages
            .iter()
            .find(|page| page.id == id)
            .and_then(|page| page.page.as_any().downcast_ref::<T>())
            .cloned()
    }

    /// The snapshot is a cache, not a per-frame projection: a frame that changes
    /// nothing must not copy every open style again. The test proves it by
    /// replacing one snapshot page with a marker value and checking it survives
    /// the next host phase.
    #[test]
    fn a_steady_frame_reuses_the_page_snapshot() {
        let mut app = build();
        let ctx = egui::Context::default();
        apply(
            &mut app,
            Action::Layout(LayoutAction::ShowPanel {
                panel: panels::PREFERENCES,
            }),
            &ctx,
        );

        let mut marker = ConsoleStyle::dark();
        marker.toolbar_height = 123.0;
        let slot = app
            .pages
            .iter_mut()
            .find(|page| page.id == SkinId::Panel(panels::CONSOLE))
            .expect("console page");
        slot.page = Box::new(marker);

        app.begin_frame(&ctx);

        assert_eq!(
            snapshot_page::<ConsoleStyle>(&app, SkinId::Panel(panels::CONSOLE))
                .map(|style| style.toolbar_height),
            Some(123.0),
            "a frame that changed nothing keeps the snapshot instead of copying every style"
        );
    }

    /// The page set is the one thing a steady frame still watches: a panel that
    /// opens (or closes) while Preferences is open joins (or leaves) the
    /// snapshot, and the list is rebuilt once.
    #[test]
    fn the_page_snapshot_follows_panels_opening_and_closing() {
        let mut app = build();
        let ctx = egui::Context::default();
        apply(
            &mut app,
            Action::Layout(LayoutAction::ShowPanel {
                panel: panels::PREFERENCES,
            }),
            &ctx,
        );

        let mut marker = ConsoleStyle::dark();
        marker.toolbar_height = 123.0;
        app.pages
            .iter_mut()
            .find(|page| page.id == SkinId::Panel(panels::CONSOLE))
            .expect("console page")
            .page = Box::new(marker);
        assert!(
            !app.pages
                .iter()
                .any(|page| page.id == SkinId::Panel(panels::ABOUT)),
            "About is closed, so it has no live style to edit"
        );

        apply(
            &mut app,
            Action::Layout(LayoutAction::ShowPanel {
                panel: panels::ABOUT,
            }),
            &ctx,
        );

        assert!(
            app.pages
                .iter()
                .any(|page| page.id == SkinId::Panel(panels::ABOUT)),
            "the newly opened panel joins the snapshot"
        );
        assert_ne!(
            snapshot_page::<ConsoleStyle>(&app, SkinId::Panel(panels::CONSOLE))
                .map(|style| style.toolbar_height),
            Some(123.0),
            "a changed page list rebuilds every page from its owner"
        );

        apply(
            &mut app,
            Action::Layout(LayoutAction::ClosePanel {
                panel: panels::ABOUT,
            }),
            &ctx,
        );
        assert!(
            !app.pages
                .iter()
                .any(|page| page.id == SkinId::Panel(panels::ABOUT)),
            "a closed panel leaves the snapshot"
        );
    }

    /// A page switch copies from the snapshot, so the snapshot must hold the
    /// value the owner was just given: an edit refreshes that one page, and a
    /// switch back shows it instead of the value from before the edit.
    #[test]
    fn an_edit_refreshes_its_page_in_the_snapshot() {
        let mut app = build();
        let ctx = egui::Context::default();
        apply(
            &mut app,
            Action::Layout(LayoutAction::ShowPanel {
                panel: panels::PREFERENCES,
            }),
            &ctx,
        );

        let mut console = ConsoleStyle::dark();
        console.toolbar_height = 31.0;
        apply(
            &mut app,
            Action::Style(StyleAction::Replace {
                panel: panels::CONSOLE,
                skin: Skin::new(console),
            }),
            &ctx,
        );

        assert_eq!(
            snapshot_page::<ConsoleStyle>(&app, SkinId::Panel(panels::CONSOLE))
                .map(|style| style.toolbar_height),
            Some(31.0),
            "the edited page is refreshed, so switching back reads the edit"
        );
    }

    /// Reset replaces the owner outside the page, so the page snapshot must be
    /// refreshed too: otherwise switching back would redraw the old value.
    #[test]
    fn a_reset_refreshes_its_page_in_the_snapshot() {
        let mut app = build();
        let ctx = egui::Context::default();
        apply(
            &mut app,
            Action::Layout(LayoutAction::ShowPanel {
                panel: panels::PREFERENCES,
            }),
            &ctx,
        );

        let mut console = ConsoleStyle::dark();
        console.toolbar_height = 42.0;
        apply(
            &mut app,
            Action::Style(StyleAction::Replace {
                panel: panels::CONSOLE,
                skin: Skin::new(console),
            }),
            &ctx,
        );
        apply(
            &mut app,
            Action::Style(StyleAction::Reset {
                panel: panels::CONSOLE,
            }),
            &ctx,
        );

        assert_eq!(
            snapshot_page::<ConsoleStyle>(&app, SkinId::Panel(panels::CONSOLE))
                .map(|style| style.toolbar_height),
            Some(ConsoleStyle::dark().toolbar_height),
            "the reset value replaced the page's snapshot copy"
        );
    }

    /// A skin edit is host work: the executor writes the page's whole value into
    /// the owning panel's live style, and the next frame draws with it.
    #[test]
    fn a_skin_edit_reaches_the_owning_panel() {
        let mut app = build();
        let ctx = egui::Context::default();
        let mut console = ConsoleStyle::dark();
        console.toolbar_height = 30.0;

        apply(
            &mut app,
            Action::Style(StyleAction::Replace {
                panel: panels::CONSOLE,
                skin: Skin::new(console),
            }),
            &ctx,
        );

        assert_eq!(console_height(&app), 30.0);
    }

    /// The save boundary: an edit alone writes nothing; the commit writes the
    /// panel's RON file with the new value.
    #[test]
    fn a_skin_commit_writes_the_panel_file() {
        let _guard = SKIN_FILE_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let mut app = build();
        let dir = scratch_style_root().to_path_buf();
        let ctx = egui::Context::default();
        let file = dir.join("ConsoleStyle.ron");

        let mut console = ConsoleStyle::dark();
        console.toolbar_height = 30.0;
        apply(
            &mut app,
            Action::Style(StyleAction::Replace {
                panel: panels::CONSOLE,
                skin: Skin::new(console),
            }),
            &ctx,
        );
        let before = std::fs::read_to_string(&file).unwrap_or_default();
        assert!(
            !before.contains("toolbar_height: 30.0"),
            "a field edit must not write the file: {before}"
        );

        apply(
            &mut app,
            Action::Style(StyleAction::Commit {
                panel: panels::CONSOLE,
            }),
            &ctx,
        );

        let text = std::fs::read_to_string(&file).expect("the commit writes the skin");
        assert!(text.contains("toolbar_height: 30.0"), "{text}");
    }

    /// Reset is a complete action: it restores the code default and writes it
    /// in the same click, with no separate Commit.
    #[test]
    fn a_skin_reset_restores_defaults_and_writes_the_file() {
        let _guard = SKIN_FILE_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let mut app = build();
        let dir = scratch_style_root().to_path_buf();
        let ctx = egui::Context::default();

        // The scratch root is shared by the suite and may hold an earlier
        // test's edit; reset once so the captured value is the code default.
        apply(
            &mut app,
            Action::Style(StyleAction::Reset {
                panel: panels::CONSOLE,
            }),
            &ctx,
        );
        let default = console_height(&app);

        let mut console = ConsoleStyle::dark();
        console.toolbar_height = 30.0;
        apply(
            &mut app,
            Action::Style(StyleAction::Replace {
                panel: panels::CONSOLE,
                skin: Skin::new(console),
            }),
            &ctx,
        );
        assert_eq!(console_height(&app), 30.0);

        apply(
            &mut app,
            Action::Style(StyleAction::Reset {
                panel: panels::CONSOLE,
            }),
            &ctx,
        );

        assert_eq!(
            console_height(&app),
            default,
            "the live style is back to its code default"
        );
        let text = std::fs::read_to_string(dir.join("ConsoleStyle.ron"))
            .expect("reset writes the panel skin");
        assert!(
            !text.contains("toolbar_height: 30.0"),
            "reset persists the default, not the discarded edit: {text}"
        );
    }

    /// Shared styles reset through the registry, and the same click persists
    /// the code default.
    #[test]
    fn a_shared_skin_reset_restores_defaults_and_writes_the_file() {
        let _guard = SKIN_FILE_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let mut app = build();
        let dir = scratch_style_root().to_path_buf();
        let ctx = egui::Context::default();
        let default = app.shared_styles.toolbar().expect("toolbar").height;

        let mut toolbar = ToolBarStyle::dark();
        toolbar.height = 99.0;
        apply(
            &mut app,
            Action::SharedStyle(SharedStyleAction::Replace {
                style: TOOLBAR,
                skin: Skin::new(toolbar),
            }),
            &ctx,
        );
        assert_eq!(app.shared_styles.toolbar().expect("toolbar").height, 99.0);

        apply(
            &mut app,
            Action::SharedStyle(SharedStyleAction::Reset { style: TOOLBAR }),
            &ctx,
        );

        assert_eq!(
            app.shared_styles.toolbar().expect("toolbar").height,
            default
        );
        let text =
            std::fs::read_to_string(dir.join("ToolBar.ron")).expect("reset writes the shared skin");
        assert!(
            !text.contains("height: 99.0"),
            "reset persists the default, not the discarded edit: {text}"
        );
    }

    fn console_height(app: &EditorApp) -> f32 {
        app.host
            .pages(&app.state, &app.shared_styles)
            .into_iter()
            .find(|page| page.id == SkinId::Panel(panels::CONSOLE))
            .and_then(|page| {
                page.page
                    .as_any()
                    .downcast_ref::<ConsoleStyle>()
                    .map(|style| style.toolbar_height)
            })
            .expect("console style")
    }

    /// The field cursors survive the real dock: a numeric row publishes the
    /// scrub cursor over its name and the text cursor over its box. The rows
    /// live below the fold of the Console skin, so the pass scrolls first and
    /// lets the smooth scroll settle before reading the painted rects.
    #[test]
    fn preferences_publish_the_scrub_and_text_cursors() {
        let _guard = UI_LOCK.lock().unwrap_or_else(|error| error.into_inner());
        let mut app = build();
        let mut engine = Engine::headless();
        let ctx = egui::Context::default();

        app.begin_frame(&ctx);
        let _ = kairos_editor_widgets::test_util::run_ui(&ctx, raw_input(), |ui| {
            app.ui(&mut engine, ui)
        });
        apply(
            &mut app,
            Action::Layout(LayoutAction::ShowPanel {
                panel: panels::PREFERENCES,
            }),
            &ctx,
        );
        app.begin_frame(&ctx);
        let mut output = kairos_editor_widgets::test_util::run_ui(&ctx, raw_input(), |ui| {
            app.ui(&mut engine, ui)
        });

        for _ in 0..4 {
            let mut input = raw_input();
            input.events = vec![
                egui::Event::PointerMoved(egui::pos2(800.0, 450.0)),
                egui::Event::MouseWheel {
                    source: egui::MouseWheelSource::Wheel,
                    unit: egui::MouseWheelUnit::Line,
                    delta: egui::vec2(0.0, -12.0),
                    modifiers: egui::Modifiers::NONE,
                    phase: egui::TouchPhase::Move,
                },
            ];
            app.begin_frame(&ctx);
            output =
                kairos_editor_widgets::test_util::run_ui(&ctx, input, |ui| app.ui(&mut engine, ui));
        }
        for _ in 0..90 {
            app.begin_frame(&ctx);
            output = kairos_editor_widgets::test_util::run_ui(&ctx, raw_input(), |ui| {
                app.ui(&mut engine, ui)
            });
        }

        let mut name = None;
        for clipped in &output.shapes {
            if let egui::Shape::Text(text) = &clipped.shape
                && text.galley.text() == "Search radius"
            {
                name = Some(text.pos);
            }
        }
        let name = name.expect("the Console skin keeps a Search radius token");

        let mut hover = |offset: egui::Vec2| {
            let mut input = raw_input();
            input.events = vec![egui::Event::PointerMoved(name + offset)];
            app.begin_frame(&ctx);
            kairos_editor_widgets::test_util::run_ui(&ctx, input, |ui| app.ui(&mut engine, ui))
                .platform_output
                .cursor_icon
        };

        assert_eq!(
            hover(egui::vec2(4.0, 5.0)),
            egui::CursorIcon::ResizeHorizontal
        );
        assert_eq!(hover(egui::vec2(200.0, 5.0)), egui::CursorIcon::Text);
    }

    /// Host work enters through the inbox and is applied through the same
    /// reducer as a UI action. Order is preserved: every action sees what the
    /// ones before it produced.
    #[test]
    fn inbox_actions_are_applied_in_order() {
        let mut app = build();
        let ctx = egui::Context::default();

        app.inbox.push_back(Action::Layout(LayoutAction::ShowPanel {
            panel: panels::ABOUT,
        }));
        app.inbox
            .push_back(Action::Layout(LayoutAction::ClosePanel {
                panel: panels::ABOUT,
            }));

        app.begin_frame(&ctx);

        assert!(
            !app.state.layout.is_open(panels::ABOUT),
            "the last action wins: Close ran after Show"
        );
        assert_eq!(
            app.host.id_of(panels::ABOUT),
            None,
            "the panel was closed before its placement effect could run"
        );
        assert!(app.inbox.is_empty(), "the host phase drained the inbox");
    }

    /// An action produced by executing an effect is a *completion*: it is
    /// applied at the next frame's host phase, never in the frame that ran the
    /// effect. That one-frame boundary is what keeps action and effect from
    /// cycling, so the host phase needs no settle budget. This is the channel
    /// every later async feature lands on (scan results first).
    #[test]
    fn an_effects_completion_is_applied_on_the_next_frame() {
        let root = fresh_root("frame-index");
        std::fs::write(root.join("hello.txt"), "hello").unwrap();
        let mut app = build_with_root(root);
        let ctx = egui::Context::default();
        assert_eq!(app.state.project.tree.revision(), 0);

        app.inbox
            .push_back(Action::Project(ProjectAction::ScanRequested {
                reason: ScanReason::Manual,
                focus: None,
            }));

        app.begin_frame(&ctx);

        assert_eq!(app.state.project.scan.generation, 1, "the request ran");
        assert!(
            app.state.project.scan.running,
            "the frame that ran the effect has not seen its completion"
        );
        assert_eq!(
            app.state.project.tree.revision(),
            0,
            "no completion is applied in the frame that ran the effect"
        );
        assert!(
            !app.inbox.is_empty(),
            "the completion waits in the inbox for the next frame"
        );

        app.begin_frame(&ctx);

        assert!(
            !app.state.project.scan.running,
            "the completion landed on the next frame"
        );
        assert_eq!(app.state.project.tree.revision(), 1);
        // Accepting the tree schedules the independent reference read.
        // Its answer must observe the same one-frame boundary.
        assert!(app.state.project.references.loading);
        assert_eq!(app.inbox.len(), 1);
        assert!(matches!(
            app.inbox.front(),
            Some(Action::Project(ProjectAction::RecordsLoaded {
                generation: 1,
                ..
            }))
        ));
        app.begin_frame(&ctx);
        assert!(app.inbox.is_empty());
        assert!(app.state.project.references.ready());
        let path = RelPath::parse("hello.txt").unwrap();
        assert_eq!(
            app.state.project.references.facts(&path).unwrap().bytes,
            Some(5)
        );
    }

    // -----------------------------------------------------------------------
    // editor layout persistence (M4): the file is read before the first frame,
    // the dock is rebuilt from live instances, and the host flushes on exit.
    // -----------------------------------------------------------------------

    /// A project root this test owns, with any previous run removed.
    fn fresh_root(name: &str) -> std::path::PathBuf {
        let root = tmp_project_root().join(name);
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("create the layout test root");
        root
    }

    #[test]
    fn boot_restores_the_saved_layout() {
        scratch_style_root();
        let root = fresh_root("layout-restore");
        let console = PanelInstanceId::new(panels::CONSOLE, 0);
        let project = PanelInstanceId::new(panels::PROJECT, 0);
        let mut dock: DockState<PanelInstanceId> = DockState::new();
        dock.append_tab(console);
        dock.main_surface_mut()
            .split_right(NodeIndex::root(), Fraction::new(0.4), vec![project]);
        dock.focus_tab(console);
        let file = LayoutFile::capture(&dock, 0.42).expect("the dock is capturable");
        layout::save(&layout::layout_path(&root), &file).expect("seed the layout file");

        let ctx = egui::Context::default();
        let app = EditorApp::with_root(&ctx, root);

        assert_eq!(
            app.state.project.view.tree_split, 0.42,
            "the Project split rides along with the layout"
        );
        assert!(app.state.layout.is_open(panels::CONSOLE));
        assert!(app.state.layout.is_open(panels::PROJECT));
        assert!(
            !app.state.layout.is_open(panels::SCENE),
            "the saved open set replaces the first-run set"
        );
        let console_id = app.host.id_of(panels::CONSOLE).expect("console instance");
        let project_id = app.host.id_of(panels::PROJECT).expect("project instance");
        assert_eq!(app.dock.tabs(), vec![console_id, project_id]);
        assert_eq!(app.dock.focused_tab(), Some(console_id));
    }

    #[test]
    fn two_inspector_instances_restore_the_exact_floating_tab_then_close_independently() {
        scratch_style_root();
        let root = fresh_root("two-inspectors");
        let ctx = egui::Context::default();
        let mut app = EditorApp::with_root(&ctx, root.clone());
        let first = app.host.id_of(panels::INSPECTOR).unwrap();
        apply(&mut app, Action::Layout(LayoutAction::NewInspector), &ctx);
        let second = app.dock.focused_tab().unwrap();
        assert_eq!(second.kind, panels::INSPECTOR);
        assert_ne!(second, first);
        let layout = LayoutFile::capture(&app.dock, app.state.project.view.tree_split).unwrap();
        app.on_exit();
        drop(app);
        let mut restored = EditorApp::with_root(&ctx, root);
        assert_eq!(
            LayoutFile::capture(&restored.dock, restored.state.project.view.tree_split),
            Some(layout)
        );
        assert_eq!(restored.state.layout.focus(), Some(second));
        assert_eq!(restored.dock.valid_surface_indices().len(), 2);
        apply(
            &mut restored,
            Action::Layout(LayoutAction::CloseInstance { id: second }),
            &ctx,
        );
        assert_eq!(restored.dock.valid_surface_indices().len(), 1);
        assert!(restored.dock.contains_tab(first));
        assert!(!restored.dock.contains_tab(second));
        apply(
            &mut restored,
            Action::Layout(LayoutAction::NewInspector),
            &ctx,
        );
        let third = restored.dock.focused_tab().unwrap();
        assert_ne!(third, second);
        assert_ne!(third, first);
    }

    #[test]
    fn a_broken_layout_file_falls_back_to_the_default_layout() {
        scratch_style_root();
        let root = fresh_root("layout-broken");
        let path = layout::layout_path(&root);
        std::fs::create_dir_all(path.parent().expect("Library dir")).expect("create Library");
        std::fs::write(
            &path,
            "version = 1\n[[main.nodes]]\nkind = \"leaf\"\ntabs = [\"nope\"]\n",
        )
        .expect("write an unknown-panel layout");

        let ctx = egui::Context::default();
        let app = EditorApp::with_root(&ctx, root);

        assert!(
            app.state.layout.is_open(panels::SCENE),
            "an unusable file falls back to the first-run set"
        );
        assert_eq!(app.dock.tabs().len(), BOOT_PANELS.len());
        assert_eq!(
            app.state.project.view.tree_split,
            kairos_editor_core::project::ProjectView::default().tree_split
        );
    }

    #[test]
    fn a_clean_boot_does_not_write_a_layout_file() {
        scratch_style_root();
        let root = fresh_root("layout-clean");
        let ctx = egui::Context::default();
        let mut app = EditorApp::with_root(&ctx, root.clone());
        app.on_exit();

        assert!(
            !layout::layout_path(&root).exists(),
            "nothing changed, so the default layout must not be written to disk"
        );
    }

    #[test]
    fn the_layout_is_flushed_on_exit() {
        scratch_style_root();
        let root = fresh_root("layout-flush");
        let ctx = egui::Context::default();
        let mut app = EditorApp::with_root(&ctx, root.clone());
        // Close a panel the way the UI does: an action, then the host phase drops
        // the instance and its dock tab. Removing the tab directly would break
        // the host/dock invariant the debug assert checks.
        let mut out = UiOut::new();
        out.push(Action::Layout(LayoutAction::ClosePanel {
            panel: panels::CONSOLE,
        }));
        app.pump(out);

        app.begin_frame(&ctx);
        assert_eq!(app.host.id_of(panels::CONSOLE), None);
        assert!(
            !layout::layout_path(&root).exists(),
            "the write is debounced, not done in the frame that saw the change"
        );

        app.on_exit();
        let text = std::fs::read_to_string(layout::layout_path(&root))
            .expect("the exit flush wrote the layout");
        assert!(
            !text.contains("console"),
            "the closed tab is not saved: {text}"
        );
        assert!(text.contains("project"), "the other tabs survive: {text}");
    }

    #[test]
    fn a_panel_opened_without_a_saved_tab_is_appended_to_the_dock() {
        scratch_style_root();
        let ctx = egui::Context::default();
        let mut host = PanelHost::new(panels::catalog(), PanelContext::new(editor_info()));
        let mut state = EditorState::new();
        state.layout.open(panels::CONSOLE);
        state.layout.open(panels::PROJECT);
        host.sync(&state.layout, &ctx);

        let mut dock: DockState<PanelInstanceId> = DockState::new();
        reconcile_dock(&mut dock, &host);

        assert_eq!(dock.tabs().len(), 2);
        assert!(dock.contains_tab(host.id_of(panels::CONSOLE).expect("console instance")));
        assert!(dock.contains_tab(host.id_of(panels::PROJECT).expect("project instance")));
    }

    // -----------------------------------------------------------------------
    // external launchers (M5a): boot ordering, and the in-memory test service
    // -----------------------------------------------------------------------

    /// The launcher settings are user-level state: boot delivers them before the
    /// first frame runs, and the action joins the inbox after the project's boot
    /// pair (policy, first scan). Unit tests never read the developer's real
    /// settings file — the app boots the in-memory service instead.
    #[test]
    fn boot_queues_the_external_launcher_settings_before_the_first_frame() {
        scratch_style_root();
        let root = fresh_root("launcher-boot");
        let ctx = egui::Context::default();
        let mut app = EditorApp::with_root(&ctx, root);

        let position = app
            .inbox
            .iter()
            .position(|action| {
                matches!(
                    action,
                    Action::ExternalLaunchers(ExternalLaunchersAction::Loaded { .. })
                )
            })
            .expect("boot queues the loaded settings");
        assert!(
            position >= 2,
            "the project's policy and scan actions come first"
        );
        assert!(
            !app.external_launchers.persists_to_disk(),
            "the app's test instance never touches the developer's user settings file"
        );

        app.begin_frame(&ctx);

        assert!(
            !app.inbox.iter().any(|action| matches!(
                action,
                Action::ExternalLaunchers(ExternalLaunchersAction::Loaded { .. })
            )),
            "the first host phase applies the loaded settings"
        );
    }

    /// A detection request travels the normal effect path; the in-memory service
    /// answers it with a completion that is applied on the next frame (the same
    /// one-frame boundary a real scan thread has).
    #[test]
    fn an_external_launcher_detection_request_completes_through_the_inbox() {
        let mut app = build();
        let ctx = egui::Context::default();

        apply(
            &mut app,
            Action::ExternalLaunchers(ExternalLaunchersAction::DetectRequested),
            &ctx,
        );

        assert_eq!(
            app.state.external_launchers.detection,
            kairos_editor_core::DetectionState::Running,
            "the request marks the slice running in the frame that ran the effect"
        );
        assert!(
            matches!(
                app.inbox.front(),
                Some(Action::ExternalLaunchers(
                    ExternalLaunchersAction::Detected { .. }
                ))
            ),
            "the completion waits for the next frame's host phase"
        );

        app.begin_frame(&ctx);

        assert_eq!(
            app.state.external_launchers.detection,
            kairos_editor_core::DetectionState::Idle,
            "the detection completion landed on the next frame"
        );
    }

    /// One committed editor pass (the engine's `update` is the test's to call).
    fn ui_pass(
        app: &mut EditorApp,
        engine: &mut Engine,
        ctx: &egui::Context,
        events: Vec<egui::Event>,
        time: f64,
    ) {
        app.begin_frame(ctx);
        let mut input = raw_input();
        input.time = Some(time);
        input.events = events;
        let _ = kairos_editor_widgets::test_util::run_ui(&ctx, input, |ui| app.ui(engine, ui));
    }

    fn game_action(action: GameAction) -> Action {
        Action::Game(action)
    }

    /// The state tree's play intent is the only thing the clock listens to.
    /// Stopped and Paused freeze the virtual clock; Play resumes it; each Step
    /// buys exactly one `STEP_DELTA` update and freezes again.
    #[test]
    fn the_play_state_drives_the_virtual_clock_and_single_frame_steps() {
        let _guard = UI_LOCK.lock().unwrap_or_else(|error| error.into_inner());
        let mut app = build();
        let mut engine = Engine::headless();
        let ctx = egui::Context::default();

        ui_pass(&mut app, &mut engine, &ctx, Vec::new(), 0.0);
        assert_eq!(app.state.game.play, PlayMode::Stopped);
        assert!(
            engine.time().is_paused(),
            "a stopped editor boots with the virtual clock frozen"
        );

        app.pump({
            let mut out = UiOut::new();
            out.push(game_action(GameAction::TogglePlay));
            out
        });
        ui_pass(&mut app, &mut engine, &ctx, Vec::new(), 0.016);
        assert_eq!(app.state.game.play, PlayMode::Playing);
        assert!(
            !engine.time().is_paused(),
            "Play lets the virtual clock run"
        );

        app.pump({
            let mut out = UiOut::new();
            out.push(game_action(GameAction::TogglePause));
            out
        });
        ui_pass(&mut app, &mut engine, &ctx, Vec::new(), 0.032);
        assert_eq!(app.state.game.play, PlayMode::Paused);
        assert!(engine.time().is_paused(), "Pause freezes the virtual clock");

        for step in 0..2 {
            app.pump({
                let mut out = UiOut::new();
                out.push(game_action(GameAction::Step));
                out
            });
            ui_pass(
                &mut app,
                &mut engine,
                &ctx,
                Vec::new(),
                0.048 + step as f64 * 0.016,
            );
            assert_eq!(app.state.game.play, PlayMode::Paused);
            assert_eq!(engine.time().pending_steps(), 1);

            engine.update();
            assert_eq!(
                engine.time().delta_time(),
                kairos_engine::time::STEP_DELTA,
                "Next Frame advances exactly one step frame"
            );
            engine.update();
            assert_eq!(
                engine.time().delta_time(),
                std::time::Duration::ZERO,
                "the clock is frozen again after the one stepped frame"
            );
        }
    }

    /// The Play button is an ordinary egui widget: a real click through the
    /// whole editor pass reaches the reducer and resumes the clock.
    #[test]
    fn clicking_the_play_button_resumes_the_virtual_clock() {
        let _guard = UI_LOCK.lock().unwrap_or_else(|error| error.into_inner());
        let mut app = build();
        let mut engine = Engine::headless();
        let ctx = egui::Context::default();

        ui_pass(&mut app, &mut engine, &ctx, Vec::new(), 0.0);
        let rect = ctx
            .read_response(egui::Id::unique(("play_toolbar", "play")))
            .expect("the Play button has a response")
            .rect;
        let center = rect.center();

        ui_pass(
            &mut app,
            &mut engine,
            &ctx,
            vec![
                egui::Event::PointerMoved(center),
                egui::Event::PointerButton {
                    pos: center,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
            0.016,
        );
        ui_pass(
            &mut app,
            &mut engine,
            &ctx,
            vec![egui::Event::PointerButton {
                pos: center,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            }],
            0.032,
        );

        assert_eq!(app.state.game.play, PlayMode::Playing);
        assert!(!engine.time().is_paused());
    }

    /// The Game panel's measured pixel size is mirrored into `GameView.size`;
    /// closing the panel narrows it to `0 × 0`, which makes the host build no
    /// Game pass.
    #[test]
    fn the_game_view_size_follows_the_game_panel() {
        let _guard = UI_LOCK.lock().unwrap_or_else(|error| error.into_inner());
        let mut app = build();
        let mut engine = Engine::headless();
        let ctx = egui::Context::default();
        assert!(
            app.state.layout.is_open(panels::GAME),
            "a first-run layout now includes the Game panel"
        );

        ui_pass(&mut app, &mut engine, &ctx, Vec::new(), 0.0);
        let size = engine.world.resource::<GameView>().size;
        assert!(
            size.is_renderable(),
            "the active Game panel measured a view"
        );
        assert_eq!(
            (size.width, size.height),
            app.state.game.view_size,
            "the panel's pixel request is what the host writes to GameView.size"
        );

        app.pump({
            let mut out = UiOut::new();
            out.push(Action::Layout(LayoutAction::ClosePanel {
                panel: panels::GAME,
            }));
            out
        });
        ui_pass(&mut app, &mut engine, &ctx, Vec::new(), 0.016);
        assert_eq!(
            engine.world.resource::<GameView>().size,
            ViewportSize::new(0, 0),
            "a closed Game panel asks the host for no render target"
        );
    }

    /// Unity's two toggles: Play enters and leaves play mode (leaving asks for
    /// the demo reset); Pause freezes and a second Pause resumes.
    #[test]
    fn play_and_pause_are_toggles_the_second_press_stops_or_resumes() {
        let _guard = UI_LOCK.lock().unwrap_or_else(|error| error.into_inner());
        let mut app = build();
        let mut engine = Engine::headless();
        let ctx = egui::Context::default();
        ui_pass(&mut app, &mut engine, &ctx, Vec::new(), 0.0);

        let press = |action: GameAction, time: f64, app: &mut EditorApp, engine: &mut Engine| {
            app.pump({
                let mut out = UiOut::new();
                out.push(game_action(action));
                out
            });
            ui_pass(app, engine, &ctx, Vec::new(), time);
        };

        press(GameAction::TogglePlay, 0.016, &mut app, &mut engine);
        assert_eq!(app.state.game.play, PlayMode::Playing);
        assert!(!engine.time().is_paused());

        press(GameAction::TogglePause, 0.032, &mut app, &mut engine);
        assert_eq!(app.state.game.play, PlayMode::Paused);
        assert!(engine.time().is_paused());

        press(GameAction::TogglePause, 0.048, &mut app, &mut engine);
        assert_eq!(app.state.game.play, PlayMode::Playing);
        assert!(!engine.time().is_paused());

        press(GameAction::TogglePlay, 0.064, &mut app, &mut engine);
        assert_eq!(app.state.game.play, PlayMode::Stopped);
        assert_eq!(app.state.game.reset_requests, 1);
        assert!(engine.time().is_paused());
    }

    /// Pause can be pressed before Play. It stays armed while stopped and the
    /// next Play enters play mode already paused on the first frame.
    #[test]
    fn pause_pressed_while_stopped_holds_the_first_play_frame() {
        let _guard = UI_LOCK.lock().unwrap_or_else(|error| error.into_inner());
        let mut app = build();
        let mut engine = Engine::headless();
        let ctx = egui::Context::default();
        ui_pass(&mut app, &mut engine, &ctx, Vec::new(), 0.0);

        let press = |action: GameAction, time: f64, app: &mut EditorApp, engine: &mut Engine| {
            app.pump({
                let mut out = UiOut::new();
                out.push(game_action(action));
                out
            });
            ui_pass(app, engine, &ctx, Vec::new(), time);
        };

        press(GameAction::TogglePause, 0.016, &mut app, &mut engine);
        assert_eq!(app.state.game.play, PlayMode::Stopped);
        assert!(
            app.state.game.pause_armed,
            "Pause stays armed while stopped"
        );
        assert!(app.state.game.pause_toggle_on());
        assert!(engine.time().is_paused());

        press(GameAction::TogglePlay, 0.032, &mut app, &mut engine);
        assert_eq!(app.state.game.play, PlayMode::Paused);
        assert!(app.state.game.pause_toggle_on());
        assert!(
            engine.time().is_paused(),
            "Play starts held on the first frame"
        );
        assert_eq!(app.state.game.step_requests, 0);

        press(GameAction::TogglePause, 0.048, &mut app, &mut engine);
        assert_eq!(app.state.game.play, PlayMode::Playing);
        assert!(!engine.time().is_paused());
    }

    /// Unity/Tuanjie's default layout: Game and Scene share one tab group and
    /// the Game view is the one in front.
    #[test]
    fn the_default_layout_shows_game_in_the_scene_tab_group() {
        let app = build();
        let scene = app.host.id_of(panels::SCENE).expect("scene instance");
        let game = app.host.id_of(panels::GAME).expect("game instance");

        let leaf = app
            .dock
            .main_surface()
            .nodes
            .iter()
            .find_map(|node| match node {
                kairos_editor_docking::tree::Node::Leaf(leaf) if leaf.tabs.contains(&game) => {
                    Some(leaf)
                }
                _ => None,
            })
            .expect("the Game panel has a default tab");

        assert!(
            leaf.tabs.contains(&scene),
            "Game and Scene share a tab group"
        );
        assert_eq!(
            leaf.tabs[leaf.active.0], game,
            "the Game panel is the active default tab"
        );
    }

    #[test]
    fn library_publish_refreshes_the_catalog_and_project_only_for_project_changes() {
        use crate::asset_library::{contracts, scan, service::tests::write_mini_library};
        let root = tempfile::tempdir().unwrap();
        let library = tempfile::tempdir().unwrap();
        let id = write_mini_library(library.path());
        let snapshot = scan::scan_local_library(
            root.path(),
            library.path(),
            Some(id),
            &contracts::builtin_contracts(),
        )
        .unwrap();
        for project_changed in [false, true] {
            let action = Action::AssetLibraries(AssetLibrariesAction::PublishCompleted {
                request: 1,
                result: Ok(kairos_editor_core::PublishOutcome {
                    library: id,
                    library_name: snapshot.manifest.name.clone(),
                    revision: snapshot.revision.as_str().to_owned(),
                    added: 1,
                    updated: 0,
                    unchanged: 0,
                    files_written: 2,
                    snapshot: Box::new(snapshot.clone()),
                    locations: Vec::new(),
                    project_changed,
                }),
            });
            assert_eq!(library_records_changed(&action), project_changed);
            assert_eq!(may_change_project_records(&action), project_changed);
        }
    }

    #[test]
    fn a_bound_local_library_is_scanned_through_the_app_inbox() {
        use kairos_editor_asset_library::{BindingScope, BindingsFile, LibraryBinding};

        scratch_style_root();
        let root = fresh_root("asset-libraries-boot");
        let library = tempfile::tempdir().expect("library temp dir");
        let id = crate::asset_library::service::tests::write_mini_library(library.path());
        let mut file = BindingsFile::default();
        file.upsert(LibraryBinding::local(id, library.path()));
        crate::asset_library::bindings::write_bindings(&root, BindingScope::Local, &file)
            .expect("write the local binding");

        let ctx = egui::Context::default();
        let mut app = EditorApp::with_root(&ctx, root);
        app.begin_frame(&ctx);
        assert_eq!(app.state.asset_libraries.libraries.len(), 1);
        assert!(app.state.asset_libraries.libraries[0].scanning);

        // The scan runs on a worker; poll it through ordinary editor frames.
        for _ in 0..500 {
            let row = &app.state.asset_libraries.libraries[0];
            if row.snapshot.is_some() && !row.scanning {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
            app.begin_frame(&ctx);
        }

        let row = &app.state.asset_libraries.libraries[0];
        let snapshot = row.snapshot.as_ref().expect("the scan completed");
        assert_eq!(row.error, None);
        assert_eq!(snapshot.entries.len(), 2);
        assert_eq!(snapshot.importable_count(), 2);
    }

    fn wait_until(
        app: &mut EditorApp,
        ctx: &egui::Context,
        mut ready: impl FnMut(&EditorApp) -> bool,
    ) {
        for _ in 0..500 {
            if ready(app) {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
            app.begin_frame(ctx);
        }
        panic!("the background host work did not finish within five seconds");
    }

    #[test]
    fn importing_a_library_entry_copies_the_closure_writes_meta_provenance_and_rescans_project() {
        use kairos_editor_asset_library::{BindingScope, BindingsFile, LibraryBinding};

        scratch_style_root();
        let root = fresh_root("asset-library-import");
        let library = tempfile::tempdir().expect("library temp dir");
        let id = crate::asset_library::service::tests::write_mini_library(library.path());
        let mut file = BindingsFile::default();
        file.upsert(LibraryBinding::local(id, library.path()));
        crate::asset_library::bindings::write_bindings(&root, BindingScope::Local, &file)
            .expect("write the local binding");

        let ctx = egui::Context::default();
        let mut app = EditorApp::with_root(&ctx, root.clone());
        app.begin_frame(&ctx);
        wait_until(&mut app, &ctx, |app| {
            app.state
                .asset_libraries
                .libraries
                .get(0)
                .is_some_and(|row| row.snapshot.is_some() && !row.scanning)
        });
        let guid = app.state.asset_libraries.libraries[0]
            .snapshot
            .as_ref()
            .unwrap()
            .entries
            .iter()
            .find(|entry| entry.path.as_str() == "materials/brick.mat")
            .expect("the mini library has a material")
            .guid;

        apply(
            &mut app,
            Action::AssetLibraries(AssetLibrariesAction::ImportDialogRequested {
                library: id,
                guids: vec![guid],
                destination: String::from("res/env"),
            }),
            &ctx,
        );
        wait_until(&mut app, &ctx, |app| {
            app.state
                .asset_libraries
                .import_dialog
                .as_ref()
                .is_some_and(|dialog| dialog.plan.is_some() && !dialog.phase.busy())
        });
        let plan = app.state.asset_libraries.import_dialog.as_ref().unwrap();
        let plan = plan.plan.as_ref().unwrap();
        assert!(!plan.is_blocked(), "{:?}", plan.blockers);
        assert_eq!(plan.entries.len(), 2);
        assert_eq!(plan.files.len(), 4);
        assert!(plan.can_import());
        apply(
            &mut app,
            Action::AssetLibraries(AssetLibrariesAction::ImportConfirmRequested),
            &ctx,
        );
        wait_until(&mut app, &ctx, |app| {
            app.state.asset_libraries.import_dialog.is_none()
        });
        assert!(
            app.state
                .asset_libraries
                .notice
                .as_deref()
                .is_some_and(|notice| notice.contains("Imported 2 asset(s) (4 file(s))")),
            "{:?}",
            app.state.asset_libraries.notice
        );
        for relative in [
            "res/env/materials/brick.mat",
            "res/env/materials/brick.mat.meta",
            "res/env/shaders/light.wgsl",
            "res/env/shaders/light.wgsl.meta",
        ] {
            assert!(
                root.join(relative).is_file(),
                "{relative} was copied into the project"
            );
        }
        assert!(
            !root.join("kairos.library-imports.toml").exists(),
            "the obsolete ledger file is not written"
        );
        assert_eq!(
            app.state.asset_libraries.imported_path(id, guid),
            Some("res/env/materials/brick.mat")
        );
        let catalog = kairos_engine::asset::project::AssetCatalog::load(&root)
            .expect("the copied assets rebuild the project catalog");
        assert_eq!(catalog.len(), 2);
        assert!(catalog.get(guid).is_some());
        let provenance = catalog
            .get(guid)
            .unwrap()
            .library
            .as_ref()
            .expect("the imported asset's own .meta records the Library origin");
        assert_eq!(provenance.library, id.to_string());
        assert_eq!(provenance.library_name, "Mini");
        assert_eq!(provenance.entry, guid);
        assert!(!provenance.base.is_empty());
        assert!(!provenance.revision.is_empty());

        // The successful import asks for a project rescan; the new files become
        // ordinary project rows and the first imported asset becomes the focus.
        let imported_path =
            kairos_editor_core::project::RelPath::parse("res/env/materials/brick.mat").unwrap();
        wait_until(&mut app, &ctx, |app| {
            app.state.project.tree.find(&imported_path).is_some()
                && app.state.project.view.selection.contains(&imported_path)
        });
    }

    #[test]
    fn asset_library_initialize_existing_directory_cancel_then_confirm_runs_through_editor_frames()
    {
        use crate::asset_library::{bindings, service};
        use kairos_editor_asset_library::{IndexState, LIBRARY_INDEX_FILE, LIBRARY_MANIFEST_FILE};
        use kairos_editor_core::asset_libraries::InitializeAction as I;
        use std::fs;
        scratch_style_root();
        let project = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        let root = project.path();
        let directory = other.path();
        service::tests::write_mini_library(directory);
        fs::remove_file(directory.join(LIBRARY_MANIFEST_FILE)).unwrap();
        let ctx = egui::Context::default();
        let mut app = EditorApp::with_root(&ctx, root.to_owned());
        app.begin_frame(&ctx);
        let send = |app: &mut EditorApp, action| {
            apply(
                app,
                Action::AssetLibraries(AssetLibrariesAction::Initialize(action)),
                &ctx,
            )
        };
        for cancel in [true, false] {
            send(
                &mut app,
                I::Open {
                    directory: directory.into(),
                },
            );
            send(
                &mut app,
                I::Edit {
                    name: "Existing Kit".into(),
                    content_root: "assets".into(),
                },
            );
            send(&mut app, I::Preview);
            wait_until(&mut app, &ctx, |app| {
                app.state
                    .asset_libraries
                    .initialization
                    .as_ref()
                    .is_some_and(|d| !d.phase.busy())
            });
            let dialog = app.state.asset_libraries.initialization.as_ref().unwrap();
            let plan = dialog
                .preview
                .as_ref()
                .unwrap_or_else(|| panic!("{:?}", dialog.error));
            assert_eq!(plan.snapshot.importable_count(), 2);
            assert!(plan.can_install());
            assert!(!directory.join(LIBRARY_MANIFEST_FILE).exists());
            assert!(!directory.join(LIBRARY_INDEX_FILE).exists());
            if cancel {
                send(&mut app, I::Cancel);
                assert!(app.state.asset_libraries.initialization.is_none());
                assert!(bindings::load_binding_files(root).bindings.is_empty());
            } else {
                let id = dialog.id;
                send(&mut app, I::Confirm);
                wait_until(&mut app, &ctx, |app| {
                    app.state.asset_libraries.library(id).is_some()
                });
                let snapshot = app
                    .state
                    .asset_libraries
                    .library(id)
                    .unwrap()
                    .snapshot
                    .as_ref()
                    .unwrap();
                assert_eq!(snapshot.manifest.name, "Existing Kit");
                assert_eq!(snapshot.index_state, IndexState::Fresh);
                assert_eq!(bindings::load_binding_files(root).bindings[0].1.id, id);
            }
        }
    }

    #[test]
    fn asset_library_project_inspection_update_and_manager_publish_preview_use_current_selection() {
        use crate::asset_library::{bindings, contracts, imports, scan, service};
        use kairos_editor_asset_library::{
            BindingScope, BindingsFile, ImportDestination, LibraryBinding, UpdateVerdict,
        };
        use kairos_editor_core::{AssetLibrariesAction as A, project::RelPath};
        use std::fs;
        scratch_style_root();
        let project = tempfile::tempdir().unwrap();
        let lib = tempfile::tempdir().unwrap();
        let root = project.path();
        let library = service::tests::write_mini_library(lib.path());
        let binding = LibraryBinding::local(library, lib.path());
        let mut file = BindingsFile::default();
        file.upsert(binding.clone());
        bindings::write_bindings(root, BindingScope::Local, &file).unwrap();
        let contracts = contracts::builtin_contracts();
        let snapshot =
            scan::scan_local_library(root, lib.path(), Some(library), &contracts).unwrap();
        let entry = snapshot.entry_by_path("materials/brick.mat").unwrap().guid;
        let shader = snapshot.entry_by_path("shaders/light.wgsl").unwrap().guid;
        let plan = imports::plan_import_for_project(
            root,
            &snapshot,
            &[entry],
            &ImportDestination::parse("res").unwrap(),
            true,
            &contracts,
        )
        .unwrap();
        imports::execute_import(root, &binding, &snapshot, &plan, &contracts, None).unwrap();
        let source = lib.path().join("assets/materials/brick.mat");
        let current = fs::read_to_string(&source).unwrap() + "\n# review\n";
        fs::write(&source, &current).unwrap();
        fs::write(
            lib.path().join("assets/shaders/light.wgsl"),
            "// updated separately",
        )
        .unwrap();
        let local = "res/materials/brick.mat";
        let local_shader = "res/shaders/light.wgsl";
        let original = fs::read(root.join(local_shader)).unwrap();
        let ctx = egui::Context::default();
        let mut app = EditorApp::with_root(&ctx, root.to_owned());
        app.begin_frame(&ctx);
        wait_until(&mut app, &ctx, |app| {
            let state = &app.state.asset_libraries;
            state
                .library(library)
                .is_some_and(|r| r.snapshot.is_some() && !r.scanning)
                && state.imported_path(library, entry) == Some(local)
                && app
                    .state
                    .project
                    .tree
                    .find(&RelPath::parse(local).unwrap())
                    .is_some()
        });
        let send = |app: &mut EditorApp, action| apply(app, Action::AssetLibraries(action), &ctx);
        send(&mut app, A::CheckAssetUpdatesRequested { library, entry });
        wait_until(&mut app, &ctx, |app| {
            app.state
                .asset_libraries
                .update_dialog
                .as_ref()
                .is_some_and(|d| !d.phase.busy())
        });
        let s = &app.state.asset_libraries;
        let dialog = s.update_dialog.as_ref().unwrap();
        assert_eq!(dialog.plan.as_ref().unwrap().entries.len(), 1);
        assert_eq!(
            s.checked_verdict(
                app.state.project.tree.revision(),
                s.provenance_for_path(local).unwrap()
            ),
            Some(UpdateVerdict::FastForward)
        );
        send(&mut app, A::UpdateApplyRequested);
        wait_until(&mut app, &ctx, |app| {
            app.state.asset_libraries.update_dialog.is_none()
        });
        assert_eq!(fs::read_to_string(root.join(local)).unwrap(), current);
        assert_eq!(fs::read(root.join(local_shader)).unwrap(), original);
        assert_eq!(
            app.state.asset_libraries.imported_path(library, shader),
            Some(local_shader)
        );
        app.state.project.view.selection =
            std::collections::BTreeSet::from([RelPath::parse(local_shader).unwrap()]);
        send(&mut app, A::PublishSelectionRequested { library });
        wait_until(&mut app, &ctx, |app| {
            app.state
                .asset_libraries
                .publish_dialog
                .as_ref()
                .is_some_and(|d| !d.phase.busy())
        });
        let dialog = app.state.asset_libraries.publish_dialog.as_ref().unwrap();
        let plan = dialog
            .plan
            .as_ref()
            .expect("manager opens a publish preview");
        assert_eq!(plan.library, library);
        assert_eq!(plan.entries.len(), 1);
        assert_eq!(plan.entries[0].guid, shader);
        send(&mut app, A::PublishCancelRequested);
        assert_eq!(
            fs::read_to_string(lib.path().join("assets/shaders/light.wgsl")).unwrap(),
            "// updated separately"
        );
    }

    #[test]
    fn asset_library_reimport_preview_cancel_confirm_and_refresh_run_through_editor_frames() {
        use crate::asset_library::{bindings, contracts, imports, scan, service};
        use kairos_editor_asset_library::{
            AssetGuid, BindingScope, BindingsFile, ImportDestination, LibraryBinding, UpdateVerdict,
        };
        use kairos_editor_core::AssetLibrariesAction as A;
        use std::fs;

        scratch_style_root();
        let project = tempfile::tempdir().unwrap();
        let library = tempfile::tempdir().unwrap();
        let root = project.path();
        let id = service::tests::write_mini_library(library.path());
        let binding = LibraryBinding::local(id, library.path());
        let mut file = BindingsFile::default();
        file.upsert(binding.clone());
        bindings::write_bindings(root, BindingScope::Local, &file).unwrap();
        let contracts = contracts::builtin_contracts();
        let initial = scan::scan_local_library(root, library.path(), Some(id), &contracts).unwrap();
        let entry = initial.entry_by_path("materials/brick.mat").unwrap().guid;
        let shader = initial.entry_by_path("shaders/light.wgsl").unwrap().guid;
        let plan = imports::plan_import_for_project(
            root,
            &initial,
            &[entry],
            &ImportDestination::parse("res").unwrap(),
            true,
            &contracts,
        )
        .unwrap();
        imports::execute_import(root, &binding, &initial, &plan, &contracts, None).unwrap();

        let new = AssetGuid::new();
        let assets = library.path().join("assets");
        let path = assets.join("materials/brick.mat");
        let text = fs::read_to_string(&path).unwrap();
        fs::write(path, text.replace(&shader.to_string(), &new.to_string())).unwrap();
        fs::write(assets.join("shaders/next.wgsl"), "// next").unwrap();
        let meta = fs::read_to_string(assets.join("shaders/light.wgsl.meta")).unwrap();
        fs::write(
            assets.join("shaders/next.wgsl.meta"),
            meta.replace(&shader.to_string(), &new.to_string()),
        )
        .unwrap();

        let ctx = egui::Context::default();
        let mut app = EditorApp::with_root(&ctx, root.to_owned());
        app.begin_frame(&ctx);
        wait_until(&mut app, &ctx, |app| {
            app.state
                .asset_libraries
                .library(id)
                .is_some_and(|row| row.snapshot.is_some() && !row.scanning)
        });
        let send = |app: &mut EditorApp, action| apply(app, Action::AssetLibraries(action), &ctx);
        let verdict = |app: &EditorApp| {
            let dialog = app.state.asset_libraries.update_dialog.as_ref()?;
            if dialog.phase.busy() {
                return None;
            }
            Some(
                dialog
                    .plan
                    .as_ref()?
                    .entries
                    .iter()
                    .find(|row| row.guid == entry)?
                    .verdict,
            )
        };
        send(&mut app, A::CheckForUpdatesRequested { library: id });
        wait_until(&mut app, &ctx, |app| {
            verdict(app) == Some(UpdateVerdict::NeedsReimport)
        });
        let preview = |app: &EditorApp| {
            app.state
                .asset_libraries
                .import_dialog
                .as_ref()
                .is_some_and(|dialog| {
                    !dialog.phase.busy()
                        && dialog.plan.as_ref().is_some_and(|plan| plan.can_import())
                })
        };
        let material = root.join("res/materials/brick.mat");
        let before = fs::read(&material).unwrap();
        let next = "res/materials/shaders/next.wgsl";
        for cancel in [true, false] {
            send(&mut app, A::ReimportRequested { entry });
            wait_until(&mut app, &ctx, preview);
            send(&mut app, A::ImportFolderRequested);
            wait_until(&mut app, &ctx, preview);
            if cancel {
                send(&mut app, A::ImportCancelRequested);
                assert_eq!(verdict(&app), Some(UpdateVerdict::NeedsReimport));
                assert!(app.state.asset_libraries.import_dialog.is_none());
                assert_eq!(fs::read(&material).unwrap(), before);
                assert!(!root.join(next).exists());
            } else {
                send(&mut app, A::ImportConfirmRequested);
            }
        }
        wait_until(&mut app, &ctx, |app| {
            verdict(app) == Some(UpdateVerdict::UpToDate)
        });
        assert!(app.state.asset_libraries.import_dialog.is_none());
        assert_eq!(app.state.asset_libraries.imported_path(id, new), Some(next));
        assert!(root.join(next).is_file());
        assert!(
            fs::read_to_string(material)
                .unwrap()
                .contains(&new.to_string())
        );
    }

    #[test]
    fn asset_library_attach_can_cancel_before_confirming_a_sidecar_only_import() {
        use crate::asset_library::{bindings, imports::tests::Fixture};
        use kairos_editor_asset_library::{BindingScope, BindingsFile, ImportChoice};
        use kairos_editor_core::AssetLibrariesAction as A;
        use std::fs;
        scratch_style_root();
        let f = Fixture::new();
        let library = f.snapshot.manifest.id;
        let entry = f.shader_guid;
        let mut bindings = BindingsFile::default();
        bindings.upsert(f.binding());
        bindings::write_bindings(&f.project, BindingScope::Local, &bindings).unwrap();
        let here = "res/local.wgsl";
        for suffix in ["", ".meta"] {
            fs::copy(
                f.library
                    .join(format!("content/shaders/light.wgsl{suffix}")),
                f.project.join(format!("{here}{suffix}")),
            )
            .unwrap();
        }
        let sidecar = f.project.join(format!("{here}.meta"));
        let before = fs::read(&sidecar).unwrap();
        let ctx = egui::Context::default();
        let mut app = EditorApp::with_root(&ctx, f.project.clone());
        app.begin_frame(&ctx);
        wait_until(&mut app, &ctx, |app| {
            app.state
                .asset_libraries
                .library(library)
                .is_some_and(|r| r.snapshot.is_some() && !r.scanning)
        });
        let send = |app: &mut EditorApp, action| apply(app, Action::AssetLibraries(action), &ctx);
        for cancel in [true, false] {
            send(
                &mut app,
                A::ImportDialogRequested {
                    library,
                    guids: vec![entry],
                    destination: "res".into(),
                },
            );
            wait_until(&mut app, &ctx, |app| {
                app.state
                    .asset_libraries
                    .import_dialog
                    .as_ref()
                    .is_some_and(|d| {
                        !d.phase.busy()
                            && d.plan.as_ref().is_some_and(|p| {
                                p.conflicts.contains_key(&entry) && !p.can_import()
                            })
                    })
            });
            send(
                &mut app,
                A::ImportChoiceRequested {
                    entry,
                    choice: Some(ImportChoice::Attach),
                },
            );
            wait_until(&mut app, &ctx, |app| {
                app.state
                    .asset_libraries
                    .import_dialog
                    .as_ref()
                    .is_some_and(|d| {
                        !d.phase.busy()
                            && d.plan
                                .as_ref()
                                .is_some_and(|p| p.can_import() && p.files.is_empty())
                    })
            });
            assert_eq!(before, fs::read(&sidecar).unwrap());
            if cancel {
                send(&mut app, A::ImportCancelRequested);
                assert_eq!(before, fs::read(&sidecar).unwrap());
                assert!(
                    app.state
                        .asset_libraries
                        .imported_path(library, entry)
                        .is_none()
                );
            } else {
                send(&mut app, A::ImportConfirmRequested);
            }
        }
        wait_until(&mut app, &ctx, |app| {
            app.state.asset_libraries.imported_path(library, entry) == Some(here)
        });
        assert!(
            fs::read_to_string(sidecar)
                .unwrap()
                .contains(&library.to_string())
        );
        assert_eq!(fs::read(f.project.join(here)).unwrap(), b"// light");
    }
}
