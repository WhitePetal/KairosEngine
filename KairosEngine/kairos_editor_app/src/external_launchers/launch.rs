//! Starting a program for one file (plan §7.3).
//!
//! The reducer already resolved *which* target opens a file (`ResolvedTarget`)
//! and whether the file family calls for a document open or an import; this
//! module turns that into a host process. The split is deliberate:
//!
//! * [`plan`] is pure — it decides between the OS association, a macOS
//!   `NSWorkspace` application-bundle launch and an argv spawn, and it expands
//!   the user's `$FILE` template through the core's [`LauncherProgram::argv`].
//!   That is what the tests assert without starting an IDE.
//! * [`run`] performs one plan and returns a message on failure.
//! * [`open`] is the action-facing entry point: a failure produces **both**
//!   [`ProjectAction::Failed`] (the status bar) and
//!   [`ExternalLaunchersAction::LaunchFailed`] (the panel's error line); a
//!   success produces nothing.
//!
//! No shell string is ever built: the file path is one argv element, and the
//! template's elements are passed as separate arguments. A program is launched
//! detached — on Unix it is spawned and joined by a reaper thread so the editor
//! neither blocks nor collects a zombie, and on Windows the console window is
//! suppressed. macOS `.app` bundles go through `NSWorkspace` in this process
//! so LaunchServices handles activation and an already-running instance. An
//! import starts a new instance with its command-line arguments, because an
//! existing instance receives only the activation event, not the importer
//! expression.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

use kairos_editor_core::project::OpenIntent;
use kairos_editor_core::{
    Action, ExternalLaunchersAction, LauncherProgram, ProjectAction, ResolvedTarget,
};

/// What opening a file means for one resolved target.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Plan {
    /// Hand the file to the OS association (`open` / `xdg-open` /
    /// ShellExecuteEx through the `open` crate).
    SystemDefault(PathBuf),
    /// A macOS application bundle opening `file` through `NSWorkspace`.
    #[cfg(target_os = "macos")]
    OpenAppBundle { bundle: PathBuf, file: PathBuf },
    /// A macOS application bundle with command-line arguments, opened through
    /// `NSWorkspace` as a new instance.
    ///
    /// The new instance matters for an importer: an already-running editor
    /// would otherwise receive only the activation event, not the script that
    /// asks it to import.
    #[cfg(target_os = "macos")]
    AppBundleArguments { bundle: PathBuf, args: Vec<String> },
    /// Run the program with the expanded argv.
    Program { program: PathBuf, args: Vec<String> },
    /// The host cannot start this target; the message says why.
    Rejected(String),
}

/// Open `file` with `target`; success is silent, failure is two visible actions.
pub(crate) fn open(file: &Path, target: &ResolvedTarget, intent: OpenIntent) -> Vec<Action> {
    match run(plan(file, target, intent)) {
        Ok(()) => Vec::new(),
        Err(error) => failure(file, error),
    }
}

/// The two actions every failed launch reports: the project status line and the
/// launcher panel's error line. Both are needed — the panel may be closed when
/// the open came from the project tree, and the status bar may not show the
/// launcher's own row.
fn failure(file: &Path, error: String) -> Vec<Action> {
    let message = format!("cannot open {}: {error}", file.display());
    vec![
        Action::ExternalLaunchers(ExternalLaunchersAction::LaunchFailed {
            message: message.clone(),
        }),
        Action::Project(ProjectAction::Failed { message }),
    ]
}

/// Decide how to open `file` without touching the process table.
pub(crate) fn plan(file: &Path, target: &ResolvedTarget, intent: OpenIntent) -> Plan {
    match target {
        ResolvedTarget::SystemDefault => Plan::SystemDefault(file.to_path_buf()),
        ResolvedTarget::Program(program) => match intent {
            OpenIntent::Open => program_plan(file, program),
            OpenIntent::Import => import_plan(file, program),
        },
        // The reducer writes a pending chooser choice instead of asking the
        // host to open an `Ask` target; reaching here is a stale/verboten input.
        ResolvedTarget::Ask => Plan::Rejected(String::from(
            "the open-with chooser must resolve before a file is opened",
        )),
        ResolvedTarget::Internal(_) => {
            Plan::Rejected(String::from("this file type has no internal view yet"))
        }
    }
}

