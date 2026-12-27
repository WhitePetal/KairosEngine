//! Host side of the external-launchers slice (M5a).
//!
//! `EditorState::external_launchers` is the reducer's policy data; this service
//! is its host half: it reads and writes the user-level settings file (plan §4),
//! sniffs the platform's installed applications on a worker thread (plan §7.2),
//! opens the native program picker and starts programs for a file (plan §7.3).
//! The reducer only ever sees the completion actions; no IO, thread or process
//! lives in core.
//!
//! The frame protocol matches the project service: `EditorApp::with_root` boots
//! this after the project's boot (the project's policy and first scan are the
//! slice's own start, the launchers then read the machine-level settings and ask
//! for a sniff), `EditorApp::begin_frame` polls it into the inbox, and every
//! `ExternalLaunchersEffect` from the reducer is executed here. The exit path
//! flushes a pending debounced write (`EditorLayer::on_exit`).
//!
//! One deliberate deviation: unit tests of the app must not read the
//! developer's real `~/Library/Application Support` or start a sniffing thread
//! (the settings path is user-level, outside the test's temp project root), so
//! the app boots [`ExternalLaunchersService::inline`] under `cfg(test)`. The
//! real file/thread/settings behaviour is covered by this module's own tests,
//! which inject a temp path.

mod browse;
mod detect;
mod icons;
mod install;
// The effect executor calls the launcher platform layer for `ProjectEffect::Open`.
pub(crate) mod launch;
mod settings;

pub(crate) use icons::AppIcons;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::Instant;

use kairos_editor_core::project::FileTypeRegistry;
use kairos_editor_core::{
    Action, BrowseTarget, DetectedApp, ExternalLaunchersAction, ExternalLaunchersEffect,
    InstallRelease, LauncherSettings, MissingPrograms, OpenFileRef, ProjectAction,
};

use settings::SettingsWriter;

/// The host resources the slice owns: the debounced settings writer, the
/// in-flight sniffing thread and the settings value the validation pass reads.
pub(crate) struct ExternalLaunchersService {
    mode: Mode,
    writer: SettingsWriter,
    /// The newest value the reducer asked to persist. Boot seeds it from the
    /// file; a `Persist` effect updates it. Keeping it here is what lets a
    /// sniff completion re-validate the configured program paths without the
    /// service reading `EditorState`.
    settings: LauncherSettings,
    detection: Option<DetectionJob>,
    /// A vendor-release lookup in flight (the setup dialog's "Checking…").
    release_lookup: Option<ReleaseJob>,
    /// The one download/verify/install worker in flight.
    install: Option<InstallJob>,
}

/// How the service answers a detection request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    /// Production: the sniffing walk runs on `external-launchers-detect`.
    Background,
    /// Unit tests: no thread and no developer-machine paths; a detection pass
    /// answers with no applications, so the app frame protocol is deterministic.
    #[cfg(test)]
    Inline,
}

/// One sniffing pass in flight.
struct DetectionJob {
    result: Receiver<Vec<DetectedApp>>,
}

/// One vendor release lookup in flight.
struct ReleaseJob {
    app_id: &'static str,
    generation: u64,
    result: Receiver<ExternalLaunchersAction>,
}

/// One active install worker. Dropping the job requests cancellation; the
/// worker also observes the flag between chunks and stages.
struct InstallJob {
    app_id: &'static str,
    generation: u64,
    cancel: Arc<AtomicBool>,
    result: Receiver<ExternalLaunchersAction>,
}

impl Drop for InstallJob {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

impl ExternalLaunchersService {
    /// Boot: read the user-level settings, validate the configured programs, and
    /// return the two actions that start the slice — `Loaded` (the policy) then
    /// `DetectRequested` (the sniff). The order is the slice's, and the app
    /// queues both into the inbox before the first frame.
    // The app's unit tests boot `inline_boot` instead (see the module docs), so
    // this constructor is only reachable from the real binary.
    #[cfg_attr(test, allow(dead_code))]
    pub(crate) fn boot(registry: &FileTypeRegistry) -> (Self, Vec<Action>) {
        Self::boot_with(settings::settings_path(), registry, Mode::Background)
    }

    /// The app's test constructor: nothing is read and no thread is started.
    /// `with_root` uses this under `cfg(test)`; the real boot still delivers a
    /// `Loaded` with the default settings so the boot protocol has one shape.
    #[cfg(test)]
    pub(crate) fn inline() -> Self {
        Self {
            mode: Mode::Inline,
            writer: SettingsWriter::disabled(),
            settings: LauncherSettings::default(),
            detection: None,
            release_lookup: None,
            install: None,
        }
    }

