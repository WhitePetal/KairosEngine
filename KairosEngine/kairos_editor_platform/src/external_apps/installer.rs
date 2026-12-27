//! Native application-bundle installation primitives.
//!
//! The product's catalog, download, digest and progress policy live in the
//! editor; this module only wraps the OS tools that mount a disk image, verify
//! the bundle and copy it into place (macOS), and which run a downloaded
//! Windows installer elevated and wait for its exit code.

use std::path::{Path, PathBuf};

/// A read-only disk image mounted at a scratch subdirectory. Dropping it
/// detaches even when a later validation step returns early.
pub struct MountedImage {
    mount_point: PathBuf,
    #[cfg(target_os = "macos")]
    attached: bool,
}

impl MountedImage {
    pub fn attach(image: &Path, scratch: &Path) -> Result<Self, String> {
        #[cfg(target_os = "macos")]
        {
            use std::fs;
            use std::process::Command;

            let mount_point = scratch.join("mount");
            fs::create_dir(&mount_point)
                .map_err(|error| format!("cannot create {}: {error}", mount_point.display()))?;
            let output = Command::new("/usr/bin/hdiutil")
                .arg("attach")
                .arg("-nobrowse")
                .arg("-readonly")
                .arg("-noautoopen")
                .arg("-mountpoint")
                .arg(&mount_point)
                .arg(image)
                .output()
                .map_err(|error| format!("cannot mount the downloaded image: {error}"))?;
            if !output.status.success() {
                let _ = fs::remove_dir(&mount_point);
                return Err(format!(
                    "cannot mount the downloaded image: {}",
                    short_command_error(&output)
                ));
            }
            Ok(Self {
                mount_point,
                attached: true,
            })
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = (image, scratch);
            Err(String::from(
                "mounting application disk images is only supported on macOS",
            ))
        }
    }

    pub fn path(&self) -> &Path {
        &self.mount_point
    }
}

impl Drop for MountedImage {
    fn drop(&mut self) {
        #[cfg(target_os = "macos")]
        if self.attached {
            use std::process::Command;

            let result = Command::new("/usr/bin/hdiutil")
                .arg("detach")
                .arg("-quiet")
                .arg(&self.mount_point)
                .status();
            if let Err(error) = result {
                kairos_log::warn!(
                    target: "kairos_editor",
                    "external installers: could not unmount {}: {error}",
                    self.mount_point.display()
                );
            }
            self.attached = false;
        }
    }
}

/// Verify a downloaded application's code signature and Gatekeeper assessment.
pub fn verify_application(app: &Path) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        use std::process::Command;

        let output = Command::new("/usr/bin/codesign")
            .arg("--verify")
            .arg("--deep")
            .arg("--strict")
            .arg("--verbose=2")
            .arg(app)
            .output()
            .map_err(|error| format!("cannot run the code-signature check: {error}"))?;
        if !output.status.success() {
            return Err(format!(
                "the downloaded application failed code-signature verification: {}",
                short_command_error(&output)
            ));
        }

        // A valid signature alone does not prove Apple has accepted the build
        // for Gatekeeper (notarization). `spctl` is the OS's own assessment.
        let output = Command::new("/usr/sbin/spctl")
            .arg("--assess")
            .arg("--type")
            .arg("execute")
            .arg("--verbose=2")
            .arg(app)
            .output()
            .map_err(|error| format!("cannot run the Gatekeeper assessment: {error}"))?;
        if !output.status.success() {
            return Err(format!(
                "the downloaded application failed the Gatekeeper assessment: {}",
                short_command_error(&output)
            ));
        }
        Ok(())
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = app;
        Err(String::from(
            "verifying application bundles is only supported on macOS",
        ))
    }
}

/// Copy an application bundle with the platform's metadata-preserving tool.
pub fn copy_application(source: &Path, destination: &Path) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        use std::process::Command;

        let output = Command::new("/usr/bin/ditto")
            .arg(source)
            .arg(destination)
            .output()
            .map_err(|error| format!("cannot run the application copy: {error}"))?;
        if output.status.success() {
            Ok(())
        } else {
            let _ = std::fs::remove_dir_all(destination);
            Err(format!(
                "cannot copy the application to {}: {}",
                destination.display(),
                short_command_error(&output)
            ))
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (source, destination);
        Err(String::from(
            "copying application bundles is only supported on macOS",
        ))
    }
}

#[cfg(target_os = "macos")]
fn short_command_error(output: &std::process::Output) -> String {
    let stderr = String::from_utf8_lossy(&output.stderr);
    let message = stderr.trim();
    if message.is_empty() {
        format!("command exited with {}", output.status)
    } else {
        message.chars().take(1200).collect()
    }
}

/// Why `ShellExecuteExW` could not start or be waited on.
#[cfg(target_os = "windows")]
enum ShellExecuteError {
    /// The shell call itself failed; the payload is the Win32 error code.
    Launch(Option<u32>),
    /// The installer started but its handle could not be waited on / read.
    Wait(String),
}

