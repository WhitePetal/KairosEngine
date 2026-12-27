//! The native "Choose program..." dialog (plan §7.1/§7.4).
//!
//! [`choose_program`] is the synchronous `rfd` call the effect executor makes.
//! It blocks the frame on purpose: a modal file dialog runs its own event loop
//! and the editor has nothing useful to draw while it is up, so an async chase
//! across frames would only add state without making the UI more responsive.
//!
//! The dialog returns a path that is then validated by the same rules the
//! launcher uses — an executable file, or a macOS `.app` bundle. The panel's
//! `Choose program...` only needs a [`LauncherProgram`]; the label is the file
//! stem ("Cursor", "code"). A cancelled dialog is `Ok(None)`, never an error.
//!
//! Platform notes:
//! * macOS opens NSOpenPanel in its file-or-folder mode: an `.app` is a
//!   directory, so a plain file dialog cannot select it; the dialog runs in
//!   file-or-folder mode with no extension filter, and validation accepts an
//!   `.app` bundle or an executable file.
//! * Windows filters `.exe`/`.cmd`/`.bat`.
//! * Linux selects an executable file; a `.desktop` launcher is rejected with
//!   the same explanation the launcher gives (v1 does not expand field codes).

use std::path::{Path, PathBuf};

use kairos_editor_core::LauncherProgram;
#[cfg(target_os = "macos")]
use kairos_editor_platform::external_apps::is_app_bundle;
use kairos_editor_platform::external_apps::is_program_path;

/// Ask for one program. `Ok(None)` = the user cancelled; `Err` = the picked
/// path cannot be started, with the message the panel shows.
pub(crate) fn choose_program() -> Result<Option<LauncherProgram>, String> {
    let Some(path) = pick() else {
        return Ok(None);
    };
    program_from_path(path).map(Some)
}

/// Ask for the folder that will contain the installed application: the macOS
/// `.app` bundle is created directly inside it, while on Windows the app's own
/// folder (`Zed`, `Audacity 4`, …) is created inside it. The folder picker
/// only returns existing directories; the install worker still checks
/// writability and that the final application does not already exist.
pub(crate) fn choose_install_folder(start_directory: &Path) -> Option<PathBuf> {
    rfd::FileDialog::new()
        .set_title("Choose install location")
        .set_directory(start_directory)
        .pick_folder()
}

/// Turn one path into the program the settings store, or say why it cannot be
/// one. Pure, so the validation rules are testable without a dialog.
pub(crate) fn program_from_path(path: PathBuf) -> Result<LauncherProgram, String> {
    validate(&path)?;
    let label = super::program_label(&path);
    Ok(LauncherProgram {
        label,
        path,
        args: Vec::new(),
    })
}

#[cfg(target_os = "macos")]
fn validate(path: &Path) -> Result<(), String> {
    if path.is_dir() {
        return if is_app_bundle(path) {
            Ok(())
        } else {
            Err(format!(
                "{} is a folder, not an application bundle (.app)",
                path.display()
            ))
        };
    }
    if is_program_path(path) {
        return Ok(());
    }
    Err(format!("{} is not an executable file", path.display()))
}

#[cfg(target_os = "windows")]
fn validate(path: &Path) -> Result<(), String> {
    use std::ffi::OsStr;

    let accepted = path
        .extension()
        .and_then(OsStr::to_str)
        .is_some_and(|ext| matches!(ext.to_ascii_lowercase().as_str(), "exe" | "cmd" | "bat"));
    if path.is_file() && accepted && is_program_path(path) {
        return Ok(());
    }
    Err(format!(
        "{} is not a program (.exe, .cmd or .bat)",
        path.display()
    ))
}

#[cfg(all(unix, not(target_os = "macos")))]
fn validate(path: &Path) -> Result<(), String> {
    let is_desktop = path
        .extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| extension.eq_ignore_ascii_case("desktop"));
    if is_desktop {
        return Err(String::from(
            "Desktop Entry (.desktop) launchers are not supported yet; choose the executable the launcher starts",
        ));
    }
    if is_program_path(path) {
        return Ok(());
    }
    Err(format!("{} is not an executable file", path.display()))
}

/// The platform's open panel.
///
/// `rfd` runs the dialog on the main thread internally (it dispatches through
/// `run_on_main`), which is where the effect executor already is.
#[cfg(target_os = "macos")]
fn pick() -> Option<PathBuf> {
    rfd::FileDialog::new()
        .set_title("Choose an application or executable")
        .set_directory("/Applications")
        // No extension filter: a `.app` is a directory the dialog must still
        // allow, and a filter would grey out the CLI executables a user may
        // legitimately prefer (`code`, `cursor`). Validation decides after.
        .pick_file_or_folder()
}

#[cfg(target_os = "windows")]
fn pick() -> Option<PathBuf> {
    rfd::FileDialog::new()
        .set_title("Choose a program")
        .add_filter("Programs", &["exe", "cmd", "bat"])
        .pick_file()
}

#[cfg(all(unix, not(target_os = "macos")))]
fn pick() -> Option<PathBuf> {
    rfd::FileDialog::new()
        .set_title("Choose a program")
        .set_directory("/usr/bin")
        .pick_file()
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;

    #[test]
    fn a_bundle_becomes_a_program_labelled_by_its_stem() {
        let dir = tempfile::tempdir().expect("temp dir");
        let bundle = dir.path().join("Fancy Editor.app");
        std::fs::create_dir(&bundle).expect("bundle directory");

        let program = program_from_path(bundle.clone()).expect("a bundle is a program");
        assert_eq!(program.path, bundle);
        assert_eq!(program.label, "Fancy Editor");
        assert!(program.args.is_empty());
    }

    #[test]
    fn an_executable_file_becomes_a_program_labelled_by_its_stem() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().expect("temp dir");
        let executable = dir.path().join("my-tool");
        std::fs::write(&executable, "#!/bin/sh\nexit 0\n").expect("write");
        let mut permissions = std::fs::metadata(&executable)
            .expect("the file exists")
            .permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(&executable, permissions).expect("chmod");

        let program = program_from_path(executable.clone()).expect("an executable is a program");
        assert_eq!(program.path, executable);
        assert_eq!(program.label, "my-tool");
    }

    #[test]
    fn a_folder_that_is_not_a_bundle_is_rejected() {
        let dir = tempfile::tempdir().expect("temp dir");
        let folder = dir.path().join("Some Folder");
        std::fs::create_dir(&folder).expect("folder");

        let error = program_from_path(folder).expect_err("not a program");
        assert!(error.contains("not an application bundle"), "{error}");
    }

    #[test]
    fn a_non_executable_file_is_rejected() {
        let dir = tempfile::tempdir().expect("temp dir");
        let file = dir.path().join("readme.txt");
        std::fs::write(&file, "text").expect("write");

        let error = program_from_path(file).expect_err("not a program");
        assert!(error.contains("not an executable file"), "{error}");
    }
}
