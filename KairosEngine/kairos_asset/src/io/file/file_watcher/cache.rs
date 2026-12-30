//! Rename pairing on macOS and Windows needs stable IDs for source files.
//! The default FileIdMap walks *every* descendant synchronously at watch()
//! and on directory events, including the full Cargo build tree. Keep event
//! delivery independent of which paths are worth tracking for rename pairs.

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

use kairos_editor_paths::{LIBRARY_DIR, TARGET_DIR};
use notify_debouncer_full::{
    FileIdCache,
    file_id::{FileId, get_file_id},
    notify::RecursiveMode,
};

pub(crate) struct AssetFileIds {
    root: PathBuf,
    ids: BTreeMap<PathBuf, FileId>,
}

impl AssetFileIds {
    pub(super) fn new(root: &Path) -> Self {
        Self {
            root: root.to_owned(),
            ids: BTreeMap::new(),
        }
    }

    fn tracks(&self, path: &Path) -> bool {
        let Ok(relative) = path.strip_prefix(&self.root) else {
            return false;
        };
        !relative.starts_with(LIBRARY_DIR)
            && !relative
                .iter()
                .any(|part| part == TARGET_DIR || part.to_string_lossy().starts_with('.'))
    }
}

impl FileIdCache for AssetFileIds {
    fn cached_file_id(&self, path: &Path) -> Option<impl AsRef<FileId>> {
        self.ids.get(path)
    }

    fn add_path(&mut self, path: &Path, mode: RecursiveMode) {
        if !self.tracks(path) {
            return;
        }
        let mut pending = vec![path.to_owned()];
        while let Some(current) = pending.pop() {
            if let Ok(id) = get_file_id(&current) {
                self.ids.insert(current.clone(), id);
            }
            if (mode == RecursiveMode::Recursive || current == path)
                && current.symlink_metadata().is_ok_and(|meta| meta.is_dir())
                && let Ok(entries) = current.read_dir()
            {
                pending.extend(
                    entries
                        .flatten()
                        .map(|entry| entry.path())
                        .filter(|path| self.tracks(path)),
                );
            }
        }
    }

    fn remove_path(&mut self, path: &Path) {
        // Component-wise ordering puts all descendants directly after a path.
        while let Some((key, _)) = self
            .ids
            .range::<Path, _>((std::ops::Bound::Included(path), std::ops::Bound::Unbounded))
            .next()
        {
            if !key.starts_with(path) {
                break;
            }
            let key = key.clone();
            self.ids.remove(&key);
        }
    }
}
