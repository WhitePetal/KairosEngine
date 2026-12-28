//! The two binding files: shared declarations and machine-local declarations.
//!
//! A **LibraryBinding** only says "this project knows this library and may
//! browse/import from it". It copies no asset and creates no runtime
//! dependency. Shared bindings live in `kairos.libraries.toml` at the project
//! root and are committed; machine-local bindings live in
//! `Library/asset_libraries.toml` and may carry absolute paths. The same
//! `LibraryId` may appear only once across both files — a duplicate is an
//! error the manager shows, not something the loader silently resolves.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::manifest::LibraryId;

/// Shared binding declarations, committed at the project root.
pub const SHARED_BINDINGS_FILE: &str = "kairos.libraries.toml";

/// Machine-local bindings, below the disposable `Library/` directory.
pub const LOCAL_BINDINGS_FILE: &str = "Library/asset_libraries.toml";

/// Binding layout version this build reads and writes.
pub const BINDINGS_VERSION: u32 = 1;

/// Where a library lives. Nothing in this type is a credential: Git auth stays
/// with Git's own configuration.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum LibrarySource {
    /// A local directory. In the shared file a relative path is relative to the
    /// project root; a machine-local binding normally stores an absolute path.
    Local {
        /// The directory containing `kairos.library.toml`.
        path: PathBuf,
    },
    /// A Git repository. Reads use the pinned revision; a branch binding may
    /// also receive fast-forward publish commits.
    Git {
        /// Repository URL (or local clone path).
        url: String,
        /// Branch, tag or commit, or `None` for the remote default branch.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reference: Option<String>,
    },
}

/// One `(LibraryId, source)` declaration.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LibraryBinding {
    /// The library's stable identity from its manifest.
    pub id: LibraryId,
    /// Where the library currently lives.
    pub source: LibrarySource,
}

impl LibraryBinding {
    /// A binding to a local directory.
    pub fn local(id: LibraryId, path: impl Into<PathBuf>) -> Self {
        Self {
            id,
            source: LibrarySource::Local { path: path.into() },
        }
    }

    /// A binding to a Git repository, validating the URL and optional reference
    /// as they would be written into a shared binding file.
    pub fn git(
        id: LibraryId,
        url: impl Into<String>,
        reference: Option<String>,
    ) -> Result<Self, String> {
        let mut url = url.into();
        validate_git_url(&url)?;
        url = url.trim().to_owned();
        let reference = reference
            .map(|reference| reference.trim().to_owned())
            .filter(|reference| !reference.is_empty());
        if let Some(reference) = reference.as_deref() {
            validate_git_reference(reference)?;
        }
        Ok(Self {
            id,
            source: LibrarySource::Git { url, reference },
        })
    }
}

/// Checks a Git repository URL before it is written into a project binding.
///
/// Authentication belongs to Git's own configuration (credential helper, SSH
/// agent), never to a committed binding file. HTTP(S)/Git URL userinfo is
/// refused because it commonly carries a token or password. An `ssh://` URL may
/// name its SSH user (`ssh://git@host/...`), but still rejects a password in
/// the authority. SCP-like addresses (`git@host:owner/repo.git`), local paths
/// and `file://` URLs stay valid.
pub fn validate_git_url(url: &str) -> Result<(), String> {
    let url = url.trim();
    if url.is_empty() {
        return Err(String::from("Git repository URL cannot be empty"));
    }
    if url.chars().any(char::is_control) {
        return Err(String::from(
            "Git repository URL cannot contain control characters or newlines",
        ));
    }
    if url.starts_with('-') {
        return Err(String::from("Git repository URL cannot start with '-'"));
    }
    if let Some((scheme, after_scheme)) = url.split_once("://") {
        let authority_end = after_scheme
            .find(|character| matches!(character, '/' | '?' | '#'))
            .unwrap_or(after_scheme.len());
        let authority = &after_scheme[..authority_end];
        let ssh_user_only = scheme.eq_ignore_ascii_case("ssh")
            && authority
                .rsplit_once('@')
                .is_some_and(|(userinfo, _)| !userinfo.contains(':'));
        if authority.contains('@') && !ssh_user_only {
            return Err(String::from(
                "Git repository URL must not include credentials in its authority; \
                 Git handles authentication",
            ));
        }
    }
    Ok(())
}

