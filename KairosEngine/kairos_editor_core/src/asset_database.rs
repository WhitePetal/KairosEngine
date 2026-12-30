//! Editor-side queries and command state, scoped to one open project.
//! The runtime catalog and the library acceptance policy have separate lifetimes.
pub(crate) mod operations;
mod origins;
mod records;
mod refresh;
pub(crate) mod tags;

use crate::project::{CreateKind, FileTags, FsOutcome, TagPath};
use crate::project::{FileTypeRegistry, FsOpId, ProjectError, ProjectTree, RelPath, TagState};
use std::path::Path;

pub use records::{AssetIdentity, FileFacts, Records};

/// A single sidecar read feeds all indices. Tags are interned by TagIndex
/// and need no second persistent copy on the file record.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct RecordUpdate {
    pub facts: FileFacts,
    pub tags: Vec<TagPath>,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordRead {
    pub path: RelPath,
    pub inspect_sidecar: bool,
}

pub type TagTargets = std::collections::BTreeMap<RelPath, Option<AssetIdentity>>;

pub type Updates = Vec<(RelPath, RecordUpdate)>;
/// A confirmed project deletion must still address the same entry at execution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeleteTarget {
    Folder(RelPath),
    File(RelPath, Option<AssetIdentity>),
}

/// Shared commands and worker replies. No panel owns an asset mutation.
#[derive(Debug, Clone, PartialEq)]
pub enum AssetAction {
    /// Paths in the watcher batch immediately preceding a scan.
    RecordsChanged(Vec<RelPath>),
    RecordsLoaded {
        generation: u64,
        result: Result<Updates, String>,
    },
    /// Add one Tag to, or remove it from, every listed file. The reducer checks
    /// the paths against the current tree, then asks the host to edit their
    /// `.meta` sidecars; completion is [`Self::TagWriteCompleted`].
    SetTagRequested {
        paths: Vec<RelPath>,
        tag: TagPath,
        attach: bool,
    },
    /// A tag write finished. `updates` lists the files whose sidecars were
    /// changed (including unchanged-but-read files); a partial failure keeps
    /// those updates and reports the error separately.
    TagWriteCompleted {
        generation: u64,
        updates: Vec<FileTags>,
        error: Option<String>,
    },
    // --- File operations: request -> effect -> completion (M3) ---
    /// Create one entry below `parent` (M3). `name` is the user's text without
    /// the template's extension; the reducer validates, appends the extension,
    /// and answers with [`crate::ProjectEffect::Fs`]. A request that fails validation
    /// answers with a visible project error and no host work.
    CreateRequested {
        parent: RelPath,
        name: String,
        kind: CreateKind,
    },
    /// Rename one entry in place (M3). Only the name changes: moving is
    /// [`Self::MoveRequested`].
    RenameRequested { path: RelPath, name: String },
    /// Move entries below another directory (M3). The reducer de-duplicates the
    /// selection, rejects moving a folder into its own subtree, and leaves a
    /// same-name target to normal validation: nothing moves.
    MoveRequested {
        paths: Vec<RelPath>,
        target: RelPath,
    },
    /// Move entries to the recycle bin (M3, D5).
    ///
    /// The panel asks for this only after its confirmation dialog said yes (the
    /// dialog is panel state, T7). The reducer repeats the entry checks every
    /// mutation runs — de-duplicating a selection that names a folder and
    /// something inside it, dropping paths the tree no longer has — and never
    /// asks the host to delete the root, which is the project itself.
    DeleteRequested { paths: Vec<RelPath> },
    /// A file operation finished. The outcome says what changed, so the reducer
    /// can reveal the result and rewrite the view's prefixes; a failure is a
    /// visible error, and either way a rescan follows.
    FsCompleted {
        op: FsOpId,
        result: Result<FsOutcome, String>,
    },
}

#[derive(Debug, Default)]
pub struct AssetDatabase {
    pub records: Records,
    pub tags: TagState,
    pub operations: operations::FileOperations,
    pub(crate) refresh: refresh::Refresh,
}

/// Borrow the current scan without granting commands access to any panel state.
pub(crate) struct Workspace<'a> {
    pub root: &'a Path,
    pub name: &'a str,
    pub tree: &'a ProjectTree,
    pub file_types: FileTypeRegistry,
    pub error: &'a mut Option<ProjectError>,
}
impl Workspace<'_> {
    pub fn fail(&mut self, message: impl Into<String>) -> Vec<crate::Effect> {
        *self.error = Some(ProjectError::new(message));
        vec![]
    }
    pub fn taggable(&self, path: &RelPath) -> bool {
        taggable(self.tree, self.file_types, path)
    }
}
pub fn taggable(tree: &ProjectTree, types: FileTypeRegistry, path: &RelPath) -> bool {
    tree.get(path).is_some_and(|n| !n.is_folder())
        && !types.is_companion(path.name())
        && !tree.is_under_system(path)
}
