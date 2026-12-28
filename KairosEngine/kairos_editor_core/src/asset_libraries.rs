//! Asset Libraries state slice: which libraries this project is bound to, and
//! the metadata snapshot each binding currently has.
//!
//! This slice is **editor-only**. A binding only says "this project knows this
//! library"; its snapshot is metadata (entries + diagnostics), never file
//! bytes, and never enters the project catalog or the runtime asset sources.
//! An imported asset — once imports exist — is an ordinary project asset.
//!
//! Like the project slice, the reducer owns the protocol: the UI asks for a
//! refresh, the reducer assigns a generation and returns a host [`Effect`], and
//! the app's local-folder service answers with a completion in the same inbox.
//! A completion whose generation is not the current one is discarded whole, so
//! a slow scan can never overwrite a newer snapshot. All file IO stays in
//! `kairos_editor_app::asset_library`.
//!
//! Generation checks only decide which *state answer* wins; they do not make
//! concurrent host work safe. A local library therefore has one in-flight
//! request at a time: while its scan is running, another refresh or file
//! operation is refused before it can spawn a second worker on the same content
//! root and `kairos.library.index`.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use kairos_editor_asset_library::{
    AssetGuid, BindingScope, DependencySpec, ImportDestination, ImportPlan, LibraryBinding,
    LibraryId, LibrarySnapshot, LibrarySource, PublishPlan, UpdateChoice, UpdatePlan,
};

use crate::external_launchers::{
    BrowseTarget, ExternalLaunchersEffect, OpenFileRef, ResolvedTarget,
};
use crate::project::{
    CreateKind, FileName, FileTypeRegistry, Move, MovePlan, MoveRefusal, NodeKind, OpenIntent,
    ProjectTree, RelPath, ScanEntry, TagPath, plan_move,
};
use crate::{EditorState, Effect};

/// The Asset Libraries slice of [`EditorState`](crate::EditorState).
#[derive(Debug, Default)]
pub struct AssetLibrariesState {
    /// One state per valid binding, in binding order.
    pub libraries: Vec<LibraryBindingState>,
    /// Git libraries being fetched and validated right now. They are list
    /// placeholders, not bindings: they are not searched, edited or removed
    /// until the host answers with a valid snapshot.
    pub pending_git_adds: Vec<PendingLibraryAdd>,
    /// The most recent branch-list request for the Add Git dialog. The host
    /// answers asynchronously; a response for another URL is ignored.
    pub git_branches: Option<GitBranchProbe>,
    /// Binding-file problems (unreadable files, duplicate ids, parse errors)
    /// shown by the manager; these bindings are not in `libraries`.
    pub problems: Vec<String>,
    /// The most recent host failure that is not attached to one library row
    /// (for example writing a binding file failed).
    pub notice: Option<String>,
    /// Monotonic scan generation. A completion carries the generation of the
    /// request it answers; the reducer ignores every other value.
    pub next_generation: u64,
    /// Monotonic token for an Add Git transaction. It pairs the list
    /// placeholder with the host completion that replaces or removes it.
    pub next_add_request: u64,
    /// The open Import to Project dialog, if any. Planning and execution are
    /// host work; the dialog owns the last reviewed plan and the editable
    /// destination draft.
    pub import_dialog: Option<ImportDialog>,
    /// Monotonic token for import plan/execution requests. A late completion
    /// that does not match the dialog's current token is discarded.
    pub next_import_request: u64,
    /// Imported project assets whose own `.meta` records a Library origin. This
    /// maps a library entry identity to the project-relative file the import
    /// wrote, so the Project panel can show the source alongside the asset and
    /// replace its duplicate Library search hit with that one project item.
    pub imported_assets: Vec<ImportedAssetLocation>,
    /// The open Check for Updates dialog, if any.
    pub update_dialog: Option<UpdateDialog>,
    /// Monotonic token for update plan/execution requests.
    pub next_update_request: u64,
    /// The open Publish to Asset Library dialog, if any.
    pub publish_dialog: Option<PublishDialog>,
    /// Monotonic token for publish plan/execution requests.
    pub next_publish_request: u64,
}

impl AssetLibrariesState {
    /// The row for `library`, if this project has a valid binding for it.
    pub fn library(&self, library: LibraryId) -> Option<&LibraryBindingState> {
        self.libraries
            .iter()
            .find(|state| state.binding.id == library)
    }

    /// The project-relative path of an imported library entry, if this session
    /// or the project `.meta` provenance knows one.
    pub fn imported_path(&self, library: LibraryId, entry: AssetGuid) -> Option<&str> {
        self.imported_assets
            .iter()
            .find(|location| location.library == library && location.entry == entry)
            .map(|location| location.path.as_str())
    }

    /// The Library origin of the project file at `path`, if it was imported.
    pub fn provenance_for_path(&self, path: &str) -> Option<&ImportedAssetLocation> {
        self.imported_assets
            .iter()
            .find(|location| location.path == path)
    }
}

/// One imported library entry's current project-relative file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImportedAssetLocation {
    /// The source library.
    pub library: LibraryId,
    /// The source library's display name (kept on the asset's `.meta`).
    pub library_name: String,
    /// The originating library entry GUID (`LibraryOrigin::source`).
    pub entry: AssetGuid,
    /// Project-relative path with `/` separators.
    pub path: String,
}

/// The live state of one bound library.
#[derive(Debug)]
pub struct LibraryBindingState {
    /// The declaration as loaded from a binding file.
    pub binding: LibraryBinding,
    /// Which file the declaration came from (shared or machine-local).
    pub scope: BindingScope,
    /// The last **successful** snapshot (metadata only), if there is one.
    ///
    /// A transient refresh failure keeps this snapshot visible as "not
    /// updated". A manifest that now names another library drops it: an old
    /// snapshot must not stand in for a different library.
    pub snapshot: Option<LibrarySnapshot>,
    /// A scan (or the follow-up scan of a file operation) is in flight.
    ///
    /// While this is set, refresh and edit requests for this library are
    /// refused: the host may be reading the content root or rewriting
    /// `kairos.library.index`, and two workers on the same root would race even
    /// though the reducer would discard the older completion by generation.
    pub scanning: bool,
    /// The latest failure, if any. With a snapshot present this is the "not
    /// updated" reason; without one it is the scan error.
    pub error: Option<String>,
    /// The generation of the latest scan request for this row.
    pub generation: u64,
}

impl LibraryBindingState {
    /// A short label for diagnostics when there is no snapshot yet.
    pub fn display_name(&self) -> String {
        match &self.snapshot {
            Some(snapshot) => snapshot.manifest.name.clone(),
            None => self.binding.id.to_string(),
        }
    }
}

/// One in-flight Add Git Repository transaction shown as a placeholder row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingLibraryAdd {
    /// Token pairing this placeholder with the host's completion.
    pub request: u64,
    /// The repository URL being fetched.
    pub url: String,
    /// The branch, tag or commit selected for the binding.
    pub reference: Option<String>,
}

/// The state of the Add Git dialog's asynchronous branch lookup.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GitBranchProbe {
    /// The repository URL the branches belong to.
    pub url: String,
    /// Whether the host is still running `git ls-remote`.
    pub loading: bool,
    /// Branch names returned by the remote, sorted with the default first.
    pub branches: Vec<String>,
    /// The remote default branch, when the host reported it.
    pub default_branch: Option<String>,
    /// Why listing branches failed, if it did.
    pub error: Option<String>,
}

/// One open Import to Project dialog.
#[derive(Debug)]
pub struct ImportDialog {
    /// Token pairing this dialog's plan and execution host work.
    pub request: u64,
    /// The library whose snapshot is being imported from.
    pub library: LibraryId,
    /// The selected library entry GUIDs.
    pub guids: Vec<AssetGuid>,
    /// The project-relative destination the current plan was built for. The
    /// first plan uses the matched project directory when one exists; later
    /// plans use the folder chosen by the directory picker.
    pub destination: String,
    /// Whether optional source-family blocks are included.
    pub include_source_families: bool,
    /// A plan request is in flight.
    pub loading: bool,
    /// An import execution is in flight.
    pub in_flight: bool,
    /// The host's native destination folder picker is open.
    pub choosing_destination: bool,
    /// When the next plan contains no blockers, execute it immediately. Set
    /// after the user picked a destination from the Import button.
    pub execute_after_destination: bool,
    /// The last successfully read plan.
    pub plan: Option<ImportPlan>,
    /// Files fetched/staged for the in-flight import.
    pub progress_done: usize,
    /// Total files expected for the in-flight import.
    pub progress_total: usize,
    /// Inline validation / host error shown in the dialog.
    pub error: Option<String>,
}

/// What a successful import did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImportOutcome {
    /// The source library.
    pub library: LibraryId,
    /// The source library display name.
    pub library_name: String,
    /// The snapshot revision that was imported.
    pub revision: String,
    /// The destination directory.
    pub destination: String,
    /// Assets for which bytes were copied.
    pub copied_entries: usize,
    /// Files copied into the project.
    pub copied_files: usize,
    /// Entries that were already satisfied locally.
    pub already_present: usize,
    /// The library-entry → project-path rows written by this import.
    pub locations: Vec<ImportedAssetLocation>,
}

/// Why import execution did not complete.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ImportFailure {
    /// The project files, catalog or `.meta` provenance changed after the plan was
    /// reviewed. The dialog shows the freshly recomputed plan for confirmation.
    PlanChanged(Box<ImportPlan>),
    /// The host could not fetch, verify, stage or write the import.
    Failed(String),
}

/// One open Check for Updates dialog.
#[derive(Debug)]
pub struct UpdateDialog {
    /// Token pairing this dialog's plan and execution host work.
    pub request: u64,
    /// The library whose imported project assets are being checked.
    pub library: LibraryId,
    /// A plan request or execution is in flight.
    pub loading: bool,
    /// An update execution is in flight.
    pub in_flight: bool,
    /// The last successfully read update plan.
    pub plan: Option<UpdatePlan>,
    /// Explicit choices for conflict entries and vanished library entries.
    pub choices: BTreeMap<AssetGuid, UpdateChoice>,
    /// Inline validation / host error shown in the dialog.
    pub error: Option<String>,
}

/// One open Publish to Asset Library dialog.
#[derive(Debug)]
pub struct PublishDialog {
    /// Token pairing this dialog's plan and execution host work.
    pub request: u64,
    /// Project-relative paths selected in the Project panel (files or folders).
    pub paths: Vec<RelPath>,
    /// The chosen target library (local folder or writable Git branch).
    pub library: Option<LibraryId>,
    /// Target directory below the library content root.
    pub destination: String,
    /// A plan request or execution is in flight.
    pub loading: bool,
    /// A publish execution is in flight.
    pub in_flight: bool,
    /// The last successfully read publish plan.
    pub plan: Option<PublishPlan>,
    /// Optional Git commit message. Empty means the host generates one from
    /// the reviewed plan. Local folders ignore it.
    pub commit_message: String,
    /// Inline validation / host error shown in the dialog.
    pub error: Option<String>,
}

/// What a successful update did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UpdateOutcome {
    /// The library that was checked.
    pub library: LibraryId,
    /// The library display name at execution time.
    pub library_name: String,
    /// The snapshot revision the update was applied against.
    pub revision: String,
    /// Entries whose project file/definition was replaced from the library.
    pub taken: usize,
    /// Entries whose local bytes stayed and whose `.meta` base advanced.
    pub advanced: usize,
    /// Project paths of local copies saved before taking the library version.
    pub saved_copies: Vec<String>,
    /// Entries whose Library provenance was cleared.
    pub cleared_origins: usize,
    /// The current imported-asset cache rows for this library.
    pub locations: Vec<ImportedAssetLocation>,
    /// Whether project files or `.meta` records changed and need a rescan.
    pub project_changed: bool,
}

/// Why an update did not complete.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UpdateFailure {
    /// The project or library changed after the plan was reviewed. The dialog
    /// shows the fresh plan (and installs the fresh snapshot).
    PlanChanged {
        /// The freshly computed plan.
        plan: Box<UpdatePlan>,
        /// The fresh library snapshot the plan was built from.
        snapshot: Box<LibrarySnapshot>,
    },
    /// The host could not copy, rewrite or roll back an update.
    Failed(String),
}

/// What a successful publish did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PublishOutcome {
    /// The target library.
    pub library: LibraryId,
    /// The target library display name.
    pub library_name: String,
    /// The new library revision.
    pub revision: String,
    /// New entries added to the library.
    pub added: usize,
    /// Existing entries updated in the library.
    pub updated: usize,
    /// Entries already identical in the library.
    pub unchanged: usize,
    /// Files written into the library.
    pub files_written: usize,
    /// The freshly scanned snapshot with a regenerated index.
    pub snapshot: Box<LibrarySnapshot>,
    /// The current imported-asset cache rows for the target library.
    pub locations: Vec<ImportedAssetLocation>,
    /// Whether project `.meta` records changed and need a rescan.
    pub project_changed: bool,
}

/// Why a publish did not complete.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PublishFailure {
    /// The project or target library changed after the plan was reviewed.
    PlanChanged {
        /// The freshly computed plan.
        plan: Box<PublishPlan>,
        /// The fresh library snapshot the plan was checked against.
        snapshot: Box<LibrarySnapshot>,
    },
    /// The host could not write, index or roll back the publish.
    Failed(String),
}

/// Why a refresh did not produce a new snapshot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LibraryScanFailure {
    /// The manifest no longer names the bound `LibraryId` (or the scanned
    /// snapshot names another library). The previous snapshot is dropped: it
    /// may not continue to pose as this binding's current library.
    IdentityMismatch(String),
    /// The source could not be read right now (missing directory, permissions,
    /// malformed manifest, a temporary error). The last successful snapshot is
    /// kept and shown as "not updated".
    Unavailable(String),
    /// The source could not be reached, but the host still has the last
    /// successful snapshot on disk (for example a Git library while offline).
    /// The manager shows that snapshot as "not updated" instead of an empty
    /// row; `message` is the reason the refresh failed.
    UnavailableWithSnapshot {
        message: String,
        snapshot: Box<LibrarySnapshot>,
    },
}

/// One file operation in a local library's content root.
///
/// Paths are relative to `manifest.content_root`, exactly like the paths in a
/// [`LibrarySnapshot`]. The UI hands over validated names ([`FileName`]); the
/// reducer still refuses paths that are not in the current snapshot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LibraryFileOperation {
    /// Create one entry below `parent` (the content root when empty).
    Create {
        parent: RelPath,
        name: FileName,
        kind: CreateKind,
    },
    /// Rename one entry in place, keeping its parent and its sidecars.
    Rename { path: RelPath, name: FileName },
    /// Move entries and their sidecars to the OS recycle bin.
    Delete { paths: Vec<RelPath> },
    /// Move entries below one directory, keeping their names and sidecars.
    ///
    /// The [`Move`] is the normalized plan produced by `plan_move` over the
    /// current snapshot tree; it is the only constructor, so the host receives
    /// a validated move rather than a raw path pair.
    Move(Move),
    /// Add one Tag to, or remove it from, every named file's `.meta`.
    SetTag {
        paths: Vec<RelPath>,
        tag: TagPath,
        attach: bool,
    },
}

/// Intents produced by the Asset Libraries manager and by its host work.
#[derive(Clone, Debug, PartialEq)]
pub enum AssetLibrariesAction {
    /// Both binding files were read by the host at boot.
    Loaded {
        bindings: Vec<(BindingScope, LibraryBinding)>,
        problems: Vec<String>,
    },
    /// The user asked to add a local folder; the host shows the native picker.
    AddLocalFolderRequested,
    /// The host picked, validated, scanned and saved a new local binding.
    AddLocalCompleted {
        binding: LibraryBinding,
        snapshot: LibrarySnapshot,
    },
    /// The user asked to add a Git repository; the host fetches its manifest
    /// and index, checks the identity and writes a project-shared binding.
    AddGitRepositoryRequested {
        url: String,
        reference: Option<String>,
    },
    /// The host fetched, validated and saved a new Git binding.
    AddGitCompleted {
        request: u64,
        binding: LibraryBinding,
        snapshot: LibrarySnapshot,
    },
    /// A Git add failed. Removing the matching placeholder and reporting the
    /// reason happen together so the list never keeps a stuck pending row.
    AddGitFailed { request: u64, message: String },
    /// The Add Git dialog asked the host for the remote's branches.
    ListGitBranchesRequested { url: String },
    /// The host listed the remote's branches for an Add Git dialog.
    GitBranchesLoaded {
        url: String,
        branches: Vec<String>,
        default_branch: Option<String>,
    },
    /// The host could not list branches for a repository URL.
    GitBranchesFailed { url: String, message: String },
    /// The user asked to create a new local library. The host picks a parent
    /// folder, creates a new folder named after the library (manifest, index,
    /// `res` and `scripts`) there, then binds it.
    CreateLocalLibraryRequested { name: String },
    /// The host created and bound a new local library.
    CreateLocalLibraryCompleted {
        binding: LibraryBinding,
        snapshot: LibrarySnapshot,
    },
    /// A host operation outside a single row failed (binding-file write, ...).
    Failed { message: String },
    /// The user asked to rescan one library from its source. Refused with a
    /// notice while that library's previous scan/file operation is in flight.
    RefreshRequested { library: LibraryId },
    /// The user asked to rebuild a local library's stale checked-in
    /// `kairos.library.index` from its current `.meta` records and files.
    /// Refused with a notice while that library has a host request in flight.
    RepairIndexRequested { library: LibraryId },
    /// A scan answered its request.
    Scanned {
        library: LibraryId,
        generation: u64,
        result: Result<LibrarySnapshot, LibraryScanFailure>,
    },
    /// The user asked to remove one binding. Refused with a notice while that
    /// library is scanning, so its worker cannot outlive the binding and race
    /// a later re-add.
    RemoveRequested { library: LibraryId },
    /// The host removed the declaration from its binding file.
    Removed { library: LibraryId },
    /// The user asked to create an entry in the library's content root. Refused
    /// with a notice while the library is scanning.
    CreateEntryRequested {
        library: LibraryId,
        parent: RelPath,
        name: FileName,
        kind: CreateKind,
    },
    /// The user asked to rename an entry in the library's content root. Refused
    /// with a notice while the library is scanning.
    RenameEntryRequested {
        library: LibraryId,
        path: RelPath,
        name: FileName,
    },
    /// The user asked to trash entries in the library's content root. Refused
    /// with a notice while the library is scanning.
    DeleteEntriesRequested {
        library: LibraryId,
        paths: Vec<RelPath>,
    },
    /// Add or remove one Tag on files in this local Library. It changes the
    /// shared Library source through the same scanning/index gate as the other
    /// browser edits, so other projects see it after a Refresh.
    SetTagRequested {
        library: LibraryId,
        paths: Vec<RelPath>,
        tag: TagPath,
        attach: bool,
    },
    /// The user asked to open one real library file with its effective
    /// launcher. The browser never touches the OS; the reducer resolves the
    /// file family and answers with host work or a pending chooser question.
    OpenRequested { library: LibraryId, path: RelPath },
    /// Open one library file with a chosen target, this time only.
    OpenWithRequested {
        library: LibraryId,
        path: RelPath,
        target: ResolvedTarget,
    },
    /// The native picker behind `Open With -> Choose program…` for a library
    /// file.
    OpenWithBrowseRequested { library: LibraryId, path: RelPath },
    /// Show one library file in the OS file manager.
    RevealRequested { library: LibraryId, path: RelPath },
    /// The user dropped entries onto a folder in this local library.
    MoveEntriesRequested {
        library: LibraryId,
        paths: Vec<RelPath>,
        target: RelPath,
    },
    /// The user dragged entries out of the editor window: hand them to the OS
    /// so another application can accept the drop.
    DragOutRequested {
        library: LibraryId,
        paths: Vec<RelPath>,
        preview_icon: Option<PathBuf>,
    },
    /// A file operation failed before a fresh snapshot could be installed.
    FileOperationFailed {
        library: LibraryId,
        generation: u64,
        message: String,
    },
    /// The user asked to import one or more library entries into the project.
    /// The destination is project-relative (`""` is the project root).
    ImportDialogRequested {
        library: LibraryId,
        guids: Vec<AssetGuid>,
        destination: String,
    },
    /// Rebuild the preview for a new asset selection or source-family choice.
    ImportReplanRequested {
        guids: Vec<AssetGuid>,
        include_source_families: bool,
    },
    /// Close the import dialog (refused while execution is in flight).
    ImportCancelRequested,
    /// Confirming the reviewed plan asks the host to execute it.
    ImportConfirmRequested,
    /// The native destination picker answered for `request`; `None` means it
    /// was cancelled and the preview stays open unchanged.
    ImportDestinationChosen {
        request: u64,
        result: Result<Option<String>, String>,
    },
    /// The host read the project catalog `.meta` records and reports the currently
    /// locatable imported assets.
    ImportLocationsLoaded { imports: Vec<ImportedAssetLocation> },
    /// The host answered a plan request.
    ImportPlanLoaded {
        request: u64,
        result: Result<ImportPlan, String>,
    },
    /// The host fetched/staged another file for an in-flight import.
    ImportProgress {
        request: u64,
        completed: usize,
        total: usize,
    },
    /// The host finished an import execution.
    ImportCompleted {
        request: u64,
        result: Result<ImportOutcome, ImportFailure>,
    },
    /// The user asked to check one library for updates to its imported assets.
    CheckForUpdatesRequested { library: LibraryId },
    /// The host built the three-way update plan.
    UpdatePlanLoaded {
        request: u64,
        result: Result<UpdatePlan, String>,
    },
    /// The user chose how to resolve one conflict entry (or cleared the
    /// choice with `None`).
    UpdateChoiceChanged {
        entry: AssetGuid,
        choice: Option<UpdateChoice>,
    },
    /// Apply the reviewed update plan with the current choices.
    UpdateApplyRequested,
    /// Close the update dialog (refused while execution is in flight).
    UpdateCancelRequested,
    /// The host finished applying an update.
    UpdateCompleted {
        request: u64,
        result: Result<UpdateOutcome, UpdateFailure>,
    },
    /// The user asked to publish project assets from the Project panel.
    PublishDialogRequested { paths: Vec<RelPath> },
    /// The chosen target library changed.
    PublishTargetChanged { library: LibraryId },
    /// The target folder draft changed (the plan must be reviewed again).
    PublishDestinationChanged { destination: String },
    /// The Git commit message draft changed.
    PublishMessageChanged { message: String },
    /// Rebuild the publish preview for the current library/destination.
    PublishPreviewRequested,
    /// Confirm the reviewed publish plan and execute it.
    PublishConfirmRequested,
    /// Close the publish dialog (refused while execution is in flight).
    PublishCancelRequested,
    /// The host answered a publish plan request.
    PublishPlanLoaded {
        request: u64,
        result: Result<PublishPlan, String>,
    },
    /// The host finished publishing.
    PublishCompleted {
        request: u64,
        result: Result<PublishOutcome, PublishFailure>,
    },
}

