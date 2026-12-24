// ============================================================
// EngineSettings — top-level project config
// ============================================================

use std::error::Error;
use std::fmt;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::graphics::texture::format::TextureCompressionConfig;
use crate::kairos_editor_paths::PATH_KAIROS_SETTINGS;

/// Top-level engine configuration loaded from `Preferences/Engine/KairosSettings.toml`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EngineSettings {
    pub texture_compression: TextureCompressionConfig,
}

impl EngineSettings {
    /// Reads the project's settings file from the process working directory.
    ///
    /// Lives with the type, not in a host: every host reads the same file the
    /// same way, and the path constant is already the engine's
    /// ([`crate::kairos_editor_paths::PATH_KAIROS_SETTINGS`]).
    ///
    /// The working directory *is* the project root (ADR 0004) until the editor
    /// grows a project chooser, so a process started somewhere else fails here.
    /// [`LoadError`] names both the file it expected and the directory it
    /// resolved it against, because neither is visible from a bare
    /// `Os { code: 2, kind: NotFound }`.
    pub fn load() -> Result<Self, LoadError> {
        let root =
            std::env::current_dir().map_err(|source| LoadError::WorkingDirectory { source })?;
        Self::load_from(&root)
    }

    /// Reads `<root>/Preferences/Engine/KairosSettings.toml`.
    ///
    /// The root is a parameter so a caller can read a project without changing
    /// the process-wide working directory — tests use it today, and a future
    /// project chooser (D9) can use it without reworking this type.
    pub fn load_from(root: &Path) -> Result<Self, LoadError> {
        let path = root.join(PATH_KAIROS_SETTINGS);
        let bytes = std::fs::read(&path).map_err(|source| LoadError::Read {
            path: path.clone(),
            root: root.to_path_buf(),
            source,
        })?;
        toml::from_slice(&bytes).map_err(|source| LoadError::Parse { path, source })
    }
}

/// Why [`EngineSettings::load`] failed.
///
/// The settings path is relative to the process working directory, so a
/// missing file only means something once the directory is named too: both are
/// kept and rendered by [`fmt::Display`].
pub enum LoadError {
    /// The process working directory could not be read at all.
    WorkingDirectory { source: io::Error },
    /// The settings file itself could not be read.
    Read {
        path: PathBuf,
        root: PathBuf,
        source: io::Error,
    },
    /// The settings file was read but is not valid TOML for [`EngineSettings`].
    Parse {
        path: PathBuf,
        source: toml::de::Error,
    },
}

impl fmt::Display for LoadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::WorkingDirectory { source } => {
                write!(f, "cannot read the process working directory: {source}")
            }
            // The usual case: the binary was started from a directory that is
            // not a project (a home directory, `target/debug`, a desktop
            // launcher). Say what is missing and how to start it correctly.
            Self::Read { path, root, source } if source.kind() == io::ErrorKind::NotFound => {
                write!(
                    f,
                    "no project settings at `{}`: `{}` is not a Kairos project root. \
                     The process working directory is the project root, so start the editor \
                     from a project directory (one that contains `Preferences/Engine/KairosSettings.toml`); \
                     for the engine checkout, `cargo run` from the repository root.",
                    path.display(),
                    root.display()
                )
            }
            Self::Read { path, source, .. } => {
                write!(
                    f,
                    "cannot read project settings `{}`: {source}",
                    path.display()
                )
            }
            Self::Parse { path, source } => {
                write!(
                    f,
                    "cannot parse project settings `{}`: {source}",
                    path.display()
                )
            }
        }
    }
}

impl fmt::Debug for LoadError {
    /// `main` returns `Result`, and `Termination` prints the error with
    /// `Debug`. The boot diagnostic has to read as the same sentence as
    /// [`fmt::Display`], not as a struct dump.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, f)
    }
}

impl Error for LoadError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::WorkingDirectory { source } | Self::Read { source, .. } => Some(source),
            Self::Parse { source, .. } => Some(source),
        }
    }
}

#[cfg(test)]
mod test {
    use super::*;
    use crate::graphics::texture::format::TextureCompressFeature;

    fn write_settings(root: &Path, body: &str) {
        let path = root.join(PATH_KAIROS_SETTINGS);
        std::fs::create_dir_all(path.parent().expect("a parent directory"))
            .expect("the settings directory");
        std::fs::write(path, body).expect("the settings file");
    }

    #[test]
    fn a_directory_that_is_not_a_project_fails_with_the_file_and_the_fix() {
        let root = tempfile::tempdir().expect("a temp dir");

        let error = EngineSettings::load_from(root.path()).expect_err("no settings file");

        let text = error.to_string();
        let expected_file = root.path().join(PATH_KAIROS_SETTINGS);
        let expected_root = root.path();
        assert!(
            text.contains(&expected_file.display().to_string()),
            "{text}"
        );
        assert!(
            text.contains(&expected_root.display().to_string()),
            "{text}"
        );
        assert!(text.contains("project root"), "{text}");
        assert!(text.contains("cargo run"), "{text}");
        // `main` prints the error with `Debug`; it must read as the same
        // sentence a caller would log with `Display`.
        assert_eq!(format!("{error:?}"), text);
    }

    #[test]
    fn a_project_directory_loads_its_settings() {
        let root = tempfile::tempdir().expect("a temp dir");
        write_settings(
            root.path(),
            "[texture_compression.features]\nBC = true\nETC2 = false\n",
        );

        let settings = EngineSettings::load_from(root.path()).expect("the settings file loads");

        assert!(
            settings
                .texture_compression
                .is_enabled(TextureCompressFeature::BC)
        );
        assert!(
            !settings
                .texture_compression
                .is_enabled(TextureCompressFeature::ETC2)
        );
    }

    #[test]
    fn malformed_settings_fail_with_the_file() {
        let root = tempfile::tempdir().expect("a temp dir");
        write_settings(root.path(), "[texture_compression.features\nBC = true\n");

        let error = EngineSettings::load_from(root.path()).expect_err("broken TOML");

        let text = error.to_string();
        assert!(text.contains("cannot parse project settings"), "{text}");
        assert!(
            text.contains(&root.path().join(PATH_KAIROS_SETTINGS).display().to_string()),
            "{text}"
        );
    }
}