    /// The boot actions for the in-memory service: the default settings are the
    /// loaded value an empty settings file would produce. No detection request:
    /// tests must not start one.
    #[cfg(test)]
    pub(crate) fn inline_boot(registry: &FileTypeRegistry) -> (Self, Vec<Action>) {
        let _ = registry;
        let actions = vec![Action::ExternalLaunchers(ExternalLaunchersAction::Loaded {
            settings: LauncherSettings::default(),
            missing: MissingPrograms::default(),
        })];
        (Self::inline(), actions)
    }

    fn boot_with(
        path: Option<PathBuf>,
        registry: &FileTypeRegistry,
        mode: Mode,
    ) -> (Self, Vec<Action>) {
        let (settings, missing) = match &path {
            Some(path) => {
                let loaded = settings::load_from(path, registry);
                if let Some(warning) = loaded.warning {
                    kairos_log::warn!(target: "kairos_editor", "{warning}");
                }
                let missing = detect::missing_programs(&loaded.settings);
                (loaded.settings, missing)
            }
            None => {
                kairos_log::warn!(
                    target: "kairos_editor",
                    "external launchers: no user settings directory; the settings stay in memory for this session"
                );
                (LauncherSettings::default(), MissingPrograms::default())
            }
        };

        let service = Self {
            mode,
            writer: SettingsWriter::new(path),
            settings: settings.clone(),
            detection: None,
            release_lookup: None,
            install: None,
        };
        let actions = vec![
            Action::ExternalLaunchers(ExternalLaunchersAction::Loaded { settings, missing }),
            Action::ExternalLaunchers(ExternalLaunchersAction::DetectRequested),
        ];
        (service, actions)
    }

    /// Host work that completed since the last frame, as actions.
    ///
    /// Called once per frame from `EditorApp::begin_frame`. A finished sniff
    /// produces `Detected` and then a fresh `Validated` for the settings that
    /// are current *now* (the user may have changed them while the walk ran);
    /// a finished debounce produces nothing on success and `PersistFailed` on a
    /// write error.
    pub(crate) fn poll(&mut self, now: Instant) -> Vec<Action> {
        let mut actions = Vec::new();

        if let Some(job) = self.detection.take() {
            match job.result.try_recv() {
                Ok(apps) => {
                    actions.push(Action::ExternalLaunchers(
                        ExternalLaunchersAction::Detected { apps },
                    ));
                    actions.push(Action::ExternalLaunchers(
                        ExternalLaunchersAction::Validated {
                            missing: detect::missing_programs(&self.settings),
                        },
                    ));
                }
                Err(TryRecvError::Empty) => self.detection = Some(job),
                Err(TryRecvError::Disconnected) => {
                    actions.push(Action::ExternalLaunchers(
                        ExternalLaunchersAction::DetectionFailed {
                            message: String::from(
                                "the application detection thread stopped without a result",
                            ),
                        },
                    ));
                }
            }
        }

        if let Some(result) = self.writer.poll(now)
            && let Err(error) = result
        {
            kairos_log::warn!(target: "kairos_editor", "external launchers: {error}");
            actions.push(Action::ExternalLaunchers(
                ExternalLaunchersAction::PersistFailed { message: error },
            ));
        }

        self.poll_release_lookup(&mut actions);
        self.poll_install(&mut actions);

        actions
    }

    /// Read whatever the vendor-release lookup has sent. A worker that stops
    /// without answering becomes a dialog error, not a forever-"Checking…".
    fn poll_release_lookup(&mut self, actions: &mut Vec<Action>) {
        let Some(job) = self.release_lookup.take() else {
            return;
        };
        match job.result.try_recv() {
            Ok(action) => actions.push(Action::ExternalLaunchers(action)),
            Err(TryRecvError::Empty) => self.release_lookup = Some(job),
            Err(TryRecvError::Disconnected) => {
                actions.push(Action::ExternalLaunchers(
                    ExternalLaunchersAction::InstallReleaseResolved {
                        app_id: job.app_id,
                        generation: job.generation,
                        result: Err(String::from(
                            "the release lookup thread stopped without a result",
                        )),
                    },
                ));
            }
        }
    }

