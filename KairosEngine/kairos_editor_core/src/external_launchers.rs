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

use crate::project::{FileTypeRegistry, InternalOpen, OpenDefault, OpenFallback, RelPath};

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

/// Which group a detected application belongs to.
///
/// The groups are what the panel shows ("Detected Script Editor" and
/// "Detected 3D Editor") and each has its own default that a `Sniffed` file
/// family of that group resolves through. The two groups never cross: a
/// script family only ever falls back to a script editor, a 3D family only to
/// a 3D editor.
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, strum::EnumIter, strum::Display,
)]
pub enum DetectedAppKind {
    /// A code editor for source and text families.
    #[strum(to_string = "Script Editor")]
    ScriptEditor,
    /// A 3D content editor for art families (Blender, 3ds Max, Maya).
    #[strum(to_string = "3D Editor")]
    ArtEditor,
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
    /// The [`DetectedApp::id`] a script `Sniffed` family should use. `None`
    /// keeps the historic rule: the first detected script editor in priority
    /// order.
    pub default_script_editor: Option<String>,
    /// The [`DetectedApp::id`] a 3D `Sniffed` family should use. `None` keeps
    /// the first detected 3D editor in priority order.
    pub default_art_editor: Option<String>,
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
    pub path: RelPath,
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
                OpenDefault::Sniffed(fallback) => {
                    sniffed_target(state, DetectedAppKind::ScriptEditor, fallback)
                }
                OpenDefault::Sniffed3D(fallback) => {
                    sniffed_target(state, DetectedAppKind::ArtEditor, fallback)
                }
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
/// historic priority order. The two groups never answer for each other.
pub fn sniffed_editor(
    state: &ExternalLaunchersState,
    kind: DetectedAppKind,
) -> Option<&DetectedApp> {
    let chosen = match kind {
        DetectedAppKind::ScriptEditor => state.settings.default_script_editor.as_deref(),
        DetectedAppKind::ArtEditor => state.settings.default_art_editor.as_deref(),
    };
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
        path: RelPath,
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
}

/// Who asked for the picker; the completion travels back to the same place.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BrowseTarget {
    Panel(LauncherKey),
    Ask,
    /// The Project menu's Open With -> Choose program…: a one-time picker for
    /// this file, with no pending ask and no saved override.
    OpenWith(RelPath),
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

    #[test]
    fn the_chosen_default_script_editor_answers_sniffed_families() {
        let mut state = state_with_detected();
        state.detected.push(code());
        state.settings.default_script_editor = Some(String::from("code"));

        let effective = effective_launcher(&state, &registry(), LauncherKey::Type("script"));
        assert_eq!(effective.target, ResolvedTarget::Program(code().program));
        assert_eq!(effective.source, LauncherSource::Sniffed);
    }

    #[test]
    fn a_default_that_is_no_longer_detected_falls_back_to_the_first_script_editor() {
        let mut state = state_with_detected();
        state.detected.push(code());
        state.settings.default_script_editor = Some(String::from("gone"));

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

        state.settings.default_art_editor = Some(String::from("blender"));
        assert_eq!(
            effective_launcher(&state, &registry(), LauncherKey::Type("model")).source,
            LauncherSource::Sniffed
        );
    }

    #[test]
    fn the_two_defaults_are_independent() {
        let mut state = ExternalLaunchersState::default();
        state.detected = vec![cursor(), code(), blender()];
        state.settings.default_script_editor = Some(String::from("code"));
        state.settings.default_art_editor = Some(String::from("blender"));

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
        assert_eq!(labels, ["Script Editor", "3D Editor"]);

        let kinds: Vec<DetectedAppKind> = DetectedAppKind::iter().collect();
        assert_eq!(
            kinds,
            [DetectedAppKind::ScriptEditor, DetectedAppKind::ArtEditor]
        );
    }

    #[test]
    fn the_builtin_defaults_match_the_plan() {
        assert_eq!(
            default_for(&registry(), &LauncherKey::Type("script")),
            OpenDefault::Sniffed(OpenFallback::Ask)
        );
        assert_eq!(
            default_for(&registry(), &LauncherKey::Type("shader")),
            OpenDefault::Sniffed(OpenFallback::Ask)
        );
        assert_eq!(
            default_for(&registry(), &LauncherKey::Type("document")),
            OpenDefault::Sniffed(OpenFallback::Ask)
        );
        assert_eq!(
            default_for(&registry(), &LauncherKey::Type("model")),
            OpenDefault::Sniffed3D(OpenFallback::Ask)
        );
        assert_eq!(
            default_for(&registry(), &LauncherKey::Type("texture")),
            OpenDefault::System(OpenFallback::SystemDefault)
        );
        assert_eq!(
            default_for(&registry(), &LauncherKey::Unknown),
            OpenDefault::System(OpenFallback::Ask)
        );
    }
}
