//! Project slice: the editor's asset workspace (one root, its file tree and the
//! user's intent over it) plus the request/completion protocol that keeps file
//! system work out of the state tree.
//!
//! The model is M1's: [`ProjectTree`] is a snapshot of the root, [`ProjectView`]
//! is the persistable intent over it, and [`ScanPolicy`] is the data the walk is
//! configured with. What the reducer owns is the protocol: a request gets a
//! generation, the app walks in the background, and the completion is assembled
//! here — or discarded whole when it is stale.
//!
//! Everything in this module is pure data: no `std::fs`, no threads, no egui
//! (see `docs/adr/0008-editor-ui-architecture.md`).
//!
//! Three things stay separate even though they all make a node invisible:
//!
//! * **system dirs** (`Library`): scanned normally, ordered last at the root with
//!   their own node budget ([`ScanPolicy::system_dirs`]);
//! * **ignored** (`.kairosignore`): not in the snapshot at all ([`IgnoreRules`]);
//! * **hidden** (dot files, `.meta` companions): in the snapshot, not drawn by
//!   default ([`ProjectView::show_hidden`]).
//!
//! Requests and completions are named apart on purpose. A `*Requested` action
//! comes from the UI (or from boot); the app answers it with host work; the
//! host's answer is a completion named after what happened (`Scanned`). The UI
//! never fabricates a completion.

mod file_type;
mod fs;
mod ignore;
mod move_plan;
mod name;
pub mod references;
mod scan;
pub mod search;
mod selection;
pub mod tag;
mod tree;
mod view;

pub use file_type::{FileType, FileTypeRegistry, extension as file_extension};
pub use fs::{FsOp, FsOpId, FsOpKind, FsOutcome};
pub use ignore::{DEFAULT_IGNORE_LINES, IgnoreRules};
pub use kairos_file_family::{
    CreateEntry, CreateKind, InternalOpen, OpenDefault, OpenFallback, OpenIntent,
};
pub use move_plan::{Move, MovePlan, MoveRefusal, accepts_drop, plan_move};
pub use name::{FileName, MAX_NAME_BYTES, NameError};
pub use scan::{ScanEntry, ScanPolicy, ScanReason, ScanState};
pub use search::{
    LibraryHit, LibrarySearchIndex, LibrarySearchIssue, SearchCandidate, SearchQuery,
    SearchResults, SearchScope, search, search_with_libraries, search_with_tags,
};
pub use selection::SelectionGesture;
pub use tag::{FileTags, TagIndex, TagPath, TagPathError, TagState};
pub use tree::{AssembleReport, Node, NodeId, NodeKind, ProjectTree, RelPath, RelPathError};
pub use view::{
    CONTENT_ICON_DEFAULT, CONTENT_ICON_LIST, CONTENT_ICON_MAX, CONTENT_ICON_MIN_GRID, ProjectView,
    SelectMode, SortKey,
};

use std::path::PathBuf;

use crate::external_launchers::ResolvedTarget;