/// Host work for the Asset Libraries slice.
#[derive(Clone, Debug, PartialEq)]
pub enum AssetLibrariesEffect {
    /// Open the native folder picker; on selection the host validates and scans
    /// the library before it writes a binding. Cancelling produces no action.
    ChooseLocalFolder { root: PathBuf },
    /// List the remote branches advertised by a repository URL. This is the
    /// second step of the Add Git dialog: URL first, then pick a branch.
    FetchGitBranches { url: String },
    /// Fetch a Git repository's manifest and index without cloning its content,
    /// then write a project-shared binding. The initial fetch uses a staging
    /// cache so a failed or duplicate add leaves existing caches untouched.
    /// `request` pairs the work with the list placeholder.
    AddGitRepository {
        request: u64,
        root: PathBuf,
        url: String,
        reference: Option<String>,
    },
    /// Open the native folder picker for the new library's parent. After a
    /// folder is chosen, the host creates `<parent>/<name>/` and binds it.
    CreateLocalLibrary { root: PathBuf, name: String },
    /// Scan one local binding's source for `generation`.
    Scan {
        root: PathBuf,
        binding: LibraryBinding,
        generation: u64,
    },
    /// Rebuild a local binding's checked-in index from its current content and
    /// answer with a fresh scan. The caller has already marked the row as
    /// scanning, so this effect owns the index until its completion arrives.
    RepairIndex {
        root: PathBuf,
        binding: LibraryBinding,
        generation: u64,
    },
    /// Remove the declaration for `library` from its binding file.
    RemoveBinding {
        root: PathBuf,
        library: LibraryId,
        scope: BindingScope,
    },
    /// Apply one file operation under the local library's content root, then
    /// rescan and rewrite its checked-in index. A successful completion is a
    /// [`AssetLibrariesAction::Scanned`] with the same generation; a failure
    /// before that is [`AssetLibrariesAction::FileOperationFailed`].
    ApplyFileOperation {
        root: PathBuf,
        binding: LibraryBinding,
        generation: u64,
        content_root: kairos_editor_asset_library::LibraryPath,
        operation: LibraryFileOperation,
        /// The file-type table's sidecar extensions ("meta").
        companions: Vec<&'static str>,
    },
    /// Open one real file under the library's content root with a resolved
    /// target. The reducer already decided document vs import and whether the
    /// file exists in the current snapshot.
    Open {
        content_root: PathBuf,
        path: RelPath,
        target: ResolvedTarget,
        intent: OpenIntent,
    },
    /// Show one real library entry in the OS file manager.
    Reveal {
        content_root: PathBuf,
        path: RelPath,
    },
    /// Start a native OS drag session with real files under `content_root`.
    DragOut {
        content_root: PathBuf,
        paths: Vec<RelPath>,
        preview_icon: Option<PathBuf>,
    },
    /// Read project facts and compute a pure import plan from the snapshot.
    PlanImport {
        request: u64,
        root: PathBuf,
        binding: LibraryBinding,
        snapshot: LibrarySnapshot,
        guids: Vec<AssetGuid>,
        destination: ImportDestination,
        include_source_families: bool,
    },
    /// Recompute the plan, fetch content, verify digests and stage/commit the
    /// import. The completion is [`AssetLibrariesAction::ImportCompleted`].
    ExecuteImport {
        request: u64,
        root: PathBuf,
        binding: LibraryBinding,
        snapshot: LibrarySnapshot,
        plan: ImportPlan,
    },
    /// Open the native folder picker for an import destination. The completion
    /// is [`AssetLibrariesAction::ImportDestinationChosen`].
    ChooseImportDestination {
        request: u64,
        root: PathBuf,
        default_directory: String,
    },
    /// Read project facts and compute the pure update plan from the snapshot.
    PlanUpdate {
        request: u64,
        root: PathBuf,
        binding: LibraryBinding,
        snapshot: LibrarySnapshot,
    },
    /// Recompute the update plan, verify it matches, then apply the explicit
    /// choices and advance `.meta` baselines.
    ExecuteUpdate {
        request: u64,
        root: PathBuf,
        binding: LibraryBinding,
        snapshot: LibrarySnapshot,
        plan: UpdatePlan,
        choices: Vec<(AssetGuid, UpdateChoice)>,
    },
    /// Read project facts and compute the pure publish plan.
    PlanPublish {
        request: u64,
        root: PathBuf,
        binding: LibraryBinding,
        snapshot: LibrarySnapshot,
        paths: Vec<RelPath>,
        destination: ImportDestination,
    },
    /// Recompute the publish plan, verify it matches, write the library copy,
    /// regenerate its index and advance the project provenance.
    ExecutePublish {
        request: u64,
        root: PathBuf,
        binding: LibraryBinding,
        snapshot: LibrarySnapshot,
        plan: PublishPlan,
        message: String,
    },
}

/// Install a newly added binding's snapshot into the live state.
///
/// Add Local and Create produce a machine-local row; Add Git produces a
/// project-shared row. Every new row has one successful snapshot and no
/// in-flight scan. Replacing an existing row keeps the "one binding per
/// LibraryId" invariant the merge rule relies on.
fn install_snapshot(
    libraries: &mut AssetLibrariesState,
    binding: LibraryBinding,
    scope: BindingScope,
    snapshot: LibrarySnapshot,
) {
    // Installing a snapshot consumes a fresh token. After remove + re-add the
    // same LibraryId can have another binding, and a late completion from the
    // old one must not match the new row's generation.
    libraries.next_generation += 1;
    let generation = libraries.next_generation;
    let row = LibraryBindingState {
        binding: binding.clone(),
        scope,
        snapshot: Some(snapshot),
        scanning: false,
        error: None,
        generation,
    };
    if let Some(existing) = libraries
        .libraries
        .iter_mut()
        .find(|state| state.binding.id == binding.id)
    {
        *existing = row;
    } else {
        libraries.libraries.push(row);
    }
}

/// Whether `library` has a publish/update host worker that must not observe a
/// concurrent library scan or file operation rewriting the same root/index.
fn publish_in_flight(libraries: &AssetLibrariesState, library: LibraryId) -> bool {
    libraries
        .publish_dialog
        .as_ref()
        .is_some_and(|dialog| dialog.in_flight && dialog.library == Some(library))
}

/// Whether any update execution currently reads this library.
fn update_in_flight(libraries: &AssetLibrariesState, library: LibraryId) -> bool {
    libraries
        .update_dialog
        .as_ref()
        .is_some_and(|dialog| dialog.in_flight && dialog.library == library)
}