    /// Drain the install worker. Progress actions are cheap; a terminal action
    /// (success or failure) drops the job, whose Drop requests cancellation.
    fn poll_install(&mut self, actions: &mut Vec<Action>) {
        let Some(job) = self.install.take() else {
            return;
        };
        let app_id = job.app_id;
        let generation = job.generation;
        let mut still_running = true;
        loop {
            match job.result.try_recv() {
                Ok(action) => {
                    let terminal = matches!(
                        action,
                        ExternalLaunchersAction::InstallSucceeded { .. }
                            | ExternalLaunchersAction::InstallFailed { .. }
                    );
                    actions.push(Action::ExternalLaunchers(action));
                    if terminal {
                        still_running = false;
                        break;
                    }
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    actions.push(Action::ExternalLaunchers(
                        ExternalLaunchersAction::InstallFailed {
                            app_id,
                            generation,
                            message: String::from("the installer worker stopped without a result"),
                        },
                    ));
                    still_running = false;
                    break;
                }
            }
        }
        if still_running {
            self.install = Some(job);
        }
    }

    /// Execute one effect from the reducer.
    ///
    /// `Browse` is synchronous: the native dialog is a modal system window that
    /// runs its own event loop, so the frame that opened it waits (plan §7.1).
    pub(crate) fn execute(&mut self, effect: ExternalLaunchersEffect, now: Instant) -> Vec<Action> {
        match effect {
            ExternalLaunchersEffect::Detect => self.execute_detect(),
            ExternalLaunchersEffect::Browse { target } => self.execute_browse(target),
            ExternalLaunchersEffect::Persist { settings } => {
                self.settings = settings.clone();
                self.writer.schedule(settings, now);
                Vec::new()
            }
            ExternalLaunchersEffect::ResolveInstall { app_id, generation } => {
                self.start_release_lookup(app_id, generation)
            }
            ExternalLaunchersEffect::Install {
                app_id,
                generation,
                release,
                destination_dir,
            } => self.start_install(app_id, generation, release, destination_dir),
            ExternalLaunchersEffect::CancelInstall { app_id, generation } => {
                if let Some(job) = &self.install
                    && job.app_id == app_id
                    && job.generation == generation
                {
                    job.cancel.store(true, Ordering::Relaxed);
                    self.install = None;
                }
                if let Some(job) = &self.release_lookup
                    && job.app_id == app_id
                    && job.generation == generation
                {
                    self.release_lookup = None;
                }
                Vec::new()
            }
        }
    }

    /// Query one vendor's official metadata on a worker thread. The receiver
    /// is one-shot: the thread sends exactly one `InstallReleaseResolved`.
    fn start_release_lookup(&mut self, app_id: &'static str, generation: u64) -> Vec<Action> {
        let (sender, receiver) = mpsc::channel();
        let spawned = std::thread::Builder::new()
            .name(String::from("external-launchers-install-release"))
            .spawn(move || {
                let result = install::resolve_release(app_id);
                let _ = sender.send(ExternalLaunchersAction::InstallReleaseResolved {
                    app_id,
                    generation,
                    result,
                });
            });
        match spawned {
            Ok(_) => {
                self.release_lookup = Some(ReleaseJob {
                    app_id,
                    generation,
                    result: receiver,
                });
                Vec::new()
            }
            Err(error) => vec![Action::ExternalLaunchers(
                ExternalLaunchersAction::InstallReleaseResolved {
                    app_id,
                    generation,
                    result: Err(format!("cannot start the release lookup thread: {error}")),
                },
            )],
        }
    }

    /// Start the one download/verify/install worker. A spawn failure answers
    /// through `InstallFailed` so the row keeps its error/Retry path.
    fn start_install(
        &mut self,
        app_id: &'static str,
        generation: u64,
        release: InstallRelease,
        destination_dir: PathBuf,
    ) -> Vec<Action> {
        let Some(app) = kairos_editor_core::external_launchers::installable_app(app_id) else {
            return vec![Action::ExternalLaunchers(
                ExternalLaunchersAction::InstallFailed {
                    app_id,
                    generation,
                    message: format!("{app_id:?} is not in the installable catalog"),
                },
            )];
        };
        let cancel = Arc::new(AtomicBool::new(false));
        let worker_cancel = Arc::clone(&cancel);
        let (sender, receiver) = mpsc::channel();
        let spawned = std::thread::Builder::new()
            .name(String::from("external-launchers-install"))
            .spawn(move || {
                install::run(
                    app,
                    app_id,
                    generation,
                    &release,
                    &destination_dir,
                    &worker_cancel,
                    &sender,
                );
            });
        match spawned {
            Ok(_) => {
                self.install = Some(InstallJob {
                    app_id,
                    generation,
                    cancel,
                    result: receiver,
                });
                Vec::new()
            }
            Err(error) => vec![Action::ExternalLaunchers(
                ExternalLaunchersAction::InstallFailed {
                    app_id,
                    generation,
                    message: format!("cannot start the installer thread: {error}"),
                },
            )],
        }
    }

