//! Shared staging and rollback for import, update and publish.
//!
//! Update rewrites project `.meta`/asset files; publish rewrites library files
//! and the checked-in index, then project provenance. Both must leave no mixed
//! state on failure. Every write goes through this journal: created files and
//! directories are removed on rollback, modified files get their original bytes
//! restored.

use std::fs;
use std::io::Write;
use std::path::{Component, Path, PathBuf};

use kairos_editor_asset_library::FileDigest;

/// A change to a reviewed project file calls for a fresh plan. An IO error
/// requires a diagnostic instead.
#[derive(Debug)]
pub(super) enum BatchError {
    Changed(PathBuf),
    Failed(String),
}

impl From<String> for BatchError {
    fn from(message: String) -> Self {
        Self::Failed(message)
    }
}

impl std::fmt::Display for BatchError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Changed(path) => write!(f, "{} changed after review", path.display()),
            Self::Failed(message) => f.write_str(message),
        }
    }
}

struct Staged {
    file: tempfile::TempPath,
    digest: FileDigest,
}

struct PendingWrite {
    target: PathBuf,
    expected: Option<FileDigest>,
    staged: Option<Staged>,
}

/// Stage the complete output outside the project catalog. Close the handles
/// while waiting for other downloads so large closures don't exhaust them.
pub(super) struct WriteBatch<'a> {
    root: &'a Path,
    directory: PathBuf,
    writes: Vec<PendingWrite>,
}

impl<'a> WriteBatch<'a> {
    pub(super) fn new(root: &'a Path) -> Result<Self, String> {
        let directory = root.join("Library/asset_libraries/staging");
        fs::create_dir_all(&directory)
            .map_err(|error| format!("cannot create {}: {error}", directory.display()))?;
        Ok(Self {
            root,
            directory,
            writes: Vec::new(),
        })
    }

    /// Stage on the target volume, outside the content directory. A library
    /// may be on a different filesystem from the current project.
    pub(super) fn library(root: &'a Path) -> Self {
        Self {
            root,
            directory: root.to_path_buf(),
            writes: Vec::new(),
        }
    }

    /// Protect a value that stays in place while its baseline advances.
    pub(super) fn watch(&mut self, target: PathBuf, expected: FileDigest) {
        self.writes.push(PendingWrite {
            target,
            expected: Some(expected),
            staged: None,
        });
    }

    /// None means the target must be absent, including at installation time.
    pub(super) fn stage(
        &mut self,
        target: PathBuf,
        expected: Option<FileDigest>,
        bytes: &[u8],
    ) -> Result<(), String> {
        let mut file = tempfile::NamedTempFile::new_in(&self.directory)
            .map_err(|error| format!("cannot stage {}: {error}", target.display()))?;
        file.write_all(bytes)
            .and_then(|_| file.as_file().sync_all())
            .map_err(|error| format!("cannot stage {}: {error}", target.display()))?;
        self.writes.push(PendingWrite {
            target,
            expected,
            staged: Some(Staged {
                file: file.into_temp_path(),
                digest: FileDigest::from_bytes(bytes),
            }),
        });
        Ok(())
    }

    pub(super) fn check(&self) -> Result<(), BatchError> {
        for write in &self.writes {
            write.check(self.root)?;
        }
        Ok(())
    }

    pub(super) fn commit(self) -> Result<(), BatchError> {
        WriteTransaction::run(|journal| self.install(journal))
    }

    /// A local publish installs library content, its regenerated index and
    /// project sidecars in successive batches under one rollback boundary.
    pub(super) fn install(self, journal: &mut WriteTransaction) -> Result<(), BatchError> {
        self.check()?;
        for write in self.writes {
            write.install(self.root, journal)?;
        }
        Ok(())
    }
}