/// Applies one Asset Libraries action to the state tree and returns host work.
pub(crate) fn reduce(state: &mut EditorState, action: AssetLibrariesAction) -> Vec<Effect> {
    let mut effects = Vec::new();
    let root = state.project.root.clone();
    let file_types = state.project.file_types;
    let libraries = &mut state.asset_libraries;

    match action {
        AssetLibrariesAction::Loaded { bindings, problems } => {
            libraries.libraries.clear();
            libraries.pending_git_adds.clear();
            libraries.git_branches = None;
            libraries.import_dialog = None;
            libraries.update_dialog = None;
            libraries.publish_dialog = None;
            libraries.problems = problems;
            libraries.notice = None;
            for (scope, binding) in bindings {
                // Local folders are scanned and Git repositories fetch their
                // manifest + index on the host worker. Both answer with the
                // same `Scanned` completion and enter the same row shape.
                libraries.next_generation += 1;
                let generation = libraries.next_generation;
                effects.push(Effect::AssetLibraries(AssetLibrariesEffect::Scan {
                    root: root.clone(),
                    binding: binding.clone(),
                    generation,
                }));
                libraries.libraries.push(LibraryBindingState {
                    binding,
                    scope,
                    snapshot: None,
                    scanning: true,
                    error: None,
                    generation,
                });
            }
        }
        AssetLibrariesAction::AddLocalFolderRequested => {
            libraries.notice = None;
            effects.push(Effect::AssetLibraries(
                AssetLibrariesEffect::ChooseLocalFolder { root },
            ));
        }
        AssetLibrariesAction::AddLocalCompleted { binding, snapshot } => {
            libraries.notice = None;
            if snapshot.manifest.id != binding.id {
                libraries.notice = Some(format!(
                    "the added library snapshot names {}, not the binding's {}",
                    snapshot.manifest.id, binding.id
                ));
                return effects;
            }
            install_snapshot(libraries, binding, BindingScope::Local, snapshot);
        }
        AssetLibrariesAction::AddGitRepositoryRequested { url, reference } => {
            libraries.notice = None;
            libraries.next_add_request += 1;
            let request = libraries.next_add_request;
            libraries.git_branches = None;
            libraries.pending_git_adds.push(PendingLibraryAdd {
                request,
                url: url.clone(),
                reference: reference.clone(),
            });
            effects.push(Effect::AssetLibraries(
                AssetLibrariesEffect::AddGitRepository {
                    request,
                    root,
                    url,
                    reference,
                },
            ));
        }
        AssetLibrariesAction::AddGitCompleted {
            request,
            binding,
            snapshot,
        } => {
            libraries
                .pending_git_adds
                .retain(|pending| pending.request != request);
            libraries.notice = None;
            if snapshot.manifest.id != binding.id {
                libraries.notice = Some(format!(
                    "the added Git library snapshot names {}, not the binding's {}",
                    snapshot.manifest.id, binding.id
                ));
                return effects;
            }
            install_snapshot(libraries, binding, BindingScope::Shared, snapshot);
        }
        AssetLibrariesAction::AddGitFailed { request, message } => {
            libraries
                .pending_git_adds
                .retain(|pending| pending.request != request);
            libraries.notice = Some(message);
        }
        AssetLibrariesAction::ListGitBranchesRequested { url } => {
            libraries.git_branches = Some(GitBranchProbe {
                url: url.clone(),
                loading: true,
                branches: Vec::new(),
                default_branch: None,
                error: None,
            });
            effects.push(Effect::AssetLibraries(
                AssetLibrariesEffect::FetchGitBranches { url },
            ));
        }
        AssetLibrariesAction::GitBranchesLoaded {
            url,
            branches,
            default_branch,
        } => {
            if let Some(probe) = libraries.git_branches.as_mut()
                && probe.url == url
                && probe.loading
            {
                probe.loading = false;
                probe.branches = branches;
                probe.default_branch = default_branch;
                probe.error = None;
            }
        }
        AssetLibrariesAction::GitBranchesFailed { url, message } => {
            if let Some(probe) = libraries.git_branches.as_mut()
                && probe.url == url
                && probe.loading
            {
                probe.loading = false;
                probe.error = Some(message);
            }
        }
        AssetLibrariesAction::CreateLocalLibraryRequested { name } => {
            libraries.notice = None;
            effects.push(Effect::AssetLibraries(
                AssetLibrariesEffect::CreateLocalLibrary { root, name },
            ));
        }
        AssetLibrariesAction::CreateLocalLibraryCompleted { binding, snapshot } => {
            libraries.notice = None;
            if snapshot.manifest.id != binding.id {
                libraries.notice = Some(format!(
                    "the created library snapshot names {}, not the binding's {}",
                    snapshot.manifest.id, binding.id
                ));
                return effects;
            }
            install_snapshot(libraries, binding, BindingScope::Local, snapshot);
        }
        AssetLibrariesAction::Failed { message } => {
            libraries.notice = Some(message);
        }
        AssetLibrariesAction::RefreshRequested { library } => {
            libraries.notice = None;
            let Some(index) = libraries
                .libraries
                .iter()
                .position(|state| state.binding.id == library)
            else {
                return effects;
            };
            if libraries.libraries[index].scanning
                || publish_in_flight(libraries, library)
                || update_in_flight(libraries, library)
            {
                libraries.notice = Some(String::from(
                    "this Asset Library is already scanning; wait for that scan to finish",
                ));
                return effects;
            }
            let binding = libraries.libraries[index].binding.clone();
            // Refresh is explicit for both sources: a local library rescans its
            // content and checks the index; a Git library fetches the manifest
            // and index at the current commit. Search never reaches the host.
            libraries.next_generation += 1;
            let generation = libraries.next_generation;
            libraries.libraries[index].generation = generation;
            libraries.libraries[index].scanning = true;
            libraries.libraries[index].error = None;
            effects.push(Effect::AssetLibraries(AssetLibrariesEffect::Scan {
                root,
                binding,
                generation,
            }));
        }
        AssetLibrariesAction::RepairIndexRequested { library } => {
            libraries.notice = None;
            let Some(index) = libraries
                .libraries
                .iter()
                .position(|state| state.binding.id == library)
            else {
                return effects;
            };
            if libraries.libraries[index].scanning
                || publish_in_flight(libraries, library)
                || update_in_flight(libraries, library)
            {
                libraries.notice = Some(String::from(
                    "this Asset Library is already scanning; wait for that scan to finish",
                ));
                return effects;
            }
            let row = &libraries.libraries[index];
            let Some(snapshot) = row.snapshot.as_ref() else {
                libraries.notice = Some(String::from(
                    "this Asset Library has no snapshot to repair; refresh it first",
                ));
                return effects;
            };
            if !snapshot.is_stale() {
                libraries.notice = Some(String::from(
                    "this Asset Library's checked-in index is already fresh; nothing to repair",
                ));
                return effects;
            }
            let binding = row.binding.clone();
            if !matches!(binding.source, LibrarySource::Local { .. }) {
                libraries.notice = Some(String::from(
                    "only local Asset Libraries can rebuild their checked-in index",
                ));
                return effects;
            }
            libraries.next_generation += 1;
            let generation = libraries.next_generation;
            let row = &mut libraries.libraries[index];
            row.generation = generation;
            row.scanning = true;
            row.error = None;
            effects.push(Effect::AssetLibraries(AssetLibrariesEffect::RepairIndex {
                root,
                binding,
                generation,
            }));
        }
        AssetLibrariesAction::Scanned {
            library,
            generation,
            result,
        } => {
            let Some(index) = libraries
                .libraries
                .iter()
                .position(|state| state.binding.id == library)
            else {
                return effects;
            };
            let row = &mut libraries.libraries[index];
            if row.generation != generation {
                return effects;
            }
            row.scanning = false;
            match result {
                Ok(snapshot) if snapshot.manifest.id == row.binding.id => {
                    row.snapshot = Some(snapshot);
                    row.error = None;
                }
                Ok(snapshot) => {
                    row.snapshot = None;
                    row.error = Some(format!(
                        "the scanned manifest names {}, not the bound library {}",
                        snapshot.manifest.id, row.binding.id
                    ));
                }
                Err(LibraryScanFailure::IdentityMismatch(message)) => {
                    row.snapshot = None;
                    row.error = Some(message);
                }
                Err(LibraryScanFailure::Unavailable(message)) => {
                    // Keep the last successful snapshot: shown as "not updated".
                    row.error = Some(message);
                }
                Err(LibraryScanFailure::UnavailableWithSnapshot { message, snapshot }) => {
                    // Offline Git fetches can fall back to the last successful
                    // snapshot persisted on disk (for example after a restart).
                    // Only a snapshot for this same LibraryId may be shown.
                    if snapshot.manifest.id == row.binding.id {
                        row.snapshot = Some(*snapshot);
                    }
                    row.error = Some(message);
                }
            }
            let scanned_name = row
                .snapshot
                .as_ref()
                .filter(|snapshot| snapshot.manifest.id == library)
                .map(|snapshot| snapshot.manifest.name.clone());
            if let Some(name) = scanned_name {
                // The asset's `.meta` carries the name captured at import time;
                // a renamed bound library should still show its current name.
                for location in &mut libraries.imported_assets {
                    if location.library == library {
                        location.library_name = name.clone();
                    }
                }
            }
        }
        AssetLibrariesAction::RemoveRequested { library } => {
            libraries.notice = None;
            let Some(index) = libraries
                .libraries
                .iter()
                .position(|state| state.binding.id == library)
            else {
                return effects;
            };
            if libraries.libraries[index].scanning
                || publish_in_flight(libraries, library)
                || update_in_flight(libraries, library)
            {
                libraries.notice = Some(String::from(
                    "this Asset Library is already scanning; wait for that scan to finish",
                ));
                return effects;
            }
            let scope = libraries.libraries[index].scope;
            effects.push(Effect::AssetLibraries(
                AssetLibrariesEffect::RemoveBinding {
                    root,
                    library,
                    scope,
                },
            ));
        }
        AssetLibrariesAction::Removed { library } => {
            libraries
                .libraries
                .retain(|state| state.binding.id != library);
            if libraries
                .import_dialog
                .as_ref()
                .is_some_and(|dialog| dialog.library == library)
            {
                libraries.import_dialog = None;
            }
            if libraries
                .update_dialog
                .as_ref()
                .is_some_and(|dialog| dialog.library == library)
            {
                libraries.update_dialog = None;
            }
            if libraries
                .publish_dialog
                .as_ref()
                .is_some_and(|dialog| dialog.library == Some(library))
            {
                libraries.publish_dialog = None;
            }
        }
        AssetLibrariesAction::CreateEntryRequested {
            library,
            parent,
            name,
            kind,
        } => {
            return request_file_operation(
                libraries,
                root,
                file_types,
                library,
                LibraryFileOperation::Create { parent, name, kind },
            );
        }
        AssetLibrariesAction::RenameEntryRequested {
            library,
            path,
            name,
        } => {
            return request_file_operation(
                libraries,
                root,
                file_types,
                library,
                LibraryFileOperation::Rename { path, name },
            );
        }
        AssetLibrariesAction::DeleteEntriesRequested { library, paths } => {
            return request_file_operation(
                libraries,
                root,
                file_types,
                library,
                LibraryFileOperation::Delete { paths },
            );
        }
        AssetLibrariesAction::SetTagRequested {
            library,
            paths,
            tag,
            attach,
        } => {
            return request_file_operation(
                libraries,
                root,
                file_types,
                library,
                LibraryFileOperation::SetTag { paths, tag, attach },
            );
        }
        AssetLibrariesAction::OpenRequested { library, path } => {
            return crate::reduce::open_file_request(
                state,
                OpenFileRef::Library { library, path },
                None,
            );
        }
        AssetLibrariesAction::OpenWithRequested {
            library,
            path,
            target,
        } => {
            return crate::reduce::open_file_request(
                state,
                OpenFileRef::Library { library, path },
                Some(target),
            );
        }
        AssetLibrariesAction::OpenWithBrowseRequested { library, path } => {
            if snapshot_has_file(state, library, &path) {
                return vec![Effect::ExternalLaunchers(ExternalLaunchersEffect::Browse {
                    target: BrowseTarget::OpenWith(OpenFileRef::Library { library, path }),
                })];
            }
            return effects;
        }
        AssetLibrariesAction::RevealRequested { library, path } => {
            if snapshot_has_entry(state, library, &path)
                && let Some(content_root) = local_content_root(state, library)
            {
                effects.push(Effect::AssetLibraries(AssetLibrariesEffect::Reveal {
                    content_root,
                    path,
                }));
            }
            return effects;
        }
        AssetLibrariesAction::MoveEntriesRequested {
            library,
            paths,
            target,
        } => {
            return move_entries_requested(libraries, root, file_types, library, paths, target);
        }
        AssetLibrariesAction::DragOutRequested {
            library,
            paths,
            preview_icon,
        } => {
            let paths: Vec<RelPath> = paths
                .into_iter()
                .filter(|path| snapshot_has_entry(state, library, path))
                .collect();
            if !paths.is_empty()
                && let Some(content_root) = local_content_root(state, library)
            {
                effects.push(Effect::AssetLibraries(AssetLibrariesEffect::DragOut {
                    content_root,
                    paths,
                    preview_icon,
                }));
            }
            return effects;
        }
        AssetLibrariesAction::FileOperationFailed {
            library,
            generation,
            message,
        } => {
            let Some(index) = libraries
                .libraries
                .iter()
                .position(|state| state.binding.id == library)
            else {
                return effects;
            };
            if libraries.libraries[index].generation != generation {
                return effects;
            }
            libraries.libraries[index].scanning = false;
            libraries.notice = Some(message);
        }
        AssetLibrariesAction::ImportDialogRequested {
            library,
            guids,
            destination,
        } => {
            libraries.notice = None;
            let Some(row) = libraries
                .libraries
                .iter()
                .find(|state| state.binding.id == library)
            else {
                libraries.notice = Some(format!("Asset Library {library} is no longer bound"));
                return effects;
            };
            let Some(snapshot) = row.snapshot.clone() else {
                libraries.notice = Some(String::from(
                    "this Asset Library has no snapshot to import from yet; refresh it first",
                ));
                return effects;
            };
            let binding = row.binding.clone();
            let destination = match ImportDestination::parse(&destination) {
                Ok(destination) => destination,
                Err(message) => {
                    libraries.next_import_request += 1;
                    libraries.import_dialog = Some(ImportDialog {
                        request: libraries.next_import_request,
                        library,
                        guids,
                        destination: String::new(),
                        include_source_families: true,
                        loading: false,
                        in_flight: false,
                        choosing_destination: false,
                        execute_after_destination: false,
                        plan: None,
                        progress_done: 0,
                        progress_total: 0,
                        error: Some(message),
                    });
                    return effects;
                }
            };
            libraries.next_import_request += 1;
            let request = libraries.next_import_request;
            libraries.import_dialog = Some(ImportDialog {
                request,
                library,
                guids: guids.clone(),
                destination: destination.as_str().to_owned(),
                include_source_families: true,
                loading: true,
                in_flight: false,
                choosing_destination: false,
                execute_after_destination: false,
                plan: None,
                progress_done: 0,
                progress_total: 0,
                error: None,
            });
            effects.push(Effect::AssetLibraries(AssetLibrariesEffect::PlanImport {
                request,
                root,
                binding,
                snapshot,
                guids,
                destination,
                include_source_families: true,
            }));
        }
        AssetLibrariesAction::ImportReplanRequested {
            guids,
            include_source_families,
        } => {
            libraries.notice = None;
            let Some(dialog) = libraries.import_dialog.as_ref() else {
                return effects;
            };
            if dialog.in_flight || dialog.choosing_destination {
                libraries.notice = Some(String::from("the import is busy; wait for it to finish"));
                return effects;
            }
            let (library, destination) = (dialog.library, dialog.destination.clone());
            let destination = match ImportDestination::parse(&destination) {
                Ok(destination) => destination,
                Err(message) => {
                    if let Some(dialog) = libraries.import_dialog.as_mut() {
                        dialog.plan = None;
                        dialog.loading = false;
                        dialog.error = Some(message);
                    }
                    return effects;
                }
            };
            let Some(row) = libraries
                .libraries
                .iter()
                .find(|state| state.binding.id == library)
            else {
                libraries.notice = Some(format!("Asset Library {library} is no longer bound"));
                return effects;
            };
            let Some(snapshot) = row.snapshot.clone() else {
                if let Some(dialog) = libraries.import_dialog.as_mut() {
                    dialog.loading = false;
                    dialog.plan = None;
                    dialog.error = Some(String::from(
                        "this Asset Library has no snapshot to import from yet",
                    ));
                }
                return effects;
            };
            let binding = row.binding.clone();
            libraries.next_import_request += 1;
            let request = libraries.next_import_request;
            if let Some(dialog) = libraries.import_dialog.as_mut() {
                dialog.request = request;
                dialog.guids = guids.clone();
                dialog.destination = destination.as_str().to_owned();
                dialog.include_source_families = include_source_families;
                dialog.loading = true;
                dialog.in_flight = false;
                dialog.execute_after_destination = false;
                dialog.plan = None;
                dialog.error = None;
            }
            effects.push(Effect::AssetLibraries(AssetLibrariesEffect::PlanImport {
                request,
                root,
                binding,
                snapshot,
                guids,
                destination,
                include_source_families,
            }));
        }
        AssetLibrariesAction::ImportCancelRequested => {
            if libraries
                .import_dialog
                .as_ref()
                .is_some_and(|dialog| dialog.in_flight || dialog.choosing_destination)
            {
                libraries.notice = Some(String::from("the import is busy; wait for it to finish"));
            } else {
                libraries.import_dialog = None;
            }
        }
        AssetLibrariesAction::ImportConfirmRequested => {
            libraries.notice = None;
            let Some(dialog) = libraries.import_dialog.as_ref() else {
                return effects;
            };
            if dialog.in_flight || dialog.loading || dialog.choosing_destination {
                return effects;
            }
            let Some(plan) = dialog.plan.clone() else {
                if let Some(dialog) = libraries.import_dialog.as_mut() {
                    dialog.error = Some(String::from(
                        "there is no reviewed import plan to confirm; rebuild the preview",
                    ));
                }
                return effects;
            };
            if !plan.can_choose_destination() {
                if let Some(dialog) = libraries.import_dialog.as_mut() {
                    dialog.error = Some(String::from(
                        "select at least one asset with no import blockers before importing",
                    ));
                }
                return effects;
            }
            let library = dialog.library;
            let guids = dialog.guids.clone();
            let destination_text = dialog.destination.clone();
            let include_source_families = dialog.include_source_families;
            let stale = match libraries
                .libraries
                .iter()
                .find(|state| state.binding.id == library)
                .and_then(|row| row.snapshot.as_ref())
            {
                Some(snapshot) => {
                    plan.library != library
                        || plan.revision != snapshot.revision
                        || plan.destination.as_str() != destination_text
                        || plan.include_source_families != include_source_families
                }
                None => {
                    if let Some(dialog) = libraries.import_dialog.as_mut() {
                        dialog.error = Some(String::from(
                            "this Asset Library no longer has a snapshot; rebuild the preview",
                        ));
                    }
                    return effects;
                }
            };
            if stale {
                let Ok(destination) = ImportDestination::parse(&destination_text) else {
                    return effects;
                };
                let Some(row) = libraries
                    .libraries
                    .iter()
                    .find(|state| state.binding.id == library)
                else {
                    return effects;
                };
                let binding = row.binding.clone();
                let Some(snapshot) = row.snapshot.clone() else {
                    return effects;
                };
                libraries.next_import_request += 1;
                let request = libraries.next_import_request;
                if let Some(dialog) = libraries.import_dialog.as_mut() {
                    dialog.request = request;
                    dialog.loading = true;
                    dialog.plan = None;
                    dialog.error = Some(String::from(
                        "the library snapshot changed; reviewing the fresh import plan",
                    ));
                }
                effects.push(Effect::AssetLibraries(AssetLibrariesEffect::PlanImport {
                    request,
                    root,
                    binding,
                    snapshot,
                    guids,
                    destination,
                    include_source_families,
                }));
                return effects;
            }
            if let Some(dialog) = libraries.import_dialog.as_mut() {
                dialog.choosing_destination = true;
                dialog.error = None;
                effects.push(Effect::AssetLibraries(
                    AssetLibrariesEffect::ChooseImportDestination {
                        request: dialog.request,
                        root,
                        default_directory: dialog.destination.clone(),
                    },
                ));
            }
        }
        AssetLibrariesAction::ImportDestinationChosen { request, result } => {
            let Some(dialog) = libraries.import_dialog.as_ref() else {
                return effects;
            };
            if dialog.request != request || !dialog.choosing_destination {
                return effects;
            }
            let destination = match result {
                Ok(Some(destination)) => destination,
                Ok(None) => {
                    if let Some(dialog) = libraries.import_dialog.as_mut() {
                        dialog.choosing_destination = false;
                    }
                    return effects;
                }
                Err(message) => {
                    if let Some(dialog) = libraries.import_dialog.as_mut() {
                        dialog.choosing_destination = false;
                        dialog.error = Some(message);
                    }
                    return effects;
                }
            };
            let destination = match ImportDestination::parse(&destination) {
                Ok(destination) => destination,
                Err(message) => {
                    if let Some(dialog) = libraries.import_dialog.as_mut() {
                        dialog.choosing_destination = false;
                        dialog.error = Some(message);
                    }
                    return effects;
                }
            };
            let (library, guids, include_source_families) = {
                let dialog = libraries.import_dialog.as_ref().unwrap();
                (
                    dialog.library,
                    dialog.guids.clone(),
                    dialog.include_source_families,
                )
            };
            let Some(row) = libraries
                .libraries
                .iter()
                .find(|state| state.binding.id == library)
            else {
                libraries.notice = Some(format!("Asset Library {library} is no longer bound"));
                return effects;
            };
            let Some(snapshot) = row.snapshot.clone() else {
                if let Some(dialog) = libraries.import_dialog.as_mut() {
                    dialog.choosing_destination = false;
                    dialog.error = Some(String::from(
                        "this Asset Library no longer has a snapshot; try again",
                    ));
                }
                return effects;
            };
            let binding = row.binding.clone();
            libraries.next_import_request += 1;
            let request = libraries.next_import_request;
            if let Some(dialog) = libraries.import_dialog.as_mut() {
                dialog.request = request;
                dialog.destination = destination.as_str().to_owned();
                dialog.loading = true;
                dialog.in_flight = false;
                dialog.choosing_destination = false;
                dialog.execute_after_destination = true;
                dialog.plan = None;
                dialog.error = None;
            }
            effects.push(Effect::AssetLibraries(AssetLibrariesEffect::PlanImport {
                request,
                root,
                binding,
                snapshot,
                guids,
                destination,
                include_source_families,
            }));
        }
        AssetLibrariesAction::ImportPlanLoaded { request, result } => {
            let Some(dialog) = libraries.import_dialog.as_mut() else {
                return effects;
            };
            if dialog.request != request || dialog.in_flight || dialog.choosing_destination {
                return effects;
            }
            dialog.loading = false;
            match result {
                Ok(plan) => {
                    let execute = dialog.execute_after_destination && plan.can_import();
                    dialog.execute_after_destination = false;
                    dialog.plan = Some(plan.clone());
                    dialog.error = None;
                    if execute {
                        let library = dialog.library;
                        let Some(row) = libraries
                            .libraries
                            .iter()
                            .find(|state| state.binding.id == library)
                        else {
                            if let Some(dialog) = libraries.import_dialog.as_mut() {
                                dialog.error =
                                    Some(format!("Asset Library {library} is no longer bound"));
                            }
                            return effects;
                        };
                        let Some(snapshot) = row.snapshot.clone() else {
                            if let Some(dialog) = libraries.import_dialog.as_mut() {
                                dialog.error = Some(String::from(
                                    "this Asset Library no longer has a snapshot; try again",
                                ));
                            }
                            return effects;
                        };
                        let binding = row.binding.clone();
                        let progress_total = plan.files.len();
                        if let Some(dialog) = libraries.import_dialog.as_mut() {
                            dialog.in_flight = true;
                            dialog.loading = true;
                            dialog.progress_done = 0;
                            dialog.progress_total = progress_total;
                            dialog.error = None;
                        }
                        effects.push(Effect::AssetLibraries(
                            AssetLibrariesEffect::ExecuteImport {
                                request,
                                root,
                                binding,
                                snapshot,
                                plan,
                            },
                        ));
                    }
                }
                Err(message) => {
                    dialog.plan = None;
                    dialog.execute_after_destination = false;
                    dialog.error = Some(message);
                }
            }
        }
        AssetLibrariesAction::ImportProgress {
            request,
            completed,
            total,
        } => {
            if let Some(dialog) = libraries.import_dialog.as_mut()
                && dialog.request == request
                && dialog.in_flight
            {
                dialog.progress_done = completed.min(total);
                dialog.progress_total = total;
            }
        }
        AssetLibrariesAction::ImportCompleted { request, result } => {
            let Some(dialog) = libraries.import_dialog.as_mut() else {
                return effects;
            };
            if dialog.request != request || !dialog.in_flight {
                return effects;
            }
            dialog.in_flight = false;
            dialog.loading = false;
            match result {
                Ok(outcome) => {
                    for location in &outcome.locations {
                        libraries.imported_assets.retain(|existing| {
                            existing.library != location.library || existing.entry != location.entry
                        });
                        libraries.imported_assets.push(location.clone());
                    }
                    libraries
                        .imported_assets
                        .sort_by_key(|location| (location.library, location.entry));
                    libraries.import_dialog = None;
                    let destination = if outcome.destination.is_empty() {
                        "Project root"
                    } else {
                        outcome.destination.as_str()
                    };
                    libraries.notice = Some(format!(
                        "Imported {} asset(s) ({} file(s)) from {} into {}",
                        outcome.copied_entries,
                        outcome.copied_files,
                        outcome.library_name,
                        destination
                    ));
                }
                Err(ImportFailure::PlanChanged(plan)) => {
                    if let Some(dialog) = libraries.import_dialog.as_mut() {
                        dialog.destination = plan.destination.as_str().to_owned();
                        dialog.include_source_families = plan.include_source_families;
                        dialog.plan = Some(*plan);
                        dialog.loading = false;
                        dialog.execute_after_destination = false;
                        dialog.error = Some(String::from(
                            "the project changed since this plan was reviewed; review the updated plan and confirm again",
                        ));
                    }
                }
                Err(ImportFailure::Failed(message)) => {
                    if let Some(dialog) = libraries.import_dialog.as_mut() {
                        dialog.error = Some(message);
                        dialog.execute_after_destination = false;
                    }
                }
            }
        }
        AssetLibrariesAction::CheckForUpdatesRequested { library } => {
            libraries.notice = None;
            let Some(index) = libraries
                .libraries
                .iter()
                .position(|state| state.binding.id == library)
            else {
                libraries.notice = Some(format!("Asset Library {library} is no longer bound"));
                return effects;
            };
            let busy = libraries.libraries[index].scanning
                || publish_in_flight(libraries, library)
                || update_in_flight(libraries, library);
            if busy {
                libraries.notice = Some(String::from(
                    "this Asset Library is busy with a scan, publish or update; wait for it to finish",
                ));
                return effects;
            }
            let Some(snapshot) = libraries.libraries[index].snapshot.clone() else {
                libraries.notice = Some(String::from(
                    "this Asset Library has no snapshot to check against; refresh it first",
                ));
                return effects;
            };
            let binding = libraries.libraries[index].binding.clone();
            libraries.next_update_request += 1;
            let request = libraries.next_update_request;
            libraries.update_dialog = Some(UpdateDialog {
                request,
                library,
                loading: true,
                in_flight: false,
                plan: None,
                choices: BTreeMap::new(),
                error: None,
            });
            effects.push(Effect::AssetLibraries(AssetLibrariesEffect::PlanUpdate {
                request,
                root,
                binding,
                snapshot,
            }));
        }
        AssetLibrariesAction::UpdatePlanLoaded { request, result } => {
            let Some(dialog) = libraries.update_dialog.as_mut() else {
                return effects;
            };
            if dialog.request != request || dialog.in_flight {
                return effects;
            }
            dialog.loading = false;
            match result {
                Ok(plan) => {
                    dialog.choices.retain(|guid, _| {
                        plan.entries.iter().any(|entry| {
                            entry.guid == *guid
                                && matches!(
                                    entry.verdict,
                                    kairos_editor_asset_library::UpdateVerdict::Conflict
                                        | kairos_editor_asset_library::UpdateVerdict::LibraryMissing
                                )
                        })
                    });
                    dialog.plan = Some(plan);
                    dialog.error = None;
                }
                Err(message) => {
                    dialog.plan = None;
                    dialog.error = Some(message);
                }
            }
        }
        AssetLibrariesAction::UpdateChoiceChanged { entry, choice } => {
            let Some(dialog) = libraries.update_dialog.as_mut() else {
                return effects;
            };
            if dialog.in_flight || dialog.loading {
                return effects;
            }
            let Some(plan) = dialog.plan.as_ref() else {
                return effects;
            };
            let Some(entry_plan) = plan.entries.iter().find(|item| item.guid == entry) else {
                return effects;
            };
            let allowed = match choice {
                None => true,
                Some(UpdateChoice::ClearOrigin) => matches!(
                    entry_plan.verdict,
                    kairos_editor_asset_library::UpdateVerdict::LibraryMissing
                ),
                Some(_) => matches!(
                    entry_plan.verdict,
                    kairos_editor_asset_library::UpdateVerdict::Conflict
                ),
            };
            if !allowed {
                return effects;
            }
            match choice {
                Some(choice) => {
                    dialog.choices.insert(entry, choice);
                }
                None => {
                    dialog.choices.remove(&entry);
                }
            }
            dialog.error = None;
        }
        AssetLibrariesAction::UpdateApplyRequested => {
            libraries.notice = None;
            let Some(dialog) = libraries.update_dialog.as_ref() else {
                return effects;
            };
            if dialog.in_flight || dialog.loading {
                return effects;
            }
            let Some(plan) = dialog.plan.clone() else {
                if let Some(dialog) = libraries.update_dialog.as_mut() {
                    dialog.error = Some(String::from(
                        "there is no reviewed update plan to apply; check for updates again",
                    ));
                }
                return effects;
            };
            let choices = dialog.choices.clone();
            let library = dialog.library;
            if !plan.can_apply(&choices) {
                if let Some(dialog) = libraries.update_dialog.as_mut() {
                    dialog.error = Some(String::from(
                        "choose how to resolve each conflict or wait for an update to apply",
                    ));
                }
                return effects;
            }
            let Some(index) = libraries
                .libraries
                .iter()
                .position(|state| state.binding.id == library)
            else {
                libraries.notice = Some(format!("Asset Library {library} is no longer bound"));
                return effects;
            };
            if libraries.libraries[index].scanning
                || publish_in_flight(libraries, library)
                || update_in_flight(libraries, library)
            {
                libraries.notice = Some(String::from(
                    "this Asset Library is busy with a scan or publish; wait for it to finish",
                ));
                return effects;
            }
            let Some(snapshot) = libraries.libraries[index].snapshot.clone() else {
                libraries.notice = Some(String::from(
                    "this Asset Library has no snapshot to update from; refresh it first",
                ));
                return effects;
            };
            let binding = libraries.libraries[index].binding.clone();
            if snapshot.revision != plan.revision {
                libraries.next_update_request += 1;
                let request = libraries.next_update_request;
                if let Some(dialog) = libraries.update_dialog.as_mut() {
                    dialog.request = request;
                    dialog.loading = true;
                    dialog.error = Some(String::from(
                        "the library snapshot changed; checking for updates again",
                    ));
                }
                effects.push(Effect::AssetLibraries(AssetLibrariesEffect::PlanUpdate {
                    request,
                    root,
                    binding,
                    snapshot,
                }));
                return effects;
            }
            libraries.next_update_request += 1;
            let request = libraries.next_update_request;
            if let Some(dialog) = libraries.update_dialog.as_mut() {
                dialog.request = request;
                dialog.in_flight = true;
                dialog.loading = true;
                dialog.error = None;
            }
            effects.push(Effect::AssetLibraries(
                AssetLibrariesEffect::ExecuteUpdate {
                    request,
                    root,
                    binding,
                    snapshot,
                    plan,
                    choices: choices.into_iter().collect(),
                },
            ));
        }
        AssetLibrariesAction::UpdateCancelRequested => {
            if libraries
                .update_dialog
                .as_ref()
                .is_some_and(|dialog| dialog.in_flight)
            {
                libraries.notice = Some(String::from(
                    "the update is being applied; wait for it to finish",
                ));
            } else {
                libraries.update_dialog = None;
            }
        }
        AssetLibrariesAction::UpdateCompleted { request, result } => {
            let matches = libraries
                .update_dialog
                .as_ref()
                .is_some_and(|dialog| dialog.request == request && dialog.in_flight);
            if !matches {
                return effects;
            }
            if let Some(dialog) = libraries.update_dialog.as_mut() {
                dialog.in_flight = false;
                dialog.loading = false;
            }
            match result {
                Ok(outcome) => {
                    libraries
                        .imported_assets
                        .retain(|location| location.library != outcome.library);
                    libraries.imported_assets.extend(outcome.locations);
                    libraries
                        .imported_assets
                        .sort_by_key(|location| (location.library, location.entry));
                    libraries
                        .imported_assets
                        .dedup_by_key(|location| (location.library, location.entry));
                    libraries.update_dialog = None;
                    let mut summary = format!(
                        "Updated from {}: {} took the library version, {} kept local (base advanced), {} origin(s) cleared",
                        outcome.library_name,
                        outcome.taken,
                        outcome.advanced,
                        outcome.cleared_origins
                    );
                    if !outcome.saved_copies.is_empty() {
                        summary.push_str(&format!(
                            "; saved local copy: {}",
                            outcome.saved_copies.join(", ")
                        ));
                    }
                    libraries.notice = Some(summary);
                }
                Err(UpdateFailure::PlanChanged { plan, snapshot }) => {
                    if let Some(row) = libraries
                        .libraries
                        .iter_mut()
                        .find(|row| row.binding.id == snapshot.manifest.id)
                    {
                        row.snapshot = Some(*snapshot);
                        row.error = None;
                    }
                    let plan = *plan;
                    if let Some(dialog) = libraries.update_dialog.as_mut() {
                        dialog.plan = Some(plan.clone());
                        dialog.choices.retain(|guid, _| {
                            plan.entries.iter().any(|entry| {
                                entry.guid == *guid
                                    && matches!(
                                        entry.verdict,
                                        kairos_editor_asset_library::UpdateVerdict::Conflict
                                            | kairos_editor_asset_library::UpdateVerdict::LibraryMissing
                                    )
                            })
                        });
                        dialog.error = Some(String::from(
                            "the project or library changed since this update was reviewed; review the fresh plan and apply again",
                        ));
                    }
                }
                Err(UpdateFailure::Failed(message)) => {
                    if let Some(dialog) = libraries.update_dialog.as_mut() {
                        dialog.error = Some(message);
                    }
                }
            }
        }
        AssetLibrariesAction::PublishDialogRequested { paths } => {
            libraries.notice = None;
            if paths.is_empty() {
                libraries.notice =
                    Some(String::from("select at least one project asset to publish"));
                return effects;
            }
            let Some(index) = libraries
                .libraries
                .iter()
                .position(|state| {
                    matches!(state.binding.source, LibrarySource::Local { .. })
                        && state.snapshot.is_some()
                        && !state.scanning
                        && !publish_in_flight(libraries, state.binding.id)
                        && !update_in_flight(libraries, state.binding.id)
                })
                .or_else(|| {
                    libraries.libraries.iter().position(|state| {
                        state.snapshot.is_some()
                            && !state.scanning
                            && !publish_in_flight(libraries, state.binding.id)
                            && !update_in_flight(libraries, state.binding.id)
                    })
                })
            else {
                libraries.notice = Some(String::from(
                    "bind an Asset Library with a ready snapshot before publishing",
                ));
                return effects;
            };
            let library = libraries.libraries[index].binding.id;
            let binding = libraries.libraries[index].binding.clone();
            let snapshot = libraries.libraries[index]
                .snapshot
                .clone()
                .expect("the snapshot was checked above");
            let destination = ImportDestination::parse("").expect("the library root is valid");
            libraries.next_publish_request += 1;
            let request = libraries.next_publish_request;
            libraries.publish_dialog = Some(PublishDialog {
                request,
                paths: paths.clone(),
                library: Some(library),
                destination: String::new(),
                loading: true,
                in_flight: false,
                plan: None,
                commit_message: String::new(),
                error: None,
            });
            effects.push(Effect::AssetLibraries(AssetLibrariesEffect::PlanPublish {
                request,
                root,
                binding,
                snapshot,
                paths,
                destination,
            }));
        }
        AssetLibrariesAction::PublishTargetChanged { library } => {
            libraries.notice = None;
            let Some(dialog) = libraries.publish_dialog.as_ref() else {
                return effects;
            };
            if dialog.in_flight || dialog.loading {
                return effects;
            }
            let destination = match ImportDestination::parse(&dialog.destination) {
                Ok(destination) => destination,
                Err(message) => {
                    if let Some(dialog) = libraries.publish_dialog.as_mut() {
                        dialog.error = Some(message);
                    }
                    return effects;
                }
            };
            let paths = dialog.paths.clone();
            let Some(index) = libraries
                .libraries
                .iter()
                .position(|state| state.binding.id == library)
            else {
                if let Some(dialog) = libraries.publish_dialog.as_mut() {
                    dialog.error = Some(format!("Asset Library {library} is no longer bound"));
                }
                return effects;
            };
            let row = &libraries.libraries[index];
            let Some(snapshot) = row.snapshot.clone() else {
                if let Some(dialog) = libraries.publish_dialog.as_mut() {
                    dialog.error = Some(String::from(
                        "this Asset Library has no snapshot to publish into; refresh it first",
                    ));
                }
                return effects;
            };
            if row.scanning
                || publish_in_flight(libraries, library)
                || update_in_flight(libraries, library)
            {
                if let Some(dialog) = libraries.publish_dialog.as_mut() {
                    dialog.error = Some(String::from(
                        "this Asset Library is busy; wait for its scan or publish to finish",
                    ));
                }
                return effects;
            }
            let binding = row.binding.clone();
            libraries.next_publish_request += 1;
            let request = libraries.next_publish_request;
            if let Some(dialog) = libraries.publish_dialog.as_mut() {
                dialog.request = request;
                dialog.library = Some(library);
                dialog.destination = destination.as_str().to_owned();
                dialog.commit_message.clear();
                dialog.loading = true;
                dialog.plan = None;
                dialog.error = None;
            }
            effects.push(Effect::AssetLibraries(AssetLibrariesEffect::PlanPublish {
                request,
                root,
                binding,
                snapshot,
                paths,
                destination,
            }));
        }
        AssetLibrariesAction::PublishDestinationChanged { destination } => {
            if let Some(dialog) = libraries.publish_dialog.as_mut()
                && !dialog.in_flight
            {
                dialog.destination = destination;
                dialog.plan = None;
                dialog.error = None;
            }
        }
        AssetLibrariesAction::PublishMessageChanged { message } => {
            if let Some(dialog) = libraries.publish_dialog.as_mut()
                && !dialog.in_flight
            {
                dialog.commit_message = message;
            }
        }
        AssetLibrariesAction::PublishPreviewRequested => {
            libraries.notice = None;
            let Some(dialog) = libraries.publish_dialog.as_ref() else {
                return effects;
            };
            if dialog.in_flight || dialog.loading {
                return effects;
            }
            let destination = match ImportDestination::parse(&dialog.destination) {
                Ok(destination) => destination,
                Err(message) => {
                    if let Some(dialog) = libraries.publish_dialog.as_mut() {
                        dialog.error = Some(message);
                        dialog.plan = None;
                    }
                    return effects;
                }
            };
            let Some(library) = dialog.library else {
                if let Some(dialog) = libraries.publish_dialog.as_mut() {
                    dialog.error = Some(String::from("choose a target library first"));
                }
                return effects;
            };
            let paths = dialog.paths.clone();
            let Some(index) = libraries
                .libraries
                .iter()
                .position(|state| state.binding.id == library)
            else {
                if let Some(dialog) = libraries.publish_dialog.as_mut() {
                    dialog.error = Some(format!("Asset Library {library} is no longer bound"));
                }
                return effects;
            };
            let row = &libraries.libraries[index];
            if row.scanning
                || publish_in_flight(libraries, library)
                || update_in_flight(libraries, library)
            {
                if let Some(dialog) = libraries.publish_dialog.as_mut() {
                    dialog.error = Some(String::from(
                        "this Asset Library is busy; wait for its scan or publish to finish",
                    ));
                }
                return effects;
            }
            let Some(snapshot) = row.snapshot.clone() else {
                if let Some(dialog) = libraries.publish_dialog.as_mut() {
                    dialog.error = Some(String::from(
                        "this Asset Library has no snapshot to publish into; refresh it first",
                    ));
                }
                return effects;
            };
            let binding = row.binding.clone();
            libraries.next_publish_request += 1;
            let request = libraries.next_publish_request;
            if let Some(dialog) = libraries.publish_dialog.as_mut() {
                dialog.request = request;
                dialog.destination = destination.as_str().to_owned();
                dialog.loading = true;
                dialog.plan = None;
                dialog.error = None;
            }
            effects.push(Effect::AssetLibraries(AssetLibrariesEffect::PlanPublish {
                request,
                root,
                binding,
                snapshot,
                paths,
                destination,
            }));
        }
        AssetLibrariesAction::PublishPlanLoaded { request, result } => {
            let default_message = match &result {
                Ok(plan)
                    if libraries.libraries.iter().any(|row| {
                        row.binding.id == plan.library
                            && matches!(row.binding.source, LibrarySource::Git { .. })
                    }) =>
                {
                    Some(kairos_editor_asset_library::default_publish_message(plan))
                }
                _ => None,
            };
            let Some(dialog) = libraries.publish_dialog.as_mut() else {
                return effects;
            };
            if dialog.request != request || dialog.in_flight {
                return effects;
            }
            dialog.loading = false;
            match result {
                Ok(plan) => {
                    if dialog.commit_message.is_empty()
                        && let Some(default_message) = default_message
                    {
                        dialog.commit_message = default_message;
                    }
                    dialog.plan = Some(plan);
                    dialog.error = None;
                }
                Err(message) => {
                    dialog.plan = None;
                    dialog.error = Some(message);
                }
            }
        }
        AssetLibrariesAction::PublishConfirmRequested => {
            libraries.notice = None;
            let Some(dialog) = libraries.publish_dialog.as_ref() else {
                return effects;
            };
            if dialog.in_flight || dialog.loading {
                return effects;
            }
            let Some(plan) = dialog.plan.clone() else {
                if let Some(dialog) = libraries.publish_dialog.as_mut() {
                    dialog.error = Some(String::from(
                        "there is no reviewed publish plan; press Preview before publishing",
                    ));
                }
                return effects;
            };
            let message = dialog.commit_message.clone();
            let Some(library) = dialog.library else {
                if let Some(dialog) = libraries.publish_dialog.as_mut() {
                    dialog.error = Some(String::from("choose a target library first"));
                }
                return effects;
            };
            let destination = match ImportDestination::parse(&dialog.destination) {
                Ok(destination) => destination,
                Err(message) => {
                    if let Some(dialog) = libraries.publish_dialog.as_mut() {
                        dialog.error = Some(message);
                    }
                    return effects;
                }
            };
            if plan.library != library || plan.destination != destination {
                if let Some(dialog) = libraries.publish_dialog.as_mut() {
                    dialog.error = Some(String::from(
                        "review the publish plan for the current library and folder before publishing",
                    ));
                }
                return effects;
            }
            if !plan.can_publish() {
                if let Some(dialog) = libraries.publish_dialog.as_mut() {
                    dialog.error = Some(String::from(
                        "the publish plan has blockers or nothing to publish",
                    ));
                }
                return effects;
            }
            let Some(index) = libraries
                .libraries
                .iter()
                .position(|state| state.binding.id == library)
            else {
                libraries.notice = Some(format!("Asset Library {library} is no longer bound"));
                return effects;
            };
            if libraries.libraries[index].scanning
                || publish_in_flight(libraries, library)
                || update_in_flight(libraries, library)
            {
                libraries.notice = Some(String::from(
                    "this Asset Library is busy with a scan or publish; wait for it to finish",
                ));
                return effects;
            }
            let Some(snapshot) = libraries.libraries[index].snapshot.clone() else {
                libraries.notice = Some(String::from(
                    "this Asset Library has no snapshot to publish into; refresh it first",
                ));
                return effects;
            };
            let binding = libraries.libraries[index].binding.clone();
            if snapshot.revision != plan.revision {
                let paths = libraries.publish_dialog.as_ref().unwrap().paths.clone();
                libraries.next_publish_request += 1;
                let request = libraries.next_publish_request;
                if let Some(dialog) = libraries.publish_dialog.as_mut() {
                    dialog.request = request;
                    dialog.loading = true;
                    dialog.plan = None;
                    dialog.error = Some(String::from(
                        "the target library changed; reviewing the fresh publish plan",
                    ));
                }
                effects.push(Effect::AssetLibraries(AssetLibrariesEffect::PlanPublish {
                    request,
                    root,
                    binding,
                    snapshot,
                    paths,
                    destination,
                }));
                return effects;
            }
            libraries.next_publish_request += 1;
            let request = libraries.next_publish_request;
            if let Some(dialog) = libraries.publish_dialog.as_mut() {
                dialog.request = request;
                dialog.in_flight = true;
                dialog.loading = true;
                dialog.error = None;
            }
            effects.push(Effect::AssetLibraries(
                AssetLibrariesEffect::ExecutePublish {
                    request,
                    root,
                    binding,
                    snapshot,
                    plan,
                    message,
                },
            ));
        }
        AssetLibrariesAction::PublishCancelRequested => {
            if libraries
                .publish_dialog
                .as_ref()
                .is_some_and(|dialog| dialog.in_flight)
            {
                libraries.notice = Some(String::from(
                    "the publish is writing the library; wait for it to finish",
                ));
            } else {
                libraries.publish_dialog = None;
            }
        }
        AssetLibrariesAction::PublishCompleted { request, result } => {
            let matches = libraries
                .publish_dialog
                .as_ref()
                .is_some_and(|dialog| dialog.request == request && dialog.in_flight);
            if !matches {
                return effects;
            }
            if let Some(dialog) = libraries.publish_dialog.as_mut() {
                dialog.in_flight = false;
                dialog.loading = false;
            }
            match result {
                Ok(outcome) => {
                    if let Some(row) = libraries
                        .libraries
                        .iter_mut()
                        .find(|row| row.binding.id == outcome.library)
                        && outcome.snapshot.manifest.id == row.binding.id
                    {
                        row.snapshot = Some(*outcome.snapshot);
                        row.error = None;
                    }
                    libraries
                        .imported_assets
                        .retain(|location| location.library != outcome.library);
                    libraries.imported_assets.extend(outcome.locations);
                    libraries
                        .imported_assets
                        .sort_by_key(|location| (location.library, location.entry));
                    libraries
                        .imported_assets
                        .dedup_by_key(|location| (location.library, location.entry));
                    libraries.publish_dialog = None;
                    libraries.notice = Some(format!(
                        "Published to {}: {} new, {} updated, {} unchanged ({} file(s))",
                        outcome.library_name,
                        outcome.added,
                        outcome.updated,
                        outcome.unchanged,
                        outcome.files_written
                    ));
                }
                Err(PublishFailure::PlanChanged { plan, snapshot }) => {
                    if let Some(row) = libraries
                        .libraries
                        .iter_mut()
                        .find(|row| row.binding.id == snapshot.manifest.id)
                    {
                        row.snapshot = Some(*snapshot);
                        row.error = None;
                    }
                    let plan = *plan;
                    if let Some(dialog) = libraries.publish_dialog.as_mut() {
                        dialog.library = Some(plan.library);
                        dialog.destination = plan.destination.as_str().to_owned();
                        dialog.plan = Some(plan);
                        dialog.error = Some(String::from(
                            "the project or target library changed since this publish was reviewed; review the fresh plan and publish again",
                        ));
                    }
                }
                Err(PublishFailure::Failed(message)) => {
                    if let Some(dialog) = libraries.publish_dialog.as_mut() {
                        dialog.error = Some(message);
                    }
                }
            }
        }
        AssetLibrariesAction::ImportLocationsLoaded { imports } => {
            libraries.imported_assets = imports;
            libraries
                .imported_assets
                .sort_by_key(|location| (location.library, location.entry));
            libraries
                .imported_assets
                .dedup_by_key(|location| (location.library, location.entry));
        }
    }
    effects
}

