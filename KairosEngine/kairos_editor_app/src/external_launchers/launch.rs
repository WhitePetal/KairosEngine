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

use kairos_editor_core::project::OpenIntent;
use kairos_editor_core::{
    Action, ExternalLaunchersAction, LauncherProgram, ProjectAction, ResolvedTarget,
};
use kairos_editor_platform::external_apps;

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
    if external_apps::is_app_bundle(&program.path) {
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
    if external_apps::is_app_bundle(&program.path) {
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
/// `cmd /C` by the platform's spawn primitive, which is a spawning detail, not a
/// planning one.
#[cfg(target_os = "windows")]
fn program_plan(file: &Path, program: &LauncherProgram) -> Plan {
    Plan::Program {
        program: program.path.clone(),
        args: program.argv(file),
    }
}

/// Linux: an executable receives the argv as-is. A `.desktop` file is not an
/// executable — it needs its `Exec=` field with field codes expanded, which v1
/// does not implement; the error tells the user what to choose instead.
#[cfg(all(unix, not(target_os = "macos")))]
fn program_plan(file: &Path, program: &LauncherProgram) -> Plan {
    if external_apps::is_desktop_launcher(&program.path) {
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
        Plan::SystemDefault(file) => external_apps::open_default(&file),
        #[cfg(target_os = "macos")]
        Plan::OpenAppBundle { bundle, file } => external_apps::open_app_bundle(&bundle, &file),
        #[cfg(target_os = "macos")]
        Plan::AppBundleArguments { bundle, args } => {
            external_apps::open_app_bundle_with_args(&bundle, &args)
        }
        Plan::Program { program, args } => external_apps::spawn_program(&program, &args),
        Plan::Rejected(message) => Err(message),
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
