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

use std::collections::{BTreeMap, BTreeSet};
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

/// One application the host found installed, in sniffing priority order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DetectedApp {
    /// Stable candidate id ("cursor", "code", ...); also the dedupe key.
    pub id: &'static str,
    pub label: &'static str,
    pub program: LauncherProgram,
}

/// Which rule produced the effective target.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LauncherSource {
    /// The user's override.
    User,
    /// The first detected application for a `Sniffed` family.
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
    pub pending_ask: Option<PendingAsk>,
    pub error: Option<String>,
}

/// One chooser entry: a target the user can pick for this open.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AskCandidate {
    pub label: String,
    pub target: ResolvedTarget,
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
                OpenDefault::Sniffed(fallback) => match state.detected.first() {
                    Some(app) => (
                        ResolvedTarget::Program(app.program.clone()),
                        LauncherSource::Sniffed,
                    ),
                    None => (fallback_target(fallback), LauncherSource::TypeDefault),
                },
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
    });

    let mut seen = BTreeSet::new();
    for app in &state.detected {
        if seen.insert(app.program.path.clone()) {
            candidates.push(AskCandidate {
                label: app.label.to_owned(),
                target: ResolvedTarget::Program(app.program.clone()),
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
            default_for(&registry(), &LauncherKey::Type("texture")),
            OpenDefault::System(OpenFallback::SystemDefault)
        );
        assert_eq!(
            default_for(&registry(), &LauncherKey::Unknown),
            OpenDefault::System(OpenFallback::Ask)
        );
    }
}