/// Absolute content root of a bound local library's current snapshot.
///
/// The binding's path is relative to the project unless absolute; the content
/// root is always relative to the library root. Returns `None` for Git sources
/// (not part of this slice) and for rows without a snapshot.
pub(crate) fn local_content_root(state: &EditorState, library: LibraryId) -> Option<PathBuf> {
    let row = state.asset_libraries.library(library)?;
    let snapshot = row.snapshot.as_ref()?;
    let LibrarySource::Local { path } = &row.binding.source else {
        return None;
    };
    let library_root = if path.is_absolute() {
        path.clone()
    } else {
        state.project.root.join(path)
    };
    Some(library_root.join(snapshot.manifest.content_root.as_path()))
}

/// Picks the project directory that matches a library's existing structure.
///
/// The library's `content_root` name wins when the project already has that
/// directory (for example `res`). Otherwise every project directory is scored
/// by how many of the selected closure's parent folders already exist below it;
/// the best non-zero match wins, with shallower paths breaking ties. With no
/// match the caller's fallback (normally the active Project folder) is kept.
pub fn default_import_destination(
    tree: &ProjectTree,
    snapshot: &LibrarySnapshot,
    guids: &[AssetGuid],
    fallback: &str,
) -> String {
    let fallback = ImportDestination::parse(fallback)
        .map(|destination| destination.as_str().to_owned())
        .unwrap_or_default();
    let content_root = snapshot.manifest.content_root.as_str();
    if let Ok(path) = RelPath::parse(content_root)
        && tree.get(&path).is_some_and(|node| node.is_folder())
    {
        return content_root.to_owned();
    }

    let mut pending: Vec<AssetGuid> = guids.to_vec();
    let mut seen = BTreeSet::new();
    let mut parents = BTreeSet::new();
    while let Some(guid) = pending.pop() {
        if !seen.insert(guid) {
            continue;
        }
        let Some(entry) = snapshot.entry(guid) else {
            continue;
        };
        if let Some((parent, _)) = entry.path.as_str().rsplit_once('/') {
            parents.insert(parent.to_owned());
        }
        for dependency in &entry.dependencies {
            if let DependencySpec::Asset { guid, .. } = dependency {
                pending.push(*guid);
            }
        }
    }
    if parents.is_empty() {
        return fallback;
    }

    let mut best: Option<(usize, &RelPath)> = None;
    for folder in tree.paths() {
        if !tree.get(folder).is_some_and(|node| node.is_folder()) {
            continue;
        }
        if ImportDestination::parse(folder.as_str()).is_err() {
            continue;
        }
        let mut score = 0;
        for parent in &parents {
            let Ok(parent) = RelPath::parse(parent) else {
                continue;
            };
            let candidate = folder.join(&parent);
            if tree.get(&candidate).is_some_and(|node| node.is_folder()) {
                score += 1;
            }
        }
        if score == 0 {
            continue;
        }
        let better = match best {
            None => true,
            Some((best_score, best_folder)) => {
                score > best_score
                    || (score == best_score
                        && (folder.as_str().len(), folder.as_str())
                            < (best_folder.as_str().len(), best_folder.as_str()))
            }
        };
        if better {
            best = Some((score, folder));
        }
    }
    match best {
        Some((_, folder)) => folder.as_str().to_owned(),
        None => fallback,
    }
}

/// Whether `path` names a file in the library's current snapshot.
pub(crate) fn snapshot_has_file(state: &EditorState, library: LibraryId, path: &RelPath) -> bool {
    local_content_root(state, library).is_some()
        && state
            .asset_libraries
            .library(library)
            .and_then(|row| row.snapshot.as_ref())
            .is_some_and(|snapshot| {
                snapshot
                    .files
                    .iter()
                    .any(|file| file.path.as_str() == path.as_str())
            })
}