impl PendingWrite {
    /// The original bytes used for rollback must themselves match the plan.
    fn check(&self, root: &Path) -> Result<Option<Vec<u8>>, BatchError> {
        let path = &self.target;
        ensure_no_symlink_ancestors(root, path)?;
        let metadata = match fs::symlink_metadata(path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return if self.expected.is_none() {
                    Ok(None)
                } else {
                    Err(BatchError::Changed(path.clone()))
                };
            }
            Err(error) => return Err(format!("cannot inspect {}: {error}", path.display()).into()),
        };
        if !metadata.is_file() || self.expected.is_none() {
            return Err(BatchError::Changed(path.clone()));
        }
        if self.staged.is_some() && metadata.permissions().readonly() {
            return Err(format!("{} is read-only", path.display()).into());
        }
        let original =
            fs::read(path).map_err(|error| format!("cannot read {}: {error}", path.display()))?;
        if Some(FileDigest::from_bytes(&original)) != self.expected {
            return Err(BatchError::Changed(path.clone()));
        }
        Ok(Some(original))
    }

    fn install(self, root: &Path, journal: &mut WriteTransaction) -> Result<(), BatchError> {
        let original = self.check(root)?;
        let Some(staged) = self.staged else {
            return Ok(());
        };
        let target = self.target;
        if let Some(original) = original {
            let permissions = fs::metadata(&target)
                .map_err(|error| format!("cannot inspect {}: {error}", target.display()))?
                .permissions();
            fs::set_permissions(&staged.file, permissions).map_err(|error| {
                format!(
                    "cannot preserve permissions of {}: {error}",
                    target.display()
                )
            })?;
            staged
                .file
                .persist(&target)
                .map_err(|error| format!("cannot replace {}: {error}", target.display()))?;
            journal.installed.push(Installed {
                path: target,
                original: Some(original),
                digest: staged.digest,
            });
        } else {
            journal.create_dirs_tracking(root, target.parent().unwrap_or(root))?;
            staged.file.persist_noclobber(&target).map_err(|error| {
                if error.error.kind() == std::io::ErrorKind::AlreadyExists {
                    BatchError::Changed(target.clone())
                } else {
                    BatchError::Failed(format!("cannot install {}: {error}", target.display()))
                }
            })?;
            journal.installed.push(Installed {
                path: target,
                original: None,
                digest: staged.digest,
            });
        }
        Ok(())
    }
}

struct Installed {
    path: PathBuf,
    original: Option<Vec<u8>>,
    digest: FileDigest,
}

impl Installed {
    fn restore(&self) -> Result<(), String> {
        let path = &self.path;
        let metadata = fs::symlink_metadata(path)
            .map_err(|error| format!("cannot inspect {}: {error}", path.display()))?;
        if !metadata.is_file()
            || fs::read(path)
                .map(|bytes| FileDigest::from_bytes(&bytes))
                .ok()
                != Some(self.digest)
        {
            return Err(format!(
                "{} changed again, preserving it during rollback",
                path.display()
            ));
        }
        let Some(original) = &self.original else {
            return fs::remove_file(path)
                .map_err(|error| format!("cannot remove {}: {error}", path.display()));
        };
        let restore = || -> std::io::Result<()> {
            let mut file = tempfile::NamedTempFile::new_in(
                path.parent().expect("installed file has a parent"),
            )?;
            file.write_all(original)?;
            file.as_file().set_permissions(metadata.permissions())?;
            file.persist(path)?;
            Ok(())
        };
        restore().map_err(|error| format!("cannot restore {}: {error}", path.display()))
    }
}

#[derive(Default)]
pub(super) struct WriteTransaction {
    installed: Vec<Installed>,
    created_dirs: Vec<PathBuf>,
}

impl WriteTransaction {
    pub(super) fn run<T>(
        apply: impl FnOnce(&mut Self) -> Result<T, BatchError>,
    ) -> Result<T, BatchError> {
        let mut journal = Self::default();
        match apply(&mut journal) {
            Ok(value) => Ok(value),
            Err(error) => match journal.rollback() {
                Ok(()) => Err(error),
                Err(rollback) => Err(BatchError::Failed(format!(
                    "{error}; rollback also failed: {rollback}"
                ))),
            },
        }
    }

    fn rollback(&mut self) -> Result<(), String> {
        let mut failures = Vec::new();
        for installed in self.installed.iter().rev() {
            if let Err(message) = installed.restore() {
                failures.push(message);
            }
        }
        for path in self.created_dirs.iter().rev() {
            if let Err(error) = fs::remove_dir(path)
                && error.kind() != std::io::ErrorKind::NotFound
            {
                failures.push(format!("cannot remove {}: {error}", path.display()));
            }
        }
        if failures.is_empty() {
            Ok(())
        } else {
            Err(failures.join("; "))
        }
    }

