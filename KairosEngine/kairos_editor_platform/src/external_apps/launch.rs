//! Starting programs and handing files to other applications.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

/// Open `file` with the OS association (`open` / `xdg-open` / ShellExecuteEx).
pub fn open_default(file: &Path) -> Result<(), String> {
    open::that_detached(file).map_err(|error| format!("{}: {error}", file.display()))
}

/// Open `file` with a macOS application bundle; other platforms report an
/// unsupported route.
#[cfg(target_os = "macos")]
pub fn open_app_bundle(bundle: &Path, file: &Path) -> Result<(), String> {
    macos_workspace::open_file(bundle, file)
}

#[cfg(not(target_os = "macos"))]
pub fn open_app_bundle(_bundle: &Path, _file: &Path) -> Result<(), String> {
    Err(String::from(
        "opening an application bundle is only supported on macOS",
    ))
}

/// Launch a macOS application bundle with `args` as a new instance.
#[cfg(target_os = "macos")]
pub fn open_app_bundle_with_args(bundle: &Path, args: &[String]) -> Result<(), String> {
    macos_workspace::open_application(bundle, args)
}

#[cfg(not(target_os = "macos"))]
pub fn open_app_bundle_with_args(_bundle: &Path, _args: &[String]) -> Result<(), String> {
    Err(String::from(
        "opening an application bundle is only supported on macOS",
    ))
}

/// The command line Windows would run for one program: a `.cmd`/`.bat` is not an
/// executable image, so CreateProcess needs `cmd /C`; everything else runs
/// directly. Pure and compiled on every host so the wrapper rule is tested
/// without a Windows machine; only the process start itself is `cfg(windows)`.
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
pub fn spawn_program(program: &Path, args: &[String]) -> Result<(), String> {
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
pub fn spawn_program(program: &Path, args: &[String]) -> Result<(), String> {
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

#[cfg(test)]
mod tests {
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
}
