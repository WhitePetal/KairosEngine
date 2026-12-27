//! Resolving and validating programs the way the platform's launcher does.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};

/// Where a bare command name is looked up: the `PATH` directories plus, on
/// Windows, the `PATHEXT` suffixes. Captured once per detection pass so every
/// candidate searches the same list.
pub struct SearchPaths {
    dirs: Vec<PathBuf>,
    /// Windows `PATHEXT` entries including the leading dot (`".exe"`); empty on
    /// other platforms, where executability is a permission bit.
    extensions: Vec<String>,
}

impl SearchPaths {
    pub fn from_env() -> Self {
        let dirs = std::env::var_os("PATH")
            .map(|path| std::env::split_paths(&path).collect())
            .unwrap_or_default();
        Self {
            dirs,
            extensions: windows_extensions(),
        }
    }

    /// A search path of explicit directories with no platform executable
    /// suffixes, for callers that resolve a fixed list (tests included).
    pub fn from_dirs(dirs: Vec<PathBuf>) -> Self {
        Self {
            dirs,
            extensions: Vec::new(),
        }
    }

    /// Resolve one command name the way the OS would: an explicit path is
    /// checked as-is; a bare name is joined to each search directory (trying the
    /// platform's executable suffixes on Windows) and the first executable hit
    /// wins.
    pub fn resolve_command(&self, name: &str) -> Option<PathBuf> {
        let path = Path::new(name);
        if path.is_absolute() || path.components().count() > 1 {
            return is_program_path(path).then(|| path.to_path_buf());
        }
        for dir in &self.dirs {
            let plain = dir.join(name);
            if is_program_path(&plain) {
                return Some(plain);
            }
            for extension in &self.extensions {
                let suffixed = dir.join(format!("{name}{extension}"));
                if is_program_path(&suffixed) {
                    return Some(suffixed);
                }
            }
        }
        None
    }
}

#[cfg(target_os = "windows")]
fn windows_extensions() -> Vec<String> {
    let pathext = std::env::var_os("PATHEXT")
        .unwrap_or_else(|| std::ffi::OsString::from(".COM;.EXE;.BAT;.CMD"));
    pathext
        .to_string_lossy()
        .split(';')
        .filter(|extension| !extension.is_empty())
        .map(|extension| extension.to_ascii_lowercase())
        .collect()
}

#[cfg(not(target_os = "windows"))]
fn windows_extensions() -> Vec<String> {
    Vec::new()
}

/// Whether `path` names something the host can start: an executable file, or a
/// macOS `.app` bundle (a directory).
pub fn is_program_path(path: &Path) -> bool {
    let Ok(metadata) = std::fs::metadata(path) else {
        return false;
    };
    if metadata.is_dir() {
        return is_directory_program(path);
    }
    if !metadata.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        metadata.permissions().mode() & 0o111 != 0
    }
    #[cfg(target_os = "windows")]
    {
        path.extension()
            .and_then(OsStr::to_str)
            .is_some_and(|extension| {
                matches!(
                    extension.to_ascii_lowercase().as_str(),
                    "exe" | "cmd" | "bat" | "com"
                )
            })
    }
}

/// A macOS application bundle: a directory whose name ends in `.app`.
pub fn is_app_bundle(path: &Path) -> bool {
    path.is_dir()
        && path
            .extension()
            .and_then(OsStr::to_str)
            .is_some_and(|extension| extension.eq_ignore_ascii_case("app"))
}

#[cfg(target_os = "macos")]
fn is_directory_program(path: &Path) -> bool {
    is_app_bundle(path)
}

#[cfg(not(target_os = "macos"))]
fn is_directory_program(_path: &Path) -> bool {
    false
}

/// A Linux `.desktop` file is a launcher description, not an executable.
pub fn is_desktop_launcher(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| extension.eq_ignore_ascii_case("desktop"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_desktop_entry_is_not_an_executable() {
        assert!(is_desktop_launcher(Path::new(
            "/usr/share/applications/code.desktop"
        )));
        assert!(!is_desktop_launcher(Path::new("/usr/bin/code")));
    }

    #[test]
    fn a_non_executable_file_is_not_a_program() {
        let dir = tempfile::tempdir().expect("temp dir");
        let file = dir.path().join("not-executable");
        std::fs::write(&file, "text").expect("write");
        assert!(!is_program_path(&file));
        assert!(!is_program_path(&dir.path().join("missing")));
    }

    #[cfg(unix)]
    #[test]
    fn command_probes_resolve_through_the_search_path() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().expect("temp dir");
        let expected = dir.path().join("zed");
        std::fs::write(&expected, "#!/bin/sh\n").expect("write");
        let mut permissions = std::fs::metadata(&expected)
            .expect("metadata")
            .permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(&expected, permissions).expect("chmod");

        let search = SearchPaths::from_dirs(vec![dir.path().to_path_buf()]);
        assert_eq!(search.resolve_command("zed"), Some(expected));
    }
}