/// Blender's command-line entry point for a glTF source. A source file cannot
/// be passed as Blender's positional document argument — that loader expects a
/// `.blend` and reports "File format is not supported". The import operator
/// reads the same file as glTF instead, starting from an empty scene so the
/// model is not mixed with the startup cube. The path travels after `--` and
/// is read from `sys.argv`, so a quote or dash in the project path never
/// becomes Python or option syntax.
const BLENDER_GLTF_IMPORT_EXPRESSION: &str = "import bpy, sys; bpy.ops.wm.read_homefile(use_empty=True); bpy.ops.import_scene.gltf(filepath=sys.argv[sys.argv.index('--') + 1])";

/// The arguments Blender needs to import `file` into a new scene.
fn blender_import_args(file: &Path) -> Vec<String> {
    vec![
        String::from("--python-exit-code"),
        String::from("1"),
        String::from("--python-expr"),
        String::from(BLENDER_GLTF_IMPORT_EXPRESSION),
        String::from("--"),
        file.to_string_lossy().into_owned(),
    ]
}

/// Whether `program` is a Blender installation whose glTF importer this host
/// knows how to drive. The file family chooses the group; this check only
/// selects the command-line adapter for the editor that group resolved to.
fn is_blender_program(program: &LauncherProgram) -> bool {
    let Some(name) = program.path.file_name().and_then(|name| name.to_str()) else {
        return false;
    };
    let lower = name.to_ascii_lowercase();
    lower == "blender"
        || lower == "blender.exe"
        || (lower.starts_with("blender") && lower.ends_with(".app"))
        || program.label.eq_ignore_ascii_case("blender")
}

fn import_plan(file: &Path, program: &LauncherProgram) -> Plan {
    if !is_blender_program(program) {
        return Plan::Rejected(format!(
            "{} cannot import this source file type; use Blender in its editor group",
            program.label
        ));
    }
    let args = blender_import_args(file);
    #[cfg(target_os = "macos")]
    if crate::external_launchers::detect::is_app_bundle(&program.path) {
        return Plan::AppBundleArguments {
            bundle: program.path.clone(),
            args,
        };
    }
    Plan::Program {
        program: program.path.clone(),
        args,
    }
}

/// macOS: a `.app` bundle is an application launch through `NSWorkspace`,
/// everything else is an executable that receives the expanded argv. A bundle
/// target ignores the argv template — the plan hides the arguments editor for
/// it (v1 limit).
#[cfg(target_os = "macos")]
fn program_plan(file: &Path, program: &LauncherProgram) -> Plan {
    if crate::external_launchers::detect::is_app_bundle(&program.path) {
        Plan::OpenAppBundle {
            bundle: program.path.clone(),
            file: file.to_path_buf(),
        }
    } else {
        Plan::Program {
            program: program.path.clone(),
            args: program.argv(file),
        }
    }
}

/// Windows: the executable receives the argv as-is; `.cmd`/`.bat` are wrapped in
/// `cmd /C` by [`spawn_program`], which is a spawning detail, not a planning one.
#[cfg(target_os = "windows")]
fn program_plan(file: &Path, program: &LauncherProgram) -> Plan {
    Plan::Program {
        program: program.path.clone(),
        args: program.argv(file),
    }
}

/// The command line Windows would run for one program: a `.cmd`/`.bat` is not an
/// executable image, so CreateProcess needs `cmd /C` (Microsoft Learn,
/// CreateProcessW); everything else runs directly. Pure and compiled on every
/// host so the wrapper rule is tested without a Windows machine; only the
/// process start itself is `cfg(windows)`.
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
fn windows_command(program: &Path, args: &[String]) -> (PathBuf, Vec<String>) {
    let is_script = program
        .extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            extension.eq_ignore_ascii_case("cmd") || extension.eq_ignore_ascii_case("bat")
        });
    if !is_script {
        return (program.to_path_buf(), args.to_vec());
    }
    let mut argv = Vec::with_capacity(args.len() + 2);
    argv.push(String::from("/C"));
    argv.push(program.to_string_lossy().into_owned());
    argv.extend(args.iter().cloned());
    (PathBuf::from("cmd"), argv)
}

/// Linux: an executable receives the argv as-is. A `.desktop` file is not an
/// executable — it needs its `Exec=` field with field codes expanded, which v1
/// does not implement; the error tells the user what to choose instead.
#[cfg(all(unix, not(target_os = "macos")))]
fn program_plan(file: &Path, program: &LauncherProgram) -> Plan {
    if is_desktop_launcher(&program.path) {
        Plan::Rejected(String::from(
            "Desktop Entry (.desktop) launchers are not supported yet; choose the executable the launcher starts",
        ))
    } else {
        Plan::Program {
            program: program.path.clone(),
            args: program.argv(file),
        }
    }
}