/// The project slice of [`EditorState`](crate::EditorState).
///
/// `root` is the only absolute path the slice stores: every other path is a
/// [`RelPath`] below it, so "open another project" is a data change rather than
/// a rewrite of the tree code (D9 in `docs/plan/project-panel`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ProjectState {
    /// Panel title / top bar. Derived from `root`'s last component at boot; it
    /// replaces the old `EditorState::project_name`.
    pub name: String,
    /// Absolute project root. Comes from the app's IO boundary (the working
    /// directory today, a project chooser later); core never calls `current_dir`.
    pub root: PathBuf,
    /// The walk's configuration: ignore rules, system directories, budgets.
    ///
    /// Reading `.kairosignore` is the app's IO, but the policy is core's data:
    /// the app sends [`ProjectAction::PolicyLoaded`] and the reducer puts the
    /// value into [`ProjectEffect::Scan`]. Keeping it here means a test can scan
    /// with a one-node budget, and a future project switcher changes data instead
    /// of threading a policy through every call.
    pub policy: ScanPolicy,
    /// Snapshot of the file system, rebuilt by every accepted scan.
    pub tree: ProjectTree,
    /// The file-type table: row labels and icons, which names hide, which move
    /// with a sidecar, and what the Create menu offers.
    ///
    /// Data, like `policy`: the M5 seam lives here so a rename's cluster rule and
    /// a delete's confirmation are table lookups rather than branches. A fake
    /// table drives the M5 acceptance test, and nothing outside `core` reads the
    /// built-in constants directly.
    pub file_types: FileTypeRegistry,
    /// User intent over the tree: expanded, active directory, selection, sort,
    /// split ratio, content icon size. Runtime-only; M4 persists the editor
    /// layout, not this (D13).
    pub view: ProjectView,
    /// Progress of the scan request/completion protocol.
    pub scan: ScanState,
    /// The derived file-Tag index and its load/edit protocol.
    ///
    /// The index is rebuilt from `.meta` sidecars and patched incrementally;
    /// it is a cache, never a second Tag table. See [`tag`] for the lifecycle.
    pub tags: TagState,
    pub references: references::ReferenceIndex,
    /// Id of the next file operation this slice will ask for.
    ///
    /// The reducer assigns it (the request names never come from the UI), the
    /// app echoes it back on completion, and it is what makes a log line
    /// attributable when the user rattles off several operations.
    pub next_fs_op: FsOpId,
    /// The most recent visible failure. A failure is state, not a log line: the
    /// status bar renders it, so it cannot disappear the way the legacy tree's
    /// `read_dir` errors did. Written by [`ProjectAction::Scanned`] (scan
    /// failures) and [`ProjectAction::Failed`] (a host operation the user
    /// asked for).
    pub error: Option<ProjectError>,
}

impl ProjectState {
    /// The slice for a project rooted at `root`.
    ///
    /// `root` is absolute (the app's IO boundary supplies it); the last path
    /// component names the project for the panel title. An empty root — a
    /// failed `current_dir` at boot — falls back to `"project"`.
    pub fn at(root: impl Into<PathBuf>) -> Self {
        let root = root.into();
        let name = root
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| String::from("project"));
        Self {
            name,
            root,
            ..Self::default()
        }
    }
}

/// A visible project failure (the last one wins).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProjectError {
    /// Message shown by the panel's status bar. The app formats it; core only
    /// carries it.
    pub message: String,
    /// Whether the next clean scan may clear it.
    ///
    /// Almost every failure may be superseded by a clean scan: the walk's own
    /// verdict, and a one-off host failure such as "cannot open this file" (the
    /// user asked once, and the message must not outlive the reason it was
    /// shown). A **file operation** failure is the exception: its completion
    /// always requests a rescan, so clearing it there would flash the message
    /// for two frames and leave the user without the reason nothing happened.
    /// It is cleared by the next successful operation instead.
    pub clears_on_scan: bool,
}

impl ProjectError {
    /// A one-off host failure (an open that failed): the next clean scan clears
    /// it.
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            clears_on_scan: true,
        }
    }

    /// A scan failure: the next clean scan clears it.
    pub fn from_scan(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            clears_on_scan: true,
        }
    }

    /// A failed file operation: survives the rescan its completion asks for.
    pub fn operation(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            clears_on_scan: false,
        }
    }
}

impl std::fmt::Display for ProjectError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