/// Whether `path` names a file or directory in the library's current snapshot.
pub(crate) fn snapshot_has_entry(state: &EditorState, library: LibraryId, path: &RelPath) -> bool {
    local_content_root(state, library).is_some()
        && state
            .asset_libraries
            .library(library)
            .and_then(|row| row.snapshot.as_ref())
            .is_some_and(|snapshot| {
                snapshot
                    .files
                    .iter()
                    .any(|file| file.path.as_str() == path.as_str())
                    || snapshot
                        .directories
                        .iter()
                        .any(|directory| directory.as_str() == path.as_str())
                    || path.is_root()
            })
}

/// Move entries inside one library after planning against its current snapshot.
///
/// The browser already planned the drop for its highlight and dialog; this is
/// the reducer's own guard against stale state and the place that turns the
/// plan into [`LibraryFileOperation::Move`]. The [`Move`] type proves the
/// normalized source list and destination for the snapshot used here.
fn move_entries_requested(
    libraries: &mut AssetLibrariesState,
    root: PathBuf,
    file_types: FileTypeRegistry,
    library: LibraryId,
    paths: Vec<RelPath>,
    target: RelPath,
) -> Vec<Effect> {
    libraries.notice = None;
    let Some(index) = libraries
        .libraries
        .iter()
        .position(|state| state.binding.id == library)
    else {
        libraries.notice = Some(format!("Asset Library {library} is no longer bound"));
        return Vec::new();
    };
    if libraries.libraries[index].scanning
        || publish_in_flight(libraries, library)
        || update_in_flight(libraries, library)
    {
        libraries.notice = Some(String::from(
            "this Asset Library is already scanning; wait for that scan to finish",
        ));
        return Vec::new();
    }
    if libraries.libraries[index].snapshot.is_none() {
        libraries.notice = Some(String::from(
            "this Asset Library has no snapshot to browse yet; refresh it first",
        ));
        return Vec::new();
    }
    if !matches!(
        libraries.libraries[index].binding.source,
        LibrarySource::Local { .. }
    ) {
        libraries.notice = Some(String::from(
            "only local Asset Libraries can be edited in this version",
        ));
        return Vec::new();
    }
    let plan = {
        let snapshot = libraries.libraries[index]
            .snapshot
            .as_ref()
            .expect("snapshot checked above");
        let tree = snapshot_tree(snapshot);
        plan_move(&tree, &paths, &target)
    };
    match plan {
        MovePlan::Ready(plan) => request_file_operation(
            libraries,
            root,
            file_types,
            library,
            LibraryFileOperation::Move(plan),
        ),
        MovePlan::NoChange => Vec::new(),
        MovePlan::Refused(MoveRefusal::IntoItself(path)) => {
            libraries.notice = Some(format!(
                "Asset Library file operation: \"{}\" cannot be moved into itself",
                path.name()
            ));
            Vec::new()
        }
        MovePlan::Refused(MoveRefusal::NameTaken(path)) => {
            let target_label = if target.is_root() {
                libraries.libraries[index]
                    .snapshot
                    .as_ref()
                    .map(|snapshot| snapshot.manifest.name.clone())
                    .unwrap_or_else(|| target.to_string())
            } else {
                target.to_string()
            };
            libraries.notice = Some(format!(
                "Asset Library file operation: \"{}\" already exists in {target_label}",
                path.name()
            ));
            Vec::new()
        }
    }
}

/// A plain tree over the snapshot so the panel and reducer plan moves with the
/// same `plan_move` rules the Project panel uses.
fn snapshot_tree(snapshot: &LibrarySnapshot) -> ProjectTree {
    let mut directories = BTreeSet::new();
    let mut entries = Vec::new();
    let mut add_ancestors = |path: &RelPath| {
        let mut cursor = Some(path.clone());
        while let Some(path) = cursor {
            if path.is_root() {
                break;
            }
            if !directories.insert(path.clone()) {
                break;
            }
            cursor = path.parent();
        }
    };
    for path in &snapshot.directories {
        if let Ok(path) = RelPath::parse(path.as_str()) {
            add_ancestors(&path);
        }
    }
    for file in &snapshot.files {
        if let Ok(path) = RelPath::parse(file.path.as_str()) {
            if let Some(parent) = path.parent() {
                add_ancestors(&parent);
            }
            entries.push(ScanEntry {
                path,
                kind: NodeKind::File,
            });
        }
    }
    entries.extend(directories.into_iter().map(|path| ScanEntry {
        path,
        kind: NodeKind::Folder,
    }));
    let mut tree = ProjectTree::default();
    tree.assemble(&entries, &[], false);
    tree
}

/// Validate one browser-originated file operation against the snapshot the UI
/// was looking at. The UI already chose only visible rows; this is the core's
/// own guard against stale or forged paths, not a second opinion about names
/// (those are already [`FileName`]s).
fn validate_file_operation(
    snapshot: &LibrarySnapshot,
    operation: &LibraryFileOperation,
) -> Result<(), String> {
    match operation {
        LibraryFileOperation::Create { parent, name, .. } => {
            if !parent.is_root()
                && !snapshot
                    .directories
                    .iter()
                    .any(|path| path.as_str() == parent.as_str())
            {
                return Err(format!(
                    "cannot create inside \"{parent}\": that folder is not in the current library snapshot"
                ));
            }
            if has_library_sister(snapshot, parent, name, None) {
                return Err(format!("\"{name}\" already exists in this folder"));
            }
        }
        LibraryFileOperation::Rename { path, name } => {
            if !library_path_exists(snapshot, path) {
                return Err(format!("\"{path}\" is not in the current library snapshot"));
            }
            let Some(parent) = path.parent() else {
                return Err(String::from("the library content root cannot be renamed"));
            };
            if has_library_sister(snapshot, &parent, name, Some(path.name())) {
                return Err(format!("\"{name}\" already exists in this folder"));
            }
        }
        LibraryFileOperation::Delete { paths } => {
            if paths.is_empty() {
                return Err(String::from("there is nothing selected to delete"));
            }
            for path in paths {
                if path.is_root() {
                    return Err(String::from("the library content root cannot be deleted"));
                }
                if !library_path_exists(snapshot, path) {
                    return Err(format!("\"{path}\" is not in the current library snapshot"));
                }
            }
        }
        // Every `Move` comes from `plan_move` over a tree built from this same
        // snapshot, so the normalized paths, destination and collision rules
        // were already checked. Rebuilding the plan here would add nothing.
        LibraryFileOperation::Move(_) => {}
        LibraryFileOperation::SetTag { paths, .. } => {
            if paths.is_empty() {
                return Err(String::from("there is nothing selected to tag"));
            }
            for path in paths {
                if !snapshot
                    .files
                    .iter()
                    .any(|file| file.path.as_str() == path.as_str())
                {
                    return Err(format!(
                        "\"{path}\" is not a file in the current library snapshot"
                    ));
                }
            }
        }
    }
    Ok(())
}

fn library_path_exists(snapshot: &LibrarySnapshot, path: &RelPath) -> bool {
    snapshot
        .files
        .iter()
        .any(|file| file.path.as_str() == path.as_str())
        || snapshot
            .directories
            .iter()
            .any(|directory| directory.as_str() == path.as_str())
}

fn has_library_sister(
    snapshot: &LibrarySnapshot,
    parent: &RelPath,
    name: &FileName,
    except: Option<&str>,
) -> bool {
    snapshot
        .files
        .iter()
        .map(|file| file.path.as_str())
        .chain(snapshot.directories.iter().map(|path| path.as_str()))
        .filter_map(|path| RelPath::parse(path).ok())
        .filter(|path| path.parent().as_ref() == Some(parent))
        .filter(|path| except != Some(path.name()))
        .any(|path| name.collides_with(std::iter::once(path.name()), None))
}

/// Start one file operation against a local library and allocate the generation
/// its completion scan answers. The host applies the operation, rescans, and
/// rewrites the checked-in index before sending [`AssetLibrariesAction::Scanned`].
fn request_file_operation(
    libraries: &mut AssetLibrariesState,
    root: PathBuf,
    file_types: FileTypeRegistry,
    library: LibraryId,
    operation: LibraryFileOperation,
) -> Vec<Effect> {
    let mut effects = Vec::new();
    libraries.notice = None;

    let Some(index) = libraries
        .libraries
        .iter()
        .position(|state| state.binding.id == library)
    else {
        libraries.notice = Some(format!("Asset Library {library} is no longer bound"));
        return effects;
    };
    // One local library has one in-flight request at a time. A file operation
    // is followed by a scan that rewrites `kairos.library.index`; letting a
    // second operation or a Refresh start while that work is in flight would
    // put two host workers on the same content root and index. The later
    // generation would keep the state result, but the file system and index
    // writes would already have raced. The caller sees a normal notice and can
    // retry once the current scan lands.
    if libraries.libraries[index].scanning
        || publish_in_flight(libraries, library)
        || update_in_flight(libraries, library)
    {
        libraries.notice = Some(String::from(
            "this Asset Library is already scanning; wait for that scan to finish",
        ));
        return effects;
    }
    let row = &libraries.libraries[index];
    let Some(snapshot) = row.snapshot.as_ref() else {
        libraries.notice = Some(String::from(
            "this Asset Library has no snapshot to browse yet; refresh it first",
        ));
        return effects;
    };
    let content_root = snapshot.manifest.content_root.clone();
    if let Err(message) = validate_file_operation(snapshot, &operation) {
        libraries.notice = Some(format!("Asset Library file operation: {message}"));
        return effects;
    }
    if !matches!(row.binding.source, LibrarySource::Local { .. }) {
        libraries.notice = Some(String::from(
            "only local Asset Libraries can be edited in this version",
        ));
        return effects;
    }

    libraries.next_generation += 1;
    let generation = libraries.next_generation;
    let row = &mut libraries.libraries[index];
    row.generation = generation;
    row.scanning = true;
    row.error = None;
    effects.push(Effect::AssetLibraries(
        AssetLibrariesEffect::ApplyFileOperation {
            root,
            binding: row.binding.clone(),
            generation,
            content_root,
            operation,
            companions: file_types.companion_extensions().collect(),
        },
    ));
    effects
}

#[cfg(test)]
mod tests {
    use super::*;
    use kairos_editor_asset_library::{
        DiagnosticKind, FileDigest, IndexState, LibraryDiagnostic, LibraryFile, LibraryManifest,
        LibraryPath, LibraryRevision,
    };

    fn state(root: &str) -> EditorState {
        let mut state = EditorState::new();
        state.project.root = PathBuf::from(root);
        state
    }

    fn snapshot(id: LibraryId, name: &str) -> LibrarySnapshot {
        LibrarySnapshot {
            manifest: LibraryManifest {
                format_version: 1,
                id,
                name: name.to_owned(),
                icon: None,
                description: None,
                content_root: LibraryPath::parse("assets").unwrap(),
                authors: vec![],
                license: None,
            },
            revision: LibraryRevision::new("rev"),
            entries: vec![],
            source_families: vec![],
            files: vec![],
            directories: vec![],
            diagnostics: vec![LibraryDiagnostic::new(
                None,
                DiagnosticKind::IndexStale,
                "stale",
            )],
            index_state: IndexState::Stale,
        }
    }

    fn local_binding(id: LibraryId) -> LibraryBinding {
        LibraryBinding::local(id, "/tmp/harbor-kit")
    }

    fn snapshot_with_material(id: LibraryId) -> LibrarySnapshot {
        let mut snapshot = snapshot(id, "Harbor Kit");
        snapshot
            .directories
            .push(LibraryPath::parse("materials").unwrap());
        snapshot.files.push(LibraryFile {
            path: LibraryPath::parse("materials/brick.mat").unwrap(),
            digest: FileDigest::from_digest([7; 32]),
            tags: Vec::new(),
        });
        snapshot
    }

    #[test]
    fn loaded_local_bindings_start_a_scan_and_receive_their_snapshot() {
        let mut state = state("/project");
        let id = LibraryId::new();
        let effects = reduce(
            &mut state,
            AssetLibrariesAction::Loaded {
                bindings: vec![(BindingScope::Local, local_binding(id))],
                problems: vec!["a problem".into()],
            },
        );
        assert_eq!(state.asset_libraries.libraries.len(), 1);
        assert!(state.asset_libraries.libraries[0].scanning);
        assert_eq!(state.asset_libraries.problems, vec!["a problem"]);
        let Effect::AssetLibraries(AssetLibrariesEffect::Scan {
            root, generation, ..
        }) = &effects[0]
        else {
            panic!("expected a scan effect");
        };
        assert_eq!(root, &PathBuf::from("/project"));
        let generation = *generation;

        reduce(
            &mut state,
            AssetLibrariesAction::Scanned {
                library: id,
                generation,
                result: Ok(snapshot(id, "Harbor Kit")),
            },
        );
        assert!(matches!(
            &state.asset_libraries.libraries[0].snapshot,
            Some(snapshot) if snapshot.manifest.name == "Harbor Kit"
        ));

        // A stale completion is discarded.
        reduce(
            &mut state,
            AssetLibrariesAction::Scanned {
                library: id,
                generation: generation - 1,
                result: Err(LibraryScanFailure::Unavailable("old error".into())),
            },
        );
        assert!(state.asset_libraries.libraries[0].snapshot.is_some());
    }

    #[test]
    fn refresh_drops_the_old_snapshot_while_scanning_and_a_failure_does_not_restore_it() {
        let mut state = state("/project");
        let id = LibraryId::new();
        reduce(
            &mut state,
            AssetLibrariesAction::AddLocalCompleted {
                binding: local_binding(id),
                snapshot: snapshot(id, "Harbor Kit"),
            },
        );
        let effects = reduce(
            &mut state,
            AssetLibrariesAction::RefreshRequested { library: id },
        );
        let Effect::AssetLibraries(AssetLibrariesEffect::Scan { generation, .. }) = &effects[0]
        else {
            panic!("expected scan");
        };
        assert!(state.asset_libraries.libraries[0].scanning);
        reduce(
            &mut state,
            AssetLibrariesAction::Scanned {
                library: id,
                generation: *generation,
                result: Err(LibraryScanFailure::IdentityMismatch(
                    "library id mismatch".into(),
                )),
            },
        );
        assert!(state.asset_libraries.libraries[0].snapshot.is_none());
        assert!(
            state.asset_libraries.libraries[0]
                .error
                .as_deref()
                .is_some_and(|message| message.contains("mismatch"))
        );
    }

    #[test]
    fn a_scan_in_flight_keeps_refreshes_and_file_operations_out_of_the_host() {
        let mut state = state("/project");
        let id = LibraryId::new();
        reduce(
            &mut state,
            AssetLibrariesAction::AddLocalCompleted {
                binding: local_binding(id),
                snapshot: snapshot_with_material(id),
            },
        );
        let effects = reduce(
            &mut state,
            AssetLibrariesAction::RefreshRequested { library: id },
        );
        let Effect::AssetLibraries(AssetLibrariesEffect::Scan { generation, .. }) = &effects[0]
        else {
            panic!("expected scan");
        };
        let generation = *generation;

        // Neither a second Refresh nor an edit may start another worker: the
        // refresh's scan is still reading the same snapshot the edit validated
        // against, and the edit's follow-up would write the shared index.
        let effects = reduce(
            &mut state,
            AssetLibrariesAction::RefreshRequested { library: id },
        );
        assert!(effects.is_empty(), "the scan is already in flight");
        assert!(
            state
                .asset_libraries
                .notice
                .as_deref()
                .is_some_and(|message| message.contains("already scanning")),
            "the refusal is visible: {:?}",
            state.asset_libraries.notice
        );
        let before = state.asset_libraries.libraries[0].generation;
        let effects = reduce(
            &mut state,
            AssetLibrariesAction::CreateEntryRequested {
                library: id,
                parent: RelPath::parse("materials").unwrap(),
                name: FileName::parse("New Folder").unwrap(),
                kind: CreateKind::Folder,
            },
        );
        assert!(effects.is_empty(), "an edit cannot start during scanning");
        let row = &state.asset_libraries.libraries[0];
        assert!(row.scanning);
        assert_eq!(row.generation, before, "the refused request takes no id");
        assert!(row.generation == generation);

        // The scan landing releases the row; the next request is accepted.
        reduce(
            &mut state,
            AssetLibrariesAction::Scanned {
                library: id,
                generation,
                result: Ok(snapshot_with_material(id)),
            },
        );
        assert!(!state.asset_libraries.libraries[0].scanning);
        let effects = reduce(
            &mut state,
            AssetLibrariesAction::CreateEntryRequested {
                library: id,
                parent: RelPath::parse("materials").unwrap(),
                name: FileName::parse("New Folder").unwrap(),
                kind: CreateKind::Folder,
            },
        );
        assert!(
            matches!(
                &effects[0],
                Effect::AssetLibraries(AssetLibrariesEffect::ApplyFileOperation { .. })
            ),
            "the completed scan unlocks editing: {effects:?}"
        );
    }

    #[test]
    fn a_busy_library_does_not_block_an_operation_on_another_library() {
        let mut state = state("/project");
        let first = LibraryId::new();
        let second = LibraryId::new();
        for id in [first, second] {
            reduce(
                &mut state,
                AssetLibrariesAction::AddLocalCompleted {
                    binding: local_binding(id),
                    snapshot: snapshot_with_material(id),
                },
            );
        }
        let effects = reduce(
            &mut state,
            AssetLibrariesAction::RefreshRequested { library: first },
        );
        assert!(matches!(
            &effects[0],
            Effect::AssetLibraries(AssetLibrariesEffect::Scan { .. })
        ));
        let effects = reduce(
            &mut state,
            AssetLibrariesAction::CreateEntryRequested {
                library: second,
                parent: RelPath::parse("materials").unwrap(),
                name: FileName::parse("New Folder").unwrap(),
                kind: CreateKind::Folder,
            },
        );
        assert!(
            matches!(
                &effects[0],
                Effect::AssetLibraries(AssetLibrariesEffect::ApplyFileOperation { .. })
            ),
            "the guard is per library, not global: {effects:?}"
        );
    }

    #[test]
    fn repairing_a_stale_index_reserves_the_library_until_its_fresh_scan_lands() {
        let mut state = state("/project");
        let id = LibraryId::new();
        reduce(
            &mut state,
            AssetLibrariesAction::AddLocalCompleted {
                binding: local_binding(id),
                snapshot: snapshot(id, "Harbor Kit"),
            },
        );
        assert!(
            state.asset_libraries.libraries[0]
                .snapshot
                .as_ref()
                .unwrap()
                .is_stale()
        );
        let generation_before = state.asset_libraries.libraries[0].generation;

        let effects = reduce(
            &mut state,
            AssetLibrariesAction::RepairIndexRequested { library: id },
        );
        let Effect::AssetLibraries(AssetLibrariesEffect::RepairIndex {
            root,
            binding,
            generation,
        }) = &effects[0]
        else {
            panic!("repairing a stale index must ask the host to rebuild it: {effects:?}");
        };
        assert_eq!(root, &PathBuf::from("/project"));
        assert_eq!(binding.id, id);
        assert!(*generation > generation_before);
        let row = &state.asset_libraries.libraries[0];
        assert!(
            row.scanning,
            "a repair owns the library's host serialization gate"
        );
        assert_eq!(row.generation, *generation);

        // It is a host request like any other scan: nothing else may start on
        // the same library while the replacement index is being written.
        let effects = reduce(
            &mut state,
            AssetLibrariesAction::RefreshRequested { library: id },
        );
        assert!(effects.is_empty());
        let effects = reduce(
            &mut state,
            AssetLibrariesAction::RepairIndexRequested { library: id },
        );
        assert!(effects.is_empty());
        assert_eq!(state.asset_libraries.libraries[0].generation, *generation);

        let mut fresh = snapshot(id, "Harbor Kit");
        fresh.index_state = IndexState::Fresh;
        fresh
            .diagnostics
            .retain(|diagnostic| diagnostic.kind != DiagnosticKind::IndexStale);
        reduce(
            &mut state,
            AssetLibrariesAction::Scanned {
                library: id,
                generation: *generation,
                result: Ok(fresh),
            },
        );
        let row = &state.asset_libraries.libraries[0];
        assert!(!row.scanning);
        assert!(!row.snapshot.as_ref().unwrap().is_stale());

        // A fresh index has nothing to rewrite, and a refused request never
        // consumes a generation or reaches the host.
        let generation_before = row.generation;
        let effects = reduce(
            &mut state,
            AssetLibrariesAction::RepairIndexRequested { library: id },
        );
        assert!(effects.is_empty());
        assert_eq!(
            state.asset_libraries.libraries[0].generation,
            generation_before
        );
        assert!(
            state
                .asset_libraries
                .notice
                .as_deref()
                .is_some_and(|message| message.contains("already fresh"))
        );
    }