/// Perform one plan. Blocking only on the spawn itself: the child is reaped on
/// another thread (or `open` exits immediately), so the frame never waits for
/// the program.
fn run(plan: Plan) -> Result<(), String> {
    match plan {
        Plan::SystemDefault(file) => {
            open::that_detached(&file).map_err(|error| format!("{}: {error}", file.display()))
        }
        #[cfg(target_os = "macos")]
        Plan::OpenAppBundle { bundle, file } => macos_workspace::open_file(&bundle, &file),
        #[cfg(target_os = "macos")]
        Plan::AppBundleArguments { bundle, args } => {
            macos_workspace::open_application(&bundle, &args)
        }
        Plan::Program { program, args } => spawn_program(&program, &args),
        Plan::Rejected(message) => Err(message),
    }
}

/// macOS application-bundle opens through `NSWorkspace` in this process.
///
/// `/usr/bin/open` is reliable for asking LaunchServices to open something,
/// but as a child process its implicit activation request can be ignored:
/// Blender/Krita then start behind the editor. Starting from macOS 14,
/// activation is cooperative and the **active app** has to make the request.
/// `NSWorkspace` handles that hand-off for URLs and applications, so the file
/// open and the imported-file launch use its configuration API instead of the
/// `open(1)` child. `activates = true` is explicit; the import keeps its
/// command-line arguments and new-instance flag on the same configuration.
///
/// `activates` is a request, however, and the completion handler can run while
/// the target has been launched but is not active yet. Once the completion
/// returns, issue the documented two-step cooperative hand-off from the main
/// thread as a follow-up: yield to the returned application, then ask that
/// application to activate. If it is
/// already active this is skipped, so a normal hand-off is not repeated.
#[cfg(target_os = "macos")]
mod macos_workspace {
    use std::path::Path;

    use block2::RcBlock;
    use dispatch2::run_on_main;
    use objc2::MainThreadMarker;
    use objc2::available;
    use objc2::rc::Retained;
    use objc2_app_kit::{
        NSApplication, NSApplicationActivationOptions, NSRunningApplication, NSWorkspace,
        NSWorkspaceOpenConfiguration,
    };
    use objc2_foundation::{NSArray, NSError, NSString, NSURL};