/// Intents the project panel and the app's host work produce.
#[derive(Clone, Debug, PartialEq)]
pub enum ProjectAction {
    /// Paths in the watcher batch immediately preceding a scan.
    RecordsChanged(Vec<RelPath>),
    RecordsLoaded {
        generation: u64,
        result: Result<Vec<(RelPath, references::FileFacts)>, String>,
    },
    /// The app read the project root's `.kairosignore` (and seeded it when it
    /// was missing). Must be applied before the first [`Self::ScanRequested`].
    PolicyLoaded { policy: ScanPolicy },
    /// Ask the host to scan the project. The generation is assigned by the
    /// reducer, not by the caller, so two requests cannot share one id.
    ScanRequested {
        reason: ScanReason,
        /// Path to reveal (and expand to) once the result lands, e.g. after a
        /// rename or a create. `None` leaves a reveal that is still pending
        /// alone: a watcher rescan must not cancel the path a rename asked to
        /// show.
        focus: Option<RelPath>,
    },
    /// A scan finished. A completion whose generation is not the current one
    /// is stale and is discarded whole — a slow scan must never overwrite a
    /// newer tree.
    Scanned {
        generation: u64,
        entries: Vec<ScanEntry>,
        truncated: bool,
        elapsed_ms: u64,
        /// Nodes below the system roots, counted by the walker for the log
        /// line (the tree recomputes it for the status bar; one integer is
        /// cheaper than making the log wait for the reducer).
        library_nodes: usize,
        /// Directories the walk could not read, aggregated by the app (one line
        /// per directory, capped). Empty on a clean scan; anything here is shown
        /// by the status bar rather than only logged.
        errors: Vec<String>,
    },
    /// Change the selection.
    ///
    /// `Replace` is the plain click; `Toggle` is Ctrl+click; `Range` is
    /// Shift+click, where `paths` is exactly `[anchor, focus]` and the reducer
    /// resolves the interval over the visible rows (the row order is the tree's,
    /// which is why this stays a core rule and is testable without egui).
    /// Paths the tree does not have are ignored, so a stale click cannot leave a
    /// selection pointing at nothing.
    ///
    /// This is the tree's gesture: a single Replace (or a Range's focus) also
    /// moves [`ProjectView::active`] to the picked item's directory. The content
    /// pane uses [`Self::SelectContent`] instead, which has the same selection
    /// rules but leaves `active` where it is.
    Select {
        paths: Vec<RelPath>,
        mode: SelectMode,
    },
    /// Change the selection from the content pane (the grid/list or a search
    /// result) instead of from the tree.
    ///
    /// The selection rules are [`Self::Select`]'s — a plain click replaces,
    /// Ctrl+click toggles, missing paths are ignored, the anchor follows the
    /// same rule — with one exception that is the whole reason this action
    /// exists: it **never moves [`ProjectView::active`]**. Browsing a search's
    /// hits or the contents of "the active folder" must not re-target that
    /// folder on every click; only the tree row click and `Navigate` use
    /// `Select`, which keeps its "the content pane follows the pick" rule.
    ///
    /// `Range` is treated as `Replace`: the content pane's visible order is
    /// its own (grid cells or a flat search result list, not tree rows), so the
    /// panel expands a Shift range over that order and sends the resulting
    /// paths as a `Replace`. A `Range` that reaches the reducer anyway selects
    /// exactly the paths it names — no tree-row interval is computed — and
    /// still leaves `active` alone.
    SelectContent {
        paths: Vec<RelPath>,
        mode: SelectMode,
    },
    /// Bring an existing path into view without changing the selection.
    ///
    /// This is the "frame selected" gesture the Project panel uses when a
    /// search ends with a result still selected: expand every ancestor folder
    /// and make the content pane show the path's containing folder (the
    /// parent for both files and folders), so the entry itself is visible and
    /// highlighted in both panes. When `path` is still selected, the anchor
    /// follows it; other selected paths are left alone. A path the tree does
    /// not have is ignored.
    Locate { path: RelPath },
    /// Expand or collapse one folder: the triangle's half of the tree's
    /// two-hit-area rule (N1). Files are not expandable, and a path that is not
    /// in the tree is ignored.
    ToggleFolder { path: RelPath },
    /// Make `path` the active directory: the double-click on a folder and the
    /// breadcrumb's forward navigation (N1/N6). Sets `active`, expands the path
    /// and its ancestors, and selects it. A file, or a path that is not in the
    /// tree, is ignored.
    Navigate { path: RelPath },
    /// Open `path` with the resolved external launcher (M5). A pure request:
    /// the reducer resolves the user override / sniffed app / type default and
    /// answers with [`ProjectEffect::Open`] (or a pending chooser when the
    /// target is `Ask`); a host failure comes back as [`Self::Failed`].
    OpenRequested { path: RelPath },
    /// Open `path` with an explicitly chosen target for this one time (the
    /// Project menu's `Open With` submenu). The one-time target is used
    /// as-is: the settings table is not consulted or changed, and a missing
    /// program is not silently replaced. Files only; a folder or stale path is
    /// ignored. `Ask` is never offered by that menu; receiving it follows the
    /// same pending-chooser rule as [`Self::OpenRequested`].
    OpenWithRequested {
        path: RelPath,
        target: ResolvedTarget,
    },
    /// Ask the host for the native program picker behind the Project menu's
    /// `Open With ▸ Choose program…`. The choice opens the file once and is
    /// never written as an External Launchers override. Files only.
    OpenWithBrowseRequested { path: RelPath },
    /// Show or hide dot files and `.meta` companions. They are in the tree
    /// either way; this only decides whether the panel draws them.
    SetShowHidden(bool),
    /// Whether the Project panel's search also includes matching entries from
    /// the bound Asset Libraries. Stored on [`ProjectView::include_libraries`]
    /// (the same lifetime as [`Self::SetShowHidden`]).
    SetIncludeLibraries(bool),
    /// Tag metadata that the project watcher saw change. Paths are files (not
    /// their `.meta` companions) whose tags must be read again.
    TagFilesChanged { files: Vec<RelPath> },
    /// Add one Tag to, or remove it from, every listed file. The reducer checks
    /// the paths against the current tree, then asks the host to edit their
    /// `.meta` sidecars; completion is [`Self::TagWriteCompleted`].
    SetTagRequested {
        paths: Vec<RelPath>,
        tag: TagPath,
        attach: bool,
    },
    /// A batch of `.meta` reads from the initial or incremental Tag index load.
    TagsLoaded {
        generation: u64,
        files: Vec<FileTags>,
        errors: Vec<String>,
    },
    /// A tag write finished. `updates` lists the files whose sidecars were
    /// changed (including unchanged-but-read files); a partial failure keeps
    /// those updates and reports the error separately.
    TagWriteCompleted {
        generation: u64,
        updates: Vec<FileTags>,
        error: Option<String>,
    },
    /// Collapse every folder (the toolbar's "collapse all"). `active` and
    /// `selection` survive: the user collapsed rows, not their place in the
    /// project.
    CollapseAll,
    /// Set the left column's fraction of the panel width (the splitter's drag
    /// end). Clamped to `0.15..=0.6`; NaN is ignored so a degenerate drag cannot
    /// poison the layout.
    SetTreeSplit(f32),
    /// Set the content pane's icon size (the status-bar slider's end, and the
    /// double-click reset to [`CONTENT_ICON_DEFAULT`]).
    ///
    /// `0.0` (and anything `<= 0.0`) is the one-column list; every other value
    /// is clamped to [`CONTENT_ICON_MIN_GRID`]`..=`[`CONTENT_ICON_MAX`]. NaN is
    /// ignored so a degenerate drag cannot poison the layout (the same rule as
    /// [`Self::SetTreeSplit`]).
    SetContentIconSize(f32),
    /// A host-side project failure the user should see (M2: opening a file
    /// failed). Writes [`ProjectState::error`]; the status bar renders it.
    Failed { message: String },

