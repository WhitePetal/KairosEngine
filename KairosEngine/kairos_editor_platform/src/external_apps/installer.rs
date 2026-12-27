//! Native application-bundle installation primitives.
//!
//! The product's catalog, download, digest and progress policy live in the
//! editor; this module only wraps the OS tools that mount a disk image, verify
//! the bundle and copy it into place.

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