    fn url(path: &Path) -> Retained<NSURL> {
        NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy()))
    }

    fn config() -> Retained<NSWorkspaceOpenConfiguration> {
        let config = NSWorkspaceOpenConfiguration::new();
        config.setActivates(true);
        config.setPromptsUserIfNeeded(true);
        config
    }

    /// The completion handler for both NSWorkspace calls.
    ///
    /// It runs on a concurrent queue, so the activation follow-up hops to the
    /// main thread before touching AppKit. The target is retained only for
    /// that hop; the block API owns the original pointer only for the call.
    fn completion_handler(
        bundle: &Path,
    ) -> RcBlock<dyn Fn(*mut NSRunningApplication, *mut NSError)> {
        let bundle = bundle.display().to_string();
        RcBlock::new(
            move |application: *mut NSRunningApplication, error: *mut NSError| {
                if let Some(error) = unsafe { error.as_ref() } {
                    let message = error.localizedDescription().to_string();
                    kairos_log::warn!(
                        target: "kairos_editor",
                        "external launchers: cannot open with {bundle}: {message}"
                    );
                    return;
                }
                let Some(application) = (unsafe { application.as_ref() }) else {
                    return;
                };
                let Some(application) = (unsafe {
                    Retained::retain(
                        application as *const NSRunningApplication as *mut NSRunningApplication,
                    )
                }) else {
                    return;
                };
                let bundle = bundle.clone();
                run_on_main(move |mtm| activate_after_open(mtm, &application, &bundle));
            },
        )
    }

    /// Complete the cooperative hand-off when NSWorkspace's own activation
    /// request has not taken by the time its completion handler runs.
    ///
    /// macOS 14's activation API is a request rather than a command; the
    /// active app must yield before the target asks to activate. Only act while
    /// the target is not already active, and never poll — repeating requests
    /// could take focus back after the user switched elsewhere.
    fn activate_after_open(
        mtm: MainThreadMarker,
        application: &NSRunningApplication,
        bundle: &str,
    ) {
        if application.isActive() {
            return;
        }
        let options = NSApplicationActivationOptions::ActivateAllWindows;
        if available!(macos = 14.0) {
            let sender = NSApplication::sharedApplication(mtm);
            let current = NSRunningApplication::currentApplication();
            sender.yieldActivationToApplication(application);
            if application.activateFromApplication_options(&current, options) {
                return;
            }
        }
        // Earlier macOS versions have no cooperative hand-off; macOS 14+ can
        // still refuse the request. This is the last attempt, never a retry.
        if !application.activateWithOptions(options) {
            kairos_log::warn!(
                target: "kairos_editor",
                "external launchers: {bundle} did not accept the activation request"
            );
        }
    }

    /// Open `file` with `bundle`; LaunchServices handles activation as part of
    /// the request because this call comes from the active editor process.
    pub(super) fn open_file(bundle: &Path, file: &Path) -> Result<(), String> {
        if !file.is_file() {
            return Err(format!("{} is not a readable file", file.display()));
        }
        let workspace = NSWorkspace::sharedWorkspace();
        let file_url = url(file);
        let urls = NSArray::from_slice(&[file_url.as_ref()]);
        let bundle_url = url(bundle);
        let config = config();
        let handler = completion_handler(bundle);
        workspace.openURLs_withApplicationAtURL_configuration_completionHandler(
            &urls,
            &bundle_url,
            &config,
            Some(&handler),
        );
        Ok(())
    }

    /// Launch `bundle` with `args` as a new application instance. This is the
    /// Blender glTF import: its Python expression arrives as command-line
    /// arguments, and it must be a fresh instance because a running editor
    /// would receive only an activation event.
    pub(super) fn open_application(bundle: &Path, args: &[String]) -> Result<(), String> {
        let bundle_url = url(bundle);
        let strings: Vec<Retained<NSString>> = args
            .iter()
            .map(|argument| NSString::from_str(argument))
            .collect();
        let arguments = NSArray::from_retained_slice(&strings);
        let config = config();
        config.setCreatesNewApplicationInstance(true);
        config.setArguments(&arguments);
        let handler = completion_handler(bundle);
        NSWorkspace::sharedWorkspace().openApplicationAtURL_configuration_completionHandler(
            &bundle_url,
            &config,
            Some(&handler),
        );
        Ok(())
    }
}

/// A Linux `.desktop` file is a launcher *description*, not an executable
/// (desktop-entry spec: `Exec=` with field codes). v1 refuses it; the rule is
/// pure so the refusal is testable on every host.
#[cfg_attr(not(all(unix, not(target_os = "macos"))), allow(dead_code))]
fn is_desktop_launcher(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| extension.eq_ignore_ascii_case("desktop"))
}

/// Spawn a program detached from the editor's frame loop.
///
/// The child is reaped by a short-lived background thread: Unix would leave a
/// zombie until the editor exits without it, and waiting on the frame thread
/// would freeze the editor for as long as the program runs.
/// `stdout`/`stderr` are null so a GUI-less program cannot write into the
/// editor's terminal (a console app launched from a bundled GUI app has no
/// terminal anyway), and `stdin` is null for the same reason.
fn spawn_detached(mut command: Command, what: &Path) -> Result<(), String> {
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let child = command
        .spawn()
        .map_err(|error| format!("cannot start {}: {error}", what.display()))?;
    reap(child);
    Ok(())
}

#[cfg(unix)]
fn spawn_program(program: &Path, args: &[String]) -> Result<(), String> {
    let mut command = Command::new(program);
    command.args(args);
    spawn_detached(command, program)
}

/// Windows: a console child must not flash a window, and CreateProcess cannot
/// run a batch file at all — it needs the command interpreter (Microsoft Learn,
/// CreateProcessW: "To run a batch file, you must start the command interpreter
/// ... set lpApplicationName to cmd.exe"). The `cmd /C` quoting follows cmd's
/// own rules rather than Windows argv quoting; an argument containing cmd
/// metacharacters may need manual quoting (documented v1 limitation).
#[cfg(target_os = "windows")]
fn spawn_program(program: &Path, args: &[String]) -> Result<(), String> {
    use std::os::windows::process::CommandExt;

    /// No console window for the child (ignored for non-console programs).
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    let (executable, argv) = windows_command(program, args);
    let mut command = Command::new(&executable);
    command.args(&argv);
    command.creation_flags(CREATE_NO_WINDOW);
    spawn_detached(command, program)
}