    // --- File operations: request -> effect -> completion (M3) ---
    /// Create one entry below `parent` (M3). `name` is the user's text without
    /// the template's extension; the reducer validates, appends the extension,
    /// and answers with [`ProjectEffect::Fs`]. A request that fails validation
    /// answers with [`ProjectState::error`] and no host work.
    CreateRequested {
        parent: RelPath,
        name: String,
        kind: CreateKind,
    },
    /// Rename one entry in place (M3). Only the name changes: moving is
    /// [`Self::MoveRequested`].
    RenameRequested { path: RelPath, name: String },
    /// Move entries below another directory (M3). The reducer de-duplicates the
    /// selection, rejects moving a folder into its own subtree, and leaves a
    /// same-name target to [`Self::Failed`]-style validation: nothing moves.
    MoveRequested {
        paths: Vec<RelPath>,
        target: RelPath,
    },
    /// Move entries to the recycle bin (M3, D5).
    ///
    /// The panel asks for this only after its confirmation dialog said yes (the
    /// dialog is panel state, T7). The reducer repeats the entry checks every
    /// mutation runs — de-duplicating a selection that names a folder and
    /// something inside it, dropping paths the tree no longer has — and never
    /// asks the host to delete the root, which is the project itself.
    DeleteRequested { paths: Vec<RelPath> },
    /// A file operation finished. The outcome says what changed, so the reducer
    /// can reveal the result and rewrite the view's prefixes; a failure is a
    /// visible error, and either way a rescan follows.
    FsCompleted {
        op: FsOpId,
        result: Result<FsOutcome, String>,
    },
    /// Show `path` in the OS file manager (M3).
    RevealRequested { path: RelPath },
    /// The user dragged project entries out of the editor window: hand them to
    /// the OS so another application (Blender, Finder, ...) can accept the
    /// drop. The panel emits this the frame the pointer leaves the window; a
    /// pointer that stays inside is a move within the project and never reaches
    /// here. Entries the tree no longer has are dropped by the reducer.
    /// `preview_icon` is the icon file the panel drew for the payload; the OS
    /// drag uses it as the image that follows the pointer.
    DragOutRequested {
        paths: Vec<RelPath>,
        preview_icon: Option<PathBuf>,
    },
}

