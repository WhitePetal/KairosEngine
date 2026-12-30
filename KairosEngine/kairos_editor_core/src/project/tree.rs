//! The project tree: a snapshot of the file system, identified by relative
//! paths only.
//!
//! A scan hands [`ProjectTree::assemble`] a flat, path-sorted list of entries and
//! the product is a node table plus a path index. Two decisions shape everything
//! here:
//!
//! * **`RelPath` is the identity** (D4): a rescan rebuilds every `NodeId`, but the
//!   same file gets the same `RelPath` before and after, so selection and
//!   expansion survive without the editor's retired GUID registry.
//! * **Nothing here touches the file system.** The walk is
//!   `kairos_editor_app::project::scanner`; this module is the pure half, which is
//!   what makes the ordering, visibility and truncation rules testable without a
//!   tempdir.
//!
//! Three things make a node invisible and they stay separate: **system roots**
//! (`Library`) are scanned normally and only ordered last; **ignored** directories
//! (`.kairosignore`) never enter the snapshot at all (see
//! [`IgnoreRules`](super::IgnoreRules)); **hidden** names are in the snapshot but
//! not drawn unless `ProjectView::show_hidden`.

use std::collections::{BTreeSet, HashMap};
use std::fmt;

use super::view::ProjectView;
use super::{FileName, FileTypeRegistry, ScanEntry};

/// One node of the tree.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct NodeId(u32);

impl NodeId {
    pub(crate) fn from_index(index: usize) -> Self {
        Self(index as u32)
    }

    /// The node's index in the tree's table. Ids are only meaningful for the
    /// tree revision they came from (`assemble` rebuilds the table).
    pub fn index(self) -> usize {
        self.0 as usize
    }
}

/// A node's path relative to the project root, always `/`-separated; the root
/// itself is the empty string.
///
/// This is the tree's identity: the same file gets the same `RelPath` before and
/// after a rescan, so selection/expansion survive a rebuild without a GUID.
/// The app converts OS paths to it at the IO boundary (joining `components()`
/// with `/`); core never sees a `std::path::Path`.
///
/// The canonical form is the type's one invariant, and the constructors are the
/// only way in: no leading `/`, no `.` or `..` segment, no empty segment (so no
/// `//` and no trailing `/`). [`RelPath::parse`] takes a string, [`RelPath::child`]
/// appends one checked name, and [`RelPath::join`] appends an already-canonical
/// path, so a path is either parsed once or built from parts that are known
/// good — a `String` from anywhere else is not a `RelPath`.
///
/// `\` is an ordinary character: a Unix name may contain one, and this grammar
/// has exactly one separator.
#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct RelPath(String);

/// Why a string is not a canonical [`RelPath`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RelPathError {
    /// A leading `/`: a project path is always relative to the project root.
    Absolute,
    /// A `.` or `..` segment: the path is not lexical, so it may name something
    /// outside the root.
    DotSegment,
    /// An empty segment: `//`, a trailing `/`, or a path made only of `/`.
    EmptySegment,
    /// More than one name where [`RelPath::child`] takes one.
    Separator,
}

impl RelPathError {
    /// The one-line message, for a status bar or a log line.
    pub fn message(self) -> &'static str {
        match self {
            Self::Absolute => "a project path is always relative to the project root",
            Self::DotSegment => "a project path cannot contain . or .. segments",
            Self::EmptySegment => "a project path cannot contain an empty segment",
            Self::Separator => "a name cannot contain /",
        }
    }
}

impl fmt::Display for RelPathError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.message())
    }
}

impl std::error::Error for RelPathError {}

