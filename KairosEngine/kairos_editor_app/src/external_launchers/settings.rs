//! The user-level external-launcher settings file (plan §4).
//!
//! Which program opens each file family is machine-level, cross-project state:
//! it lives under the platform's user-config directory, never in the project.
//! The file is versioned TOML; a bad or oversized file is a warning and the
//! editor boots with the default table, never a failure. Writes are atomic
//! (sibling temp file, then rename) and debounced by 500 ms, with the exit path
//! flushing the pending value.
//!
//! The DTO lives here, not in `kairos_editor_core`: core has no serde and only
//! owns the policy types ([LauncherSettings]); this module is the one place that
//! names the file format, which is also why the path resolution is here and
//! nowhere else.
//!
//! `load_from`/`save_to` take the path explicitly: unit tests point them at a
//! temp directory, and only [`settings_path`] reads the process environment.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use kairos_editor_core::project::FileTypeRegistry;
use kairos_editor_core::{
    DetectedAppKind, LauncherKey, LauncherProgram, LauncherSettings, LauncherTarget,
};
use serde::{Deserialize, Serialize};
use strum::IntoEnumIterator;

/// The file name every platform uses inside its user-config directory.
const FILE_NAME: &str = "external_launchers.toml";
/// macOS/Windows application directory ("Kairos"); Linux uses the lower-case
/// XDG convention ("kairos").
#[cfg_attr(all(unix, not(target_os = "macos")), allow(dead_code))]
const APP_DIR: &str = "Kairos";
#[cfg(all(unix, not(target_os = "macos")))]
const APP_DIR_XDG: &str = "kairos";
/// Bumped when the file format changes in a way an older reader cannot absorb.
const VERSION: u32 = 1;
/// A settings change is written once the user stops changing it; typing in the
/// arguments editor must not write the file per key.
const SAVE_DEBOUNCE: Duration = Duration::from_millis(500);
/// Defensive read/write cap: the file is a few hundred bytes at most.
const MAX_FILE_BYTES: u64 = 64 * 1024;
/// Machine-specific user state, not project data.
const FILE_HEADER: &str =
    "# External Launchers written by Kairos. Machine-specific; delete to reset.\n";

/// The user-level settings path for this process, or `None` when the platform's
/// home/config variable is missing (the editor then keeps the settings in memory
/// for the session instead of failing to boot).
///
/// Only the real binary calls this: unit tests use [`path_from_env`] with fake
/// variables, so they can never read or write a developer's real settings file.
#[cfg_attr(test, allow(dead_code))]
pub(crate) fn settings_path() -> Option<PathBuf> {
    path_from_env(|name| std::env::var_os(name))
}

/// The same mapping with an injectable environment, so the path rule is
/// testable without mutating the test process's real `HOME`/`APPDATA` (other
/// tests run in parallel and would see it).
pub(crate) fn path_from_env(get: impl Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
    #[cfg(target_os = "macos")]
    {
        let home = non_empty(get("HOME"))?;
        Some(
            PathBuf::from(home)
                .join("Library/Application Support")
                .join(APP_DIR)
                .join(FILE_NAME),
        )
    }
    #[cfg(target_os = "windows")]
    {
        // LOCALAPPDATA is the per-user machine-local store; APPDATA is the
        // roaming fallback when the former is missing.
        let base = non_empty(get("LOCALAPPDATA")).or_else(|| non_empty(get("APPDATA")))?;
        Some(PathBuf::from(base).join(APP_DIR).join(FILE_NAME))
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        if let Some(config) = non_empty(get("XDG_CONFIG_HOME")) {
            return Some(PathBuf::from(config).join(APP_DIR_XDG).join(FILE_NAME));
        }
        let home = non_empty(get("HOME"))?;
        Some(
            PathBuf::from(home)
                .join(".config")
                .join(APP_DIR_XDG)
                .join(FILE_NAME),
        )
    }
}

fn non_empty(value: Option<OsString>) -> Option<OsString> {
    value.filter(|value| !value.is_empty())
}

/// One parsed settings file, or the defaults plus a warning when the file could
/// not be used. The caller logs the warning; the editor keeps running.
pub(crate) struct Loaded {
    pub settings: LauncherSettings,
    pub warning: Option<String>,
}

impl Default for Loaded {
    fn default() -> Self {
        Self {
            settings: LauncherSettings::default(),
            warning: None,
        }
    }
}

