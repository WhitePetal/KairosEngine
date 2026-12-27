//! External launchers: which program opens a file family.
//!
//! The slice is the answer to one question: **given a file, which program opens
//! it?** The type table (`FileType::open`) names the *default policy*; the user's
//! overrides live in [`LauncherSettings`]; sniffed applications are host data
//! ([`DetectedApp`]). [`effective_launcher`] is the pure resolution over those
//! three inputs — no IO, no egui, no threads.
//!
//! # Why this is not part of `project`
//!
//! The project slice owns the tree; opening a file is policy over *types*, and
//! its settings are machine-level rather than project data. Keeping it a
//! separate slice also gives the panel one state field to read and one action
//! enum to write (ADR 0008's domain split).
//!
//! # Missing programs
//!
//! Whether a configured path exists is the host's IO, so the app validates the
//! settings at boot (and after a detection refresh) and sends
//! [`ExternalLaunchersAction::Loaded`]/[`ExternalLaunchersAction::Validated`] with a [`MissingPrograms`]
//! map. Core only reads that map: a user override whose program is missing falls
//! back to the type's default resolution (the sniffed app, or the type fallback)
//! and carries a visible warning. The override itself is kept — the user may only
//! have moved/uninstalled the app, and the choice is theirs.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::{Path, PathBuf};

use kairos_editor_asset_library::LibraryId;

use crate::project::{FileTypeRegistry, InternalOpen, OpenDefault, OpenFallback, RelPath};

pub use kairos_file_family::DetectedAppKind;

/// One row of the settings table: a file family, or the unknown-type row.
///
/// `Type` carries the [`FileType::id`](crate::project::file_type::FileType::id)
/// (a `'static` string from the type table), not the extension: one family may
/// answer to several extensions and the settings are per family.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum LauncherKey {
    Type(&'static str),
    Unknown,
}

impl LauncherKey {
    /// The id written to the settings file (`"script"`, `"*"`).
    pub fn persisted_id(&self) -> &'static str {
        match self {
            Self::Type(id) => id,
            Self::Unknown => "*",
        }
    }
}

/// What opens a file family when the user has an opinion.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LauncherTarget {
    /// The OS association (default program / `xdg-open`).
    SystemDefault,
    /// The editor's own chooser, this time.
    Ask,
    /// A specific program, edited by the user.
    Program(LauncherProgram),
}

/// One external program: what to start, and how to pass the file to it.
///
/// `args` is an argv template, not a command line: every element is one
/// argument, and `$FILE` inside an element is replaced with the file's absolute
/// path. With no `$FILE` element the path is appended as the last argument, so
/// the default (`args: []`) means `program <file>`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LauncherProgram {
    /// Display name in the panel ("Cursor", "My Editor").
    pub label: String,
    /// Absolute path, or a command name resolved through `PATH` by the host.
    pub path: PathBuf,
    /// One argv element per line in the panel.
    pub args: Vec<String>,
}

impl LauncherProgram {
    pub fn new(label: impl Into<String>, path: impl Into<PathBuf>) -> Self {
        Self {
            label: label.into(),
            path: path.into(),
            args: Vec::new(),
        }
    }

    /// The argv for opening `file`: `$FILE` substituted per element, or the
    /// path appended when no element mentions it.
    ///
    /// Pure and platform-free on purpose: the host's launch code receives an
    /// already-expanded argv and only decides how to spawn it, so the
    /// substitution rule is testable without starting a process.
    pub fn argv(&self, file: &Path) -> Vec<String> {
        let file = file.to_string_lossy();
        let mut argv = Vec::with_capacity(self.args.len() + 1);
        let mut substituted = false;
        for arg in &self.args {
            if arg.contains("$FILE") {
                substituted = true;
                argv.push(arg.replace("$FILE", file.as_ref()));
            } else {
                argv.push(arg.clone());
            }
        }
        if !substituted {
            argv.push(file.into_owned());
        }
        argv
    }
}

/// One application the host found installed, in sniffing priority order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DetectedApp {
    /// Stable candidate id ("cursor", "code", ...); also the dedupe key.
    pub id: &'static str,
    pub label: &'static str,
    /// The group the application is shown in and the default choice it takes
    /// part in.
    pub kind: DetectedAppKind,
    pub program: LauncherProgram,
}

/// Which rule produced the effective target.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LauncherSource {
    /// The user's override.
    User,
    /// The default detected editor for a `Sniffed` family: the user's chosen
    /// editor of that group, or the first detected one when they chose none.
    Sniffed,
    /// The type table's fallback (or the unknown-type default).
    TypeDefault,
    /// The user's override was missing, so the type default answered instead.
    Fallback,
    /// An editor-internal view (no type ships one yet).
    Internal,
}

impl LauncherSource {
    /// The badge text the panel shows.
    pub fn label(self) -> &'static str {
        match self {
            Self::User => "User",
            Self::Sniffed => "Sniffed",
            Self::TypeDefault => "Type default",
            Self::Fallback => "Fallback",
            Self::Internal => "Internal",
        }
    }
}

/// The host-side work a resolved launcher names.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ResolvedTarget {
    Program(LauncherProgram),
    SystemDefault,
    /// Show the editor's chooser, then open.
    Ask,
    Internal(InternalOpen),
}

/// The resolution of one file family, for both the panel row and the open path.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EffectiveLauncher {
    pub key: LauncherKey,
    pub target: ResolvedTarget,
    pub source: LauncherSource,
    /// Set when the user's configured program is missing and a fallback answered.
    pub warning: Option<String>,
}

/// User intent over the type table: only the overrides are persisted; a key with
/// no entry follows its type default.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LauncherSettings {
    pub overrides: BTreeMap<LauncherKey, LauncherTarget>,
    /// Chosen [`DetectedApp::id`] per editor group. A missing entry keeps the
    /// historic rule: the first detected editor of that group in priority
    /// order. The map means a new [`DetectedAppKind`] needs no new field or
    /// match arm here.
    pub default_editors: BTreeMap<DetectedAppKind, String>,
    /// Apps Kairos installed itself, keyed by their catalog id. Detection
    /// probes these paths first so a custom install folder is still found on
    /// the next launch.
    pub installed_apps: BTreeMap<String, PathBuf>,
}

