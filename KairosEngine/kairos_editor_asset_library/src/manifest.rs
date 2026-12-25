//! The library manifest and the paths it introduces.
//!
//! `kairos.library.toml` holds only library-level identity and display text.
//! Asset identity, paths, digests, dependency edges and source families live in
//! the generated `kairos.library.index` (see [`crate::index`]).

use std::fmt;
use std::path::Path;
use std::str::FromStr;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// The manifest file at the root of every Asset Library.
pub const LIBRARY_MANIFEST_FILE: &str = "kairos.library.toml";

/// The generated metadata index file at the root of an Asset Library.
pub const LIBRARY_INDEX_FILE: &str = "kairos.library.index";

/// The manifest layout version this build reads and writes.
pub const LIBRARY_MANIFEST_VERSION: u32 = 1;

/// The stable identity of an Asset Library.
///
/// It is chosen once when the library is created and never changes when the
/// library moves or is cloned. It is the library's identity, not the identity
/// of any asset in it: every asset keeps its own [`kairos_asset::import::AssetGuid`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct LibraryId(Uuid);

impl LibraryId {
    /// Makes a fresh library identity.
    pub fn new() -> Self {
        Self(Uuid::new_v4())
    }

    /// Wraps an existing UUID.
    pub const fn from_uuid(uuid: Uuid) -> Self {
        Self(uuid)
    }

    /// The wrapped UUID.
    pub const fn as_uuid(&self) -> &Uuid {
        &self.0
    }
}

impl Default for LibraryId {
    fn default() -> Self {
        Self::new()
    }
}

impl fmt::Display for LibraryId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

impl FromStr for LibraryId {
    type Err = uuid::Error;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        Uuid::parse_str(text).map(Self)
    }
}

/// A slash-separated path relative to a library-owned base directory.
///
/// The index format is portable text: `/` is the only separator, the path is
/// never absolute, and `.`/`..`/empty segments are rejected. The type is the
/// narrow waist that keeps a library's index from naming a file outside its
/// content root. In a manifest, `icon` uses the library root as its base.
/// Filesystem lookup still has to reject symlink escapes — a
/// lexical path cannot know what a link points at.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(transparent)]
pub struct LibraryPath(String);

impl LibraryPath {
    /// Validates and wraps an index-format relative path.
    pub fn parse(text: &str) -> Result<Self, LibraryPathError> {
        if text.is_empty() {
            return Err(LibraryPathError::Empty);
        }
        if text.contains('\\') {
            return Err(LibraryPathError::Backslash);
        }
        if text.contains('\0') {
            return Err(LibraryPathError::Nul);
        }
        if text.starts_with('/') {
            return Err(LibraryPathError::Absolute);
        }
        for segment in text.split('/') {
            if segment.is_empty() {
                return Err(LibraryPathError::EmptySegment);
            }
            if segment == "." || segment == ".." {
                return Err(LibraryPathError::Traversal);
            }
        }
        Ok(Self(text.to_owned()))
    }

    /// The validated path text.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The path as an OS path relative to the content root.
    pub fn as_path(&self) -> &Path {
        Path::new(&self.0)
    }

    /// Appends one validated relative path. Used by the scanner for `.meta`
    /// companions (`path` plus `.meta`) without ever re-parsing user text.
    pub fn with_suffix(&self, suffix: &str) -> Self {
        debug_assert!(!suffix.contains('/') && suffix != ".." && suffix != ".");
        Self(format!("{}{suffix}", self.0))
    }
}

impl fmt::Display for LibraryPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl FromStr for LibraryPath {
    type Err = LibraryPathError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        Self::parse(text)
    }
}

impl<'de> Deserialize<'de> for LibraryPath {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        Self::parse(&text).map_err(serde::de::Error::custom)
    }
}

/// Why a string is not a library-relative path.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LibraryPathError {
    /// The empty string.
    Empty,
    /// A backslash was used as a separator (Windows is not the index format).
    Backslash,
    /// The string contains a NUL byte.
    Nul,
    /// An absolute path was supplied.
    Absolute,
    /// Two separators met.
    EmptySegment,
    /// A `.` or `..` segment was supplied.
    Traversal,
}

impl fmt::Display for LibraryPathError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Empty => "a library path is empty",
            Self::Backslash => "a library path must use `/` as its separator",
            Self::Nul => "a library path contains a NUL byte",
            Self::Absolute => "a library path must be relative to the content root",
            Self::EmptySegment => "a library path has an empty segment",
            Self::Traversal => "a library path contains `.` or `..`",
        })
    }
}

impl std::error::Error for LibraryPathError {}

/// `kairos.library.toml`: identity and display text for one Asset Library.
///
/// It deliberately does not contain asset records, paths of assets, digests or
/// dependency edges. Those are generated into `kairos.library.index`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LibraryManifest {
    /// Manifest layout version. Only [`LIBRARY_MANIFEST_VERSION`] is read.
    pub format_version: u32,
    /// The library's stable identity (never derived from its path or name).
    pub id: LibraryId,
    /// Human-readable display name.
    pub name: String,
    /// Optional display icon, relative to the library root (for example
    /// `icon.png`). The editor shows it in the library list and detail pane;
    /// when it is absent or unreadable the engine icon is used.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<LibraryPath>,
    /// Optional one-line description.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Content root relative to the library root. Asset records below this
    /// directory are the library's contents.
    pub content_root: LibraryPath,
    /// Optional display-only authors.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub authors: Vec<String>,
    /// Optional display-only license text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub license: Option<String>,
}