    /// Start the sniffing pass (or answer it immediately in the in-memory mode).
    fn execute_detect(&mut self) -> Vec<Action> {
        match self.mode {
            Mode::Background => match start_detection(&self.settings.installed_apps) {
                Ok(job) => {
                    // A second Detect supersedes the first: the dropped receiver
                    // makes the old thread's send fail and it exits after its
                    // walk. Only the newest pass communicates.
                    self.detection = Some(job);
                    Vec::new()
                }
                Err(message) => vec![Action::ExternalLaunchers(
                    ExternalLaunchersAction::DetectionFailed { message },
                )],
            },
            #[cfg(test)]
            Mode::Inline => vec![
                Action::ExternalLaunchers(ExternalLaunchersAction::Detected { apps: Vec::new() }),
                Action::ExternalLaunchers(ExternalLaunchersAction::Validated {
                    missing: detect::missing_programs(&self.settings),
                }),
            ],
        }
    }

    /// Open the native picker and route its answer back to the caller's UI.
    fn execute_browse(&mut self, target: BrowseTarget) -> Vec<Action> {
        if let BrowseTarget::InstallLocation {
            app_id,
            generation,
            start_directory,
        } = target
        {
            return match browse::choose_install_folder(&start_directory) {
                Some(directory) => vec![Action::ExternalLaunchers(
                    ExternalLaunchersAction::InstallLocationChosen {
                        app_id,
                        generation,
                        directory,
                    },
                )],
                // Closing the folder picker leaves the previously chosen path
                // in place; this dialog is not an error.
                None => Vec::new(),
            };
        }
        match browse::choose_program() {
            Ok(Some(program)) => match target {
                BrowseTarget::Panel(key) => vec![Action::ExternalLaunchers(
                    ExternalLaunchersAction::BrowseCompleted { key, program },
                )],
                BrowseTarget::Ask => vec![Action::ExternalLaunchers(
                    ExternalLaunchersAction::AskBrowseCompleted { program },
                )],
                BrowseTarget::OpenWith(file) => vec![Action::ExternalLaunchers(
                    ExternalLaunchersAction::OpenWithBrowseCompleted { file, program },
                )],
                BrowseTarget::InstallLocation { .. } => {
                    unreachable!("the install-location picker returned before choose_program")
                }
            },
            // Cancelling a dialog is not an error: it closes nothing and opens
            // nothing.
            Ok(None) => Vec::new(),
            // Open With was started from the Project panel, which is the only
            // surface that should carry its picker error. The panel-level
            // picker keeps using the External Launchers error line as before.
            Err(message) => match target {
                BrowseTarget::OpenWith(OpenFileRef::Project { .. }) => {
                    vec![Action::Project(ProjectAction::Failed { message })]
                }
                BrowseTarget::OpenWith(OpenFileRef::Library { .. }) => {
                    vec![Action::AssetLibraries(
                        kairos_editor_core::AssetLibrariesAction::Failed { message },
                    )]
                }
                BrowseTarget::InstallLocation { .. } => {
                    unreachable!("the install-location picker returned before choose_program")
                }
                _ => vec![Action::ExternalLaunchers(
                    ExternalLaunchersAction::BrowseFailed { message },
                )],
            },
        }
    }

    /// Write a pending settings change immediately (the exit path). There is no
    /// action sink on exit, so a failure is logged; the in-memory value was
    /// already live either way.
    pub(crate) fn flush(&mut self) {
        // Stop any in-flight download when the editor exits; dropping the job
        // sets its cancel flag and the worker's TempDir removes its scratch.
        self.install = None;
        self.release_lookup = None;
        if let Err(error) = self.writer.flush() {
            kairos_log::warn!(
                target: "kairos_editor",
                "external launchers: cannot save the settings on exit: {error}"
            );
        }
    }