impl LauncherSettings {
    /// The default editor choice of one group, when the user chose one.
    pub fn default_editor(&self, kind: DetectedAppKind) -> Option<&str> {
        self.default_editors.get(&kind).map(String::as_str)
    }

    /// Set or clear a group's chosen default. Returns whether it changed.
    pub fn set_default_editor(&mut self, kind: DetectedAppKind, id: Option<String>) -> bool {
        let old = self.default_editors.get(&kind).cloned();
        if old == id {
            return false;
        }
        match id {
            Some(id) => {
                self.default_editors.insert(kind, id);
            }
            None => {
                self.default_editors.remove(&kind);
            }
        }
        true
    }
}

/// One program the built-in installer can fetch from its official release
/// source. Only the identity and fixed legal metadata live here; the version,
/// asset URL, checksum, and size are resolved at install time by the host.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InstallableApp {
    /// Matches [`DetectedApp::id`] and the settings key of the installed record.
    pub id: &'static str,
    pub label: &'static str,
    pub kind: DetectedAppKind,
    /// File name of the macOS application bundle inside the downloaded image.
    pub bundle_name: &'static str,
    /// Folder the Windows installer creates inside the chosen install location
    /// (by default `%LOCALAPPDATA%\Programs` for per-user apps or
    /// `%ProgramFiles%` for machine-wide ones) and targets as its
    /// `INSTALL_ROOT`.
    pub windows_install_dir: &'static str,
    /// Executable inside [`Self::windows_install_dir`], relative to it.
    pub windows_exe: &'static str,
    /// Whether the Windows installer is per-user (no elevation) rather than
    /// machine-wide (needs the UAC elevation prompt).
    pub windows_per_user: bool,
    /// The official site shown as the release source in the setup dialog.
    pub source_name: &'static str,
    pub license: &'static str,
    pub license_url: &'static str,
}

/// The installable software catalog shown by the External Launchers panel.
///
/// This is a list of software identities, not a version table: every release
/// lookup goes to the vendor's own release metadata when the user starts the
/// install. Entries declare the group they belong to; the panel renders them
/// through `DetectedAppKind::iter()` and never carries a second file-to-kind
/// mapping.
pub const INSTALLABLE_APPS: [InstallableApp; 4] = [
    InstallableApp {
        id: "zed",
        label: "Zed",
        kind: DetectedAppKind::ScriptEditor,
        bundle_name: "Zed.app",
        windows_install_dir: "Zed",
        windows_exe: "Zed.exe",
        windows_per_user: true,
        source_name: "zed.dev",
        license: "GPL-3.0",
        license_url: "https://zed.dev/software-overview",
    },
    InstallableApp {
        id: "blender",
        label: "Blender",
        kind: DetectedAppKind::ArtEditor,
        bundle_name: "Blender.app",
        windows_install_dir: r"Blender Foundation\Blender",
        windows_exe: "blender.exe",
        windows_per_user: false,
        source_name: "blender.org",
        license: "GPL-3.0-or-later",
        license_url: "https://www.blender.org/about/license/",
    },
    InstallableApp {
        id: "krita",
        label: "Krita",
        kind: DetectedAppKind::ImageEditor,
        bundle_name: "krita.app",
        windows_install_dir: "Krita (x64)",
        windows_exe: r"bin\krita.exe",
        windows_per_user: false,
        source_name: "krita.org",
        license: "GPL-3.0",
        license_url: "https://krita.org/en/about/license/",
    },
    InstallableApp {
        id: "audacity",
        label: "Audacity",
        kind: DetectedAppKind::AudioEditor,
        bundle_name: "Audacity 4.app",
        windows_install_dir: "Audacity 4",
        windows_exe: r"bin\Audacity4.exe",
        windows_per_user: false,
        source_name: "audacityteam.org",
        license: "GPL-2.0",
        license_url: "https://manual.audacityteam.org/man/license.html",
    },
];

/// The installable catalog in declaration order.
pub fn installable_apps() -> &'static [InstallableApp] {
    &INSTALLABLE_APPS
}

/// One catalog entry by its stable id.
pub fn installable_app(id: &str) -> Option<&'static InstallableApp> {
    INSTALLABLE_APPS.iter().find(|app| app.id == id)
}

/// Whether this host has a real release resolver and installer for the
/// catalog: macOS (`.dmg`/`.app`) and Windows (MSI/Inno/NSIS installers).
/// Linux keeps the shared model and catalog UI only.
pub fn install_supported() -> bool {
    cfg!(any(target_os = "macos", target_os = "windows"))
}

/// The default folder that contains the application's own install folder.
///
/// macOS puts every bundle directly into `/Applications`. Windows uses each
/// vendor's base: per-user applications below `%LOCALAPPDATA%\Programs`,
/// machine-wide ones below `%ProgramFiles%`. The application's own folder
/// (see [`installable_root`]) is created inside this directory, whether it is
/// the default or one the user picked.
pub fn default_install_directory(app: &InstallableApp) -> PathBuf {
    #[cfg(target_os = "macos")]
    {
        let _ = app;
        PathBuf::from("/Applications")
    }
    #[cfg(target_os = "windows")]
    {
        if app.windows_per_user {
            let local = std::env::var_os("LOCALAPPDATA")
                .map(PathBuf::from)
                .or_else(|| {
                    std::env::var_os("USERPROFILE")
                        .map(PathBuf::from)
                        .map(|home| home.join("AppData").join("Local"))
                });
            local.map_or_else(
                || PathBuf::from(r"C:\Program Files"),
                |local| local.join("Programs"),
            )
        } else {
            std::env::var_os("ProgramW6432")
                .or_else(|| std::env::var_os("ProgramFiles"))
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from(r"C:\Program Files"))
        }
    }
    #[cfg(all(not(target_os = "macos"), not(target_os = "windows")))]
    {
        let _ = app;
        PathBuf::new()
    }
}

/// The directory the installer creates below the chosen location `directory`:
/// the `.app` bundle on macOS, the vendor's install folder on Windows (for
/// example `Audacity 4`, or `Blender Foundation\Blender`). On Windows this is
/// the directory handed to the installer as its `INSTALL_ROOT` / `/DIR=` /
/// `/D=`; on macOS the bundle is the install result itself.
pub fn installable_root(app: &InstallableApp, directory: &Path) -> PathBuf {
    #[cfg(target_os = "windows")]
    {
        directory.join(app.windows_install_dir)
    }
    #[cfg(not(target_os = "windows"))]
    {
        directory.join(app.bundle_name)
    }
}

