//! File Tag paths and the in-memory index built from `.meta` sidecars.
//!
//! A tag's identity is its whole path. `/` separates its display groups; a
//! group prefix is not itself a tag unless some file actually carries that
//! shorter path. The same rule applies in the Project panel and in a Library
//! browser, where the index is built from that browser's snapshot.
//!
//! The index is a derived cache, never durable data. It shares one `TagPath`
//! allocation per distinct path and stores numeric references per file, so
//! the common case pays for a word per tag assignment instead of a string per
//! file. Its `revision` changes whenever the visible tag data changes; the
//! content pane uses it to invalidate its search-result cache.

use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::fmt;
use std::sync::Arc;

use super::RelPath;

/// One validated full Tag path, for example `CombatSystem/Buffer`.
///
/// Interior whitespace is refused (the search box splits on it and `tag:`
/// takes one whitespace-delimited token); surrounding whitespace around a
/// segment is trimmed. Comparison is case-sensitive; the index looks paths up
/// through a lower-case key so callers cannot accidentally create two paths
/// that differ only by case.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TagPath(Arc<str>);

impl TagPath {
    /// Parse and canonicalise one path.
    pub fn parse(text: &str) -> Result<Self, TagPathError> {
        let text = text.trim();
        if text.is_empty() {
            return Err(TagPathError::Empty);
        }
        let mut segments = Vec::new();
        for raw in text.split('/') {
            let segment = raw.trim();
            if segment.is_empty() {
                return Err(TagPathError::EmptySegment);
            }
            if segment == "." || segment == ".." {
                return Err(TagPathError::ReservedSegment(segment.to_owned()));
            }
            if segment.chars().any(char::is_control) {
                return Err(TagPathError::ControlCharacter);
            }
            if segment.chars().any(char::is_whitespace) {
                return Err(TagPathError::Whitespace);
            }
            segments.push(segment);
        }
        Ok(Self(Arc::from(segments.join("/"))))
    }

    /// The canonical display spelling.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The lower-case lookup key used for case-insensitive duplicate checks.
    pub fn key(&self) -> String {
        self.0.to_lowercase()
    }

    /// The path's `/`-separated segments.
    pub fn segments(&self) -> impl Iterator<Item = &str> {
        self.0.split('/')
    }
}

impl fmt::Display for TagPath {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl std::str::FromStr for TagPath {
    type Err = TagPathError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        Self::parse(text)
    }
}

/// Why a Tag path is not valid.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TagPathError {
    /// The whole input is empty.
    Empty,
    /// A `/` at an end or two adjacent `/` left an empty segment.
    EmptySegment,
    /// `.` and `..` are not Tag segments.
    ReservedSegment(String),
    /// A segment contains a control character.
    ControlCharacter,
    /// A segment contains whitespace, which search treats as a separator.
    Whitespace,
}

impl fmt::Display for TagPathError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty => formatter.write_str("a tag path cannot be empty"),
            Self::EmptySegment => formatter.write_str("tag path segments cannot be empty"),
            Self::ReservedSegment(segment) => {
                write!(formatter, "`{segment}` cannot be a tag path segment")
            }
            Self::ControlCharacter => formatter.write_str("tags cannot contain control characters"),
            Self::Whitespace => formatter.write_str("tags cannot contain whitespace"),
        }
    }
}

impl std::error::Error for TagPathError {}

#[derive(Clone, Debug, PartialEq)]
struct TagEntry {
    path: TagPath,
    uses: u32,
}

/// The derived tag index for one project or one Library snapshot.
///
/// Entries whose `uses` fell to zero stay interned so a later re-use cannot
/// change their canonical spelling. [`Self::all_tags`] hides them: only tags
/// currently used by at least one file are "existing tags".
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TagIndex {
    entries: Vec<TagEntry>,
    by_key: BTreeMap<String, u32>,
    files: BTreeMap<RelPath, Vec<u32>>,
    revision: u64,
}

impl TagIndex {
    /// A revision that changes whenever any file's tag set changes.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// Build from lists already read out of `.meta` sidecars. Invalid paths
    /// are ignored: a malformed external sidecar must not make the whole index
    /// unavailable.
    pub fn from_records<I>(records: I, revision: u64) -> Self
    where
        I: IntoIterator<Item = (RelPath, Vec<String>)>,
    {
        let mut index = Self::default();
        for (path, raw_tags) in records {
            let tags = raw_tags
                .into_iter()
                .filter_map(|tag| TagPath::parse(&tag).ok())
                .collect::<Vec<_>>();
            index.set_file_tags(path, tags);
        }
        index.revision = revision;
        index
    }