    /// Whether the service has somewhere to persist settings (tests assert the
    /// app's test instance does not).
    #[cfg(test)]
    pub(crate) fn persists_to_disk(&self) -> bool {
        self.writer.enabled()
    }
}

/// Spawn the sniffing walk on its named worker thread.
fn start_detection(
    installed: &std::collections::BTreeMap<String, PathBuf>,
) -> Result<DetectionJob, String> {
    let (sender, result) = mpsc::channel();
    let installed = installed.clone();
    std::thread::Builder::new()
        .name(String::from("external-launchers-detect"))
        .spawn(move || {
            let search = detect::SearchPaths::from_env();
            let candidates = detect::with_installed_paths(detect::candidates(), &installed);
            let apps = detect::detect(&candidates, &search);
            // A dropped receiver means the pass was superseded or the editor
            // exited; either way there is nobody to answer.
            let _ = sender.send(apps);
        })
        .map_err(|error| format!("cannot start the application detection thread: {error}"))?;
    Ok(DetectionJob { result })
}

/// The display label for a picked program: its file stem, so
/// `/Applications/Cursor.app` is "Cursor".
pub(crate) fn program_label(path: &Path) -> String {
    path.file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string())
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use kairos_editor_core::{LauncherKey, LauncherProgram, LauncherTarget};

    fn registry() -> FileTypeRegistry {
        FileTypeRegistry::builtin()
    }

    /// Boot the service against an explicit settings file (never the developer's
    /// own), with detection inline so no thread is involved.
    fn boot_from_file(
        contents: &str,
    ) -> (ExternalLaunchersService, Vec<Action>, tempfile::TempDir) {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("external_launchers.toml");
        std::fs::write(&path, contents).expect("write the settings file");
        let (service, actions) =
            ExternalLaunchersService::boot_with(Some(path), &registry(), Mode::Inline);
        (service, actions, dir)
    }

    fn loaded(actions: &[Action]) -> (&LauncherSettings, &MissingPrograms) {
        let Action::ExternalLaunchers(ExternalLaunchersAction::Loaded { settings, missing }) =
            &actions[0]
        else {
            panic!("the first boot action must be Loaded: {actions:?}");
        };
        (settings, missing)
    }

    #[test]
    fn boot_loads_the_settings_then_requests_detection() {
        let (mut service, actions, _dir) = boot_from_file(
            "version = 1\n\n[open.script]\nkind = \"program\"\nlabel = \"Gone\"\npath = \"/definitely/not/here/gone\"\n",
        );

        assert_eq!(actions.len(), 2, "{actions:?}");
        let (settings, missing) = loaded(&actions);
        assert_eq!(
            settings.overrides.get(&LauncherKey::Type("script")),
            Some(&LauncherTarget::Program(LauncherProgram::new(
                "Gone",
                "/definitely/not/here/gone"
            )))
        );
        assert!(
            missing.contains_key(&LauncherKey::Type("script")),
            "the boot validation must report the missing configured program: {missing:?}"
        );
        assert!(matches!(
            &actions[1],
            Action::ExternalLaunchers(ExternalLaunchersAction::DetectRequested)
        ));

        // The app's first host phase will ask for the sniff; it must not have
        // started one during boot.
        assert_eq!(service.poll(Instant::now()), vec![]);
    }

    #[test]
    fn a_broken_settings_file_still_boots_with_the_defaults() {
        let (_service, actions, _dir) = boot_from_file("this is not toml [");
        assert_eq!(actions.len(), 2);
        let (settings, missing) = loaded(&actions);
        assert!(settings.overrides.is_empty());
        assert!(missing.is_empty());
    }