/// Checks an optional Git branch, tag or commit reference.
///
/// This is the common subset of `git check-ref-format` plus raw commit ids:
/// an empty string is allowed here because callers treat it as "remote default
/// branch", while a non-empty reference must not look like an option or contain
/// revision syntax that changes what is fetched.
pub fn validate_git_reference(reference: &str) -> Result<(), String> {
    let reference = reference.trim();
    if reference.is_empty() {
        return Ok(());
    }
    if reference.chars().any(char::is_control) {
        return Err(String::from(
            "Git reference cannot contain control characters or newlines",
        ));
    }
    if reference.chars().any(char::is_whitespace) {
        return Err(String::from("Git reference cannot contain whitespace"));
    }
    if reference == "@" {
        return Err(String::from("Git reference cannot be '@'"));
    }
    if reference.starts_with(['-', '+', '/']) || reference.ends_with(['-', '+', '/', '.']) {
        return Err(String::from(
            "Git reference cannot start with '-', '+', '/' or end with '-', '+', '/', '.'",
        ));
    }
    if reference.ends_with(".lock") {
        return Err(String::from("Git reference cannot end with '.lock'"));
    }
    if reference.contains("..")
        || reference.contains("@{")
        || reference.contains("//")
        || reference
            .chars()
            .any(|character| matches!(character, '~' | '^' | ':' | '?' | '*' | '[' | '\\'))
    {
        return Err(String::from(
            "Git reference contains invalid revision or ref syntax",
        ));
    }
    if reference
        .split('/')
        .any(|component| component.is_empty() || component.starts_with('.'))
    {
        return Err(String::from(
            "Git reference path components cannot be empty or start with '.'",
        ));
    }
    Ok(())
}

/// Which binding file a declaration came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum BindingScope {
    /// `kairos.libraries.toml` (committed, team-visible).
    Shared,
    /// `Library/asset_libraries.toml` (machine-local, disposable).
    Local,
}

impl BindingScope {
    /// The relative path of the file this scope is stored in.
    pub const fn file(self) -> &'static str {
        match self {
            Self::Shared => SHARED_BINDINGS_FILE,
            Self::Local => LOCAL_BINDINGS_FILE,
        }
    }
}

/// The TOML document both binding files share.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BindingsFile {
    /// Layout version.
    pub version: u32,
    /// The declarations, in file order.
    #[serde(default)]
    pub libraries: Vec<LibraryBinding>,
}

impl Default for BindingsFile {
    fn default() -> Self {
        Self {
            version: BINDINGS_VERSION,
            libraries: Vec::new(),
        }
    }
}

impl BindingsFile {
    /// Parses a binding file and checks its version and unique ids.
    pub fn parse(text: &str) -> Result<Self, BindingsError> {
        let file: Self =
            toml::from_str(text).map_err(|error| BindingsError::Parse(error.to_string()))?;
        file.validate()?;
        Ok(file)
    }

    /// Checks the version and that no id is declared twice in this file.
    pub fn validate(&self) -> Result<(), BindingsError> {
        if self.version != BINDINGS_VERSION {
            return Err(BindingsError::UnsupportedVersion {
                found: self.version,
                expected: BINDINGS_VERSION,
            });
        }
        for (index, binding) in self.libraries.iter().enumerate() {
            if self.libraries[..index]
                .iter()
                .any(|earlier| earlier.id == binding.id)
            {
                return Err(BindingsError::DuplicateId(binding.id));
            }
        }
        Ok(())
    }

    /// Serialises the file to TOML with a trailing newline.
    pub fn to_toml(&self) -> String {
        let mut text =
            toml::to_string_pretty(self).expect("a binding file is serialisable as TOML");
        if !text.ends_with('\n') {
            text.push('\n');
        }
        text
    }

    /// Inserts or replaces a declaration (same id). Used by Add/Relink.
    pub fn upsert(&mut self, binding: LibraryBinding) {
        match self
            .libraries
            .iter_mut()
            .find(|existing| existing.id == binding.id)
        {
            Some(existing) => *existing = binding,
            None => self.libraries.push(binding),
        }
    }

    /// Removes a declaration by id; returns whether one was present.
    pub fn remove(&mut self, id: LibraryId) -> bool {
        let before = self.libraries.len();
        self.libraries.retain(|binding| binding.id != id);
        self.libraries.len() != before
    }
}