/// Read the settings at `path`.
///
/// Missing file = defaults, silently (fresh install). Unreadable/oversized/
/// invalid/wrong-version file = defaults plus one warning. An entry naming a
/// file type this build does not know is dropped with a warning and the rest of
/// the file is kept, so a settings file written by a newer build still carries
/// the rows the older build understands.
pub(crate) fn load_from(path: &Path, registry: &FileTypeRegistry) -> Loaded {
    let metadata = match fs::metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == ErrorKind::NotFound => return Loaded::default(),
        Err(error) => {
            return Loaded {
                settings: LauncherSettings::default(),
                warning: Some(format!(
                    "external launchers: cannot read {}: {error}; using the default settings",
                    path.display()
                )),
            };
        }
    };
    if metadata.len() > MAX_FILE_BYTES {
        return Loaded {
            settings: LauncherSettings::default(),
            warning: Some(format!(
                "external launchers: {} is {} bytes (limit {MAX_FILE_BYTES}); using the default settings",
                path.display(),
                metadata.len()
            )),
        };
    }
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) => {
            return Loaded {
                settings: LauncherSettings::default(),
                warning: Some(format!(
                    "external launchers: cannot read {}: {error}; using the default settings",
                    path.display()
                )),
            };
        }
    };
    let file: SettingsFile = match toml::from_str(&text) {
        Ok(file) => file,
        Err(error) => {
            return Loaded {
                settings: LauncherSettings::default(),
                warning: Some(format!(
                    "external launchers: {} is not valid: {error}; using the default settings",
                    path.display()
                )),
            };
        }
    };
    if file.version != VERSION {
        return Loaded {
            settings: LauncherSettings::default(),
            warning: Some(format!(
                "external launchers: {} has version {} (this build reads {VERSION}); using the default settings",
                path.display(),
                file.version
            )),
        };
    }

    let mut settings = LauncherSettings::default();
    for (key, id) in &file.default_editors {
        let Some(kind) = DetectedAppKind::iter().find(|kind| kind.settings_key() == *key) else {
            continue;
        };
        settings.default_editors.insert(kind, id.clone());
    }
    // Version 1 wrote the first two groups as top-level fields. Read them so
    // an existing file keeps its choices; the new map form is the one this
    // build writes.
    if let Some(id) = file.default_script_editor.clone() {
        settings
            .default_editors
            .entry(DetectedAppKind::ScriptEditor)
            .or_insert(id);
    }
    if let Some(id) = file.default_art_editor.clone() {
        settings
            .default_editors
            .entry(DetectedAppKind::ArtEditor)
            .or_insert(id);
    }
    settings.installed_apps = file.installed_apps.clone();
    let mut warnings = Vec::new();
    for (key, target) in file.open {
        let Some(launcher_key) = parse_key(&key, registry) else {
            warnings.push(format!(
                "external launchers: {} names unknown file type {key:?}; that row is ignored",
                path.display()
            ));
            continue;
        };
        if let Some(target) = into_target(target, &path.display().to_string(), &mut warnings) {
            settings.overrides.insert(launcher_key, target);
        }
    }
    Loaded {
        settings,
        warning: (!warnings.is_empty()).then(|| warnings.join("; ")),
    }
}

/// The persisted key back to the typed row key. `"*"` is the unknown row; any
/// other id must be in this build's type table (it is interned there, which is
/// what gives [`LauncherKey::Type`] its `'static` id).
fn parse_key(key: &str, registry: &FileTypeRegistry) -> Option<LauncherKey> {
    if key == "*" {
        return Some(LauncherKey::Unknown);
    }
    registry
        .types()
        .find(|kind| kind.id == key)
        .map(|kind| LauncherKey::Type(kind.id))
}

fn into_target(
    target: TargetFile,
    file: &str,
    warnings: &mut Vec<String>,
) -> Option<LauncherTarget> {
    match target {
        TargetFile::SystemDefault => Some(LauncherTarget::SystemDefault),
        TargetFile::Ask => Some(LauncherTarget::Ask),
        TargetFile::Program { label, path, args } => {
            if path.as_os_str().is_empty() {
                warnings.push(format!(
                    "external launchers: {file} has a program with an empty path; that row is ignored"
                ));
                return None;
            }
            let label = if label.trim().is_empty() {
                super::program_label(&path)
            } else {
                label
            };
            Some(LauncherTarget::Program(LauncherProgram {
                label,
                path,
                args,
            }))
        }
    }
}