    #[test]
    fn a_detection_pass_completes_with_detected_then_validated() {
        // No settings file: the service has no persistence but a working
        // detection. The sniff itself reads the real machine's application
        // locations, which is what this test covers (no process is started).
        let (mut service, _actions) =
            ExternalLaunchersService::boot_with(None, &registry(), Mode::Background);
        assert_eq!(
            service.execute(ExternalLaunchersEffect::Detect, Instant::now()),
            vec![],
            "the walk runs on the worker thread, not in the effect"
        );

        let mut actions = Vec::new();
        for _ in 0..400 {
            actions = service.poll(Instant::now());
            if !actions.is_empty() {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(actions.len(), 2, "{actions:?}");
        assert!(matches!(
            &actions[0],
            Action::ExternalLaunchers(ExternalLaunchersAction::Detected { .. })
        ));
        assert!(matches!(
            &actions[1],
            Action::ExternalLaunchers(ExternalLaunchersAction::Validated { .. })
        ));
    }

    #[test]
    fn the_inline_detection_answers_immediately_without_a_thread() {
        let (mut service, _actions) =
            ExternalLaunchersService::boot_with(None, &registry(), Mode::Inline);
        let actions = service.execute(ExternalLaunchersEffect::Detect, Instant::now());
        assert_eq!(actions.len(), 2, "{actions:?}");
        assert!(matches!(
            &actions[0],
            Action::ExternalLaunchers(ExternalLaunchersAction::Detected { apps }) if apps.is_empty()
        ));
        assert!(matches!(
            &actions[1],
            Action::ExternalLaunchers(ExternalLaunchersAction::Validated { .. })
        ));
    }

    #[test]
    fn a_detection_completion_revalidates_the_current_settings() {
        let (mut service, _actions) =
            ExternalLaunchersService::boot_with(None, &registry(), Mode::Inline);

        let mut settings = LauncherSettings::default();
        settings.overrides.insert(
            LauncherKey::Type("texture"),
            LauncherTarget::Program(LauncherProgram::new("Gone", "/definitely/not/here")),
        );
        service.execute(
            ExternalLaunchersEffect::Persist {
                settings: settings.clone(),
            },
            Instant::now(),
        );

        let actions = service.execute(ExternalLaunchersEffect::Detect, Instant::now());
        let Action::ExternalLaunchers(ExternalLaunchersAction::Validated { missing }) = &actions[1]
        else {
            panic!("the detection completion re-validates: {actions:?}");
        };
        assert!(
            missing.contains_key(&LauncherKey::Type("texture")),
            "{missing:?}"
        );
    }

    #[test]
    fn a_persist_effect_is_debounced_and_written_once() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("external_launchers.toml");
        let (mut service, _actions) =
            ExternalLaunchersService::boot_with(Some(path.clone()), &registry(), Mode::Inline);
        assert!(service.persists_to_disk());

        let mut settings = LauncherSettings::default();
        settings
            .overrides
            .insert(LauncherKey::Type("script"), LauncherTarget::Ask);
        let now = Instant::now();
        assert_eq!(
            service.execute(
                ExternalLaunchersEffect::Persist {
                    settings: settings.clone()
                },
                now,
            ),
            vec![]
        );
        assert!(!path.exists(), "the write is debounced, not immediate");
        assert!(service.poll(now).is_empty());
        assert!(!path.exists());

        assert!(
            service.poll(now + Duration::from_millis(600)).is_empty(),
            "a successful write reports nothing"
        );
        assert!(path.is_file(), "the debounce elapsed and wrote the file");

        let loaded = settings::load_from(&path, &registry());
        assert_eq!(loaded.settings, settings);
    }

    #[test]
    fn a_failed_write_comes_back_as_persist_failed() {
        let dir = tempfile::tempdir().expect("temp dir");
        let blocker = dir.path().join("blocker");
        std::fs::write(&blocker, "not a directory").expect("write");
        let path = blocker.join("external_launchers.toml");
        let (mut service, _actions) =
            ExternalLaunchersService::boot_with(Some(path), &registry(), Mode::Inline);
        let now = Instant::now();
        service.execute(
            ExternalLaunchersEffect::Persist {
                settings: LauncherSettings::default(),
            },
            now,
        );
        let actions = service.poll(now + Duration::from_millis(600));
        assert!(
            matches!(
                actions.as_slice(),
                [Action::ExternalLaunchers(
                    ExternalLaunchersAction::PersistFailed { .. }
                )]
            ),
            "{actions:?}"
        );
    }

    #[test]
    fn flush_writes_the_pending_value_on_exit() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("external_launchers.toml");
        let (mut service, _actions) =
            ExternalLaunchersService::boot_with(Some(path.clone()), &registry(), Mode::Inline);
        service.execute(
            ExternalLaunchersEffect::Persist {
                settings: LauncherSettings::default(),
            },
            Instant::now(),
        );
        assert!(!path.exists());
        service.flush();
        assert!(path.is_file(), "the exit flush wrote the pending settings");
    }

    #[test]
    fn the_test_app_service_never_touches_the_real_settings_file() {
        let (service, actions) =
            ExternalLaunchersService::inline_boot(&FileTypeRegistry::builtin());
        assert!(!service.persists_to_disk());
        assert!(matches!(
            actions.as_slice(),
            [Action::ExternalLaunchers(
                ExternalLaunchersAction::Loaded { .. }
            )]
        ));
    }

    #[test]
    fn a_programs_label_is_its_file_stem() {
        assert_eq!(program_label(Path::new("/Applications/Zed.app")), "Zed");
        assert_eq!(program_label(Path::new("/usr/local/bin/code")), "code");
    }
}