    #[test]
    fn removing_and_readding_a_library_cannot_revive_an_older_scan() {
        let mut state = state("/project");
        let id = LibraryId::new();
        reduce(
            &mut state,
            AssetLibrariesAction::AddLocalCompleted {
                binding: local_binding(id),
                snapshot: snapshot_with_material(id),
            },
        );
        let effects = reduce(
            &mut state,
            AssetLibrariesAction::RefreshRequested { library: id },
        );
        let Effect::AssetLibraries(AssetLibrariesEffect::Scan { generation, .. }) = &effects[0]
        else {
            panic!("expected scan");
        };
        let old_generation = *generation;

        // Removing is part of the same per-library serialization: dropping the
        // row while its worker runs would let a re-add start a second worker on
        // the same content root before the first one is gone.
        let effects = reduce(
            &mut state,
            AssetLibrariesAction::RemoveRequested { library: id },
        );
        assert!(effects.is_empty());
        assert!(state.asset_libraries.libraries[0].scanning);
        reduce(
            &mut state,
            AssetLibrariesAction::Scanned {
                library: id,
                generation: old_generation,
                result: Ok(snapshot_with_material(id)),
            },
        );
        let effects = reduce(
            &mut state,
            AssetLibrariesAction::RemoveRequested { library: id },
        );
        assert!(matches!(
            &effects[0],
            Effect::AssetLibraries(AssetLibrariesEffect::RemoveBinding { .. })
        ));
        reduce(&mut state, AssetLibrariesAction::Removed { library: id });
        assert!(state.asset_libraries.libraries.is_empty());

        reduce(
            &mut state,
            AssetLibrariesAction::AddLocalCompleted {
                binding: local_binding(id),
                snapshot: snapshot_with_material(id),
            },
        );
        let row = &state.asset_libraries.libraries[0];
        assert!(!row.scanning);
        assert!(
            row.generation > old_generation,
            "a new binding for the same LibraryId gets a fresh generation"
        );
        let fresh_generation = row.generation;
        reduce(
            &mut state,
            AssetLibrariesAction::Scanned {
                library: id,
                generation: old_generation,
                result: Ok(snapshot(id, "Stale answer")),
            },
        );
        assert_eq!(
            state.asset_libraries.libraries[0]
                .snapshot
                .as_ref()
                .unwrap()
                .manifest
                .name,
            "Harbor Kit",
            "the old worker's completion cannot replace the new binding's snapshot"
        );
        assert_eq!(
            state.asset_libraries.libraries[0].generation,
            fresh_generation
        );
    }

    #[test]
    fn removing_waits_for_the_host_to_remove_the_declaration() {
        let mut state = state("/project");
        let id = LibraryId::new();
        reduce(
            &mut state,
            AssetLibrariesAction::AddLocalCompleted {
                binding: local_binding(id),
                snapshot: snapshot(id, "Harbor Kit"),
            },
        );
        let effects = reduce(
            &mut state,
            AssetLibrariesAction::RemoveRequested { library: id },
        );
        assert_eq!(state.asset_libraries.libraries.len(), 1);
        assert!(matches!(
            &effects[0],
            Effect::AssetLibraries(AssetLibrariesEffect::RemoveBinding { scope, .. })
                if *scope == BindingScope::Local
        ));
        reduce(&mut state, AssetLibrariesAction::Removed { library: id });
        assert!(state.asset_libraries.libraries.is_empty());
    }

    #[test]
    fn a_transient_refresh_failure_keeps_the_last_snapshot_as_not_updated() {
        let mut state = state("/project");
        let id = LibraryId::new();
        reduce(
            &mut state,
            AssetLibrariesAction::AddLocalCompleted {
                binding: local_binding(id),
                snapshot: snapshot(id, "Harbor Kit"),
            },
        );
        let effects = reduce(
            &mut state,
            AssetLibrariesAction::RefreshRequested { library: id },
        );
        let Effect::AssetLibraries(AssetLibrariesEffect::Scan { generation, .. }) = &effects[0]
        else {
            panic!("expected scan");
        };
        reduce(
            &mut state,
            AssetLibrariesAction::Scanned {
                library: id,
                generation: *generation,
                result: Err(LibraryScanFailure::Unavailable("disk offline".into())),
            },
        );
        let row = &state.asset_libraries.libraries[0];
        assert!(row.snapshot.is_some(), "the last snapshot stays visible");
        assert_eq!(row.error.as_deref(), Some("disk offline"));
        assert!(!row.scanning);
    }

    #[test]
    fn create_local_library_asks_the_host_and_installs_the_completed_binding() {
        let mut state = state("/project");
        let effects = reduce(
            &mut state,
            AssetLibrariesAction::CreateLocalLibraryRequested {
                name: "Harbor Kit".into(),
            },
        );
        let Effect::AssetLibraries(AssetLibrariesEffect::CreateLocalLibrary { root, name }) =
            &effects[0]
        else {
            panic!("expected a create effect: {effects:?}");
        };
        assert_eq!(root, &PathBuf::from("/project"));
        assert_eq!(name, "Harbor Kit");
        assert!(state.asset_libraries.libraries.is_empty());

        let id = LibraryId::new();
        reduce(
            &mut state,
            AssetLibrariesAction::CreateLocalLibraryCompleted {
                binding: local_binding(id),
                snapshot: snapshot(id, "Harbor Kit"),
            },
        );
        assert_eq!(state.asset_libraries.libraries.len(), 1);
        assert_eq!(
            state.asset_libraries.libraries[0].scope,
            BindingScope::Local
        );
        assert_eq!(
            state.asset_libraries.libraries[0].display_name(),
            "Harbor Kit"
        );
        assert!(!state.asset_libraries.libraries[0].scanning);
    }

    fn git_binding(id: LibraryId) -> LibraryBinding {
        LibraryBinding {
            id,
            source: LibrarySource::Git {
                url: "https://example.com/kit.git".into(),
                reference: Some("main".into()),
            },
        }
    }

    #[test]
    fn a_loaded_git_binding_starts_a_fetch_and_installs_its_remote_snapshot() {
        let mut state = state("/project");
        let id = LibraryId::new();
        let binding = git_binding(id);
        let effects = reduce(
            &mut state,
            AssetLibrariesAction::Loaded {
                bindings: vec![(BindingScope::Shared, binding.clone())],
                problems: vec![],
            },
        );
        let Effect::AssetLibraries(AssetLibrariesEffect::Scan {
            binding: scanned,
            generation,
            ..
        }) = &effects[0]
        else {
            panic!("a Git binding asks the host for its metadata: {effects:?}");
        };
        assert_eq!(scanned, &binding);
        assert!(state.asset_libraries.libraries[0].snapshot.is_none());
        assert!(state.asset_libraries.libraries[0].scanning);
        let generation = *generation;
        reduce(
            &mut state,
            AssetLibrariesAction::Scanned {
                library: id,
                generation,
                result: Ok(snapshot_with_material(id)),
            },
        );
        let row = &state.asset_libraries.libraries[0];
        assert_eq!(row.scope, BindingScope::Shared);
        assert!(row.snapshot.is_some());
        assert!(!row.scanning);
        assert!(row.error.is_none());
    }

    #[test]
    fn adding_a_git_repository_requests_the_host_and_installs_a_shared_binding() {
        let mut state = state("/project");
        let effects = reduce(
            &mut state,
            AssetLibrariesAction::AddGitRepositoryRequested {
                url: "https://github.com/WhitePetal/Kairos-Harbor-Kit.git".into(),
                reference: Some("main".into()),
            },
        );
        let Effect::AssetLibraries(AssetLibrariesEffect::AddGitRepository {
            request,
            root,
            url,
            reference,
        }) = &effects[0]
        else {
            panic!("expected a host Add Git effect: {effects:?}");
        };
        assert_eq!(root, &PathBuf::from("/project"));
        assert_eq!(url, "https://github.com/WhitePetal/Kairos-Harbor-Kit.git");
        assert_eq!(reference.as_deref(), Some("main"));
        let request = *request;
        assert_eq!(state.asset_libraries.pending_git_adds.len(), 1);
        assert_eq!(state.asset_libraries.pending_git_adds[0].request, request);
        assert_eq!(
            state.asset_libraries.pending_git_adds[0].url,
            "https://github.com/WhitePetal/Kairos-Harbor-Kit.git"
        );

        let id = LibraryId::new();
        reduce(
            &mut state,
            AssetLibrariesAction::AddGitCompleted {
                request,
                binding: git_binding(id),
                snapshot: snapshot(id, "Harbor Kit"),
            },
        );
        assert!(state.asset_libraries.pending_git_adds.is_empty());
        let row = &state.asset_libraries.libraries[0];
        assert_eq!(row.scope, BindingScope::Shared);
        assert_eq!(row.display_name(), "Harbor Kit");
        assert!(!row.scanning);
    }

    #[test]
    fn an_add_git_failure_removes_only_its_own_pending_row_and_reports_why() {
        let mut state = state("/project");
        let first = reduce(
            &mut state,
            AssetLibrariesAction::AddGitRepositoryRequested {
                url: "https://example.com/first.git".into(),
                reference: Some("main".into()),
            },
        );
        let Effect::AssetLibraries(AssetLibrariesEffect::AddGitRepository { request, .. }) =
            &first[0]
        else {
            panic!("expected the first Add Git effect");
        };
        let first_request = *request;
        let second = reduce(
            &mut state,
            AssetLibrariesAction::AddGitRepositoryRequested {
                url: "https://example.com/second.git".into(),
                reference: Some("dev".into()),
            },
        );
        let Effect::AssetLibraries(AssetLibrariesEffect::AddGitRepository { request, .. }) =
            &second[0]
        else {
            panic!("expected the second Add Git effect");
        };
        let second_request = *request;
        assert_ne!(first_request, second_request);
        assert_eq!(state.asset_libraries.pending_git_adds.len(), 2);

        reduce(
            &mut state,
            AssetLibrariesAction::AddGitFailed {
                request: first_request,
                message: "first remote is unreachable".into(),
            },
        );
        assert_eq!(state.asset_libraries.pending_git_adds.len(), 1);
        assert_eq!(
            state.asset_libraries.pending_git_adds[0].request,
            second_request
        );
        assert_eq!(
            state.asset_libraries.notice.as_deref(),
            Some("first remote is unreachable")
        );
        assert!(state.asset_libraries.libraries.is_empty());
    }

    #[test]
    fn a_branch_probe_moves_from_loading_to_branches_and_ignores_a_stale_url() {
        let mut state = state("/project");
        let first_url = String::from("https://example.com/first.git");
        let effects = reduce(
            &mut state,
            AssetLibrariesAction::ListGitBranchesRequested {
                url: first_url.clone(),
            },
        );
        let Effect::AssetLibraries(AssetLibrariesEffect::FetchGitBranches { url }) = &effects[0]
        else {
            panic!("expected a branch lookup effect: {effects:?}");
        };
        assert_eq!(url, &first_url);
        let probe = state.asset_libraries.git_branches.as_ref().unwrap();
        assert!(probe.loading);
        assert_eq!(probe.url, first_url);

        reduce(
            &mut state,
            AssetLibrariesAction::GitBranchesLoaded {
                url: first_url.clone(),
                branches: vec!["dev".into(), "main".into()],
                default_branch: Some("main".into()),
            },
        );
        let probe = state.asset_libraries.git_branches.as_ref().unwrap();
        assert!(!probe.loading);
        assert_eq!(probe.branches, vec!["dev", "main"]);
        assert_eq!(probe.default_branch.as_deref(), Some("main"));
        assert!(probe.error.is_none());

        let second_url = String::from("https://example.com/second.git");
        reduce(
            &mut state,
            AssetLibrariesAction::ListGitBranchesRequested {
                url: second_url.clone(),
            },
        );
        reduce(
            &mut state,
            AssetLibrariesAction::GitBranchesLoaded {
                url: first_url,
                branches: vec!["stale".into()],
                default_branch: None,
            },
        );
        let probe = state.asset_libraries.git_branches.as_ref().unwrap();
        assert_eq!(probe.url, second_url);
        assert!(probe.loading, "a response for the previous URL is ignored");
        assert!(probe.branches.is_empty());

        reduce(
            &mut state,
            AssetLibrariesAction::GitBranchesFailed {
                url: second_url.clone(),
                message: "permission denied".into(),
            },
        );
        let probe = state.asset_libraries.git_branches.as_ref().unwrap();
        assert!(!probe.loading);
        assert_eq!(probe.error.as_deref(), Some("permission denied"));
    }

    #[test]
    fn refreshing_a_git_binding_fetches_a_new_snapshot_and_keeps_it_when_unavailable() {
        let mut state = state("/project");
        let id = LibraryId::new();
        reduce(
            &mut state,
            AssetLibrariesAction::AddGitCompleted {
                request: 1,
                binding: git_binding(id),
                snapshot: snapshot(id, "Harbor Kit"),
            },
        );
        let effects = reduce(
            &mut state,
            AssetLibrariesAction::RefreshRequested { library: id },
        );
        let Effect::AssetLibraries(AssetLibrariesEffect::Scan {
            binding,
            generation,
            ..
        }) = &effects[0]
        else {
            panic!("Git Refresh must fetch through the host: {effects:?}");
        };
        assert!(matches!(binding.source, LibrarySource::Git { .. }));
        let cached = snapshot_with_material(id);
        let message = String::from("offline");
        reduce(
            &mut state,
            AssetLibrariesAction::Scanned {
                library: id,
                generation: *generation,
                result: Err(LibraryScanFailure::UnavailableWithSnapshot {
                    message: message.clone(),
                    snapshot: Box::new(cached.clone()),
                }),
            },
        );
        let row = &state.asset_libraries.libraries[0];
        assert_eq!(row.error.as_deref(), Some(message.as_str()));
        assert_eq!(row.snapshot.as_ref(), Some(&cached));
        assert!(!row.scanning);
    }

    #[test]
    fn a_git_library_cannot_rebuild_its_checked_in_index() {
        let mut state = state("/project");
        let id = LibraryId::new();
        reduce(
            &mut state,
            AssetLibrariesAction::AddGitCompleted {
                request: 1,
                binding: git_binding(id),
                snapshot: snapshot(id, "Harbor Kit"),
            },
        );
        let effects = reduce(
            &mut state,
            AssetLibrariesAction::RepairIndexRequested { library: id },
        );
        assert!(effects.is_empty());
        assert!(
            state
                .asset_libraries
                .notice
                .as_deref()
                .is_some_and(|message| message.contains("only local Asset Libraries")),
            "{:?}",
            state.asset_libraries.notice
        );
    }

    #[test]
    fn creating_an_entry_requests_a_host_operation_in_the_library_content_root() {
        let mut state = state("/project");
        let id = LibraryId::new();
        reduce(
            &mut state,
            AssetLibrariesAction::AddLocalCompleted {
                binding: local_binding(id),
                snapshot: snapshot_with_material(id),
            },
        );

        let name = FileName::parse("New Folder").unwrap();
        let effects = reduce(
            &mut state,
            AssetLibrariesAction::CreateEntryRequested {
                library: id,
                parent: RelPath::parse("materials").unwrap(),
                name: name.clone(),
                kind: CreateKind::Folder,
            },
        );

        let Effect::AssetLibraries(AssetLibrariesEffect::ApplyFileOperation {
            root,
            binding,
            generation,
            content_root,
            operation,
            companions,
        }) = &effects[0]
        else {
            panic!("expected a file operation effect: {effects:?}");
        };
        assert_eq!(root, &PathBuf::from("/project"));
        assert_eq!(binding.id, id);
        assert_eq!(content_root.as_str(), "assets");
        assert_eq!(
            operation,
            &LibraryFileOperation::Create {
                parent: RelPath::parse("materials").unwrap(),
                name,
                kind: CreateKind::Folder,
            }
        );
        assert!(
            companions.contains(&"meta"),
            "the file-type table's sidecar rule is passed to the host: {companions:?}"
        );
        let row = &state.asset_libraries.libraries[0];
        assert!(row.scanning);
        assert_eq!(row.generation, *generation);
    }

    #[test]
    fn setting_a_library_tag_uses_the_same_snapshot_and_scanning_gate() {
        let mut state = state("/project");
        let id = LibraryId::new();
        reduce(
            &mut state,
            AssetLibrariesAction::AddLocalCompleted {
                binding: local_binding(id),
                snapshot: snapshot_with_material(id),
            },
        );
        let tag = TagPath::parse("CombatSystem/Buffer").unwrap();
        let effects = reduce(
            &mut state,
            AssetLibrariesAction::SetTagRequested {
                library: id,
                paths: vec![RelPath::parse("materials/brick.mat").unwrap()],
                tag: tag.clone(),
                attach: true,
            },
        );
        let Effect::AssetLibraries(AssetLibrariesEffect::ApplyFileOperation {
            operation,
            generation,
            ..
        }) = &effects[0]
        else {
            panic!("expected a file operation effect: {effects:?}");
        };
        assert_eq!(
            operation,
            &LibraryFileOperation::SetTag {
                paths: vec![RelPath::parse("materials/brick.mat").unwrap()],
                tag,
                attach: true,
            }
        );
        assert!(state.asset_libraries.libraries[0].scanning);
        assert_eq!(state.asset_libraries.libraries[0].generation, *generation);

        // A second request while that operation is scanning is refused.
        let effects = reduce(
            &mut state,
            AssetLibrariesAction::SetTagRequested {
                library: id,
                paths: vec![RelPath::parse("materials").unwrap()],
                tag: TagPath::parse("CombatSystem/Buffer").unwrap(),
                attach: true,
            },
        );
        assert!(effects.is_empty());
        assert!(state.asset_libraries.notice.is_some());
    }

    #[test]
    fn rename_and_delete_are_guarded_by_the_current_library_snapshot() {
        let mut state = state("/project");
        let id = LibraryId::new();
        reduce(
            &mut state,
            AssetLibrariesAction::AddLocalCompleted {
                binding: local_binding(id),
                snapshot: snapshot_with_material(id),
            },
        );
        let old = RelPath::parse("materials/brick.mat").unwrap();
        let new = FileName::parse("iron.mat").unwrap();

        let effects = reduce(
            &mut state,
            AssetLibrariesAction::RenameEntryRequested {
                library: id,
                path: old.clone(),
                name: new.clone(),
            },
        );
        let Effect::AssetLibraries(AssetLibrariesEffect::ApplyFileOperation {
            generation,
            operation: LibraryFileOperation::Rename { path, name },
            ..
        }) = &effects[0]
        else {
            panic!("expected a rename effect");
        };
        assert_eq!(*path, old);
        assert_eq!(*name, new);
        // The row is busy until its operation's scan lands; the next edit is
        // only legal once that completion is accepted.
        let generation = *generation;
        reduce(
            &mut state,
            AssetLibrariesAction::Scanned {
                library: id,
                generation,
                result: Ok(snapshot_with_material(id)),
            },
        );

        let effects = reduce(
            &mut state,
            AssetLibrariesAction::DeleteEntriesRequested {
                library: id,
                paths: vec![old.clone()],
            },
        );
        let Effect::AssetLibraries(AssetLibrariesEffect::ApplyFileOperation {
            generation,
            operation: LibraryFileOperation::Delete { paths },
            ..
        }) = &effects[0]
        else {
            panic!("expected a delete effect");
        };
        assert_eq!(paths, &vec![old.clone()]);
        let generation = *generation;
        reduce(
            &mut state,
            AssetLibrariesAction::Scanned {
                library: id,
                generation,
                result: Ok(snapshot_with_material(id)),
            },
        );

        // A path the snapshot does not contain never reaches the host.
        let effects = reduce(
            &mut state,
            AssetLibrariesAction::DeleteEntriesRequested {
                library: id,
                paths: vec![RelPath::parse("materials/missing.mat").unwrap()],
            },
        );
        assert!(effects.is_empty());
        assert!(
            state.asset_libraries.notice.is_some(),
            "a refused path is visible to the manager's error alert"
        );

        let effects = reduce(
            &mut state,
            AssetLibrariesAction::DeleteEntriesRequested {
                library: id,
                paths: vec![RelPath::default()],
            },
        );
        assert!(effects.is_empty(), "the content root cannot be deleted");
    }

