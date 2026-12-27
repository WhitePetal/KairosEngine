//! Desktop file-manager integration.

use std::path::Path;

/// Hand a path to the OS file manager with the file selected where the platform
/// supports it. Spawned and forgotten: a file manager outlives the editor.
pub fn reveal_in_file_manager(path: &Path) -> std::io::Result<()> {
    #[cfg(target_os = "windows")]
    {
        // `explorer /select,<path>` opens the containing folder with the file
        // highlighted; the single argument is parsed again by the shell.
        std::process::Command::new("explorer")
            .arg(format!("/select,\"{}\"", path.display()))
            .spawn()
            .map(drop)
    }

    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open")
            .arg("-R")
            .arg(path)
            .spawn()
            .map(drop)
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        // No widespread "reveal this file" verb: open the containing directory.
        let directory = path.parent().unwrap_or(path);
        std::process::Command::new("xdg-open")
            .arg(directory)
            .spawn()
            .map(drop)
    }

    #[cfg(not(any(unix, target_os = "windows")))]
    {
        let _ = path;
        Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "revealing a file in the desktop file manager is not supported",
        ))
    }
}