/// The installed application path below the chosen location `directory`: the
/// `.app` bundle on macOS, the executable inside the application's own folder
/// on Windows. This is what gets recorded in `installed_apps` and shown in the
/// setup/completed dialogs.
pub fn installable_path(app: &InstallableApp, directory: &Path) -> PathBuf {
    #[cfg(target_os = "windows")]
    {
        installable_root(app, directory).join(app.windows_exe)
    }
    #[cfg(not(target_os = "windows"))]
    {
        installable_root(app, directory)
    }
}

/// The release metadata the host resolved for one install.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InstallRelease {
    pub version: String,
    pub download_url: String,
    pub sha256: String,
    pub size: Option<u64>,
}

/// Which stage a running install is in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InstallPhase {
    Downloading,
    Verifying,
    Installing,
}

impl InstallPhase {
    /// The short status word the panel shows with an ellipsis.
    pub fn label(self) -> &'static str {
        match self {
            Self::Downloading => "Downloading",
            Self::Verifying => "Verifying",
            Self::Installing => "Installing",
        }
    }
}

/// The setup dialog's state while it resolves metadata or waits for the user.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InstallPreparation {
    pub generation: u64,
    pub app_id: &'static str,
    /// The folder that will contain the application's own install folder
    /// (see [`installable_root`]): the default base or the folder the user
    /// picked with `Choose…`.
    pub destination_dir: PathBuf,
    /// `None` while the host is still querying the vendor's official source.
    pub release: Option<InstallRelease>,
    /// A failed metadata lookup or setup validation, shown in the dialog.
    pub error: Option<String>,
}

/// A download/verify/install worker in progress.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InstallTask {
    pub generation: u64,
    pub app_id: &'static str,
    /// The folder that contains the application's own install folder; see
    /// [`InstallPreparation::destination_dir`].
    pub destination_dir: PathBuf,
    pub release: InstallRelease,
    pub phase: InstallPhase,
    pub downloaded: u64,
    pub total: Option<u64>,
}

/// The External Launchers install flow. A single value means at most one
/// install can be prepared or running; the setup dialog is present only in
/// `Preparing`, so the download itself never holds a modal surface.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub enum InstallState {
    #[default]
    Idle,
    Preparing(InstallPreparation),
    Active(InstallTask),
    Failed {
        task: InstallTask,
        message: String,
    },
    Completed {
        generation: u64,
        app_id: &'static str,
        version: String,
        /// The final installed application path: the `.app` bundle on macOS,
        /// the executable file on Windows.
        destination: PathBuf,
    },
}

impl InstallState {
    /// The generation of this attempt, if one is present.
    pub fn generation(&self) -> Option<u64> {
        match self {
            Self::Idle => None,
            Self::Preparing(preparation) => Some(preparation.generation),
            Self::Active(task) | Self::Failed { task, .. } => Some(task.generation),
            Self::Completed { generation, .. } => Some(*generation),
        }
    }

    /// The app id this state belongs to, if any.
    pub fn app_id(&self) -> Option<&'static str> {
        match self {
            Self::Idle => None,
            Self::Preparing(preparation) => Some(preparation.app_id),
            Self::Active(task) | Self::Failed { task, .. } => Some(task.app_id),
            Self::Completed { app_id, .. } => Some(*app_id),
        }
    }

    /// Whether a setup dialog or a worker still owns the single install slot.
    pub fn is_busy(&self) -> bool {
        matches!(self, Self::Preparing(_) | Self::Active(_))
    }
}

/// Configured programs the host could not find, keyed by the row they belong to.
/// The value is the message the panel/status line shows.
pub type MissingPrograms = BTreeMap<LauncherKey, String>;

/// Progress of the background sniffing pass.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum DetectionState {
    #[default]
    Idle,
    Running,
    Failed(String),
}

/// A file open waiting on the user's chooser choice.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingAsk {
    pub key: LauncherKey,
    pub file: OpenFileRef,
}

/// A file an open, chooser question or `Open With` picker refers to.
///
/// Project files are named relative to the project root. Asset Library files
/// are named relative to the library's content root and carry the binding that
/// owns them, so the same relative path in two libraries is two different
/// files and an open can never silently fall back to the project tree.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OpenFileRef {
    Project { path: RelPath },
    Library { library: LibraryId, path: RelPath },
}

impl OpenFileRef {
    /// The path used for display, file-family lookup and `Copy Path`.
    pub fn path(&self) -> &RelPath {
        match self {
            Self::Project { path } | Self::Library { path, .. } => path,
        }
    }
}

/// The slice's whole state.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ExternalLaunchersState {
    pub settings: LauncherSettings,
    pub detected: Vec<DetectedApp>,
    pub detection: DetectionState,
    pub missing: MissingPrograms,
    /// The chooser currently on screen. It leaves through `AskResolved`, the
    /// picker's completion or `AskCancelled`; when it does, `pending_ask_queue`
    /// supplies the next question.
    pub pending_ask: Option<PendingAsk>,
    /// Files an `Open` of a multi-selection asked to open with the chooser,
    /// waiting behind `pending_ask`.
    ///
    /// They are FIFO in the selection's path order. A multi-selection may mix
    /// families whose effective target is immediate with others that are
    /// `Ask`; the immediate ones open right away, while each `Ask` becomes one
    /// chooser round in turn instead of overwriting the previous question.
    pub pending_ask_queue: VecDeque<PendingAsk>,
    pub error: Option<String>,
    /// The one installation flow (setup dialog, background task, or its
    /// result). State lives here rather than in a panel instance so closing
    /// the panel cannot drop a download.
    pub install: InstallState,
    /// Monotonic transaction id for an install: every request/retry starts a
    /// new one, and a completion with a stale id is ignored.
    pub next_install_generation: u64,
}

/// One chooser entry: a target the user can pick for this open.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AskCandidate {
    pub label: String,
    pub target: ResolvedTarget,
    /// The detected editors' group. `None` covers the system default and
    /// programs the user configured themselves (the flat Ask chooser ignores
    /// the distinction; the Project panel's Open With submenu groups by it).
    pub kind: Option<DetectedAppKind>,
}