    #[test]
    fn a_file_operation_failure_ends_the_operation_and_is_reported() {
        let mut state = state("/project");
        let id = LibraryId::new();
        reduce(
            &mut state,
            AssetLibrariesAction::AddLocalCompleted {
                binding: local_binding(id),
                snapshot: snapshot_with_material(id),
            },
        );
        let effects = reduce(
            &mut state,
            AssetLibrariesAction::DeleteEntriesRequested {
                library: id,
                paths: vec![RelPath::parse("materials/brick.mat").unwrap()],
            },
        );
        let Effect::AssetLibraries(AssetLibrariesEffect::ApplyFileOperation { generation, .. }) =
            &effects[0]
        else {
            panic!("expected a file operation effect");
        };
        assert!(state.asset_libraries.libraries[0].scanning);

        reduce(
            &mut state,
            AssetLibrariesAction::FileOperationFailed {
                library: id,
                generation: *generation,
                message: "cannot move file to the recycle bin".into(),
            },
        );

        let row = &state.asset_libraries.libraries[0];
        assert!(!row.scanning);
        assert!(row.snapshot.is_some(), "the old snapshot stays visible");
        assert_eq!(
            state.asset_libraries.notice.as_deref(),
            Some("cannot move file to the recycle bin")
        );
    }

    fn state_with_relative_library() -> (EditorState, LibraryId, PathBuf) {
        let mut state = state("/project");
        let id = LibraryId::new();
        reduce(
            &mut state,
            AssetLibrariesAction::AddLocalCompleted {
                binding: LibraryBinding::local(id, "libraries/harbor-kit"),
                snapshot: snapshot_with_material(id),
            },
        );
        let content_root = PathBuf::from("/project")
            .join("libraries/harbor-kit")
            .join("assets");
        (state, id, content_root)
    }

    fn snapshot_with_extra_file(id: LibraryId, path: &str) -> LibrarySnapshot {
        let mut snapshot = snapshot_with_material(id);
        snapshot.files.push(LibraryFile {
            path: LibraryPath::parse(path).unwrap(),
            digest: FileDigest::from_digest([9; 32]),
            tags: Vec::new(),
        });
        snapshot
    }

    #[test]
    fn opening_a_library_file_uses_its_content_root_and_launcher_policy() {
        let (mut state, id, content_root) = state_with_relative_library();
        let path = RelPath::parse("materials/brick.mat").unwrap();

        let effects = reduce(
            &mut state,
            AssetLibrariesAction::OpenRequested {
                library: id,
                path: path.clone(),
            },
        );
        assert_eq!(
            effects,
            vec![Effect::AssetLibraries(AssetLibrariesEffect::Open {
                content_root: content_root.clone(),
                path,
                target: ResolvedTarget::SystemDefault,
                intent: OpenIntent::Open,
            })]
        );

        let program = crate::LauncherProgram::new("My Editor", "/opt/editor");
        let effects = reduce(
            &mut state,
            AssetLibrariesAction::OpenWithRequested {
                library: id,
                path: RelPath::parse("materials/brick.mat").unwrap(),
                target: ResolvedTarget::Program(program.clone()),
            },
        );
        assert_eq!(
            effects,
            vec![Effect::AssetLibraries(AssetLibrariesEffect::Open {
                content_root,
                path: RelPath::parse("materials/brick.mat").unwrap(),
                target: ResolvedTarget::Program(program),
                intent: OpenIntent::Open,
            })]
        );
    }

    #[test]
    fn a_library_ask_queues_and_resolves_to_the_library_open_effect() {
        let (mut state, id, content_root) = state_with_relative_library();
        let path = RelPath::parse("notes.xyz").unwrap();
        let generation = state.asset_libraries.libraries[0].generation;
        reduce(
            &mut state,
            AssetLibrariesAction::Scanned {
                library: id,
                generation,
                result: Ok(snapshot_with_extra_file(id, "notes.xyz")),
            },
        );

        let effects = reduce(
            &mut state,
            AssetLibrariesAction::OpenRequested {
                library: id,
                path: path.clone(),
            },
        );
        assert!(effects.is_empty(), "the chooser answers the open");
        assert_eq!(
            state
                .external_launchers
                .pending_ask
                .as_ref()
                .map(|pending| &pending.file),
            Some(&OpenFileRef::Library {
                library: id,
                path: path.clone(),
            })
        );

        let effects = crate::reduce::reduce(
            &mut state,
            crate::Action::ExternalLaunchers(crate::ExternalLaunchersAction::AskResolved {
                target: ResolvedTarget::SystemDefault,
            }),
        );
        assert_eq!(
            effects,
            vec![Effect::AssetLibraries(AssetLibrariesEffect::Open {
                content_root,
                path,
                target: ResolvedTarget::SystemDefault,
                intent: OpenIntent::Open,
            })]
        );
        assert_eq!(state.external_launchers.pending_ask, None);
    }

    #[test]
    fn library_open_with_browse_and_picker_completion_share_the_file_ref() {
        let (mut state, id, content_root) = state_with_relative_library();
        let path = RelPath::parse("materials/brick.mat").unwrap();
        let file = OpenFileRef::Library {
            library: id,
            path: path.clone(),
        };

        let effects = reduce(
            &mut state,
            AssetLibrariesAction::OpenWithBrowseRequested {
                library: id,
                path: path.clone(),
            },
        );
        assert_eq!(
            effects,
            vec![Effect::ExternalLaunchers(ExternalLaunchersEffect::Browse {
                target: BrowseTarget::OpenWith(file.clone()),
            })]
        );

        let program = crate::LauncherProgram::new("My Editor", "/opt/editor");
        let effects = crate::reduce::reduce(
            &mut state,
            crate::Action::ExternalLaunchers(
                crate::ExternalLaunchersAction::OpenWithBrowseCompleted {
                    file,
                    program: program.clone(),
                },
            ),
        );
        assert_eq!(
            effects,
            vec![Effect::AssetLibraries(AssetLibrariesEffect::Open {
                content_root,
                path,
                target: ResolvedTarget::Program(program),
                intent: OpenIntent::Open,
            })]
        );

        // Folders and missing paths never reach the picker/open effect.
        let effects = reduce(
            &mut state,
            AssetLibrariesAction::OpenWithBrowseRequested {
                library: id,
                path: RelPath::parse("materials").unwrap(),
            },
        );
        assert!(effects.is_empty());
        let effects = reduce(
            &mut state,
            AssetLibrariesAction::OpenRequested {
                library: id,
                path: RelPath::parse("materials/missing.mat").unwrap(),
            },
        );
        assert!(effects.is_empty());
    }

    #[test]
    fn revealing_a_library_entry_targets_its_content_root() {
        let (mut state, id, content_root) = state_with_relative_library();

        let effects = reduce(
            &mut state,
            AssetLibrariesAction::RevealRequested {
                library: id,
                path: RelPath::parse("materials/brick.mat").unwrap(),
            },
        );
        assert_eq!(
            effects,
            vec![Effect::AssetLibraries(AssetLibrariesEffect::Reveal {
                content_root: content_root.clone(),
                path: RelPath::parse("materials/brick.mat").unwrap(),
            })]
        );

        let effects = reduce(
            &mut state,
            AssetLibrariesAction::RevealRequested {
                library: id,
                path: RelPath::parse("materials").unwrap(),
            },
        );
        assert_eq!(
            effects,
            vec![Effect::AssetLibraries(AssetLibrariesEffect::Reveal {
                content_root,
                path: RelPath::parse("materials").unwrap(),
            })],
            "a directory row is revealable too"
        );

        let effects = reduce(
            &mut state,
            AssetLibrariesAction::RevealRequested {
                library: id,
                path: RelPath::parse("materials/missing.mat").unwrap(),
            },
        );
        assert!(effects.is_empty(), "a stale path never reaches the host");
    }

    #[test]
    fn moving_a_library_entry_plans_against_the_snapshot_and_uses_the_edit_gate() {
        let (mut state, id, _) = state_with_relative_library();
        let path = RelPath::parse("materials/brick.mat").unwrap();
        let effects = reduce(
            &mut state,
            AssetLibrariesAction::MoveEntriesRequested {
                library: id,
                paths: vec![path.clone()],
                target: RelPath::default(),
            },
        );
        let Effect::AssetLibraries(AssetLibrariesEffect::ApplyFileOperation {
            operation: LibraryFileOperation::Move(plan),
            generation,
            ..
        }) = &effects[0]
        else {
            panic!("expected a library move effect: {effects:?}");
        };
        assert_eq!(plan.from(), &[path]);
        assert_eq!(plan.to(), &RelPath::default());
        assert!(state.asset_libraries.libraries[0].scanning);
        assert_eq!(state.asset_libraries.libraries[0].generation, *generation);

        // While the move's scan is in flight a second move is refused.
        let effects = reduce(
            &mut state,
            AssetLibrariesAction::MoveEntriesRequested {
                library: id,
                paths: vec![RelPath::parse("materials/brick.mat").unwrap()],
                target: RelPath::default(),
            },
        );
        assert!(effects.is_empty());
        assert!(state.asset_libraries.notice.is_some());
    }

    #[test]
    fn a_library_move_with_a_taken_name_is_refused_before_the_host() {
        let (mut state, id, _) = state_with_relative_library();
        let generation = state.asset_libraries.libraries[0].generation;
        reduce(
            &mut state,
            AssetLibrariesAction::Scanned {
                library: id,
                generation,
                result: Ok(snapshot_with_extra_file(id, "brick.mat")),
            },
        );
        let effects = reduce(
            &mut state,
            AssetLibrariesAction::MoveEntriesRequested {
                library: id,
                paths: vec![RelPath::parse("materials/brick.mat").unwrap()],
                target: RelPath::default(),
            },
        );
        assert!(effects.is_empty());
        assert!(
            state
                .asset_libraries
                .notice
                .as_deref()
                .is_some_and(|notice| notice.contains("already exists")),
            "{:?}",
            state.asset_libraries.notice
        );
        assert!(!state.asset_libraries.libraries[0].scanning);
    }

    #[test]
    fn dragging_library_entries_out_resolves_real_paths_under_the_content_root() {
        let (mut state, id, content_root) = state_with_relative_library();
        let valid = RelPath::parse("materials/brick.mat").unwrap();
        let preview = PathBuf::from("icon.png");
        let effects = reduce(
            &mut state,
            AssetLibrariesAction::DragOutRequested {
                library: id,
                paths: vec![
                    valid.clone(),
                    RelPath::parse("materials/missing.mat").unwrap(),
                ],
                preview_icon: Some(preview.clone()),
            },
        );
        assert_eq!(
            effects,
            vec![Effect::AssetLibraries(AssetLibrariesEffect::DragOut {
                content_root,
                paths: vec![valid],
                preview_icon: Some(preview),
            })]
        );

        let effects = reduce(
            &mut state,
            AssetLibrariesAction::DragOutRequested {
                library: id,
                paths: vec![RelPath::parse("materials/missing.mat").unwrap()],
                preview_icon: None,
            },
        );
        assert!(effects.is_empty(), "a stale payload never reaches the host");
    }

    fn fake_import_plan(
        library: LibraryId,
        name: &str,
        revision: &str,
        destination: &str,
        guids: Vec<AssetGuid>,
    ) -> ImportPlan {
        ImportPlan {
            library,
            library_name: name.to_owned(),
            revision: LibraryRevision::new(revision),
            selection: guids,
            destination: ImportDestination::parse(destination).unwrap(),
            include_source_families: true,
            entries: Vec::new(),
            files: Vec::new(),
            origins: Vec::new(),
            provenance_changed: true,
            blockers: Vec::new(),
        }
    }

    #[test]
    fn import_dialog_previews_then_chooses_a_folder_and_auto_executes() {
        let mut state = state("/project");
        let id = LibraryId::new();
        reduce(
            &mut state,
            AssetLibrariesAction::AddLocalCompleted {
                binding: local_binding(id),
                snapshot: snapshot_with_material(id),
            },
        );
        let guid = AssetGuid::new();
        let effects = reduce(
            &mut state,
            AssetLibrariesAction::ImportDialogRequested {
                library: id,
                guids: vec![guid],
                destination: String::from("res/env"),
            },
        );
        let Effect::AssetLibraries(AssetLibrariesEffect::PlanImport {
            request,
            destination,
            include_source_families,
            ..
        }) = &effects[0]
        else {
            panic!("expected an import plan effect: {effects:?}");
        };
        assert_eq!(destination.as_str(), "res/env");
        assert!(*include_source_families);
        let request = *request;
        let plan = fake_import_plan(id, "Harbor Kit", "rev", "res/env", vec![guid]);
        reduce(
            &mut state,
            AssetLibrariesAction::ImportPlanLoaded {
                request,
                result: Ok(plan.clone()),
            },
        );
        assert!(
            !state
                .asset_libraries
                .import_dialog
                .as_ref()
                .unwrap()
                .loading
        );

        // Clicking Import opens the destination picker, not the import itself.
        let effects = reduce(&mut state, AssetLibrariesAction::ImportConfirmRequested);
        assert!(
            matches!(
                &effects[0],
                Effect::AssetLibraries(AssetLibrariesEffect::ChooseImportDestination { request: picker, default_directory, .. })
                    if *picker == request && default_directory == "res/env"
            ),
            "{effects:?}"
        );
        assert!(
            state
                .asset_libraries
                .import_dialog
                .as_ref()
                .unwrap()
                .choosing_destination
        );

        // Cancelling the picker returns to the same preview.
        reduce(
            &mut state,
            AssetLibrariesAction::ImportDestinationChosen {
                request,
                result: Ok(None),
            },
        );
        assert!(
            !state
                .asset_libraries
                .import_dialog
                .as_ref()
                .unwrap()
                .choosing_destination
        );
        assert!(reduce(&mut state, AssetLibrariesAction::ImportConfirmRequested).len() == 1);
        reduce(
            &mut state,
            AssetLibrariesAction::ImportDestinationChosen {
                request,
                result: Ok(Some(String::from("res/env"))),
            },
        );
        let dialog = state.asset_libraries.import_dialog.as_ref().unwrap();
        assert!(dialog.execute_after_destination);
        assert!(dialog.loading);
        assert!(dialog.plan.is_none());
        let execute_request = dialog.request;

        let effects = reduce(
            &mut state,
            AssetLibrariesAction::ImportPlanLoaded {
                request: execute_request,
                result: Ok(plan),
            },
        );
        assert!(
            matches!(
                &effects[0],
                Effect::AssetLibraries(AssetLibrariesEffect::ExecuteImport { request: execute, .. })
                    if *execute == state.asset_libraries.import_dialog.as_ref().unwrap().request
            ),
            "a clean destination plan executes immediately: {effects:?}"
        );
        let request = state
            .asset_libraries
            .import_dialog
            .as_ref()
            .unwrap()
            .request;
        assert!(
            state
                .asset_libraries
                .import_dialog
                .as_ref()
                .unwrap()
                .in_flight
        );
        let outcome = ImportOutcome {
            library: id,
            library_name: String::from("Harbor Kit"),
            revision: String::from("rev"),
            destination: String::from("res/env"),
            copied_entries: 1,
            copied_files: 2,
            already_present: 0,
            locations: vec![ImportedAssetLocation {
                library: id,
                library_name: String::from("Harbor Kit"),
                entry: guid,
                path: String::from("res/env/materials/brick.mat"),
            }],
        };
        reduce(
            &mut state,
            AssetLibrariesAction::ImportCompleted {
                request,
                result: Ok(outcome),
            },
        );
        assert!(state.asset_libraries.import_dialog.is_none());
        assert_eq!(
            state.asset_libraries.imported_path(id, guid).as_deref(),
            Some("res/env/materials/brick.mat")
        );
        assert!(
            state
                .asset_libraries
                .notice
                .as_deref()
                .is_some_and(|notice| notice.contains("Imported 1 asset(s) (2 file(s))")),
            "{:?}",
            state.asset_libraries.notice
        );
    }

    #[test]
    fn selection_changes_replan_and_destination_conflicts_keep_the_preview_open() {
        let mut state = state("/project");
        let id = LibraryId::new();
        reduce(
            &mut state,
            AssetLibrariesAction::AddLocalCompleted {
                binding: local_binding(id),
                snapshot: snapshot_with_material(id),
            },
        );
        let guid = AssetGuid::new();
        let effects = reduce(
            &mut state,
            AssetLibrariesAction::ImportDialogRequested {
                library: id,
                guids: vec![guid],
                destination: String::from("res"),
            },
        );
        let Effect::AssetLibraries(AssetLibrariesEffect::PlanImport { request, .. }) = &effects[0]
        else {
            panic!("expected plan");
        };
        let first_request = *request;
        let plan = fake_import_plan(id, "Harbor Kit", "rev", "res", vec![guid]);
        reduce(
            &mut state,
            AssetLibrariesAction::ImportPlanLoaded {
                request: first_request,
                result: Ok(plan),
            },
        );

        let effects = reduce(
            &mut state,
            AssetLibrariesAction::ImportReplanRequested {
                guids: vec![guid],
                include_source_families: false,
            },
        );
        let Effect::AssetLibraries(AssetLibrariesEffect::PlanImport {
            request,
            destination,
            include_source_families,
            ..
        }) = &effects[0]
        else {
            panic!("expected replan: {effects:?}");
        };
        assert_ne!(*request, first_request);
        assert_eq!(destination.as_str(), "res");
        assert!(!include_source_families);
        let mut fresh = fake_import_plan(id, "Harbor Kit", "rev", "res", vec![guid]);
        fresh.include_source_families = false;
        reduce(
            &mut state,
            AssetLibrariesAction::ImportPlanLoaded {
                request: *request,
                result: Ok(fresh),
            },
        );
        assert!(reduce(&mut state, AssetLibrariesAction::ImportConfirmRequested).len() == 1);
        reduce(
            &mut state,
            AssetLibrariesAction::ImportDestinationChosen {
                request: *request,
                result: Ok(Some(String::from("res/env"))),
            },
        );
        let destination_request = state
            .asset_libraries
            .import_dialog
            .as_ref()
            .unwrap()
            .request;

        // The chosen folder has a path conflict: the fresh plan stays open and
        // does not execute; Import can be pressed again to pick another folder.
        let mut blocked = fake_import_plan(id, "Harbor Kit", "rev", "res/env", vec![guid]);
        blocked.include_source_families = false;
        blocked.blockers.push(
            kairos_editor_asset_library::ImportBlocker::TargetPathConflict {
                path: LibraryPath::parse("res/env/materials/brick.mat").unwrap(),
                existing_guid: None,
            },
        );
        let effects = reduce(
            &mut state,
            AssetLibrariesAction::ImportPlanLoaded {
                request: destination_request,
                result: Ok(blocked),
            },
        );
        assert!(
            effects.is_empty(),
            "a conflicting destination does not execute"
        );
        let dialog = state.asset_libraries.import_dialog.as_ref().unwrap();
        assert!(!dialog.execute_after_destination);
        assert!(!dialog.in_flight);
        assert!(dialog.plan.as_ref().is_some_and(ImportPlan::is_blocked));
        let confirm_request = dialog.request;
        let effects = reduce(&mut state, AssetLibrariesAction::ImportConfirmRequested);
        assert!(matches!(
            &effects[0],
            Effect::AssetLibraries(AssetLibrariesEffect::ChooseImportDestination { .. })
        ));
        reduce(
            &mut state,
            AssetLibrariesAction::ImportDestinationChosen {
                request: confirm_request,
                result: Ok(None),
            },
        );
        let request = confirm_request;
        let mut clean = fake_import_plan(id, "Harbor Kit", "rev", "res/env", vec![guid]);
        clean.include_source_families = false;
        assert!(reduce(&mut state, AssetLibrariesAction::ImportConfirmRequested).len() == 1);
        reduce(
            &mut state,
            AssetLibrariesAction::ImportDestinationChosen {
                request,
                result: Ok(Some(String::from("res/env"))),
            },
        );
        let execute_request = state
            .asset_libraries
            .import_dialog
            .as_ref()
            .unwrap()
            .request;
        reduce(
            &mut state,
            AssetLibrariesAction::ImportPlanLoaded {
                request: execute_request,
                result: Ok(clean),
            },
        );
        let mut changed = fake_import_plan(id, "Harbor Kit", "rev-2", "res/env", vec![guid]);
        changed.include_source_families = false;
        reduce(
            &mut state,
            AssetLibrariesAction::ImportCompleted {
                request: execute_request,
                result: Err(ImportFailure::PlanChanged(Box::new(changed))),
            },
        );
        let dialog = state.asset_libraries.import_dialog.as_ref().unwrap();
        assert!(!dialog.in_flight);
        assert_eq!(
            dialog.plan.as_ref().map(|plan| plan.revision.as_str()),
            Some("rev-2")
        );
        assert!(
            dialog
                .error
                .as_deref()
                .is_some_and(|error| error.contains("review the updated plan"))
        );
    }