/// Wait for the child on its own thread so it is reaped without blocking a frame.
fn reap(mut child: Child) {
    let spawned = std::thread::Builder::new()
        .name(String::from("external-launchers-reap"))
        .spawn(move || {
            let _ = child.wait();
        });
    if let Err(error) = spawned {
        // The child will be reparented when the editor exits; leaving it
        // unreaped is the lesser evil compared with blocking the frame.
        kairos_log::warn!(
            target: "kairos_editor",
            "external launchers: cannot start the child reaper thread: {error}"
        );
    }
}

/// The platform-free command-line rules: the Windows wrapper and the Linux
/// refusal are pure, so they are asserted on whatever host runs the tests.
#[cfg(test)]
mod command_line_tests {
    use super::*;

    #[test]
    fn a_windows_batch_file_runs_through_the_command_interpreter() {
        let args = vec![String::from("/tmp/a b.rs")];
        let (executable, argv) = windows_command(Path::new(r"C:\tools\open with space.cmd"), &args);

        assert_eq!(executable, PathBuf::from("cmd"));
        assert_eq!(
            argv,
            vec![
                String::from("/C"),
                String::from(r"C:\tools\open with space.cmd"),
                String::from("/tmp/a b.rs"),
            ],
            "cmd /C script args keeps every argv element separate"
        );
    }

    #[test]
    fn a_windows_exe_runs_directly() {
        let args = vec![String::from("--wait")];
        let (executable, argv) = windows_command(Path::new(r"C:\Tools\editor.exe"), &args);

        assert_eq!(executable, PathBuf::from(r"C:\Tools\editor.exe"));
        assert_eq!(argv, args);
    }

    #[test]
    fn a_desktop_entry_is_not_an_executable() {
        assert!(is_desktop_launcher(Path::new(
            "/usr/share/applications/code.desktop"
        )));
        assert!(!is_desktop_launcher(Path::new("/usr/bin/code")));
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;
    use std::time::Duration;

    use kairos_editor_core::{LauncherProgram, ResolvedTarget};

    /// Write a shell script that dumps its argv to `marker`, one argument per
    /// line. It is the smallest fake external program: it never opens anything.
    fn argv_dumping_script(dir: &Path, marker: &Path) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;

        let script = dir.join("dump-argv");
        let body = format!(
            "#!/bin/sh\nfor arg in \"$@\"; do\n  printf '%s\\n' \"$arg\"\ndone > '{}'\n",
            marker.display()
        );
        std::fs::write(&script, body).expect("write the stub");
        let mut permissions = std::fs::metadata(&script)
            .expect("the stub exists")
            .permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(&script, permissions).expect("make the stub executable");
        script
    }