    /// The active tags, sorted case-insensitively by full path.
    pub fn all_tags(&self) -> Vec<TagPath> {
        let mut tags = self
            .entries
            .iter()
            .filter(|entry| entry.uses > 0)
            .map(|entry| entry.path.clone())
            .collect::<Vec<_>>();
        tags.sort_by(|left, right| compare_paths(left, right));
        tags
    }

    /// The tags on one file, in the same canonical display order as the menu.
    pub fn tags_for<'a>(&'a self, path: &RelPath) -> impl Iterator<Item = &'a TagPath> + 'a {
        self.files
            .get(path)
            .into_iter()
            .flatten()
            .filter_map(|id| self.entries.get(*id as usize))
            .map(|entry| &entry.path)
    }

    /// The canonical spelling of a path that already has an active or retired
    /// entry. The returned path is the one that should be written to `.meta`.
    pub fn canonical(&self, tag: &TagPath) -> TagPath {
        self.by_key
            .get(&tag.key())
            .and_then(|id| self.entries.get(*id as usize))
            .map(|entry| entry.path.clone())
            .unwrap_or_else(|| tag.clone())
    }

    /// Whether this file currently has the tag.
    pub fn contains(&self, path: &RelPath, tag: &TagPath) -> bool {
        let Some(id) = self.by_key.get(&tag.key()).copied() else {
            return false;
        };
        self.files.get(path).is_some_and(|ids| ids.contains(&id))
    }

    /// Whether any of this file's tag paths contains `needle` (already
    /// lower-cased) as a case-insensitive substring.
    pub fn any_tag_contains(&self, path: &RelPath, needle_lower: &str) -> bool {
        self.files.get(path).is_some_and(|ids| {
            ids.iter().any(|id| {
                self.entries
                    .get(*id as usize)
                    .is_some_and(|entry| entry.path.as_str().to_lowercase().contains(needle_lower))
            })
        })
    }

    /// Replace one file's tags. Returns whether anything changed.
    ///
    /// This is the incremental path for a completed tag edit and for a
    /// single changed `.meta`; the rest of the index is untouched.
    pub fn set_file_tags<I>(&mut self, path: RelPath, tags: I) -> bool
    where
        I: IntoIterator<Item = TagPath>,
    {
        let previous = self.files.remove(&path).unwrap_or_default();

        let mut incoming = Vec::new();
        for tag in tags {
            let key = tag.key();
            let id = match self.by_key.get(&key).copied() {
                Some(id) => id,
                None => {
                    let id = u32::try_from(self.entries.len()).unwrap_or(u32::MAX);
                    let tag = TagPath(Arc::from(tag.as_str()));
                    self.entries.push(TagEntry { path: tag, uses: 0 });
                    self.by_key.insert(key, id);
                    id
                }
            };
            if !incoming.contains(&id) {
                incoming.push(id);
            }
        }
        incoming.sort_by(|left, right| {
            compare_paths(
                &self.entries[*left as usize].path,
                &self.entries[*right as usize].path,
            )
        });

        let changed = previous != incoming;
        for id in previous {
            if let Some(entry) = self.entries.get_mut(id as usize) {
                entry.uses = entry.uses.saturating_sub(1);
            }
        }
        if !incoming.is_empty() {
            for id in &incoming {
                if let Some(entry) = self.entries.get_mut(*id as usize) {
                    entry.uses = entry.uses.saturating_add(1);
                }
            }
            self.files.insert(path, incoming);
        }
        if changed {
            self.revision = self.revision.wrapping_add(1);
        }
        changed
    }

    /// Remove all tags from a file whose `.meta` is gone or unreadable.
    pub fn remove_file(&mut self, path: &RelPath) -> bool {
        let Some(previous) = self.files.remove(path) else {
            return false;
        };
        for id in previous {
            if let Some(entry) = self.entries.get_mut(id as usize) {
                entry.uses = entry.uses.saturating_sub(1);
            }
        }
        self.revision = self.revision.wrapping_add(1);
        true
    }

    /// Drop tag assignments for paths that no longer exist in the tree.
    pub fn retain_files(&mut self, mut keep: impl FnMut(&RelPath) -> bool) -> bool {
        let removed = self
            .files
            .keys()
            .filter(|path| !keep(path))
            .cloned()
            .collect::<Vec<_>>();
        let mut changed = false;
        for path in removed {
            changed |= self.remove_file(&path);
        }
        changed
    }
}