/// A binding file could not be read.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum BindingsError {
    /// TOML syntax or schema error.
    #[error("invalid bindings file: {0}")]
    Parse(String),
    /// Written by another bindings layout version.
    #[error("bindings file version {found} is unsupported (expected {expected})")]
    UnsupportedVersion {
        /// Version found.
        found: u32,
        /// Version this build reads.
        expected: u32,
    },
    /// The same LibraryId is declared twice.
    #[error("library {0} is declared more than once")]
    DuplicateId(LibraryId),
}

/// The declarations found in both files, or the reason they cannot be merged.
///
/// A `LibraryId` declared in both the shared and the local file is an error
/// (the user has to pick one) — it is never overwritten "by order". Kept as
/// data so core/app state can show the message without doing IO again.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MergedBindings {
    /// Valid, unique declarations in (shared then local) order.
    pub bindings: Vec<(BindingScope, LibraryBinding)>,
    /// Declarations excluded because the id is duplicated across files.
    pub conflicts: Vec<BindingConflict>,
}

/// One library id declared in both binding files.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BindingConflict {
    /// The duplicated id.
    pub id: LibraryId,
    /// The scopes that claim it.
    pub scopes: Vec<BindingScope>,
}

/// Merges two binding files without silently choosing between duplicate ids.
pub fn merge_bindings(shared: &BindingsFile, local: &BindingsFile) -> MergedBindings {
    let mut merged = MergedBindings::default();
    let all = [
        (BindingScope::Shared, shared.libraries.as_slice()),
        (BindingScope::Local, local.libraries.as_slice()),
    ];
    for (scope, libraries) in all {
        for binding in libraries {
            let occurrences = all
                .iter()
                .flat_map(|(occurrence_scope, items)| {
                    items
                        .iter()
                        .filter(move |item| item.id == binding.id)
                        .map(move |_| *occurrence_scope)
                })
                .collect::<Vec<_>>();
            if occurrences.len() > 1 {
                // Both views become invalid: neither file wins by order.
                if !merged
                    .conflicts
                    .iter()
                    .any(|conflict| conflict.id == binding.id)
                {
                    merged.conflicts.push(BindingConflict {
                        id: binding.id,
                        scopes: occurrences,
                    });
                }
            } else {
                merged.bindings.push((scope, binding.clone()));
            }
        }
    }
    merged
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(n: u128) -> LibraryId {
        LibraryId::from_uuid(uuid::Uuid::from_u128(n))
    }

    #[test]
    fn binding_file_round_trips_the_design_shape() {
        let file = BindingsFile {
            version: BINDINGS_VERSION,
            libraries: vec![LibraryBinding {
                id: id(1),
                source: LibrarySource::Git {
                    url: "https://example.com/art/harbor-kit.git".to_owned(),
                    reference: Some("main".to_owned()),
                },
            }],
        };
        let text = file.to_toml();
        // A table (`[libraries.source]`) and the design's inline example are
        // the same TOML data; the serializer picks the table form.
        assert!(text.contains("[libraries.source]"), "{text}");
        assert!(text.contains("type = \"git\""), "{text}");
        assert_eq!(BindingsFile::parse(&text).unwrap(), file);
    }

    #[test]
    fn local_binding_round_trips_and_upserts_by_id() {
        let mut file = BindingsFile::default();
        file.upsert(LibraryBinding::local(id(1), "/tmp/harbor-kit"));
        file.upsert(LibraryBinding::local(id(1), "/tmp/moved"));
        assert_eq!(file.libraries.len(), 1);
        assert_eq!(
            file.libraries[0].source,
            LibrarySource::Local {
                path: PathBuf::from("/tmp/moved")
            }
        );
        let text = file.to_toml();
        let parsed = BindingsFile::parse(&text).unwrap();
        assert_eq!(parsed, file);
        assert!(file.remove(id(1)));
        assert!(!file.remove(id(1)));
    }

    #[test]
    fn duplicate_id_inside_one_file_is_an_error() {
        let text = format!(
            "version = 1\n[[libraries]]\nid = \"{}\"\nsource = {{ type = \"local\", path = \"a\" }}\n[[libraries]]\nid = \"{}\"\nsource = {{ type = \"local\", path = \"b\" }}\n",
            id(1),
            id(1)
        );
        assert_eq!(
            BindingsFile::parse(&text),
            Err(BindingsError::DuplicateId(id(1)))
        );
    }

    #[test]
    fn merge_rejects_cross_file_duplicates_instead_of_picking_a_winner() {
        let shared = BindingsFile {
            version: BINDINGS_VERSION,
            libraries: vec![LibraryBinding::local(id(1), "libs/a")],
        };
        let mut local = BindingsFile::default();
        local.upsert(LibraryBinding::local(id(1), "/abs/a"));
        local.upsert(LibraryBinding::local(id(2), "/abs/b"));
        let merged = merge_bindings(&shared, &local);
        assert_eq!(merged.conflicts.len(), 1);
        assert_eq!(merged.conflicts[0].id, id(1));
        assert_eq!(merged.bindings.len(), 1);
        assert_eq!(merged.bindings[0].0, BindingScope::Local);
        assert_eq!(merged.bindings[0].1.id, id(2));
    }

    #[test]
    fn git_url_validation_accepts_remote_forms_but_refuses_credentials_and_options() {
        for valid in [
            "https://github.com/WhitePetal/Kairos-Harbor-Kit.git",
            "ssh://git.example.com/art/harbor-kit.git",
            "ssh://git@github.com/WhitePetal/Kairos-Harbor-Kit.git",
            "file:///tmp/harbor-kit",
            "git@github.com:WhitePetal/Kairos-Harbor-Kit.git",
            "/tmp/harbor-kit",
            r"C:\Libraries\Harbor Kit",
            "  https://example.com/art/kit.git  ",
        ] {
            assert_eq!(validate_git_url(valid), Ok(()), "{valid:?}");
        }
        for invalid in [
            "",
            "   ",
            "--upload-pack=evil",
            "https://user:secret@example.com/art/kit.git",
            "https://token@example.com/art/kit.git",
            "ssh://git:secret@example.com/art/kit.git",
            "https://example.com/art/kit.git\n--upload-pack=evil",
            "https://example.com/art/\tkit.git",
        ] {
            let error = validate_git_url(invalid).expect_err("must be refused");
            assert!(!error.is_empty(), "{invalid:?}");
        }
    }

    #[test]
    fn git_reference_validation_accepts_branches_tags_and_commit_ids() {
        for valid in [
            "",
            "   ",
            "main",
            "v1",
            "release/1.0",
            "feature/remote-libraries",
            "0123456789abcdef0123456789abcdef01234567",
            "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
        ] {
            assert_eq!(validate_git_reference(valid), Ok(()), "{valid:?}");
        }
        for invalid in [
            "--upload-pack=evil",
            "-main",
            "+main",
            "/main",
            "main/",
            "main-",
            "main+",
            "main.",
            "release//1.0",
            "release/./1.0",
            ".hidden",
            "has space",
            "has\ttab",
            "has\nnewline",
            "@",
            "main..next",
            "main@{1}",
            "bad~ref",
            "bad^ref",
            "bad:ref",
            "bad?ref",
            "bad*ref",
            "bad[ref",
            r"bad\ref",
            "main.lock",
        ] {
            let error = validate_git_reference(invalid).expect_err("must be refused");
            assert!(!error.is_empty(), "{invalid:?}");
        }
    }

    #[test]
    fn git_binding_constructor_trims_and_normalises_the_optional_reference() {
        let binding = LibraryBinding::git(
            id(1),
            "  https://github.com/WhitePetal/Kairos-Harbor-Kit.git  ",
            Some("  main  ".into()),
        )
        .expect("valid Git binding");
        assert_eq!(
            binding.source,
            LibrarySource::Git {
                url: "https://github.com/WhitePetal/Kairos-Harbor-Kit.git".into(),
                reference: Some("main".into()),
            }
        );

        let default_reference = LibraryBinding::git(
            id(2),
            "git@github.com:WhitePetal/Kairo-Harbor-Kit.git",
            Some("  ".into()),
        )
        .expect("empty reference means the remote default branch");
        assert!(matches!(
            default_reference.source,
            LibrarySource::Git {
                reference: None,
                ..
            }
        ));
        assert!(LibraryBinding::git(id(3), " ", None).is_err());
        assert!(
            LibraryBinding::git(
                id(4),
                "https://example.com/kit.git",
                Some("bad..ref".into())
            )
            .is_err()
        );
    }
}