/// Write the settings at `path` atomically: the full file goes to a sibling
/// temp file that is renamed over the target, so a crash cannot leave a half
/// file behind (the same rule the layout writer follows).
pub(crate) fn save_to(path: &Path, settings: &LauncherSettings) -> Result<(), String> {
    let file = SettingsFile::from_settings(settings);
    let body = toml::to_string_pretty(&file)
        .map_err(|error| format!("cannot encode external launcher settings: {error}"))?;
    let mut text = String::with_capacity(FILE_HEADER.len() + body.len());
    text.push_str(FILE_HEADER);
    text.push_str(&body);
    if text.len() as u64 > MAX_FILE_BYTES {
        return Err(format!(
            "the external launcher settings are larger than {MAX_FILE_BYTES} bytes; not written"
        ));
    }

    let parent = path
        .parent()
        .ok_or_else(|| format!("{} has no parent directory", path.display()))?;
    fs::create_dir_all(parent).map_err(|error| format!("{}: {error}", parent.display()))?;
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| format!("{} has no file name", path.display()))?;
    let temp = path.with_file_name(format!(".{name}.tmp-{}", std::process::id()));
    fs::write(&temp, text.as_bytes()).map_err(|error| format!("{}: {error}", temp.display()))?;
    fs::rename(&temp, path).map_err(|error| {
        let _ = fs::remove_file(&temp);
        format!("{}: {error}", path.display())
    })
}

/// Debounced writer for the user-level settings file.
///
/// The service schedules the last value a frame asked to persist; the file is
/// written once 500 ms passed without another change, and [`Self::flush`] writes
/// immediately from the exit path. A write failure is reported to the caller
/// (the panel's error line) while the in-memory settings stay live.
pub(crate) struct SettingsWriter {
    /// `None` when the platform has no user-config directory: the settings work
    /// for the session but are not persisted.
    path: Option<PathBuf>,
    pending: Option<LauncherSettings>,
    deadline: Option<Instant>,
}

impl SettingsWriter {
    pub(crate) fn new(path: Option<PathBuf>) -> Self {
        Self {
            path,
            pending: None,
            deadline: None,
        }
    }

    /// A writer with nowhere to write, for tests that drive the app frame
    /// protocol without reading or writing the developer machine.
    #[cfg(test)]
    pub(crate) fn disabled() -> Self {
        Self::new(None)
    }

    /// Whether the writer has a real file target (used by the tests that pin
    /// the app's in-memory boot).
    #[cfg(test)]
    pub(crate) fn enabled(&self) -> bool {
        self.path.is_some()
    }

    /// Record the newest settings value; every change restarts the debounce.
    pub(crate) fn schedule(&mut self, settings: LauncherSettings, now: Instant) {
        self.pending = Some(settings);
        self.deadline = Some(now + SAVE_DEBOUNCE);
    }

    /// Write when the debounce elapsed. `None` = nothing written this poll; the
    /// caller reports an `Err` as `PersistFailed`.
    pub(crate) fn poll(&mut self, now: Instant) -> Option<Result<(), String>> {
        if self.deadline.is_some_and(|deadline| now >= deadline) {
            return Some(self.write());
        }
        None
    }

    /// Write whatever is pending immediately (the exit path).
    pub(crate) fn flush(&mut self) -> Result<(), String> {
        self.write()
    }

    #[cfg(test)]
    pub(crate) fn has_pending(&self) -> bool {
        self.pending.is_some()
    }

    fn write(&mut self) -> Result<(), String> {
        self.deadline = None;
        let Some(settings) = self.pending.take() else {
            return Ok(());
        };
        let Some(path) = self.path.as_ref() else {
            return Ok(());
        };
        save_to(path, &settings)
    }
}

/// The on-disk shape. `open` is keyed by type id (or `"*"`), and the version
/// gates the whole read.
#[derive(Debug, Default, Serialize, Deserialize)]
struct SettingsFile {
    #[serde(default)]
    version: u32,
    /// Per-group default editors, keyed by `DetectedAppKind::settings_key`.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    default_editors: BTreeMap<String, String>,
    /// Version-1 names, read for migration but never written again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    default_script_editor: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    default_art_editor: Option<String>,
    /// Paths chosen by previous installs. Detection probes these first.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    installed_apps: BTreeMap<String, PathBuf>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    open: BTreeMap<String, TargetFile>,
}