impl LibraryManifest {
    /// Parses and validates a manifest from TOML text.
    pub fn parse(text: &str) -> Result<Self, ManifestError> {
        let manifest: Self =
            toml::from_str(text).map_err(|error| ManifestError::Parse(error.to_string()))?;
        manifest.validate()?;
        Ok(manifest)
    }

    /// Serializes the manifest to TOML text.
    pub fn to_toml(&self) -> String {
        toml::to_string_pretty(self).expect("a library manifest serializes as TOML")
    }

    /// Checks the manifest-level invariants.
    pub fn validate(&self) -> Result<(), ManifestError> {
        if self.format_version != LIBRARY_MANIFEST_VERSION {
            return Err(ManifestError::UnsupportedVersion {
                found: self.format_version,
                expected: LIBRARY_MANIFEST_VERSION,
            });
        }
        if self.name.trim().is_empty() {
            return Err(ManifestError::EmptyName);
        }
        Ok(())
    }
}

/// A manifest could not be read as a v1 library manifest.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ManifestError {
    /// TOML syntax or schema mismatch.
    #[error("invalid library manifest: {0}")]
    Parse(String),
    /// The manifest was written by a different layout version.
    #[error("library manifest format_version {found} is unsupported (expected {expected})")]
    UnsupportedVersion {
        /// Version found in the file.
        found: u32,
        /// Version this build reads.
        expected: u32,
    },
    /// The display name is empty or whitespace-only.
    #[error("library manifest has an empty name")]
    EmptyName,
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"
format_version = 1
id = "7f4e0a4e-0e23-4a8e-9d6d-3a6c1f5b8c21"
name = "Harbor Kit"
icon = "icon.png"
description = "Docks, crates and lanterns."
content_root = "assets"
"#;

    #[test]
    fn manifest_round_trips_and_validates() {
        let manifest = LibraryManifest::parse(SAMPLE).expect("sample manifest");
        assert_eq!(manifest.name, "Harbor Kit");
        assert_eq!(manifest.icon.as_ref().unwrap().as_str(), "icon.png");
        assert_eq!(
            manifest.id.to_string(),
            "7f4e0a4e-0e23-4a8e-9d6d-3a6c1f5b8c21"
        );
        assert_eq!(manifest.content_root.as_str(), "assets");
        assert!(manifest.authors.is_empty() && manifest.license.is_none());

        let again = LibraryManifest::parse(&manifest.to_toml()).expect("round trip");
        assert_eq!(manifest, again);
    }

    #[test]
    fn manifest_version_and_name_are_checked() {
        let old = SAMPLE.replace("format_version = 1", "format_version = 2");
        assert!(matches!(
            LibraryManifest::parse(&old),
            Err(ManifestError::UnsupportedVersion { found: 2, .. })
        ));
        let unnamed = SAMPLE.replace("name = \"Harbor Kit\"", "name = \"  \"");
        assert_eq!(
            LibraryManifest::parse(&unnamed),
            Err(ManifestError::EmptyName)
        );
    }

    #[test]
    fn content_root_must_be_relative_and_escape_free() {
        for bad in [
            "",
            "/assets",
            "assets/../mine",
            "assets\\materials",
            ".",
            "..",
        ] {
            let text = SAMPLE.replace(
                "content_root = \"assets\"",
                &format!("content_root = \"{bad}\""),
            );
            assert!(
                LibraryManifest::parse(&text).is_err(),
                "{bad:?} must be rejected"
            );
        }
    }

    #[test]
    fn icon_is_optional_but_must_be_a_library_root_relative_path() {
        let without = SAMPLE.replace("icon = \"icon.png\"\n", "");
        assert_eq!(
            LibraryManifest::parse(&without)
                .expect("icon is optional")
                .icon,
            None
        );
        for bad in ["", "/icon.png", "../icon.png", "icons\\icon.png"] {
            let text = SAMPLE.replace("icon = \"icon.png\"", &format!("icon = \"{bad}\""));
            assert!(
                LibraryManifest::parse(&text).is_err(),
                "{bad:?} must be rejected"
            );
        }
    }

    #[test]
    fn unknown_manifest_fields_are_rejected() {
        let text = SAMPLE.replace(
            "content_root = \"assets\"",
            "content_root = \"assets\"\nwrong = 1",
        );
        assert!(matches!(
            LibraryManifest::parse(&text),
            Err(ManifestError::Parse(_))
        ));
    }

    #[test]
    fn library_path_accepts_nested_names_and_rejects_traversal() {
        let ok = LibraryPath::parse("models/glb/lantern.glb").unwrap();
        assert_eq!(ok.as_str(), "models/glb/lantern.glb");
        assert_eq!(
            ok.with_suffix(".meta").as_str(),
            "models/glb/lantern.glb.meta"
        );
        for bad in ["", "/a", "a//b", "a/./b", "a/../b", "a\\b", "a\0b", ".."] {
            assert!(LibraryPath::parse(bad).is_err(), "{bad:?}");
        }
    }
}
