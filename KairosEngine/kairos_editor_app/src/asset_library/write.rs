//! A small rollback journal for update/publish writes.
//!
//! Update rewrites project `.meta`/asset files; publish rewrites library files
//! and the checked-in index, then project provenance. Both must leave no mixed
//! state on failure. Every write goes through this journal: created files and
//! directories are removed on rollback, modified files get their original bytes
//! restored.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Component, Path, PathBuf};

#[derive(Default)]
pub(crate) struct WriteTransaction {
    created_files: Vec<PathBuf>,
    created_dirs: Vec<PathBuf>,
    modified_files: Vec<(PathBuf, Vec<u8>)>,
}

impl WriteTransaction {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Creates `target` (which must not exist) and its missing parent
    /// directories below `root`, tracking everything for rollback.
    pub(crate) fn write_new(
        &mut self,
        root: &Path,
        target: &Path,
        bytes: &[u8],
    ) -> Result<(), String> {
        self.create_dirs_tracking(root, target.parent().unwrap_or(root))?;
        ensure_not_symlink(target, "write target")?;
        if fs::symlink_metadata(target).is_ok() {
            return Err(format!(
                "{} appeared after the plan was reviewed; nothing was overwritten",
                target.display()
            ));
        }
        let mut output = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(target)
            .map_err(|error| format!("cannot create {}: {error}", target.display()))?;
        self.created_files.push(target.to_path_buf());
        output
            .write_all(bytes)
            .map_err(|error| format!("cannot write {}: {error}", target.display()))
    }

    /// Overwrites an existing regular file, or creates it when absent, keeping
    /// the original bytes for rollback.
    pub(crate) fn write_or_replace(
        &mut self,
        root: &Path,
        target: &Path,
        bytes: &[u8],
    ) -> Result<(), String> {
        ensure_no_symlink_ancestors(root, target)?;
        match fs::symlink_metadata(target) {
            Ok(metadata) => {
                if metadata.file_type().is_symlink() {
                    return Err(format!(
                        "{} is a symbolic link; refusing to rewrite it",
                        target.display()
                    ));
                }
                if metadata.is_dir() {
                    return Err(format!(
                        "{} is a directory, not a file that can be rewritten",
                        target.display()
                    ));
                }
                let original = fs::read(target)
                    .map_err(|error| format!("cannot read {}: {error}", target.display()))?;
                if original == bytes {
                    return Ok(());
                }
                self.modified_files.push((target.to_path_buf(), original));
                fs::write(target, bytes)
                    .map_err(|error| format!("cannot write {}: {error}", target.display()))
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                self.write_new(root, target, bytes)
            }
            Err(error) => Err(format!("cannot inspect {}: {error}", target.display())),
        }
    }

    /// Replaces an existing regular file only. Used where the plan requires an
    /// existing project record.
    pub(crate) fn replace_existing(&mut self, target: &Path, bytes: &[u8]) -> Result<(), String> {
        ensure_not_symlink(target, "rewrite target")?;
        let metadata = fs::symlink_metadata(target)
            .map_err(|error| format!("cannot inspect {}: {error}", target.display()))?;
        if metadata.file_type().is_symlink() || !metadata.is_file() {
            return Err(format!(
                "{} is not a regular file that can be rewritten",
                target.display()
            ));
        }
        let original = fs::read(target)
            .map_err(|error| format!("cannot read {}: {error}", target.display()))?;
        if original == bytes {
            return Ok(());
        }
        self.modified_files.push((target.to_path_buf(), original));
        fs::write(target, bytes)
            .map_err(|error| format!("cannot write {}: {error}", target.display()))
    }

    /// Restores every modified file and removes files/directories this journal
    /// created. New files may have been overwritten by a later journal entry in
    /// the same transaction; rollback runs in reverse write order.
    pub(crate) fn rollback(&mut self) -> Result<(), String> {
        let mut failures = Vec::new();
        for (path, original) in self.modified_files.iter().rev() {
            if let Err(error) = fs::write(path, original) {
                failures.push(format!("cannot restore {}: {error}", path.display()));
            }
        }
        for path in self.created_files.iter().rev() {
            if let Err(error) = fs::remove_file(path)
                && error.kind() != std::io::ErrorKind::NotFound
            {
                failures.push(format!("cannot remove {}: {error}", path.display()));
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

    pub(crate) fn create_dirs_tracking(
        &mut self,
        root: &Path,
        directory: &Path,
    ) -> Result<(), String> {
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

fn ensure_not_symlink(target: &Path, what: &str) -> Result<(), String> {
    if let Ok(metadata) = fs::symlink_metadata(target)
        && metadata.file_type().is_symlink()
    {
        return Err(format!(
            "{what} {} is a symbolic link; refusing to write through it",
            target.display()
        ));
    }
    Ok(())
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
