//! Desktop file-manager integration.

use std::path::Path;

/// Hand a path to the OS file manager with the file selected where the platform
/// supports it. Spawned and forgotten: a file manager outlives the editor.
pub fn reveal_in_file_manager(path: &Path) -> std::io::Result<()> {
    #[cfg(target_os = "windows")]
    {
        // Explorer parses `/select,"<path>"` itself. Passing that text through
        // std's normal argument quoting escapes the embedded quotes a second
        // time, which makes Explorer ignore the switch and open Documents.
        // `raw_arg` hands the exact command-line tail to Explorer instead.
        // Project/libraries store portable paths with `/`; Explorer's select
        // parser requires native `\` separators (a mixed path falls back to its
        // default folder), so normalise the absolute path first.
        use std::os::windows::process::CommandExt;
        let path = windows_reveal_path(path)?;
        let mut command = std::process::Command::new("explorer");
        command.raw_arg(format!("/select,\"{}\"", path.display()));
        command.spawn().map(drop)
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

#[cfg(target_os = "windows")]
fn windows_reveal_path(path: &Path) -> std::io::Result<std::path::PathBuf> {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()?.join(path)
    };
    // Windows file names cannot contain `/`, so every slash here is a path
    // separator and replacing it with `\` cannot alter a real file name.
    Ok(std::path::PathBuf::from(
        absolute.as_os_str().to_string_lossy().replace('/', "\\"),
    ))
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    #[cfg(target_os = "windows")]
    #[test]
    fn windows_reveal_keeps_the_select_switch_and_quoted_path_as_one_raw_argument() {
        let path = PathBuf::from(r"D:\Projects\My Game\res\materials\brick.mat");
        let argument = format!("/select,\"{}\"", path.display());
        assert_eq!(
            argument,
            r#"/select,"D:\Projects\My Game\res\materials\brick.mat""#
        );
        // One raw argument: the comma belongs to the switch and the path is
        // quoted for Explorer's own parser, not for std's `Command` quoting.
        assert!(argument.starts_with("/select,\""));
        assert_eq!(argument.matches('"').count(), 2);
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn windows_reveal_normalises_project_paths_to_native_separators() {
        let mixed = PathBuf::from(r"D:\Projects").join("res/textures/white.png");
        let normalized = super::windows_reveal_path(&mixed).unwrap();
        assert_eq!(
            normalized.display().to_string(),
            r"D:\Projects\res\textures\white.png"
        );
        let relative = PathBuf::from("res/textures/white.png");
        let normalized = super::windows_reveal_path(&relative).unwrap();
        assert!(normalized.is_absolute());
        assert!(!normalized.to_string_lossy().contains('/'));
    }
}