/// Run a downloaded Windows installer and wait for it to finish.
///
/// `program` and `parameters` are the exact command line the product layer
/// chose (for example `msiexec.exe /i ...` or an Inno/NSIS setup `.exe`).
/// `elevate` uses the `runas` verb so Windows shows the UAC prompt and the
/// installer runs with an administrator token; a per-user installer uses the
/// caller's token and only falls back to `runas` if Windows demands elevation.
/// Returns the installer's exit code; success/failure policy stays in the
/// caller. The calling thread blocks until the installer exits.
#[cfg(target_os = "windows")]
pub fn run_installer(program: &Path, parameters: &str, elevate: bool) -> Result<u32, String> {
    use windows_sys::Win32::Foundation::ERROR_ELEVATION_REQUIRED;

    let verb = if elevate { "runas" } else { "open" };
    match shell_execute_wait(program, parameters, verb) {
        Ok(exit_code) => Ok(exit_code),
        Err(ShellExecuteError::Launch(Some(code)))
            if !elevate && code == ERROR_ELEVATION_REQUIRED =>
        {
            shell_execute_wait(program, parameters, "runas").map_err(describe_shell_error)
        }
        Err(error) => Err(describe_shell_error(error)),
    }
}

#[cfg(target_os = "windows")]
fn shell_execute_wait(
    program: &Path,
    parameters: &str,
    verb: &str,
) -> Result<u32, ShellExecuteError> {
    use std::os::windows::ffi::OsStrExt;

    use windows_sys::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0};
    use windows_sys::Win32::System::Threading::{GetExitCodeProcess, WaitForSingleObject};
    use windows_sys::Win32::UI::Shell::{
        SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_HIDE;

    let _com = super::com::ComApartment::enter();
    let program_wide: Vec<u16> = program
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let parameters_wide: Vec<u16> = parameters
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let verb_wide: Vec<u16> = verb.encode_utf16().chain(std::iter::once(0)).collect();

    let mut info: SHELLEXECUTEINFOW = unsafe { std::mem::zeroed() };
    info.cbSize = std::mem::size_of::<SHELLEXECUTEINFOW>() as u32;
    info.fMask = SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC;
    info.lpVerb = verb_wide.as_ptr();
    info.lpFile = program_wide.as_ptr();
    info.lpParameters = if parameters.is_empty() {
        std::ptr::null()
    } else {
        parameters_wide.as_ptr()
    };
    info.nShow = SW_HIDE;

    // SAFETY: `info` is a fully initialized SHELLEXECUTEINFOW whose string
    // pointers stay alive for the duration of the call.
    if unsafe { ShellExecuteExW(&mut info) } == 0 {
        return Err(ShellExecuteError::Launch(
            std::io::Error::last_os_error()
                .raw_os_error()
                .map(|code| code as u32),
        ));
    }
    if info.hProcess.is_null() {
        return Err(ShellExecuteError::Wait(String::from(
            "Windows started the installer but returned no process handle",
        )));
    }

    // SAFETY: `hProcess` is a valid process handle owned by this call until
    // it is closed below.
    let waited = unsafe { WaitForSingleObject(info.hProcess, u32::MAX) };
    if waited != WAIT_OBJECT_0 {
        let message = std::io::Error::last_os_error().to_string();
        unsafe { CloseHandle(info.hProcess) };
        return Err(ShellExecuteError::Wait(format!(
            "waiting for the installer to finish failed: {message}"
        )));
    }
    let mut exit_code = 0u32;
    let read = unsafe { GetExitCodeProcess(info.hProcess, &mut exit_code) };
    let read_error = std::io::Error::last_os_error();
    unsafe { CloseHandle(info.hProcess) };
    if read == 0 {
        return Err(ShellExecuteError::Wait(format!(
            "cannot read the installer exit code: {read_error}"
        )));
    }
    Ok(exit_code)
}

#[cfg(target_os = "windows")]
fn describe_shell_error(error: ShellExecuteError) -> String {
    use windows_sys::Win32::Foundation::ERROR_CANCELLED;

    match error {
        ShellExecuteError::Launch(Some(code)) if code == ERROR_CANCELLED => {
            String::from("installation was cancelled at the Windows administrator (UAC) prompt")
        }
        ShellExecuteError::Launch(Some(code)) => format!(
            "cannot start the installer (Windows error {code}: {})",
            std::io::Error::from_raw_os_error(code as i32)
        ),
        ShellExecuteError::Launch(None) => {
            String::from("cannot start the installer: Windows did not report an error code")
        }
        ShellExecuteError::Wait(message) => message,
    }
}

#[cfg(all(test, target_os = "windows"))]
mod tests {
    use super::*;

    /// Exercises the real shell launch, wait and exit-code path without
    /// elevation or installing anything: a hidden `cmd.exe` exits with the
    /// requested code.
    #[test]
    fn a_hidden_shell_process_reports_its_exit_code() {
        let root = std::env::var_os("SystemRoot").expect("Windows defines SystemRoot");
        let cmd = PathBuf::from(root).join("System32").join("cmd.exe");
        assert_eq!(
            run_installer(&cmd, "/C exit 0", false).expect("exit 0 starts"),
            0
        );
        assert_eq!(
            run_installer(&cmd, "/C exit 7", false).expect("exit 7 starts"),
            7
        );
    }
}