fn compare_paths(left: &TagPath, right: &TagPath) -> Ordering {
    left.as_str()
        .to_lowercase()
        .cmp(&right.as_str().to_lowercase())
        .then_with(|| left.as_str().cmp(right.as_str()))
}

/// The per-file tag payload returned by the host after reading sidecars.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileTags {
    pub path: RelPath,
    pub tags: Vec<TagPath>,
}

/// The project slice's tag-index lifecycle and in-flight edit gate.
///
/// `index` is available for reading immediately (an empty index is the
/// correct "none known yet" answer). `ready` lets the projection distinguish
/// that answer from a completed empty scan before it draws "no tags".
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TagState {
    pub index: TagIndex,
    /// At least one full index load has completed for the current project.
    pub ready: bool,
    /// A full or incremental metadata load is in flight.
    pub loading: bool,
    /// A tag edit is in flight; the picker is disabled until it answers.
    pub writing: bool,
    pub load_generation: u64,
    pub write_generation: u64,
    /// Base file paths whose `.meta` must be read again (or removed).
    pub(crate) pending: std::collections::BTreeSet<RelPath>,
    /// The next load must replace the whole index rather than patch it.
    pub(crate) pending_full: bool,
    pub(crate) loading_full: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn path(text: &str) -> RelPath {
        RelPath::parse(text).unwrap()
    }

    fn tag(text: &str) -> TagPath {
        TagPath::parse(text).unwrap()
    }

    #[test]
    fn a_tag_path_has_non_empty_segments_and_no_interior_whitespace() {
        assert_eq!(
            tag("  CombatSystem / Buffer ").as_str(),
            "CombatSystem/Buffer"
        );
        assert_eq!(tag("战斗 / 缓冲").segments().count(), 2);
        assert_eq!(TagPath::parse(""), Err(TagPathError::Empty));
        assert_eq!(TagPath::parse("a//b"), Err(TagPathError::EmptySegment));
        assert_eq!(TagPath::parse("/a"), Err(TagPathError::EmptySegment));
        assert_eq!(
            TagPath::parse("a/../b"),
            Err(TagPathError::ReservedSegment("..".into()))
        );
        assert_eq!(TagPath::parse("a b"), Err(TagPathError::Whitespace));
    }

    #[test]
    fn the_index_lists_only_used_tags_and_updates_one_file() {
        let mut index = TagIndex::from_records(
            [
                (path("a.rs"), vec!["CombatSystem/Buffer".into()]),
                (path("b.rs"), vec!["CombatSystem".into()]),
            ],
            7,
        );
        assert_eq!(index.revision(), 7);
        assert_eq!(
            index.all_tags(),
            vec![tag("CombatSystem"), tag("CombatSystem/Buffer")]
        );
        assert!(index.contains(&path("a.rs"), &tag("combatsystem/buffer")));
        assert_eq!(index.tags_for(&path("b.rs")).count(), 1);

        assert!(index.set_file_tags(path("a.rs"), Vec::new()));
        assert_eq!(index.all_tags(), vec![tag("CombatSystem")]);
        assert!(index.revision() > 7);

        assert!(index.set_file_tags(path("c.rs"), vec![tag("combatsystem")]));
        assert_eq!(index.all_tags(), vec![tag("CombatSystem")]);
        assert_eq!(index.tags_for(&path("c.rs")).count(), 1);
        assert_eq!(
            index.canonical(&tag("combatsystem")).as_str(),
            "CombatSystem"
        );
    }

    #[test]
    fn a_bare_tag_match_looks_at_the_whole_path_and_case_insensitively() {
        let index = TagIndex::from_records([(path("a.rs"), vec!["CombatSystem/Buffer".into()])], 1);
        assert!(index.any_tag_contains(&path("a.rs"), "combat"));
        assert!(index.any_tag_contains(&path("a.rs"), "buffer"));
        assert!(!index.any_tag_contains(&path("a.rs"), "cooldown"));
        assert!(!index.any_tag_contains(&path("b.rs"), "combat"));
    }
}