/// The type table's default for a key.
///
/// Unknown files default to [`OpenDefault::System(OpenFallback::Ask)`] — the
/// same policy the old editor's system picker had, now the editor's own chooser.
pub fn default_for(registry: &FileTypeRegistry, key: &LauncherKey) -> OpenDefault {
    match key {
        LauncherKey::Unknown => OpenDefault::System(OpenFallback::Ask),
        LauncherKey::Type(id) => registry
            .types()
            .find(|kind| kind.id == *id)
            .map_or_else(unknown_default, |kind| kind.open),
    }
}

fn unknown_default() -> OpenDefault {
    OpenDefault::System(OpenFallback::Ask)
}

/// The row a file name belongs to: a family id, or [`LauncherKey::Unknown`].
pub fn key_for_name(registry: &FileTypeRegistry, name: &str) -> LauncherKey {
    registry
        .lookup(name)
        .map_or(LauncherKey::Unknown, |kind| LauncherKey::Type(kind.id))
}

/// The row a tree path belongs to (uses the path's last segment).
pub fn key_for_path(registry: &FileTypeRegistry, path: &RelPath) -> LauncherKey {
    key_for_name(registry, path.name())
}

/// Resolve one family: user override → sniffed app → type fallback.
///
/// Pure: `missing` is the host's existence verdict, supplied by the app.
pub fn effective_launcher(
    state: &ExternalLaunchersState,
    registry: &FileTypeRegistry,
    key: LauncherKey,
) -> EffectiveLauncher {
    if let Some(target) = state.settings.overrides.get(&key) {
        match target {
            LauncherTarget::SystemDefault => {
                return EffectiveLauncher {
                    key,
                    target: ResolvedTarget::SystemDefault,
                    source: LauncherSource::User,
                    warning: None,
                };
            }
            LauncherTarget::Ask => {
                return EffectiveLauncher {
                    key,
                    target: ResolvedTarget::Ask,
                    source: LauncherSource::User,
                    warning: None,
                };
            }
            LauncherTarget::Program(program) => {
                if let Some(message) = state.missing.get(&key) {
                    let fallback = default_launcher(state, registry, key.clone());
                    return EffectiveLauncher {
                        key,
                        target: fallback.target,
                        source: LauncherSource::Fallback,
                        warning: Some(message.clone()),
                    };
                }
                return EffectiveLauncher {
                    key,
                    target: ResolvedTarget::Program(program.clone()),
                    source: LauncherSource::User,
                    warning: None,
                };
            }
        }
    }
    default_launcher(state, registry, key)
}

fn default_launcher(
    state: &ExternalLaunchersState,
    registry: &FileTypeRegistry,
    key: LauncherKey,
) -> EffectiveLauncher {
    let (target, source) = match &key {
        LauncherKey::Unknown => (ask(), LauncherSource::TypeDefault),
        LauncherKey::Type(id) => match registry.types().find(|kind| kind.id == *id) {
            None => (ask(), LauncherSource::TypeDefault),
            Some(kind) => match kind.open {
                OpenDefault::Sniffed { kind, fallback } => sniffed_target(state, kind, fallback),
                OpenDefault::System(fallback) => {
                    (fallback_target(fallback), LauncherSource::TypeDefault)
                }
                OpenDefault::Internal(internal) => {
                    (ResolvedTarget::Internal(internal), LauncherSource::Internal)
                }
            },
        },
    };
    EffectiveLauncher {
        key,
        target,
        source,
        warning: None,
    }
}

/// The detected editor a `Sniffed` family of `kind` should use.
///
/// The user's chosen default for that group wins while the application is
/// still detected; otherwise the first detected editor of the group keeps the
/// historic priority order. Groups never answer for each other.
pub fn sniffed_editor(
    state: &ExternalLaunchersState,
    kind: DetectedAppKind,
) -> Option<&DetectedApp> {
    let chosen = state.settings.default_editor(kind);
    let mut first = None;
    for app in &state.detected {
        if app.kind != kind {
            continue;
        }
        if chosen == Some(app.id) {
            return Some(app);
        }
        if first.is_none() {
            first = Some(app);
        }
    }
    first
}

/// The effective target and source of a `Sniffed` family with `fallback`: its
/// group's default editor while one is detected, else the declared fallback.
fn sniffed_target(
    state: &ExternalLaunchersState,
    kind: DetectedAppKind,
    fallback: OpenFallback,
) -> (ResolvedTarget, LauncherSource) {
    match sniffed_editor(state, kind) {
        Some(app) => (
            ResolvedTarget::Program(app.program.clone()),
            LauncherSource::Sniffed,
        ),
        None => (fallback_target(fallback), LauncherSource::TypeDefault),
    }
}

fn ask() -> ResolvedTarget {
    ResolvedTarget::Ask
}

fn fallback_target(fallback: OpenFallback) -> ResolvedTarget {
    match fallback {
        OpenFallback::SystemDefault => ResolvedTarget::SystemDefault,
        OpenFallback::Ask => ResolvedTarget::Ask,
    }
}

/// The chooser's entries: system default, every detected app (in priority
/// order), and every configured program not already in that list.
pub fn ask_candidates(state: &ExternalLaunchersState) -> Vec<AskCandidate> {
    let mut candidates = Vec::with_capacity(state.detected.len() + 2);
    candidates.push(AskCandidate {
        label: String::from("System default"),
        target: ResolvedTarget::SystemDefault,
        kind: None,
    });

    let mut seen = BTreeSet::new();
    for app in &state.detected {
        if seen.insert(app.program.path.clone()) {
            candidates.push(AskCandidate {
                label: app.label.to_owned(),
                target: ResolvedTarget::Program(app.program.clone()),
                kind: Some(app.kind),
            });
        }
    }
    for target in state.settings.overrides.values() {
        if let LauncherTarget::Program(program) = target
            && seen.insert(program.path.clone())
        {
            candidates.push(AskCandidate {
                label: program.label.clone(),
                target: ResolvedTarget::Program(program.clone()),
                kind: None,
            });
        }
    }
    candidates
}

// ---------------------------------------------------------------------------
// Actions and effects
// ---------------------------------------------------------------------------