    fn create_dirs_tracking(&mut self, root: &Path, directory: &Path) -> Result<(), String> {
        let relative = directory.strip_prefix(root).map_err(|_| {
            format!(
                "target directory {} is outside its root {}",
                directory.display(),
                root.display()
            )
        })?;
        ensure_no_symlink_ancestors(root, &root.join(relative))?;
        let mut current = root.to_path_buf();
        for component in relative.components() {
            let Component::Normal(segment) = component else {
                return Err(format!(
                    "target directory {} is not a simple relative path",
                    directory.display()
                ));
            };
            current.push(segment);
            match fs::symlink_metadata(&current) {
                Ok(metadata) if metadata.file_type().is_symlink() => {
                    return Err(format!(
                        "target directory {} is a symbolic link; refusing to write through it",
                        current.display()
                    ));
                }
                Ok(metadata) if metadata.is_dir() => {}
                Ok(_) => {
                    return Err(format!(
                        "target parent {} is not a directory",
                        current.display()
                    ));
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    fs::create_dir(&current)
                        .map_err(|error| format!("cannot create {}: {error}", current.display()))?;
                    self.created_dirs.push(current.clone());
                }
                Err(error) => {
                    return Err(format!("cannot inspect {}: {error}", current.display()));
                }
            }
        }
        Ok(())
    }
}

fn ensure_no_symlink_ancestors(root: &Path, target: &Path) -> Result<(), String> {
    let relative = target
        .strip_prefix(root)
        .map_err(|_| format!("{} is outside {}", target.display(), root.display()))?;
    let mut current = root.to_path_buf();
    let components: Vec<_> = relative.components().collect();
    // Check every parent component, not the final file itself.
    for component in components.iter().take(components.len().saturating_sub(1)) {
        let Component::Normal(segment) = component else {
            return Err(format!(
                "{} is not a simple relative path",
                target.display()
            ));
        };
        current.push(segment);
        if let Ok(metadata) = fs::symlink_metadata(&current)
            && metadata.file_type().is_symlink()
        {
            return Err(format!(
                "target directory {} is a symbolic link; refusing to write through it",
                current.display()
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rollback_preserves_later_edits_and_still_restores_other_files() {
        let root = tempfile::tempdir().unwrap();
        let first = root.path().join("first");
        let other = root.path().join("other");
        let created = root.path().join("created");
        fs::write(&first, b"first").unwrap();
        fs::write(&other, b"other").unwrap();
        let mut journal = WriteTransaction::default();
        let mut batch = WriteBatch::new(root.path()).unwrap();
        batch
            .stage(
                first.clone(),
                Some(FileDigest::from_bytes(b"first")),
                b"replacement",
            )
            .unwrap();
        batch
            .stage(
                other.clone(),
                Some(FileDigest::from_bytes(b"other")),
                b"changed",
            )
            .unwrap();
        batch.stage(created.clone(), None, b"created").unwrap();
        for write in batch.writes {
            write.install(root.path(), &mut journal).unwrap();
        }
        fs::write(&first, b"external").unwrap();
        fs::write(&created, b"keep").unwrap();
        let result = journal.rollback();
        assert_eq!(fs::read(first).unwrap(), b"external");
        assert_eq!(fs::read(created).unwrap(), b"keep");
        assert_eq!(fs::read(other).unwrap(), b"other");
        assert!(
            result.is_err(),
            "the user must know that two files could not be rolled back"
        );
    }

    #[test]
    fn a_late_install_failure_restores_existing_files_and_removes_new_copies() {
        let project = tempfile::tempdir().unwrap();
        let root = project.path();
        let existing = root.join("original");
        let copy = root.join("copy/first");
        let last = root.join("last");
        fs::write(&existing, b"reviewed").unwrap();
        let mut batch = WriteBatch::new(root).unwrap();
        batch
            .stage(
                existing.clone(),
                Some(FileDigest::from_bytes(b"reviewed")),
                b"replacement",
            )
            .unwrap();
        batch.stage(copy.clone(), None, b"new").unwrap();
        batch.stage(last.clone(), None, b"last").unwrap();
        // Simulate an IO failure during installation after preflight succeeds.
        fs::remove_file(&batch.writes.last().unwrap().staged.as_ref().unwrap().file).unwrap();
        assert!(matches!(batch.commit(), Err(BatchError::Failed(_))));
        assert_eq!(fs::read(existing).unwrap(), b"reviewed");
        assert!(!copy.parent().unwrap().exists());
        assert!(!last.exists());
    }

    #[test]
    fn a_new_file_at_the_copy_destination_is_never_replaced() {
        let project = tempfile::tempdir().unwrap();
        let root = project.path();
        let copy = root.join("copy");
        let mut batch = WriteBatch::new(root).unwrap();
        batch.stage(copy.clone(), None, b"new").unwrap();
        fs::write(&copy, b"external edit").unwrap();
        assert!(matches!(batch.commit(), Err(BatchError::Changed(path)) if path == copy));
        assert_eq!(fs::read(copy).unwrap(), b"external edit");
    }
}
