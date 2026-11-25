//! Starting a program for one file (plan §7.3).
//!
//! The reducer already resolved *which* target opens a file (`ResolvedTarget`);
//! this module turns that into a host process. The split is deliberate:
//!
//! * [`plan`] is pure — it decides between the OS association, a macOS
//!   `open -a` launch and an argv spawn, and it expands the user's `$FILE`
//!   template through the core's [`LauncherProgram::argv`]. That is what the
//!   tests assert without starting an IDE.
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
//! suppressed. macOS `.app` bundles go through `/usr/bin/open -a ... --` so
//! LaunchServices handles activation and an already-running instance.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

use kairos_editor_core::{
    Action, ExternalLaunchersAction, LauncherProgram, ProjectAction, ResolvedTarget,
};

/// What opening a file means for one resolved target.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Plan {
    /// Hand the file to the OS association (`open` / `xdg-open` /
    /// ShellExecuteEx through the `open` crate).
    SystemDefault(PathBuf),
    /// A macOS application bundle: `/usr/bin/open -a <bundle> -- <file>`.
    #[cfg(target_os = "macos")]
    OpenAppBundle { bundle: PathBuf, file: PathBuf },
    /// Run the program with the expanded argv.
    Program { program: PathBuf, args: Vec<String> },
    /// The host cannot start this target; the message says why.
    Rejected(String),
}

/// Open `file` with `target`; success is silent, failure is two visible actions.
pub(crate) fn open(file: &Path, target: &ResolvedTarget) -> Vec<Action> {
    match run(plan(file, target)) {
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
pub(crate) fn plan(file: &Path, target: &ResolvedTarget) -> Plan {
    match target {
        ResolvedTarget::SystemDefault => Plan::SystemDefault(file.to_path_buf()),
        ResolvedTarget::Program(program) => program_plan(file, program),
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

/// macOS: a `.app` bundle is an application launch (`open -a`), everything else
/// is an executable that receives the expanded argv. A bundle target ignores
/// the argv template — the plan hides the arguments editor for it (v1 limit).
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
        Plan::OpenAppBundle { bundle, file } => {
            let mut command = Command::new("/usr/bin/open");
            // `--` ends the launcher's own options, so a document name starting
            // with a dash is still a document.
            command.arg("-a").arg(&bundle).arg("--").arg(&file);
            spawn_detached(command, &bundle)
        }
        Plan::Program { program, args } => spawn_program(&program, &args),
        Plan::Rejected(message) => Err(message),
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
        let actions = open(file, &target);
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
    fn an_application_bundle_is_opened_through_the_open_launcher() {
        let dir = tempfile::tempdir().expect("temp dir");
        let bundle = dir.path().join("Fake.app");
        std::fs::create_dir(&bundle).expect("bundle directory");

        let planned = plan(
            Path::new("/tmp/a.rs"),
            &ResolvedTarget::Program(LauncherProgram::new("Fake", bundle.clone())),
        );

        match planned {
            Plan::OpenAppBundle {
                bundle: planned_bundle,
                file,
            } => {
                assert_eq!(planned_bundle, bundle);
                assert_eq!(file, PathBuf::from("/tmp/a.rs"));
            }
            other => panic!("an .app bundle must go through open -a, got {other:?}"),
        }
    }

    #[test]
    fn the_system_default_route_has_no_program() {
        assert_eq!(
            plan(Path::new("/tmp/a.rs"), &ResolvedTarget::SystemDefault),
            Plan::SystemDefault(PathBuf::from("/tmp/a.rs"))
        );
    }

    #[test]
    fn a_missing_program_reports_both_the_project_and_the_launcher_failure() {
        let dir = tempfile::tempdir().expect("temp dir");
        let missing = dir.path().join("no-such-program");
        let target = ResolvedTarget::Program(LauncherProgram::new("Gone", missing));

        let actions = open(Path::new("/tmp/a.rs"), &target);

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