impl SettingsFile {
    fn from_settings(settings: &LauncherSettings) -> Self {
        let mut open = BTreeMap::new();
        for (key, target) in &settings.overrides {
            open.insert(
                key.persisted_id().to_owned(),
                TargetFile::from_target(target),
            );
        }
        let mut default_editors = BTreeMap::new();
        for (kind, id) in &settings.default_editors {
            default_editors.insert(kind.settings_key(), id.clone());
        }
        Self {
            version: VERSION,
            default_editors,
            default_script_editor: None,
            default_art_editor: None,
            installed_apps: settings.installed_apps.clone(),
            open,
        }
    }
}

/// One `[open.<id>]` table. `kind` is the discriminant serialized as a field,
/// so the file reads like the plan's example.
#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum TargetFile {
    Program {
        #[serde(default)]
        label: String,
        path: PathBuf,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        args: Vec<String>,
    },
    SystemDefault,
    Ask,
}

impl TargetFile {
    fn from_target(target: &LauncherTarget) -> Self {
        match target {
            LauncherTarget::SystemDefault => Self::SystemDefault,
            LauncherTarget::Ask => Self::Ask,
            LauncherTarget::Program(program) => Self::Program {
                label: program.label.clone(),
                path: program.path.clone(),
                args: program.args.clone(),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn registry() -> FileTypeRegistry {
        FileTypeRegistry::builtin()
    }

    fn temp_settings(name: &str) -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join(name);
        (dir, path)
    }

    fn sample_settings() -> LauncherSettings {
        let mut settings = LauncherSettings::default();
        settings.overrides.insert(
            LauncherKey::Type("script"),
            LauncherTarget::Program(LauncherProgram {
                label: String::from("Cursor"),
                path: PathBuf::from("/Applications/Cursor.app"),
                args: vec![String::from("--goto"), String::from("$FILE:1")],
            }),
        );
        settings
            .overrides
            .insert(LauncherKey::Type("texture"), LauncherTarget::SystemDefault);
        settings
            .overrides
            .insert(LauncherKey::Unknown, LauncherTarget::Ask);
        settings
            .default_editors
            .insert(DetectedAppKind::ScriptEditor, String::from("cursor"));
        settings
            .default_editors
            .insert(DetectedAppKind::ArtEditor, String::from("blender"));
        settings
            .default_editors
            .insert(DetectedAppKind::ImageEditor, String::from("krita"));
        settings
            .installed_apps
            .insert(String::from("zed"), PathBuf::from("/Applications/Zed.app"));
        settings
    }

    #[test]
    fn a_missing_file_is_the_silent_default() {
        let (_dir, path) = temp_settings("missing.toml");
        let loaded = load_from(&path, &registry());
        assert_eq!(loaded.settings, LauncherSettings::default());
        assert!(loaded.warning.is_none());
    }

    #[test]
    fn settings_round_trip_through_the_dto() {
        let (_dir, path) = temp_settings("round_trip.toml");
        let settings = sample_settings();
        save_to(&path, &settings).expect("save");

        let text = std::fs::read_to_string(&path).expect("readable");
        assert!(text.starts_with(FILE_HEADER), "{text}");
        assert!(text.contains("version = 1"), "{text}");
        assert!(text.contains("[open.script]"), "{text}");
        assert!(text.contains("kind = \"program\""), "{text}");
        assert!(text.contains("[open.\"*\"]"), "{text}");

        let loaded = load_from(&path, &registry());
        assert!(loaded.warning.is_none(), "{:?}", loaded.warning);
        assert_eq!(loaded.settings, settings);
    }

    #[test]
    fn the_file_is_written_atomically_with_no_temp_left_behind() {
        let (dir, path) = temp_settings("atomic.toml");
        save_to(&path, &sample_settings()).expect("save");
        let names: Vec<String> = std::fs::read_dir(dir.path())
            .expect("dir")
            .map(|entry| {
                entry
                    .expect("entry")
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        assert_eq!(names, vec![String::from("atomic.toml")], "{names:?}");
    }

    #[test]
    fn a_corrupt_file_falls_back_to_default_with_a_warning() {
        let (_dir, path) = temp_settings("corrupt.toml");
        std::fs::write(&path, "this is not toml [").expect("write");
        let loaded = load_from(&path, &registry());
        assert_eq!(loaded.settings, LauncherSettings::default());
        assert!(
            loaded
                .warning
                .as_deref()
                .is_some_and(|warning| warning.contains("not valid")),
            "{:?}",
            loaded.warning
        );
    }

    #[test]
    fn an_unknown_version_falls_back_to_default() {
        let (_dir, path) = temp_settings("version.toml");
        std::fs::write(&path, "version = 99\n").expect("write");
        let loaded = load_from(&path, &registry());
        assert_eq!(loaded.settings, LauncherSettings::default());
        assert!(
            loaded
                .warning
                .as_deref()
                .is_some_and(|warning| warning.contains("version 99")),
            "{:?}",
            loaded.warning
        );
    }

    #[test]
    fn an_oversized_file_is_not_read() {
        let (_dir, path) = temp_settings("huge.toml");
        let mut text = String::from("version = 1\n");
        text.push_str(&"#".repeat(MAX_FILE_BYTES as usize));
        std::fs::write(&path, text).expect("write");
        let loaded = load_from(&path, &registry());
        assert_eq!(loaded.settings, LauncherSettings::default());
        assert!(
            loaded
                .warning
                .as_deref()
                .is_some_and(|warning| warning.contains("limit")),
            "{:?}",
            loaded.warning
        );
    }

    #[test]
    fn an_unknown_type_id_is_dropped_but_the_rest_of_the_file_is_kept() {
        let (_dir, path) = temp_settings("unknown_key.toml");
        std::fs::write(
            &path,
            "version = 1\n\n[open.script]\nkind = \"ask\"\n\n[open.removed_type]\nkind = \"system_default\"\n",
        )
        .expect("write");

        let loaded = load_from(&path, &registry());
        assert_eq!(
            loaded.settings.overrides.get(&LauncherKey::Type("script")),
            Some(&LauncherTarget::Ask)
        );
        assert_eq!(loaded.settings.overrides.len(), 1);
        assert!(
            loaded
                .warning
                .as_deref()
                .is_some_and(|warning| warning.contains("unknown file type")),
            "{:?}",
            loaded.warning
        );
    }

    #[test]
    fn a_settings_file_written_by_this_build_parses_without_a_warning() {
        let (dir, path) = temp_settings("written.toml");
        std::fs::write(
            &path,
            "version = 1\n\n[open.script]\nkind = \"program\"\nlabel = \"Cursor\"\npath = \"/Applications/Cursor.app\"\nargs = []\n",
        )
        .expect("write");
        let loaded = load_from(&path, &registry());
        assert!(loaded.warning.is_none(), "{:?}", loaded.warning);
        assert_eq!(
            loaded.settings.overrides.get(&LauncherKey::Type("script")),
            Some(&LauncherTarget::Program(LauncherProgram {
                label: String::from("Cursor"),
                path: PathBuf::from("/Applications/Cursor.app"),
                args: Vec::new(),
            }))
        );
        assert_eq!(loaded.settings.default_editors.len(), 0);
        assert_eq!(
            loaded
                .settings
                .default_editors
                .get(&DetectedAppKind::ScriptEditor),
            None,
            "a file written before the choice existed keeps the first-detected default"
        );
        drop(dir);
    }

    #[test]
    fn the_previous_top_level_default_editor_fields_are_still_read() {
        let (dir, path) = temp_settings("legacy_defaults.toml");
        std::fs::write(
            &path,
            "version = 1\ndefault_script_editor = \"code\"\ndefault_art_editor = \"blender\"\n",
        )
        .expect("write");
        let loaded = load_from(&path, &registry());
        assert!(loaded.warning.is_none(), "{:?}", loaded.warning);
        assert_eq!(
            loaded
                .settings
                .default_editors
                .get(&DetectedAppKind::ScriptEditor)
                .map(String::as_str),
            Some("code")
        );
        assert_eq!(
            loaded
                .settings
                .default_editors
                .get(&DetectedAppKind::ArtEditor)
                .map(String::as_str),
            Some("blender")
        );
        drop(dir);
    }

    #[test]
    fn the_generic_default_map_round_trips_all_editor_groups() {
        let (dir, path) = temp_settings("defaults.toml");
        let mut settings = LauncherSettings::default();
        settings
            .default_editors
            .insert(DetectedAppKind::ScriptEditor, String::from("code"));
        settings
            .default_editors
            .insert(DetectedAppKind::ImageEditor, String::from("krita"));
        settings
            .default_editors
            .insert(DetectedAppKind::AudioEditor, String::from("audacity"));
        save_to(&path, &settings).expect("save");
        let text = std::fs::read_to_string(&path).expect("read");
        assert!(text.contains("script_editor = \"code\""), "{text}");
        assert!(text.contains("image_editor = \"krita\""), "{text}");
        let loaded = load_from(&path, &registry());
        assert!(loaded.warning.is_none(), "{:?}", loaded.warning);
        assert_eq!(loaded.settings.default_editors, settings.default_editors);
        drop(dir);
    }

    #[test]
    fn the_writer_debounces_and_flush_writes_immediately() {
        let (_dir, path) = temp_settings("debounce.toml");
        let now = Instant::now();
        let mut writer = SettingsWriter::new(Some(path.clone()));

        writer.schedule(sample_settings(), now);
        assert!(writer.has_pending());
        assert!(!path.exists(), "the write is debounced, not immediate");
        assert!(
            writer.poll(now + SAVE_DEBOUNCE / 2).is_none(),
            "half a debounce is not enough"
        );
        let result = writer
            .poll(now + SAVE_DEBOUNCE + Duration::from_millis(1))
            .expect("the debounce elapsed");
        result.expect("write");
        assert!(path.is_file());
        assert!(!writer.has_pending());
    }

    #[test]
    fn flush_writes_the_pending_value_without_waiting() {
        let (_dir, path) = temp_settings("flush.toml");
        let now = Instant::now();
        let mut writer = SettingsWriter::new(Some(path.clone()));
        writer.schedule(sample_settings(), now);
        writer.flush().expect("write");
        assert!(path.is_file());
        assert!(!writer.has_pending());
    }

    #[test]
    fn a_failed_write_is_reported() {
        let (dir, _path) = temp_settings("blocked.toml");
        // A regular file where the parent directory would have to be: creating
        // the parent fails on every platform (ENOTDIR / ERROR_DIRECTORY).
        let blocker = dir.path().join("blocker");
        std::fs::write(&blocker, "not a directory").expect("write");
        let path = blocker.join("external_launchers.toml");
        let now = Instant::now();
        let mut writer = SettingsWriter::new(Some(path));
        writer.schedule(sample_settings(), now);
        let result = writer
            .poll(now + SAVE_DEBOUNCE + Duration::from_millis(1))
            .expect("the debounce elapsed");
        assert!(result.is_err(), "the write failure is reported");
    }

    #[test]
    fn a_write_larger_than_the_cap_is_refused() {
        let (_dir, path) = temp_settings("huge_write.toml");
        let mut settings = LauncherSettings::default();
        settings.overrides.insert(
            LauncherKey::Type("script"),
            LauncherTarget::Program(LauncherProgram {
                label: String::from("Big"),
                path: PathBuf::from("/x"),
                args: vec![String::from("#").repeat(MAX_FILE_BYTES as usize)],
            }),
        );

        let error = save_to(&path, &settings).expect_err("the file is too large");
        assert!(error.contains("larger than"), "{error}");
        assert!(
            !path.exists(),
            "nothing is written when the cap is exceeded"
        );
    }

    #[test]
    fn the_platform_path_uses_the_expected_directory() {
        let env = |name: &str| match name {
            #[cfg(target_os = "macos")]
            "HOME" => Some(OsString::from("/Users/tester")),
            #[cfg(target_os = "windows")]
            "LOCALAPPDATA" => Some(OsString::from(r"C:\Users\tester\AppData\Local")),
            #[cfg(all(unix, not(target_os = "macos")))]
            "XDG_CONFIG_HOME" => Some(OsString::from("/home/tester/.config")),
            _ => None,
        };
        let path = path_from_env(env).expect("the platform has a path");
        assert!(
            path.ends_with(FILE_NAME),
            "the file name is stable: {}",
            path.display()
        );
        #[cfg(target_os = "macos")]
        assert_eq!(
            path,
            PathBuf::from(
                "/Users/tester/Library/Application Support/Kairos/external_launchers.toml"
            )
        );
        #[cfg(target_os = "windows")]
        assert_eq!(
            path,
            PathBuf::from(r"C:\Users\tester\AppData\Local\Kairos\external_launchers.toml")
        );
        #[cfg(all(unix, not(target_os = "macos")))]
        assert_eq!(
            path,
            PathBuf::from("/home/tester/.config/kairos/external_launchers.toml")
        );
    }

    #[test]
    fn a_missing_home_means_no_path_instead_of_a_panic() {
        assert!(path_from_env(|_| None).is_none());
    }
}