    fn wait_for_args(marker: &Path) -> Vec<String> {
        for _ in 0..300 {
            if let Ok(text) = std::fs::read_to_string(marker) {
                if !text.trim().is_empty() {
                    return text.lines().map(str::to_owned).collect();
                }
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("the stub program never ran");
    }

    fn launch(script: &Path, args: Vec<String>, file: &Path) {
        let target = ResolvedTarget::Program(LauncherProgram {
            label: String::from("Stub"),
            path: script.to_path_buf(),
            args,
        });
        let actions = open(file, &target, OpenIntent::Open);
        assert!(
            actions.is_empty(),
            "a successful launch reports nothing: {actions:?}"
        );
    }

    #[test]
    fn an_argv_template_substitutes_the_file_path() {
        let dir = tempfile::tempdir().expect("temp dir");
        let marker = dir.path().join("args.txt");
        let script = argv_dumping_script(dir.path(), &marker);
        let file = Path::new("/tmp/a project/a.rs");

        launch(
            &script,
            vec![String::from("--goto"), String::from("$FILE:1")],
            file,
        );

        assert_eq!(
            wait_for_args(&marker),
            vec![
                String::from("--goto"),
                String::from("/tmp/a project/a.rs:1")
            ]
        );
    }

    #[test]
    fn without_a_file_element_the_path_is_appended() {
        let dir = tempfile::tempdir().expect("temp dir");
        let marker = dir.path().join("args.txt");
        let script = argv_dumping_script(dir.path(), &marker);
        let file = Path::new("/tmp/a.rs");

        launch(&script, vec![String::from("--new-window")], file);

        assert_eq!(
            wait_for_args(&marker),
            vec![String::from("--new-window"), String::from("/tmp/a.rs")]
        );
    }

    #[test]
    fn an_application_bundle_uses_the_macos_workspace_plan() {
        let dir = tempfile::tempdir().expect("temp dir");
        let bundle = dir.path().join("Fake.app");
        std::fs::create_dir(&bundle).expect("bundle directory");

        let planned = plan(
            Path::new("/tmp/a.rs"),
            &ResolvedTarget::Program(LauncherProgram::new("Fake", bundle.clone())),
            OpenIntent::Open,
        );

        match planned {
            Plan::OpenAppBundle {
                bundle: planned_bundle,
                file,
            } => {
                assert_eq!(planned_bundle, bundle);
                assert_eq!(file, PathBuf::from("/tmp/a.rs"));
            }
            other => panic!("an .app bundle must go through NSWorkspace, got {other:?}"),
        }
    }

    #[test]
    fn blender_import_uses_the_gltf_importer_not_a_document_argument() {
        let target = ResolvedTarget::Program(LauncherProgram::new("Blender", "/opt/blender"));
        let file = Path::new("/tmp/a 'quoted' model.glb");

        match plan(file, &target, OpenIntent::Import) {
            Plan::Program { program, args } => {
                assert_eq!(program, PathBuf::from("/opt/blender"));
                assert_eq!(
                    args,
                    vec![
                        String::from("--python-exit-code"),
                        String::from("1"),
                        String::from("--python-expr"),
                        String::from(BLENDER_GLTF_IMPORT_EXPRESSION),
                        String::from("--"),
                        String::from("/tmp/a 'quoted' model.glb"),
                    ]
                );
                assert!(args[3].contains("bpy.ops.import_scene.gltf("));
                assert!(!args[3].contains("model.glb"), "the path travels in argv");
            }
            other => panic!("Blender import must use the import expression, got {other:?}"),
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_blender_bundle_gets_its_import_expression_through_open_args() {
        let dir = tempfile::tempdir().expect("temp dir");
        let bundle = dir.path().join("Blender.app");
        std::fs::create_dir(&bundle).expect("bundle directory");
        let target = ResolvedTarget::Program(LauncherProgram::new("Blender", bundle.clone()));
        let file = Path::new("/tmp/Cube.glb");

        match plan(file, &target, OpenIntent::Import) {
            Plan::AppBundleArguments {
                bundle: planned_bundle,
                args,
            } => {
                assert_eq!(planned_bundle, bundle);
                assert_eq!(args.len(), 6);
                assert_eq!(args[2], "--python-expr");
                assert_eq!(args[3], BLENDER_GLTF_IMPORT_EXPRESSION);
                assert_eq!(args[4], "--");
                assert_eq!(args[5], "/tmp/Cube.glb");
            }
            other => panic!("a Blender bundle must receive --args, got {other:?}"),
        }

        assert!(
            matches!(
                plan(file, &target, OpenIntent::Open),
                Plan::OpenAppBundle { .. }
            ),
            "the ordinary document path is unchanged for other families"
        );
    }

    #[test]
    fn import_mode_refuses_a_program_without_an_importer_adapter() {
        let target = ResolvedTarget::Program(LauncherProgram::new("Other Tool", "/opt/other"));
        assert!(matches!(
            plan(
                Path::new("/tmp/Cube.glb"),
                &target,
                OpenIntent::Import
            ),
            Plan::Rejected(message) if message.contains("cannot import this source file type")
        ));
    }

    #[test]
    fn the_system_default_route_has_no_program() {
        assert_eq!(
            plan(
                Path::new("/tmp/a.rs"),
                &ResolvedTarget::SystemDefault,
                OpenIntent::Open,
            ),
            Plan::SystemDefault(PathBuf::from("/tmp/a.rs"))
        );
    }

    #[test]
    fn a_missing_program_reports_both_the_project_and_the_launcher_failure() {
        let dir = tempfile::tempdir().expect("temp dir");
        let missing = dir.path().join("no-such-program");
        let target = ResolvedTarget::Program(LauncherProgram::new("Gone", missing));

        let actions = open(Path::new("/tmp/a.rs"), &target, OpenIntent::Open);

        assert_eq!(actions.len(), 2, "{actions:?}");
        assert!(
            matches!(
                &actions[0],
                Action::ExternalLaunchers(ExternalLaunchersAction::LaunchFailed { message })
                    if message.contains("no-such-program")
            ),
            "{actions:?}"
        );
        assert!(
            matches!(
                &actions[1],
                Action::Project(ProjectAction::Failed { message })
                    if message.contains("no-such-program")
            ),
            "{actions:?}"
        );
    }
}