/// Intents the panel, the app and the chooser produce.
#[derive(Clone, Debug, PartialEq)]
pub enum ExternalLaunchersAction {
    /// Boot: the app read the user settings and validated the program paths.
    Loaded {
        settings: LauncherSettings,
        missing: MissingPrograms,
    },
    /// Sniffing finished.
    Detected {
        apps: Vec<DetectedApp>,
    },
    DetectionFailed {
        message: String,
    },
    /// Ask the app to sniff again (panel Detect button; boot).
    DetectRequested,
    /// Set an explicit override (`SystemDefault`, `Ask` or `Program`).
    SetTarget {
        key: LauncherKey,
        target: LauncherTarget,
    },
    /// Choose which detected editor of `kind` its `Sniffed` families use;
    /// `None` restores the first-detected priority order.
    SetDefaultEditor {
        kind: DetectedAppKind,
        id: Option<String>,
    },
    /// Open the setup dialog for one catalog app and resolve its latest
    /// official stable release.
    InstallRequested {
        app_id: &'static str,
    },
    /// Metadata lookup finished (or failed) for one install transaction.
    InstallReleaseResolved {
        app_id: &'static str,
        generation: u64,
        result: Result<InstallRelease, String>,
    },
    /// The setup dialog asks for a destination-folder picker.
    InstallLocationRequested {
        app_id: &'static str,
        generation: u64,
    },
    /// The destination-folder picker returned one existing folder.
    InstallLocationChosen {
        app_id: &'static str,
        generation: u64,
        directory: PathBuf,
    },
    /// The user accepted the setup; the host starts the background worker.
    InstallStartRequested {
        app_id: &'static str,
        generation: u64,
    },
    /// Download progress for the active task.
    InstallProgress {
        app_id: &'static str,
        generation: u64,
        downloaded: u64,
        total: Option<u64>,
    },
    /// The active task moved from downloading to verifying or installing.
    InstallStageChanged {
        app_id: &'static str,
        generation: u64,
        phase: InstallPhase,
    },
    /// The app is installed at the chosen location.
    InstallSucceeded {
        app_id: &'static str,
        generation: u64,
    },
    /// The active task failed; its downloaded bytes have been discarded.
    InstallFailed {
        app_id: &'static str,
        generation: u64,
        message: String,
    },
    /// Retry either the failed metadata lookup or the failed install.
    InstallRetryRequested {
        app_id: &'static str,
        generation: u64,
    },
    /// Cancel the active download/install or close the setup dialog.
    InstallCancelRequested {
        app_id: &'static str,
        generation: u64,
    },
    /// Close a completed, failed or idle setup surface.
    InstallDismissed {
        generation: u64,
    },
    /// Drop the override and follow the type default.
    ClearTarget {
        key: LauncherKey,
    },
    /// Edit a custom program's argv template.
    SetArgs {
        key: LauncherKey,
        args: Vec<String>,
    },
    /// The panel wants the native file picker for one row.
    BrowseRequested {
        key: LauncherKey,
    },
    /// The picker returned a program (the app built its label).
    BrowseCompleted {
        key: LauncherKey,
        program: LauncherProgram,
    },
    BrowseFailed {
        message: String,
    },
    /// Writing the settings file failed; the in-memory value stays live.
    PersistFailed {
        message: String,
    },
    /// The app re-validated program paths (after detection).
    Validated {
        missing: MissingPrograms,
    },
    /// Starting the program failed.
    LaunchFailed {
        message: String,
    },
    /// The chooser resolved a pending ask.
    AskResolved {
        target: ResolvedTarget,
    },
    /// The chooser's `Choose program…` entry.
    AskBrowseRequested,
    /// The chooser's picker returned.
    AskBrowseCompleted {
        program: LauncherProgram,
    },
    /// The native picker launched from the Project menu's Open With submenu
    /// returned a program. This is a one-time open: nothing is persisted and no
    /// external-launcher override is written.
    OpenWithBrowseCompleted {
        file: OpenFileRef,
        program: LauncherProgram,
    },
    AskCancelled,
}

/// Host work for the slice.
#[derive(Clone, Debug, PartialEq)]
pub enum ExternalLaunchersEffect {
    /// Sniff the platform's known applications on a worker thread.
    Detect,
    /// Open the native file picker.
    Browse { target: BrowseTarget },
    /// Write the settings file (the app debounces and owns the DTO).
    Persist { settings: LauncherSettings },
    /// Query the vendor's official release metadata for this catalog app.
    ResolveInstall {
        app_id: &'static str,
        generation: u64,
    },
    /// Download, verify and install the already-resolved release in the
    /// background. The chosen destination directory is where the `.app`
    /// bundle becomes a child.
    Install {
        app_id: &'static str,
        generation: u64,
        release: InstallRelease,
        destination_dir: PathBuf,
    },
    /// Stop the active worker and discard its temporary files.
    CancelInstall {
        app_id: &'static str,
        generation: u64,
    },
}