impl RelPath {
    /// Parse a canonical project-relative path; the empty string is the root.
    ///
    /// Structural only: a path that parses can still name an entry the project
    /// does not have. Proof of existence is the tree's job, not the grammar's.
    pub fn parse(path: &str) -> Result<Self, RelPathError> {
        if path.starts_with('/') {
            return Err(RelPathError::Absolute);
        }
        if path.is_empty() {
            return Ok(Self::default());
        }
        for segment in path.split('/') {
            if segment.is_empty() {
                return Err(RelPathError::EmptySegment);
            }
            if segment == "." || segment == ".." {
                return Err(RelPathError::DotSegment);
            }
        }
        Ok(Self(path.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Whether this is the project root (the empty path).
    pub fn is_root(&self) -> bool {
        self.0.is_empty()
    }

    /// The last segment; empty for the root.
    pub fn name(&self) -> &str {
        match self.0.rfind('/') {
            Some(slash) => &self.0[slash + 1..],
            None => &self.0,
        }
    }

    /// The containing directory; `None` only for the root (`"a"`'s parent is the
    /// root, not `None`).
    pub fn parent(&self) -> Option<RelPath> {
        if self.is_root() {
            return None;
        }
        match self.0.rfind('/') {
            Some(slash) => Some(RelPath(self.0[..slash].to_owned())),
            None => Some(RelPath::default()),
        }
    }

    /// This path with one more *name* below it.
    ///
    /// A name, not a path: empty, `.`, `..` and `/` are refused, so the result is
    /// canonical and exactly one level deeper. Use [`RelPath::join`] for a path.
    pub fn child(&self, name: &str) -> Result<RelPath, RelPathError> {
        if name.is_empty() {
            return Err(RelPathError::EmptySegment);
        }
        if name == "." || name == ".." {
            return Err(RelPathError::DotSegment);
        }
        if name.contains('/') {
            return Err(RelPathError::Separator);
        }
        Ok(if self.is_root() {
            RelPath(name.to_owned())
        } else {
            RelPath(format!("{}/{name}", self.0))
        })
    }

    /// This path with one more validated entry name below it.
    ///
    /// Unlike [`RelPath::child`], this cannot fail: a [`FileName`] has already
    /// passed rules that refuse every structural defect `child` checks. It is
    /// the construction for a name the editor is about to introduce; `child`
    /// remains for names read from disk, which need only be canonical.
    pub fn child_name(&self, name: &FileName) -> RelPath {
        self.child(name.as_str())
            .expect("a FileName is a valid path component")
    }

    /// This path with an already-canonical path below it.
    pub fn join(&self, suffix: &RelPath) -> RelPath {
        if suffix.is_root() {
            self.clone()
        } else if self.is_root() {
            suffix.clone()
        } else {
            RelPath(format!("{}/{}", self.0, suffix.0))
        }
    }

    /// Remap this entry or a descendant after a confirmed file operation.
    pub fn remapped(&self, from: &Self, to: &Self) -> Option<Self> {
        self.strip_prefix(from).map(|suffix| to.join(&suffix))
    }

    /// The part below `ancestor`, or `None` when this path is not under it.
    ///
    /// Unlike [`RelPath::is_under`], the root strips from everything: it is the
    /// empty prefix, and "what is below the root" has an answer.
    pub fn strip_prefix(&self, ancestor: &RelPath) -> Option<RelPath> {
        if ancestor.is_root() {
            return Some(self.clone());
        }
        if self == ancestor {
            return Some(RelPath::default());
        }
        if !self.is_under(ancestor) {
            return None;
        }
        Some(RelPath(self.0[ancestor.0.len() + 1..].to_owned()))
    }

    /// Whether this path is `ancestor` itself or one of its descendants.
    ///
    /// The root is not "under" anything but itself: an empty ancestor cannot
    /// match a child prefix, which keeps `is_under(&RelPath::default())` a
    /// meaningful question instead of an always-true one.
    pub fn is_under(&self, ancestor: &RelPath) -> bool {
        if self == ancestor {
            return true;
        }
        let bytes = self.0.as_bytes();
        let ancestor = ancestor.0.as_bytes();
        bytes.len() > ancestor.len() && bytes.starts_with(ancestor) && bytes[ancestor.len()] == b'/'
    }
}

impl fmt::Display for RelPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::str::FromStr for RelPath {
    type Err = RelPathError;

    fn from_str(path: &str) -> Result<Self, Self::Err> {
        Self::parse(path)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum NodeKind {
    Folder,
    File,
}

impl NodeKind {
    /// Whether this kind is a folder: expandable, and sorted before files.
    ///
    /// An exhaustive match on purpose: a new kind must say which side it is on
    /// rather than inheriting the file branch by accident.
    pub fn is_folder(self) -> bool {
        match self {
            Self::Folder => true,
            Self::File => false,
        }
    }
}

/// One row of the snapshot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Node {
    /// The node's identity; [`Node::name`] is derived from it.
    pub path: RelPath,
    pub kind: NodeKind,
    pub parent: Option<NodeId>,
    /// Already ordered: folders first, then by case-insensitive name.
    pub children: Vec<NodeId>,
}

impl Node {
    /// The last path segment (row label, rename editor's initial text). Derived
    /// rather than stored so the two can never disagree.
    pub fn name(&self) -> &str {
        self.path.name()
    }

    pub fn is_folder(&self) -> bool {
        self.kind.is_folder()
    }
}

/// What [`ProjectTree::assemble`] had to drop.
///
/// Core cannot log (it would need an IO sink), so a lossy assemble reports
/// instead of hiding it; the reducer turns a non-zero report into the panel's
/// visible error, which is what keeps the legacy `read_dir`-swallows-errors
/// defect from coming back in a new shape.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AssembleReport {
    /// Entries dropped because their path was already taken (two names that
    /// collide after a lossy UTF-8 conversion) or because their parent was not
    /// in the snapshot (an entry from an ignored or truncated directory).
    pub skipped: usize,
}

impl AssembleReport {
    pub fn is_clean(&self) -> bool {
        self.skipped == 0
    }
}

/// A snapshot of the project's file system at one point in time.
///
/// The root always exists (`nodes[0]`, `path == ""`); an unscanned tree is a root
/// with no children, not an absent tree, so every consumer can ask the tree
/// questions without an `Option` around it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProjectTree {
    nodes: Vec<Node>,
    by_path: HashMap<RelPath, NodeId>,
    system_roots: BTreeSet<RelPath>,
    system_nodes: usize,
    revision: u64,
    truncated: bool,
}

impl Default for ProjectTree {
    fn default() -> Self {
        let root = RelPath::default();
        let node = Node {
            path: root.clone(),
            kind: NodeKind::Folder,
            parent: None,
            children: Vec::new(),
        };
        let mut by_path = HashMap::new();
        by_path.insert(root, NodeId(0));
        Self {
            nodes: vec![node],
            by_path,
            system_roots: BTreeSet::new(),
            system_nodes: 0,
            revision: 0,
            truncated: false,
        }
    }
}

impl ProjectTree {
    /// The one node that is always present.
    pub fn root(&self) -> NodeId {
        NodeId(0)
    }

    /// Bumped by every `assemble`. This is a *content* stamp: caches derived from
    /// the tree (visible rows, row layouts) invalidate on it. It is not the scan
    /// request id (`ScanState::generation`), which orders requests.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// Whether the scan that produced this tree stopped at a budget.
    pub fn truncated(&self) -> bool {
        self.truncated
    }

    /// Node count including the root.
    pub fn len(&self) -> usize {
        self.nodes.len()
    }

    /// Whether the project has nothing in it (a root and no entries).
    pub fn is_empty(&self) -> bool {
        self.nodes.len() <= 1
    }

    /// Nodes below a system root, including the system root itself.
    pub fn system_nodes(&self) -> usize {
        self.system_nodes
    }

    pub fn node(&self, id: NodeId) -> Option<&Node> {
        self.nodes.get(id.index())
    }

    pub fn get(&self, path: &RelPath) -> Option<&Node> {
        self.find(path).and_then(|id| self.node(id))
    }

    pub fn find(&self, path: &RelPath) -> Option<NodeId> {
        self.by_path.get(path).copied()
    }

    pub fn children(&self, id: NodeId) -> &[NodeId] {
        self.nodes
            .get(id.index())
            .map_or(&[], |node| &node.children)
    }

    /// Drop entries of a selection that another entry already contains, and any
    /// path the tree no longer has.
    ///
    /// Selecting a folder and a file inside it and moving both would move the
    /// file twice (or race with itself); the folder is the operation the user
    /// means. A later ancestor replaces a kept descendant, and duplicates keep
    /// only their first occurrence.
    pub fn top_level_paths(&self, paths: &[RelPath]) -> Vec<RelPath> {
        let mut kept: Vec<RelPath> = Vec::new();
        for path in paths {
            if self.find(path).is_none() || kept.contains(path) {
                continue;
            }
            if kept.iter().any(|kept| path.is_under(kept)) {
                continue;
            }
            kept.retain(|kept| !kept.is_under(path));
            kept.push(path.clone());
        }
        kept
    }

    /// Whether a direct child of `parent` already uses `name`, case-insensitively.
    ///
    /// `except` is the entry being considered for a rename, which must not
    /// collide with itself. A missing parent answers false: there is no sister
    /// set to collide with.
    pub(crate) fn has_sister(&self, parent: &RelPath, name: &str, except: Option<&str>) -> bool {
        let Some(parent_id) = self.find(parent) else {
            return false;
        };
        let sisters = self
            .children(parent_id)
            .iter()
            .filter_map(|id| self.node(*id))
            .map(Node::name);
        super::name::collides(name, sisters, except)
    }

    /// The directory the content pane shows when `path` is selected: a folder
    /// shows itself, a file shows the folder that holds it (Unity's behaviour —
    /// picking a file reveals its containing folder).
    ///
    /// `None` when `path` is not in the tree: a stale click says nothing about
    /// where the panel is, so the caller keeps its current directory.
    pub fn content_dir(&self, path: &RelPath) -> Option<RelPath> {
        let node = self.get(path)?;
        if node.is_folder() {
            Some(path.clone())
        } else {
            Some(path.parent().unwrap_or_default())
        }
    }

    /// The snapshot's paths, in node-table order (root first).
    pub fn paths(&self) -> impl Iterator<Item = &RelPath> {
        self.nodes.iter().map(|node| &node.path)
    }

    /// Whether `path` is exactly one of the system roots (the panel draws its
    /// separator before this row).
    pub fn is_system_dir(&self, path: &RelPath) -> bool {
        self.system_roots.contains(path)
    }

    /// Whether `path` is a system root or below one (M6's `In Library` search
    /// scope).
    pub fn is_under_system(&self, path: &RelPath) -> bool {
        self.system_roots.iter().any(|root| path.is_under(root))
    }

    pub fn system_roots(&self) -> impl Iterator<Item = &RelPath> {
        self.system_roots.iter()
    }

    /// The rows the panel draws, in pre-order: a folder's children follow it
    /// when it is expanded in `view`.
    ///
    /// Hidden names (dot entries and companions such as `.meta`) are in the tree
    /// but skipped unless `view.show_hidden`. They are deliberately not removed
    /// from the snapshot: revealing them must not cost a rescan, and the rule
    /// that decides "companion" is the file-type table's, not the tree's.
    ///
    /// O(visible rows) — it never touches a collapsed subtree, which is what lets
    /// a 100k-node project draw at frame rate.
    pub fn visible_rows(&self, view: &ProjectView, types: &FileTypeRegistry) -> Vec<NodeId> {
        let mut rows = Vec::new();
        let mut stack: Vec<NodeId> = self.children(self.root()).iter().rev().copied().collect();
        while let Some(id) = stack.pop() {
            let Some(node) = self.node(id) else { continue };
            if !view.show_hidden && types.is_hidden(node.name()) {
                continue;
            }
            rows.push(id);
            if node.is_folder() && view.expanded.contains(&node.path) {
                stack.extend(node.children.iter().rev().copied());
            }
        }
        rows
    }

    /// Rebuild the table from a scan result.
    ///
    /// `entries` is what the scanner saw: directories and files, any order (a
    /// sorted list is used as-is, so the scanner's byte-sorted output makes the
    /// walk O(n); an unsorted list is sorted first, which keeps this function
    /// honest when a test builds entries by hand).
    ///
    /// The root is implicit: an entry for the empty path is skipped, and an entry
    /// whose parent is absent is skipped too (it belonged to an ignored or
    /// truncated directory). Skipped entries are reported, never hidden.
    pub fn assemble(
        &mut self,
        entries: &[ScanEntry],
        system_dirs: &[String],
        truncated: bool,
    ) -> AssembleReport {
        self.nodes.clear();
        self.by_path.clear();
        self.system_roots.clear();
        self.system_nodes = 0;
        self.truncated = truncated;

        let root = RelPath::default();
        self.nodes.push(Node {
            path: root.clone(),
            kind: NodeKind::Folder,
            parent: None,
            children: Vec::new(),
        });
        self.by_path.insert(root, NodeId(0));

        // A byte-sorted list is the scanner's normal output: reusing it keeps the
        // walk single-pass (a parent always precedes its children). Anything else
        // is copied and sorted rather than trusted.
        let ordered: Vec<&ScanEntry> =
            if entries.windows(2).all(|pair| pair[0].path <= pair[1].path) {
                entries.iter().collect()
            } else {
                let mut sorted = entries.iter().collect::<Vec<_>>();
                sorted.sort_by(|a, b| a.path.cmp(&b.path));
                sorted
            };

        let mut report = AssembleReport::default();
        for entry in ordered {
            let path = &entry.path;
            if path.is_root() {
                report.skipped += 1;
                continue;
            }
            let Some(parent_path) = path.parent() else {
                report.skipped += 1;
                continue;
            };
            let Some(parent) = self.by_path.get(&parent_path).copied() else {
                report.skipped += 1;
                continue;
            };
            if self.by_path.contains_key(path) {
                report.skipped += 1;
                continue;
            }
            let id = NodeId::from_index(self.nodes.len());
            let kind = entry.kind;
            self.nodes.push(Node {
                path: path.clone(),
                kind,
                parent: Some(parent),
                children: Vec::new(),
            });
            self.nodes[parent.index()].children.push(id);
            self.by_path.insert(path.clone(), id);
            if parent == self.root()
                && kind.is_folder()
                && system_dirs
                    .iter()
                    .any(|name| name.eq_ignore_ascii_case(path.name()))
            {
                self.system_roots.insert(path.clone());
            }
            if !self.system_roots.is_empty()
                && self.system_roots.iter().any(|root| path.is_under(root))
            {
                self.system_nodes += 1;
            }
        }

        self.sort_children();
        self.revision = self.revision.wrapping_add(1);
        report
    }

    /// Order every node's children: folders first, then case-insensitive name.
    ///
    /// At the root the system directories ( `Library` ) sink below everything,
    /// including files — that placement is what lets the panel draw its separator
    /// without knowing anything about the policy.
    fn sort_children(&mut self) {
        let root = self.root();
        for index in 0..self.nodes.len() {
            let children = std::mem::take(&mut self.nodes[index].children);
            let mut keyed: Vec<(SortKey, NodeId)> = children
                .iter()
                .filter_map(|&child| {
                    let node = self.node(child)?;
                    Some((
                        SortKey {
                            system: index == root.index() && self.system_roots.contains(&node.path),
                            file: !node.is_folder(),
                            lower: node.name().to_lowercase(),
                            name: node.name().to_owned(),
                        },
                        child,
                    ))
                })
                .collect();
            keyed.sort();
            self.nodes[index].children = keyed.into_iter().map(|(_, child)| child).collect();
        }
    }
}

/// The sort key for one child slot.
///
/// `sort()` on this tuple gives the tree's whole ordering rule a name: system
/// roots last at the root level, folders before files everywhere, names
/// case-insensitively (raw name breaks ties so `A` and `a` keep a stable order).
#[derive(PartialEq, Eq, PartialOrd, Ord)]
struct SortKey {
    system: bool,
    file: bool,
    lower: String,
    name: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rel(path: &str) -> RelPath {
        RelPath::parse(path).expect("canonical test path")
    }

    #[test]
    fn canonical_paths_are_accepted_verbatim() {
        for path in [
            "",
            "a",
            "a/b",
            ".gitignore",
            ".git/config",
            "res/a b.png",
            "a\\b",
            "...",
            "a/.../b",
        ] {
            assert_eq!(rel(path).as_str(), path);
            assert_eq!(path.parse::<RelPath>().expect("FromStr"), rel(path));
        }
    }

    #[test]
    fn dot_segments_are_refused() {
        for path in [".", "..", "./a", "a/.", "a/./b", "a/..", "a/../b"] {
            assert_eq!(
                RelPath::parse(path),
                Err(RelPathError::DotSegment),
                "{path}"
            );
        }
    }

    #[test]
    fn empty_segments_are_refused() {
        for path in ["a/", "a//b", "a//"] {
            assert_eq!(
                RelPath::parse(path),
                Err(RelPathError::EmptySegment),
                "{path}"
            );
        }
    }

    #[test]
    fn a_leading_slash_is_absolute() {
        for path in ["/", "/a", "//a"] {
            assert_eq!(RelPath::parse(path), Err(RelPathError::Absolute), "{path}");
        }
    }

    #[test]
    fn child_takes_one_name() {
        let root = RelPath::default();
        assert_eq!(root.child("a").expect("one name").as_str(), "a");
        assert_eq!(
            root.child("a")
                .expect("one name")
                .child("b")
                .expect("one name")
                .as_str(),
            "a/b"
        );
        assert_eq!(root.child(""), Err(RelPathError::EmptySegment));
        assert_eq!(root.child("."), Err(RelPathError::DotSegment));
        assert_eq!(root.child(".."), Err(RelPathError::DotSegment));
        assert_eq!(root.child("a/b"), Err(RelPathError::Separator));
    }

    #[test]
    fn child_name_joins_a_validated_name_without_a_result() {
        let name = FileName::parse("notes.md").expect("valid name");
        assert_eq!(RelPath::default().child_name(&name).as_str(), "notes.md");
        assert_eq!(rel("res").child_name(&name).as_str(), "res/notes.md");
    }

    #[test]
    fn join_and_strip_prefix_are_inverse() {
        let base = rel("res/models");
        assert_eq!(base.join(&RelPath::default()), base);
        assert_eq!(RelPath::default().join(&base), base);
        assert_eq!(base.join(&rel("a/b")).as_str(), "res/models/a/b");
        assert_eq!(base.strip_prefix(&rel("res")), Some(rel("models")));
        assert_eq!(base.strip_prefix(&base), Some(RelPath::default()));
        assert_eq!(base.strip_prefix(&rel("other")), None);
        // The root is the empty prefix, unlike `is_under`, which answers the
        // narrower "is this a row below the root's contents" question.
        assert_eq!(base.strip_prefix(&RelPath::default()), Some(base.clone()));
    }
}