    #[test]
    fn default_destination_matches_content_root_or_existing_folder_structure() {
        use kairos_asset::project::AssetTypeId;
        use kairos_editor_asset_library::LibraryEntry;

        let id = LibraryId::new();
        let mut snapshot = snapshot_with_material(id);
        let guid = AssetGuid::new();
        snapshot.entries.push(LibraryEntry {
            guid,
            asset_type: AssetTypeId::new("material"),
            path: LibraryPath::parse("materials/brick.mat").unwrap(),
            digest: None,
            dependencies: Vec::new(),
            source_family: None,
            importable: true,
        });
        let mut tree = ProjectTree::default();
        tree.assemble(
            &[
                ScanEntry {
                    path: RelPath::parse("res").unwrap(),
                    kind: NodeKind::Folder,
                },
                ScanEntry {
                    path: RelPath::parse("res/materials").unwrap(),
                    kind: NodeKind::Folder,
                },
            ],
            &[],
            false,
        );
        assert_eq!(
            default_import_destination(&tree, &snapshot, &[guid], "res/env"),
            "res",
            "the existing materials folder under res matches the closure"
        );
        tree.assemble(
            &[
                ScanEntry {
                    path: RelPath::parse("assets").unwrap(),
                    kind: NodeKind::Folder,
                },
                ScanEntry {
                    path: RelPath::parse("assets/materials").unwrap(),
                    kind: NodeKind::Folder,
                },
            ],
            &[],
            false,
        );
        assert_eq!(
            default_import_destination(&tree, &snapshot, &[guid], "res/env"),
            "assets",
            "the exact content_root directory wins"
        );
        assert_eq!(
            default_import_destination(&ProjectTree::default(), &snapshot, &[guid], "res/env"),
            "res/env",
            "no matching directory keeps the caller's fallback"
        );
    }

    #[test]
    fn imported_locations_loaded_are_replaced_and_deduplicated() {
        let mut state = state("/project");
        let id = LibraryId::new();
        let guid = AssetGuid::new();
        reduce(
            &mut state,
            AssetLibrariesAction::ImportLocationsLoaded {
                imports: vec![
                    ImportedAssetLocation {
                        library: id,
                        library_name: String::from("Harbor Kit"),
                        entry: guid,
                        path: String::from("res/materials/brick.mat"),
                    },
                    ImportedAssetLocation {
                        library: id,
                        library_name: String::from("Harbor Kit"),
                        entry: guid,
                        path: String::from("res/materials/brick.mat"),
                    },
                ],
            },
        );
        assert_eq!(state.asset_libraries.imported_assets.len(), 1);
        assert_eq!(
            state.asset_libraries.imported_path(id, guid),
            Some("res/materials/brick.mat")
        );
    }

    #[test]
    fn a_project_move_keeps_imported_asset_paths_current() {
        let mut state = state("/project");
        let id = LibraryId::new();
        let entry = AssetGuid::new();
        state
            .asset_libraries
            .imported_assets
            .push(ImportedAssetLocation {
                library: id,
                library_name: String::from("Harbor Kit"),
                entry,
                path: String::from("res/materials/brick.mat"),
            });
        let _ = crate::reduce(
            &mut state,
            crate::Action::Project(crate::ProjectAction::FsCompleted {
                op: crate::project::FsOpId(1),
                result: Ok(crate::project::FsOutcome::Moved(vec![(
                    RelPath::parse("res/materials").unwrap(),
                    RelPath::parse("res/env/materials").unwrap(),
                )])),
            }),
        );
        assert_eq!(
            state.asset_libraries.imported_path(id, entry),
            Some("res/env/materials/brick.mat"),
            "the path cache follows a moved folder; the source stays in .meta"
        );
    }

    #[test]
    fn import_progress_updates_only_the_matching_in_flight_dialog() {
        let mut state = state("/project");
        let id = LibraryId::new();
        state.asset_libraries.import_dialog = Some(ImportDialog {
            request: 7,
            library: id,
            guids: Vec::new(),
            destination: String::from("res"),
            include_source_families: true,
            loading: true,
            in_flight: true,
            choosing_destination: false,
            execute_after_destination: false,
            plan: None,
            progress_done: 0,
            progress_total: 0,
            error: None,
        });
        let _ = reduce(
            &mut state,
            AssetLibrariesAction::ImportProgress {
                request: 7,
                completed: 2,
                total: 5,
            },
        );
        let dialog = state.asset_libraries.import_dialog.as_ref().unwrap();
        assert_eq!((dialog.progress_done, dialog.progress_total), (2, 5));

        let _ = reduce(
            &mut state,
            AssetLibrariesAction::ImportProgress {
                request: 8,
                completed: 4,
                total: 5,
            },
        );
        let dialog = state.asset_libraries.import_dialog.as_ref().unwrap();
        assert_eq!(
            (dialog.progress_done, dialog.progress_total),
            (2, 5),
            "a stale progress report is ignored"
        );
    }

    fn fresh_snapshot(mut snapshot: LibrarySnapshot) -> LibrarySnapshot {
        snapshot
            .diagnostics
            .retain(|diagnostic| !matches!(diagnostic.kind, DiagnosticKind::IndexStale));
        snapshot.index_state = IndexState::Fresh;
        snapshot
    }

    #[test]
    fn update_dialog_records_a_conflict_choice_then_executes_it() {
        use kairos_editor_asset_library::{
            ContentDigest, EntryDigest, LibraryOrigin, LibraryPath, UpdateEntryPlan, UpdatePlan,
            UpdateVerdict,
        };
        use kairos_engine::asset::project::AssetTypeId;

        let mut state = state("/project");
        let id = LibraryId::new();
        reduce(
            &mut state,
            AssetLibrariesAction::AddLocalCompleted {
                binding: local_binding(id),
                snapshot: fresh_snapshot(snapshot_with_material(id)),
            },
        );
        let effects = reduce(
            &mut state,
            AssetLibrariesAction::CheckForUpdatesRequested { library: id },
        );
        let Effect::AssetLibraries(AssetLibrariesEffect::PlanUpdate { request, .. }) = &effects[0]
        else {
            panic!("expected an update plan effect: {effects:?}");
        };
        let request = *request;
        let guid = AssetGuid::new();
        let digest = EntryDigest::v1(
            &AssetTypeId::new("material"),
            ContentDigest::Bytes([1; 32]),
            b"definition",
        );
        let entry = UpdateEntryPlan {
            guid,
            asset_type: AssetTypeId::new("material"),
            path: LibraryPath::parse("res/env/materials/brick.mat").unwrap(),
            library_path: Some(LibraryPath::parse("materials/brick.mat").unwrap()),
            local: Some(digest),
            current: Some(digest),
            base: digest,
            revision: LibraryRevision::new("rev"),
            origin: LibraryOrigin {
                asset: guid,
                library: id,
                source: guid,
                base: digest,
                revision: LibraryRevision::new("rev"),
                source_base: None,
            },
            verdict: UpdateVerdict::Conflict,
            structure_changed: false,
            library_entry_usable: true,
            files: Vec::new(),
        };
        let plan = UpdatePlan {
            library: id,
            library_name: String::from("Harbor Kit"),
            revision: LibraryRevision::new("rev"),
            entries: vec![entry],
            blockers: Vec::new(),
        };
        reduce(
            &mut state,
            AssetLibrariesAction::UpdatePlanLoaded {
                request,
                result: Ok(plan),
            },
        );
        let dialog = state.asset_libraries.update_dialog.as_ref().unwrap();
        assert!(dialog.plan.is_some());
        let effects = reduce(&mut state, AssetLibrariesAction::UpdateApplyRequested);
        assert!(effects.is_empty(), "a conflict needs an explicit choice");
        assert!(
            state
                .asset_libraries
                .update_dialog
                .as_ref()
                .unwrap()
                .error
                .is_some()
        );

        reduce(
            &mut state,
            AssetLibrariesAction::UpdateChoiceChanged {
                entry: guid,
                choice: Some(UpdateChoice::KeepLocal),
            },
        );
        let effects = reduce(&mut state, AssetLibrariesAction::UpdateApplyRequested);
        let Effect::AssetLibraries(AssetLibrariesEffect::ExecuteUpdate {
            request, choices, ..
        }) = &effects[0]
        else {
            panic!("expected an update execution: {effects:?}");
        };
        assert_eq!(choices, &vec![(guid, UpdateChoice::KeepLocal)]);
        let request = *request;
        assert!(
            state
                .asset_libraries
                .update_dialog
                .as_ref()
                .unwrap()
                .in_flight
        );
        reduce(
            &mut state,
            AssetLibrariesAction::UpdateCompleted {
                request,
                result: Ok(UpdateOutcome {
                    library: id,
                    library_name: String::from("Harbor Kit"),
                    revision: String::from("rev"),
                    taken: 0,
                    advanced: 1,
                    saved_copies: Vec::new(),
                    cleared_origins: 0,
                    locations: vec![ImportedAssetLocation {
                        library: id,
                        library_name: String::from("Harbor Kit"),
                        entry: guid,
                        path: String::from("res/env/materials/brick.mat"),
                    }],
                    project_changed: true,
                }),
            },
        );
        assert!(state.asset_libraries.update_dialog.is_none());
        assert!(
            state
                .asset_libraries
                .notice
                .as_deref()
                .unwrap()
                .contains("Updated from")
        );
        assert_eq!(state.asset_libraries.imported_assets.len(), 1);
    }

    #[test]
    fn publish_dialog_previews_confirms_and_installs_the_fresh_snapshot() {
        use kairos_editor_asset_library::{
            ContentDigest, EntryDigest, ImportFileRole, ImportRole, LibraryPath,
            PublishDisposition, PublishEntryPlan, PublishFilePlan, PublishPlan,
        };
        use kairos_engine::asset::project::AssetTypeId;

        let mut state = state("/project");
        let id = LibraryId::new();
        reduce(
            &mut state,
            AssetLibrariesAction::AddLocalCompleted {
                binding: local_binding(id),
                snapshot: fresh_snapshot(snapshot_with_material(id)),
            },
        );
        let effects = reduce(
            &mut state,
            AssetLibrariesAction::PublishDialogRequested {
                paths: vec![RelPath::parse("res/env/materials/brick.mat").unwrap()],
            },
        );
        let Effect::AssetLibraries(AssetLibrariesEffect::PlanPublish {
            request,
            destination,
            ..
        }) = &effects[0]
        else {
            panic!("expected a publish plan effect: {effects:?}");
        };
        let request = *request;
        assert_eq!(destination.as_str(), "");
        let guid = AssetGuid::new();
        let digest = EntryDigest::v1(
            &AssetTypeId::new("material"),
            ContentDigest::Bytes([2; 32]),
            b"definition",
        );
        let plan = PublishPlan {
            library: id,
            library_name: String::from("Harbor Kit"),
            revision: LibraryRevision::new("rev"),
            destination: ImportDestination::parse("").unwrap(),
            selection: vec![guid],
            source_base: String::from("res/env/materials"),
            entries: vec![PublishEntryPlan {
                guid,
                asset_type: AssetTypeId::new("material"),
                project_path: LibraryPath::parse("res/env/materials/brick.mat").unwrap(),
                target_path: LibraryPath::parse("materials/brick.mat").unwrap(),
                digest,
                role: ImportRole::Requested,
                disposition: PublishDisposition::New,
                source_family: None,
            }],
            files: vec![PublishFilePlan {
                project_path: LibraryPath::parse("res/env/materials/brick.mat").unwrap(),
                target: LibraryPath::parse("materials/brick.mat").unwrap(),
                role: ImportFileRole::Asset,
                entry: Some(guid),
                family: None,
            }],
            blockers: Vec::new(),
        };
        reduce(
            &mut state,
            AssetLibrariesAction::PublishPlanLoaded {
                request,
                result: Ok(plan),
            },
        );
        assert!(
            state
                .asset_libraries
                .publish_dialog
                .as_ref()
                .unwrap()
                .plan
                .is_some()
        );
        let effects = reduce(&mut state, AssetLibrariesAction::PublishConfirmRequested);
        let Effect::AssetLibraries(AssetLibrariesEffect::ExecutePublish { request, .. }) =
            &effects[0]
        else {
            panic!("expected a publish execution: {effects:?}");
        };
        let request = *request;
        let _ = reduce(&mut state, AssetLibrariesAction::PublishCancelRequested);
        assert!(
            state.asset_libraries.publish_dialog.is_some(),
            "an in-flight publish cannot be cancelled"
        );
        let mut updated = fresh_snapshot(snapshot_with_material(id));
        updated.revision = LibraryRevision::new("rev-2");
        reduce(
            &mut state,
            AssetLibrariesAction::PublishCompleted {
                request,
                result: Ok(PublishOutcome {
                    library: id,
                    library_name: String::from("Harbor Kit"),
                    revision: String::from("rev-2"),
                    added: 1,
                    updated: 0,
                    unchanged: 0,
                    files_written: 1,
                    snapshot: Box::new(updated),
                    locations: vec![ImportedAssetLocation {
                        library: id,
                        library_name: String::from("Harbor Kit"),
                        entry: guid,
                        path: String::from("res/env/materials/brick.mat"),
                    }],
                    project_changed: true,
                }),
            },
        );
        assert!(state.asset_libraries.publish_dialog.is_none());
        assert_eq!(
            state
                .asset_libraries
                .library(id)
                .unwrap()
                .snapshot
                .as_ref()
                .unwrap()
                .revision
                .as_str(),
            "rev-2"
        );
        assert_eq!(state.asset_libraries.imported_assets.len(), 1);
        assert!(
            state
                .asset_libraries
                .notice
                .as_deref()
                .unwrap()
                .contains("Published to Harbor Kit")
        );
    }

    #[test]
    fn a_git_library_can_check_for_updates_and_apply_a_reviewed_plan() {
        use kairos_editor_asset_library::{
            ContentDigest, EntryDigest, LibraryOrigin, LibraryPath, UpdateEntryPlan, UpdatePlan,
            UpdateVerdict,
        };
        use kairos_engine::asset::project::AssetTypeId;

        let mut state = state("/project");
        let id = LibraryId::new();
        reduce(
            &mut state,
            AssetLibrariesAction::AddGitCompleted {
                request: 1,
                binding: git_binding(id),
                snapshot: fresh_snapshot(snapshot_with_material(id)),
            },
        );
        let effects = reduce(
            &mut state,
            AssetLibrariesAction::CheckForUpdatesRequested { library: id },
        );
        let Effect::AssetLibraries(AssetLibrariesEffect::PlanUpdate {
            request, binding, ..
        }) = &effects[0]
        else {
            panic!("a Git library must check for updates through the host: {effects:?}");
        };
        assert!(matches!(binding.source, LibrarySource::Git { .. }));
        let request = *request;

        let guid = AssetGuid::new();
        let digest = EntryDigest::v1(
            &AssetTypeId::new("material"),
            ContentDigest::Bytes([3; 32]),
            b"definition",
        );
        let entry = UpdateEntryPlan {
            guid,
            asset_type: AssetTypeId::new("material"),
            path: LibraryPath::parse("res/env/materials/brick.mat").unwrap(),
            library_path: Some(LibraryPath::parse("materials/brick.mat").unwrap()),
            local: Some(digest.clone()),
            current: Some(digest.clone()),
            base: digest.clone(),
            revision: LibraryRevision::new("rev"),
            origin: LibraryOrigin {
                asset: guid,
                library: id,
                source: guid,
                base: digest,
                revision: LibraryRevision::new("rev"),
                source_base: None,
            },
            verdict: UpdateVerdict::FastForward,
            structure_changed: false,
            library_entry_usable: true,
            files: Vec::new(),
        };
        let plan = UpdatePlan {
            library: id,
            library_name: String::from("Harbor Kit"),
            revision: LibraryRevision::new("rev"),
            entries: vec![entry],
            blockers: Vec::new(),
        };
        reduce(
            &mut state,
            AssetLibrariesAction::UpdatePlanLoaded {
                request,
                result: Ok(plan),
            },
        );
        let effects = reduce(&mut state, AssetLibrariesAction::UpdateApplyRequested);
        assert!(
            effects.iter().any(|effect| matches!(
                effect,
                Effect::AssetLibraries(AssetLibrariesEffect::ExecuteUpdate { .. })
            )),
            "a Git library update must execute through the same host interface: {effects:?}"
        );
    }

    #[test]
    fn a_git_library_can_be_selected_and_confirmed_as_a_publish_target() {
        use kairos_editor_asset_library::{
            ContentDigest, EntryDigest, ImportFileRole, ImportRole, LibraryPath,
            PublishDisposition, PublishEntryPlan, PublishFilePlan, PublishPlan,
        };
        use kairos_engine::asset::project::AssetTypeId;

        let local_id = LibraryId::new();
        let git_id = LibraryId::new();
        let mut state = state("/project");
        reduce(
            &mut state,
            AssetLibrariesAction::AddLocalCompleted {
                binding: local_binding(local_id),
                snapshot: fresh_snapshot(snapshot_with_material(local_id)),
            },
        );
        reduce(
            &mut state,
            AssetLibrariesAction::AddGitCompleted {
                request: 1,
                binding: git_binding(git_id),
                snapshot: fresh_snapshot(snapshot_with_material(git_id)),
            },
        );
        let path = RelPath::parse("res/env/materials/brick.mat").unwrap();
        let effects = reduce(
            &mut state,
            AssetLibrariesAction::PublishDialogRequested {
                paths: vec![path.clone()],
            },
        );
        let Effect::AssetLibraries(AssetLibrariesEffect::PlanPublish {
            request, binding, ..
        }) = &effects[0]
        else {
            panic!("expected a publish plan effect: {effects:?}");
        };
        assert_eq!(
            binding.id, local_id,
            "a local library stays the default target when one is bound"
        );
        let request = *request;
        let guid = AssetGuid::new();
        let digest = EntryDigest::v1(
            &AssetTypeId::new("material"),
            ContentDigest::Bytes([4; 32]),
            b"definition",
        );
        let publish_plan = |library: LibraryId| PublishPlan {
            library,
            library_name: String::from("Harbor Kit"),
            revision: LibraryRevision::new("rev"),
            destination: ImportDestination::parse("").unwrap(),
            selection: vec![guid],
            source_base: String::from("res/env/materials"),
            entries: vec![PublishEntryPlan {
                guid,
                asset_type: AssetTypeId::new("material"),
                project_path: LibraryPath::parse("res/env/materials/brick.mat").unwrap(),
                target_path: LibraryPath::parse("materials/brick.mat").unwrap(),
                digest: digest.clone(),
                role: ImportRole::Requested,
                disposition: PublishDisposition::New,
                source_family: None,
            }],
            files: vec![PublishFilePlan {
                project_path: LibraryPath::parse("res/env/materials/brick.mat").unwrap(),
                target: LibraryPath::parse("materials/brick.mat").unwrap(),
                role: ImportFileRole::Asset,
                entry: Some(guid),
                family: None,
            }],
            blockers: Vec::new(),
        };
        reduce(
            &mut state,
            AssetLibrariesAction::PublishPlanLoaded {
                request,
                result: Ok(publish_plan(local_id)),
            },
        );

        let effects = reduce(
            &mut state,
            AssetLibrariesAction::PublishTargetChanged { library: git_id },
        );
        let Effect::AssetLibraries(AssetLibrariesEffect::PlanPublish {
            request, binding, ..
        }) = &effects[0]
        else {
            panic!("a Git library must be selectable as a publish target: {effects:?}");
        };
        assert_eq!(binding.id, git_id);
        let request = *request;
        reduce(
            &mut state,
            AssetLibrariesAction::PublishPlanLoaded {
                request,
                result: Ok(publish_plan(git_id)),
            },
        );
        let dialog = state.asset_libraries.publish_dialog.as_ref().unwrap();
        assert_eq!(
            dialog.commit_message,
            kairos_editor_asset_library::default_publish_message(&publish_plan(git_id)),
            "a Git target starts with an editable generated commit message"
        );
        reduce(
            &mut state,
            AssetLibrariesAction::PublishMessageChanged {
                message: String::from("Publish reviewed assets"),
            },
        );
        let effects = reduce(&mut state, AssetLibrariesAction::PublishConfirmRequested);
        let Some(Effect::AssetLibraries(AssetLibrariesEffect::ExecutePublish { message, .. })) =
            effects.iter().find(|effect| {
                matches!(
                    effect,
                    Effect::AssetLibraries(AssetLibrariesEffect::ExecutePublish { .. })
                )
            })
        else {
            panic!(
                "a reviewed Git publish must execute through the same host interface: {effects:?}"
            );
        };
        assert_eq!(message, "Publish reviewed assets");
    }
}