/// Who asked for the picker; the completion travels back to the same place.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BrowseTarget {
    Panel(LauncherKey),
    Ask,
    /// The Project menu's Open With -> Choose program…: a one-time picker for
    /// this file, with no pending ask and no saved override.
    OpenWith(OpenFileRef),
    /// The setup dialog's destination-folder picker.
    InstallLocation {
        app_id: &'static str,
        generation: u64,
        start_directory: PathBuf,
    },
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project::OpenFallback;

    fn registry() -> FileTypeRegistry {
        FileTypeRegistry::builtin()
    }

    fn cursor() -> DetectedApp {
        DetectedApp {
            id: "cursor",
            label: "Cursor",
            kind: DetectedAppKind::ScriptEditor,
            program: LauncherProgram::new("Cursor", "/Applications/Cursor.app"),
        }
    }

    fn state_with_detected() -> ExternalLaunchersState {
        ExternalLaunchersState {
            detected: vec![cursor()],
            ..ExternalLaunchersState::default()
        }
    }

    #[test]
    fn script_without_a_detected_app_asks() {
        let effective = effective_launcher(
            &ExternalLaunchersState::default(),
            &registry(),
            LauncherKey::Type("script"),
        );
        assert_eq!(effective.target, ResolvedTarget::Ask);
        assert_eq!(effective.source, LauncherSource::TypeDefault);
        assert_eq!(effective.warning, None);
    }

    #[test]
    fn script_with_a_detected_app_sniffs_the_first_one() {
        let effective = effective_launcher(
            &state_with_detected(),
            &registry(),
            LauncherKey::Type("script"),
        );
        assert_eq!(effective.source, LauncherSource::Sniffed);
        assert_eq!(effective.target, ResolvedTarget::Program(cursor().program));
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

    fn krita() -> DetectedApp {
        DetectedApp {
            id: "krita",
            label: "Krita",
            kind: DetectedAppKind::ImageEditor,
            program: LauncherProgram::new("Krita", "/Applications/krita.app"),
        }
    }

    fn audacity() -> DetectedApp {
        DetectedApp {
            id: "audacity",
            label: "Audacity",
            kind: DetectedAppKind::AudioEditor,
            program: LauncherProgram::new("Audacity", "/Applications/Audacity 4.app"),
        }
    }

    #[test]
    fn the_chosen_default_script_editor_answers_sniffed_families() {
        let mut state = state_with_detected();
        state.detected.push(code());
        state
            .settings
            .default_editors
            .insert(DetectedAppKind::ScriptEditor, String::from("code"));

        let effective = effective_launcher(&state, &registry(), LauncherKey::Type("script"));
        assert_eq!(effective.target, ResolvedTarget::Program(code().program));
        assert_eq!(effective.source, LauncherSource::Sniffed);
    }

    #[test]
    fn a_default_that_is_no_longer_detected_falls_back_to_the_first_script_editor() {
        let mut state = state_with_detected();
        state.detected.push(code());
        state
            .settings
            .default_editors
            .insert(DetectedAppKind::ScriptEditor, String::from("gone"));

        let effective = effective_launcher(&state, &registry(), LauncherKey::Type("script"));
        assert_eq!(effective.target, ResolvedTarget::Program(cursor().program));
        assert_eq!(effective.source, LauncherSource::Sniffed);
    }

    #[test]
    fn art_editors_never_answer_a_script_sniffed_family() {
        let mut state = ExternalLaunchersState::default();
        state.detected = vec![blender()];

        assert!(sniffed_editor(&state, DetectedAppKind::ScriptEditor).is_none());
        let effective = effective_launcher(&state, &registry(), LauncherKey::Type("script"));
        assert_eq!(effective.source, LauncherSource::TypeDefault);
        assert_eq!(effective.target, ResolvedTarget::Ask);
    }

    #[test]
    fn the_glb_source_family_sniffs_the_3d_editor_default() {
        let mut state = ExternalLaunchersState::default();
        state.detected = vec![cursor(), blender()];

        let effective = effective_launcher(&state, &registry(), LauncherKey::Type("model"));
        assert_eq!(effective.source, LauncherSource::Sniffed);
        assert_eq!(effective.target, ResolvedTarget::Program(blender().program));

        state
            .settings
            .default_editors
            .insert(DetectedAppKind::ArtEditor, String::from("blender"));
        assert_eq!(
            effective_launcher(&state, &registry(), LauncherKey::Type("model")).source,
            LauncherSource::Sniffed
        );
    }

    #[test]
    fn the_two_defaults_are_independent() {
        let mut state = ExternalLaunchersState::default();
        state.detected = vec![cursor(), code(), blender()];
        state
            .settings
            .default_editors
            .insert(DetectedAppKind::ScriptEditor, String::from("code"));
        state
            .settings
            .default_editors
            .insert(DetectedAppKind::ArtEditor, String::from("blender"));

        assert_eq!(
            effective_launcher(&state, &registry(), LauncherKey::Type("script")).target,
            ResolvedTarget::Program(code().program)
        );
        assert_eq!(
            effective_launcher(&state, &registry(), LauncherKey::Type("model")).target,
            ResolvedTarget::Program(blender().program)
        );
    }

    #[test]
    fn texture_defaults_to_the_os_association() {
        let effective = effective_launcher(
            &state_with_detected(),
            &registry(),
            LauncherKey::Type("texture"),
        );
        assert_eq!(effective.target, ResolvedTarget::SystemDefault);
        assert_eq!(effective.source, LauncherSource::TypeDefault);
    }

    #[test]
    fn unknown_files_default_to_the_chooser() {
        let effective =
            effective_launcher(&state_with_detected(), &registry(), LauncherKey::Unknown);
        assert_eq!(effective.target, ResolvedTarget::Ask);
        assert_eq!(effective.source, LauncherSource::TypeDefault);
    }

    #[test]
    fn a_user_override_wins() {
        let mut state = state_with_detected();
        let program = LauncherProgram::new("My Editor", "/opt/my-editor/bin/editor");
        state.settings.overrides.insert(
            LauncherKey::Type("script"),
            LauncherTarget::Program(program.clone()),
        );
        let effective = effective_launcher(&state, &registry(), LauncherKey::Type("script"));
        assert_eq!(effective.target, ResolvedTarget::Program(program));
        assert_eq!(effective.source, LauncherSource::User);
    }

    #[test]
    fn a_missing_user_program_falls_back_to_the_sniffed_app() {
        let mut state = state_with_detected();
        state.settings.overrides.insert(
            LauncherKey::Type("script"),
            LauncherTarget::Program(LauncherProgram::new("Gone", "/nonexistent/editor")),
        );
        state.missing.insert(
            LauncherKey::Type("script"),
            String::from("configured program not found: /nonexistent/editor"),
        );

        let effective = effective_launcher(&state, &registry(), LauncherKey::Type("script"));
        assert_eq!(effective.source, LauncherSource::Fallback);
        assert_eq!(effective.target, ResolvedTarget::Program(cursor().program));
        assert!(
            effective
                .warning
                .as_deref()
                .is_some_and(|warning| warning.contains("/nonexistent/editor")),
            "the fallback must be visible, not silent: {:?}",
            effective.warning
        );
    }

    #[test]
    fn a_missing_user_program_falls_back_to_the_type_fallback_without_an_app() {
        let mut state = ExternalLaunchersState::default();
        state.settings.overrides.insert(
            LauncherKey::Type("script"),
            LauncherTarget::Program(LauncherProgram::new("Gone", "/nonexistent/editor")),
        );
        state.missing.insert(
            LauncherKey::Type("script"),
            String::from("configured program not found"),
        );
        let effective = effective_launcher(&state, &registry(), LauncherKey::Type("script"));
        assert_eq!(effective.target, ResolvedTarget::Ask);
        assert_eq!(effective.source, LauncherSource::Fallback);
        assert!(effective.warning.is_some());
    }

    #[test]
    fn system_default_and_ask_overrides_are_user_sourced() {
        let mut state = ExternalLaunchersState::default();
        state
            .settings
            .overrides
            .insert(LauncherKey::Type("texture"), LauncherTarget::SystemDefault);
        state
            .settings
            .overrides
            .insert(LauncherKey::Type("script"), LauncherTarget::Ask);
        assert_eq!(
            effective_launcher(&state, &registry(), LauncherKey::Type("texture")).source,
            LauncherSource::User
        );
        assert_eq!(
            effective_launcher(&state, &registry(), LauncherKey::Type("script")).target,
            ResolvedTarget::Ask
        );
    }

    #[test]
    fn the_argv_template_substitutes_file_per_element() {
        let program = LauncherProgram {
            label: String::from("Editor"),
            path: PathBuf::from("editor"),
            args: vec![
                String::from("-g"),
                String::from("$FILE:1"),
                String::from("--wait"),
            ],
        };
        assert_eq!(
            program.argv(Path::new("/tmp/a.rs")),
            vec!["-g", "/tmp/a.rs:1", "--wait"]
        );
    }

    #[test]
    fn argv_appends_the_file_when_no_element_names_it() {
        let program = LauncherProgram::new("Editor", "editor");
        assert_eq!(program.argv(Path::new("/tmp/a.rs")), vec!["/tmp/a.rs"]);
    }

    #[test]
    fn ask_candidates_are_deduped_and_start_with_the_system_default() {
        let mut state = state_with_detected();
        state.settings.overrides.insert(
            LauncherKey::Type("script"),
            LauncherTarget::Program(cursor().program.clone()),
        );
        let candidates = ask_candidates(&state);
        assert_eq!(candidates[0].label, "System default");
        assert_eq!(candidates.len(), 2, "the duplicated Cursor is dropped");
    }

    #[test]
    fn ask_candidates_keep_the_group_for_the_open_with_submenu() {
        let mut state = state_with_detected();
        state.detected.push(blender());
        state.settings.overrides.insert(
            LauncherKey::Unknown,
            LauncherTarget::Program(LauncherProgram::new("Custom", "/opt/custom")),
        );

        let candidates = ask_candidates(&state);
        assert_eq!(candidates[0].label, "System default");
        assert_eq!(candidates[0].kind, None);
        let cursor = candidates
            .iter()
            .find(|candidate| candidate.label == "Cursor")
            .expect("the detected Cursor is offered");
        assert_eq!(cursor.kind, Some(DetectedAppKind::ScriptEditor));
        let blender = candidates
            .iter()
            .find(|candidate| candidate.label == "Blender")
            .expect("the detected Blender is offered");
        assert_eq!(blender.kind, Some(DetectedAppKind::ArtEditor));
        let custom = candidates
            .iter()
            .find(|candidate| candidate.label == "Custom")
            .expect("the configured custom program is offered too");
        assert_eq!(custom.kind, None, "custom programs have no detected group");
    }

    #[test]
    fn detected_kinds_iterate_with_their_menu_labels() {
        use strum::IntoEnumIterator;

        let labels: Vec<String> = DetectedAppKind::iter()
            .map(|kind| kind.to_string())
            .collect();
        assert_eq!(
            labels,
            ["Script Editor", "3D Editor", "Image Editor", "Audio Editor"]
        );

        let kinds: Vec<DetectedAppKind> = DetectedAppKind::iter().collect();
        assert_eq!(
            kinds,
            [
                DetectedAppKind::ScriptEditor,
                DetectedAppKind::ArtEditor,
                DetectedAppKind::ImageEditor,
                DetectedAppKind::AudioEditor,
            ]
        );
    }

    #[test]
    fn the_builtin_defaults_match_the_plan() {
        assert_eq!(
            default_for(&registry(), &LauncherKey::Type("script")),
            OpenDefault::Sniffed {
                kind: DetectedAppKind::ScriptEditor,
                fallback: OpenFallback::Ask,
            }
        );
        assert_eq!(
            default_for(&registry(), &LauncherKey::Type("shader")),
            OpenDefault::Sniffed {
                kind: DetectedAppKind::ScriptEditor,
                fallback: OpenFallback::Ask,
            }
        );
        assert_eq!(
            default_for(&registry(), &LauncherKey::Type("document")),
            OpenDefault::Sniffed {
                kind: DetectedAppKind::ScriptEditor,
                fallback: OpenFallback::Ask,
            }
        );
        assert_eq!(
            default_for(&registry(), &LauncherKey::Type("model")),
            OpenDefault::Sniffed {
                kind: DetectedAppKind::ArtEditor,
                fallback: OpenFallback::Ask,
            }
        );
        assert_eq!(
            default_for(&registry(), &LauncherKey::Type("texture")),
            OpenDefault::Sniffed {
                kind: DetectedAppKind::ImageEditor,
                fallback: OpenFallback::SystemDefault,
            }
        );
        assert_eq!(
            default_for(&registry(), &LauncherKey::Type("audio")),
            OpenDefault::Internal(InternalOpen::Inspector)
        );
        assert_eq!(
            default_for(&registry(), &LauncherKey::Type("audio_source")),
            OpenDefault::Sniffed {
                kind: DetectedAppKind::AudioEditor,
                fallback: OpenFallback::SystemDefault,
            }
        );
        assert_eq!(
            default_for(&registry(), &LauncherKey::Unknown),
            OpenDefault::System(OpenFallback::Ask)
        );
    }

    #[test]
    fn texture_follows_the_declared_image_editor_group() {
        let mut state = ExternalLaunchersState::default();
        state.detected = vec![krita(), cursor()];
        let effective = effective_launcher(&state, &registry(), LauncherKey::Type("texture"));
        assert_eq!(effective.source, LauncherSource::Sniffed);
        assert_eq!(effective.target, ResolvedTarget::Program(krita().program));
    }

    #[test]
    fn audio_source_follows_the_declared_audio_editor_group() {
        let mut state = ExternalLaunchersState::default();
        state.detected = vec![audacity(), cursor()];
        let effective = effective_launcher(&state, &registry(), LauncherKey::Type("audio_source"));
        assert_eq!(effective.source, LauncherSource::Sniffed);
        assert_eq!(
            effective.target,
            ResolvedTarget::Program(audacity().program)
        );
    }

    #[test]
    fn the_audio_asset_keeps_its_internal_view_even_with_audacity_detected() {
        let mut state = ExternalLaunchersState::default();
        state.detected = vec![audacity()];
        let effective = effective_launcher(&state, &registry(), LauncherKey::Type("audio"));
        assert_eq!(
            effective.target,
            ResolvedTarget::Internal(InternalOpen::Inspector),
            "the .audio TOML asset is not a source clip Audacity can open"
        );
        assert_eq!(effective.source, LauncherSource::Internal);
    }

    #[test]
    fn image_and_audio_source_keep_their_system_default_fallback() {
        for family in ["texture", "audio_source"] {
            let effective = effective_launcher(
                &ExternalLaunchersState::default(),
                &registry(),
                LauncherKey::Type(family),
            );
            assert_eq!(effective.target, ResolvedTarget::SystemDefault, "{family}");
            assert_eq!(effective.source, LauncherSource::TypeDefault, "{family}");
        }
    }

    #[test]
    fn the_installable_catalog_is_the_four_named_apps_in_their_groups() {
        let actual: Vec<(&str, &str, DetectedAppKind)> = installable_apps()
            .iter()
            .map(|app| (app.id, app.label, app.kind))
            .collect();
        assert_eq!(
            actual,
            [
                ("zed", "Zed", DetectedAppKind::ScriptEditor),
                ("blender", "Blender", DetectedAppKind::ArtEditor),
                ("krita", "Krita", DetectedAppKind::ImageEditor),
                ("audacity", "Audacity", DetectedAppKind::AudioEditor),
            ]
        );
        assert!(installable_app("zed").is_some());
        assert!(installable_app("not-installed-and-not-in-catalog").is_none());
    }

    #[test]
    fn windows_install_layouts_name_each_executable_and_scope() {
        let layouts: Vec<(&str, &str, &str, bool)> = installable_apps()
            .iter()
            .map(|app| {
                (
                    app.id,
                    app.windows_install_dir,
                    app.windows_exe,
                    app.windows_per_user,
                )
            })
            .collect();
        assert_eq!(
            layouts,
            [
                ("zed", "Zed", "Zed.exe", true),
                (
                    "blender",
                    r"Blender Foundation\Blender",
                    "blender.exe",
                    false
                ),
                ("krita", "Krita (x64)", r"bin\krita.exe", false),
                ("audacity", "Audacity 4", r"bin\Audacity4.exe", false),
            ]
        );
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn windows_default_locations_are_the_base_for_each_apps_own_folder() {
        let zed = installable_app("zed").expect("zed");
        let blender = installable_app("blender").expect("blender");
        let krita = installable_app("krita").expect("krita");
        let audacity = installable_app("audacity").expect("audacity");

        let local = std::env::var_os("LOCALAPPDATA").expect("LOCALAPPDATA");
        let zed_base = PathBuf::from(local).join("Programs");
        assert_eq!(default_install_directory(zed), zed_base);
        assert_eq!(installable_root(zed, &zed_base), zed_base.join("Zed"));
        assert_eq!(
            installable_path(zed, &zed_base),
            zed_base.join("Zed").join("Zed.exe")
        );

        let program_files = std::env::var_os("ProgramW6432")
            .or_else(|| std::env::var_os("ProgramFiles"))
            .map(PathBuf::from)
            .expect("Program Files");
        for app in [blender, krita, audacity] {
            assert_eq!(default_install_directory(app), program_files, "{}", app.id);
        }
        assert_eq!(
            installable_root(blender, &program_files),
            program_files.join("Blender Foundation").join("Blender")
        );
        assert_eq!(
            installable_path(blender, &program_files),
            program_files
                .join("Blender Foundation")
                .join("Blender")
                .join("blender.exe")
        );
        assert_eq!(
            installable_root(krita, &program_files),
            program_files.join("Krita (x64)")
        );
        assert_eq!(
            installable_path(krita, &program_files),
            program_files.join("Krita (x64)").join(r"bin\krita.exe")
        );
        assert_eq!(
            installable_root(audacity, &program_files),
            program_files.join("Audacity 4")
        );
        assert_eq!(
            installable_path(audacity, &program_files),
            program_files.join("Audacity 4").join(r"bin\Audacity4.exe")
        );
    }

    /// A folder picked with Choose… is the place where the app's own folder is
    /// created, not the install root itself.
    #[cfg(target_os = "windows")]
    #[test]
    fn windows_chosen_locations_create_each_apps_own_folder_inside() {
        let chosen = Path::new(r"D:\Apps");
        let audacity = installable_app("audacity").expect("audacity");
        assert_eq!(
            installable_root(audacity, chosen),
            chosen.join("Audacity 4")
        );
        assert_eq!(
            installable_path(audacity, chosen),
            chosen.join("Audacity 4").join(r"bin\Audacity4.exe")
        );

        let zed = installable_app("zed").expect("zed");
        assert_eq!(installable_root(zed, chosen), chosen.join("Zed"));
        assert_eq!(
            installable_path(zed, chosen),
            chosen.join("Zed").join("Zed.exe")
        );

        let blender = installable_app("blender").expect("blender");
        let blender_root = chosen.join("Blender Foundation").join("Blender");
        assert_eq!(installable_root(blender, chosen), blender_root);
        assert_eq!(
            installable_path(blender, chosen),
            blender_root.join("blender.exe")
        );

        let krita = installable_app("krita").expect("krita");
        let krita_root = chosen.join("Krita (x64)");
        assert_eq!(installable_root(krita, chosen), krita_root);
        assert_eq!(
            installable_path(krita, chosen),
            krita_root.join(r"bin\krita.exe")
        );
    }

    #[test]
    fn each_editor_kind_has_a_distinct_settings_key() {
        use strum::IntoEnumIterator;

        let mut keys: Vec<String> = DetectedAppKind::iter()
            .map(DetectedAppKind::settings_key)
            .collect();
        keys.sort();
        keys.dedup();
        assert_eq!(keys.len(), 4, "{keys:?}");
    }
}