/// Host work for the project slice.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProjectEffect {
    LoadRecords {
        root: PathBuf,
        generation: u64,
        paths: Vec<(RelPath, bool)>,
    },
    /// Walk `root` with `policy` and answer with [`ProjectAction::Scanned`]. The
    /// effect carries the root and the policy because the executor has no access
    /// to the state tree.
    Scan {
        root: PathBuf,
        policy: ScanPolicy,
        generation: u64,
    },
    /// Open `path` under `root` with the resolved external launcher (M5).
    ///
    /// The reducer resolves the user's override, the sniffed application and the
    /// type default to plain [`ResolvedTarget`] data (see
    /// [`crate::external_launchers::effective_launcher`]); the host only spawns
    /// what it is handed. `intent` lets the file family decide whether that
    /// target opens the path as a document or imports it (a source family is
    /// importer input). The effect carries the root because the executor has no
    /// access to the state tree. A host failure is reported as
    /// [`ProjectAction::Failed`].
    Open {
        root: PathBuf,
        path: RelPath,
        target: ResolvedTarget,
        intent: OpenIntent,
    },
    /// Execute one file operation (M3); the answer is
    /// [`ProjectAction::FsCompleted`]. The effect carries the root for the same
    /// reason `Open` does.
    Fs(FsOp),
    /// Show `path` in the OS file manager (M3).
    Reveal { root: PathBuf, path: RelPath },
    /// Start a native OS drag session with `paths` under `root`. One-shot: the
    /// drop target belongs to another application, so the host has no
    /// completion to send back. The paths are handed to the OS exactly as the
    /// project tree names them; the gesture ends with the drop or cancel.
    /// `preview_icon` is the drag image (a file path); the host falls back to
    /// the app icon when it is missing or unreadable.
    DragOut {
        root: PathBuf,
        paths: Vec<RelPath>,
        preview_icon: Option<PathBuf>,
    },
    /// Read the tags in the `.meta` sidecars of `files`. The completion is
    /// [`ProjectAction::TagsLoaded`]; `generation` protects the index from a
    /// late answer after the tree or another load superseded it.
    LoadTags {
        root: PathBuf,
        generation: u64,
        files: Vec<RelPath>,
    },
    /// Apply one tag attach/detach to each named file's `.meta` (creating a
    /// metadata-only sidecar when the file has none). The completion is
    /// [`ProjectAction::TagWriteCompleted`].
    WriteTags {
        expected: std::collections::BTreeMap<RelPath, Option<references::AssetKey>>,
        root: PathBuf,
        generation: u64,
        files: Vec<RelPath>,
        tag: TagPath,
        attach: bool,
    },
}
