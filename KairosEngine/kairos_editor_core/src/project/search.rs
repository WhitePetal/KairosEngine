//! Project search: query parsing and matching over the tree snapshot.
//!
//! The toolbar's search box parses its text into a [`SearchQuery`] once (per
//! text change), then asks [`search`] for the matching nodes. Two rules keep
//! this module pure and cheap:
//!
//! * **The tree is the index.** A search is one pre-order walk of the snapshot,
//!   independent of `view.expanded`: a hit inside a collapsed folder is still a
//!   result, and searching offers the user no reason to force the tree open.
//!   There is no content search, no IO and no background work.
//! * **Visibility is the tree's**, not the query's. Dot entries and companion
//!   sidecars are skipped unless `view.show_hidden`; a hidden directory's whole
//!   subtree is skipped with it — exactly the rows the tree draws.
//!
//! The grammar with the forms the content-toolbar plan pins
//! (`docs/plan/project-panel/content-toolbar.md` §2.1):
//!
//! * whitespace separates terms; every term must match (AND);
//! * a leading `-` negates a term (`-t:meta`, `-p:tmp`, `-readme`);
//! * a bare term is a case-insensitive substring of the node's own name, or of
//!   its project-relative path when the term contains `/`, and of any Tag path
//!   on a file;
//! * `t:` filters by file type: a [`FileType`](super::FileType) id,
//!   extension or user-facing search alias (comma-separated alternatives are
//!   ORed), or `folder` for directories. An unregistered extension still
//!   matches itself. The aliases let a broad, intuitive type name cover a
//!   family group: `t:audio` matches both `.audio` assets and `.ogg`/`.wav`
//!   source clips, just as `t:mesh` matches both `.glb` sources and `.mesh`
//!   assets;
//! * `p:` filters by the directory path only — a file is matched through its
//!   parent directory, a folder through its own path, so a file's name can
//!   never satisfy `p:`;
//! * `tag:` filters by a file's Tag paths only; a bare term also matches any
//!   Tag path in addition to the name/path it has always matched. Both use
//!   case-insensitive path substrings, so `tag:CombatSystem` covers every
//!   descendant under that group;
//! * `t:`, `p:` and `tag:` take the rest of their token, or the next whitespace-
//!   separated token when nothing follows the colon (`t: Material`) — unless
//!   that token starts with `-` or another `t:`/`p:` prefix (`t: -p:tmp`), which
//!   is a new term rather than a value. An empty value (`t:`, `p:`) is ignored
//!   rather than matched against everything.
//!
//! A blank query has no terms and therefore filters nothing: every visible
//! node in the scope is returned, in the tree's display order (folders before
//! files, names case-insensitively, system roots last at the root; pre-order
//! DFS — the same order [`ProjectTree::visible_rows`] uses).

use std::collections::HashMap;

use kairos_editor_asset_library::{LibraryEntry, LibraryId};

use super::file_type::extension as file_extension;
use super::{
    FileType, FileTypeRegistry, Node, NodeId, ProjectTree, ProjectView, RelPath, TagIndex,
};
use crate::asset_libraries::AssetLibrariesState;

/// Where a search looks. The default is [`SearchScope::Assets`] (the toolbar's
/// `In Assets`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum SearchScope {
    /// The whole project, including system directories (`Library`).
    All,
    /// Every non-system directory — the default (`In Assets`).
    #[default]
    Assets,
    /// Only system directories (`In Library`): their roots and everything below
    /// them. On a project with no system roots this matches nothing.
    Library,
    /// The subtree rooted at [`ProjectView::active`], i.e. the directory the
    /// content pane is showing. A selected file's active directory is its
    /// parent, so this is "the folder that holds the selected file/folder";
    /// with no active directory — or the root as the active directory — it is
    /// the whole tree, system directories included. The active folder itself is
    /// part of its subtree, so it is a candidate too (the user is searching the
    /// folder they have open, not only its children).
    SelectedFolder,
}

/// The fields the search grammar matches, projected from either a project-tree
/// node or an Asset Library entry.
///
/// Both sides build this same view so `t:`, `p:`, bare terms and exclusions
/// cannot drift into two dialects. File Tags stay separate because the project
/// and each Library own separate derived Tag indexes; callers pass a
/// `tag_contains` predicate alongside the candidate.
#[derive(Clone, Copy, Debug)]
pub struct SearchCandidate<'a> {
    /// The last path segment: file/folder name.
    pub name: &'a str,
    /// The path relative to the project root or the Library content root.
    pub path: &'a str,
    /// Whether this candidate is a folder (Project tree only; Library search
    /// returns entries, never folders).
    pub is_folder: bool,
    /// The registered file family for `name`, when there is one.
    pub file_type: Option<&'a FileType>,
    /// The bare extension of `name`, when it has one.
    pub extension: Option<&'a str>,
    /// The durable project-asset type, when the candidate has one.
    pub asset_type: Option<&'a str>,
}

/// A parsed search: the terms of the toolbar's text, in the order they were
/// written.
///
/// Parse once per text change and pass the result to [`search`]. The value is
/// comparable and hashable so the panel can use it in its result-cache key:
/// terms are lower-cased and empty ones are dropped while parsing, so texts
/// that differ only in case or in redundant whitespace parse equal. Term order
/// is kept (a cache key should reflect the text the user typed), even though
/// AND makes matching order-independent.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct SearchQuery {
    terms: Vec<Term>,
}

impl SearchQuery {
    /// Parse the toolbar's text.
    ///
    /// Never fails: malformed or empty terms are dropped rather than reported,
    /// because the box filters as the user types and a half-typed `t:` must not
    /// make the list blink empty. `t:` / `p:` / `tag:` (the prefix is
    /// case-insensitive)
    /// take the rest of their token, or the next token when the colon ends the
    /// token — that is what lets `t: Material` mean the same as `t:Material`; a
    /// token starting with `-` or another prefix is never swallowed as a value.
    /// See the module docs for the whole grammar.
    pub fn parse(text: &str) -> Self {
        let mut terms = Vec::new();
        let mut tokens = text.split_whitespace().peekable();
        while let Some(token) = tokens.next() {
            let (exclude, body) = match token.strip_prefix('-') {
                Some(rest) => (true, rest),
                None => (false, token),
            };
            if body.is_empty() {
                // A lone `-` excludes nothing; there is no term to add.
                continue;
            }
            if let Some((prefix, inline)) = split_prefix(body) {
                // `t:` / `p:` at the end of a token takes the next token as its
                // value (`t: Material`). A prefix at the end of the input has
                // no value and is ignored. So is a prefix followed by another
                // term (`t: -p:tmp`, `t: p:res`): a value never starts with `-`
                // or another `t:`/`p:` prefix, and an empty filter drops out
                // instead of swallowing the term after it.
                let value = if inline.is_empty() {
                    match tokens.peek() {
                        Some(next) if !starts_term(next) => tokens.next().unwrap_or(""),
                        _ => "",
                    }
                } else {
                    inline
                };
                match prefix {
                    Prefix::Type => {
                        // Comma-separated alternatives are ORed; empty
                        // alternatives (`t:mat,`, `t:,,,`) contribute nothing.
                        let any_of: Vec<String> = value
                            .split(',')
                            .map(str::trim)
                            .filter(|alternative| !alternative.is_empty())
                            .map(str::to_lowercase)
                            .collect();
                        if !any_of.is_empty() {
                            terms.push(Term {
                                exclude,
                                matcher: Matcher::FileType(any_of),
                            });
                        }
                    }
                    Prefix::Path => {
                        let value = value.trim();
                        if !value.is_empty() {
                            terms.push(Term {
                                exclude,
                                matcher: Matcher::DirectoryPath(value.to_lowercase()),
                            });
                        }
                    }
                    Prefix::Tag => {
                        let value = value.trim();
                        if !value.is_empty() {
                            terms.push(Term {
                                exclude,
                                matcher: Matcher::Tag(value.to_lowercase()),
                            });
                        }
                    }
                }
                continue;
            }
            let value = body.to_lowercase();
            let matcher = if value.contains('/') {
                // A slash can only name a path: a row's name never contains
                // one. The whole relative path is searched, so `res/mod` finds
                // both the folder and everything under it.
                Matcher::RelativePath(value)
            } else {
                Matcher::Name(value)
            };
            terms.push(Term { exclude, matcher });
        }
        Self { terms }
    }

    /// Whether the query carries no effective terms: it filters nothing.
    ///
    /// This is the "the search would return every visible item in scope"
    /// question, not "the text is blank": `t:`, `p:` and `-` all parse to an
    /// empty query too.
    pub fn is_empty(&self) -> bool {
        self.terms.is_empty()
    }

    /// Whether every term accepts `candidate` (AND: an exclusion accepts what
    /// it does not match).
    ///
    /// `tag_contains` answers whether any Tag path on the candidate contains
    /// the (already lower-cased) needle. Keeping it a caller-supplied predicate
    /// lets a project node use its project [`TagIndex`] and a Library entry use
    /// the Tags from its snapshot without merging the two indexes.
    pub fn matches_candidate(
        &self,
        candidate: &SearchCandidate<'_>,
        tag_contains: &dyn Fn(&str) -> bool,
    ) -> bool {
        self.terms
            .iter()
            .all(|term| term.matches(candidate, tag_contains))
    }

    /// Whether every term accepts `node` (AND: an exclusion accepts what it
    /// does not match).
    fn matches(&self, types: &FileTypeRegistry, node: &Node, tags: &TagIndex) -> bool {
        let candidate = candidate_for_node(types, node);
        self.matches_candidate(&candidate, &|needle| {
            tags.any_tag_contains(&node.path, needle)
        })
    }
}

/// Project the tree's fields into the shared search view.
fn candidate_for_node<'a>(types: &'a FileTypeRegistry, node: &'a Node) -> SearchCandidate<'a> {
    let name = node.name();
    let is_folder = node.is_folder();
    let file_type = (!is_folder).then(|| types.lookup(name)).flatten();
    SearchCandidate {
        name,
        path: node.path.as_str(),
        is_folder,
        file_type,
        extension: (!is_folder).then(|| file_extension(name)).flatten(),
        asset_type: file_type.and_then(|kind| kind.asset_type),
    }
}

/// `t:` and `p:`, and whether the same token already carries their value.
enum Prefix {
    /// `t:` — a file-type filter.
    Type,
    /// `p:` — a directory-path filter.
    Path,
    /// `tag:` — a Tag-path filter.
    Tag,
}

/// Recognise a `t:` or `p:` prefix at the start of a token (case-insensitively)
/// and return the rest of the token as its inline value.
fn split_prefix(body: &str) -> Option<(Prefix, &str)> {
    if body.len() >= 4 && body.is_char_boundary(4) && body[..4].eq_ignore_ascii_case("tag:") {
        return Some((Prefix::Tag, &body[4..]));
    }
    let bytes = body.as_bytes();
    // The first two bytes are checked as ASCII before slicing at 2, so the
    // slice is always on a character boundary.
    if bytes.len() < 2 || bytes[1] != b':' {
        return None;
    }
    let prefix = match bytes[0] {
        b't' | b'T' => Prefix::Type,
        b'p' | b'P' => Prefix::Path,
        _ => return None,
    };
    Some((prefix, &body[2..]))
}

/// Whether a token starts another term rather than supplying the value of an
/// empty `t:` / `p:`: a negation (`-...`) or another `t:`/`p:` prefix.
fn starts_term(token: &str) -> bool {
    token.starts_with('-') || split_prefix(token).is_some()
}

/// One parsed term: a matcher plus whether it is an exclusion.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Term {
    /// A negated term (`-t:meta`) accepts everything its matcher rejects.
    exclude: bool,
    matcher: Matcher,
}

impl Term {
    fn matches(
        &self,
        candidate: &SearchCandidate<'_>,
        tag_contains: &dyn Fn(&str) -> bool,
    ) -> bool {
        let matched = self.matcher.matches(candidate, tag_contains);
        if self.exclude { !matched } else { matched }
    }
}

/// What one term tests on a node. Every string is already lower-cased when the
/// query is parsed.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum Matcher {
    /// A bare term without `/`: substring of the node's own name.
    Name(String),
    /// A bare term with `/`: substring of the project-relative path.
    RelativePath(String),
    /// `p:`: substring of the directory path. A folder's own path counts; a
    /// file is tested through its parent directory only, never its name.
    DirectoryPath(String),
    /// `t:`: comma-separated alternatives (ORed), each an id, label, extension,
    /// search alias or `folder`.
    FileType(Vec<String>),
    /// `tag:`: substring of any of this file's Tag paths.
    Tag(String),
}

impl Matcher {
    fn matches(
        &self,
        candidate: &SearchCandidate<'_>,
        tag_contains: &dyn Fn(&str) -> bool,
    ) -> bool {
        match self {
            Self::Name(needle) => {
                candidate.name.to_lowercase().contains(needle.as_str()) || tag_contains(needle)
            }
            Self::RelativePath(needle) => {
                candidate.path.to_lowercase().contains(needle.as_str()) || tag_contains(needle)
            }
            Self::DirectoryPath(needle) => {
                let directory = if candidate.is_folder {
                    // A folder is a directory itself: `p:models` matches the
                    // `models` folder, not only the entries inside it.
                    candidate.path
                } else {
                    // A file's directory is its parent's path. `rsplit_once`
                    // instead of `RelPath::parent` keeps this allocation-free;
                    // a file at the root has no `/` and an empty directory.
                    match candidate.path.rsplit_once('/') {
                        Some((directory, _)) => directory,
                        None => "",
                    }
                };
                directory.to_lowercase().contains(needle.as_str())
            }
            Self::FileType(any_of) => type_matches(candidate, any_of),
            Self::Tag(needle) => tag_contains(needle),
        }
    }
}

/// Whether `node` has one of the type alternatives: for a folder, the literal
/// `folder`; for a file, the registry family's id, label, search aliases or any
/// extension (or, for a family the table does not register, its bare
/// extension).
///
/// The table lookup is what keeps `t:png` from matching `Suzanne.png.meta`: the
/// `.meta` name belongs to the companion family, whose extensions are not
/// png's, even though the name contains `.png`. The aliases are what keep the
/// broad type names consistent: `t:mesh` and `t:audio` each cover both the
/// source-format and native-asset families of their kind, while `t:mesh_asset`
/// / `t:audio_source` remain exact selectors.
fn type_matches(candidate: &SearchCandidate<'_>, any_of: &[String]) -> bool {
    let matches = |candidate: &str| any_of.iter().any(|alt| alt.eq_ignore_ascii_case(candidate));
    if candidate.is_folder {
        return matches("folder");
    }
    if let Some(kind) = candidate.file_type
        && (matches(kind.id)
            || kind.extensions.iter().any(|extension| matches(extension))
            || kind.search_aliases.iter().any(|alias| matches(alias)))
    {
        return true;
    }
    if let Some(asset_type) = candidate.asset_type
        && matches(asset_type)
    {
        return true;
    }
    if candidate.file_type.is_none()
        && let Some(extension) = candidate.extension
    {
        return matches(extension);
    }
    false
}

/// Whether `path` is a candidate under `scope`.
///
/// `SelectedFolder` uses [`RelPath::strip_prefix`], which treats the root as
/// the empty prefix and includes the active folder itself: an active directory
/// of `None` or the root therefore means the whole tree. `Assets` and `Library`
/// split on [`ProjectTree::is_under_system`] — the same predicate the tree
/// documents for `In Library` — so they partition the tree between them.
fn in_scope(tree: &ProjectTree, view: &ProjectView, scope: SearchScope, path: &RelPath) -> bool {
    match scope {
        SearchScope::All => true,
        SearchScope::Assets => !tree.is_under_system(path),
        SearchScope::Library => tree.is_under_system(path),
        SearchScope::SelectedFolder => view
            .active
            .as_ref()
            .is_none_or(|active| path.strip_prefix(active).is_some()),
    }
}

/// The nodes matching `query` in `scope`, in the tree's display order.
///
/// The walk is a pre-order DFS over the whole snapshot (the root is the window,
/// never a result), ignoring `view.expanded`, so a hit inside a collapsed folder
/// is still found and the view is never mutated. Hidden names are skipped unless
/// `view.show_hidden`, and a hidden directory takes its whole subtree with it.
/// An empty query filters nothing: every visible candidate in scope is returned.
///
/// The returned ids belong to this tree revision; callers render them through
/// `tree.node(id)` and cache the list under `(tree.revision, query, scope, …)`.
pub fn search(
    tree: &ProjectTree,
    view: &ProjectView,
    types: &FileTypeRegistry,
    query: &SearchQuery,
    scope: SearchScope,
) -> Vec<NodeId> {
    search_with_tags(tree, view, types, query, scope, &TagIndex::default())
}

/// [`search`], with the file Tag index that bare terms and `tag:` read.
///
/// Keeping this beside the no-tag entry point preserves every old caller's
/// meaning: they explicitly opted out of file Tags rather than silently
/// searching a global default.
pub fn search_with_tags(
    tree: &ProjectTree,
    view: &ProjectView,
    types: &FileTypeRegistry,
    query: &SearchQuery,
    scope: SearchScope,
    tags: &TagIndex,
) -> Vec<NodeId> {
    let mut hits = Vec::new();
    // Children are pushed reversed so they pop in display order. The explicit
    // stack keeps a deep project from growing the call stack.
    let mut stack: Vec<NodeId> = tree.children(tree.root()).iter().rev().copied().collect();
    while let Some(id) = stack.pop() {
        let Some(node) = tree.node(id) else {
            continue;
        };
        // Visibility comes before scope and query, and `continue` runs before
        // the children are pushed: that one branch skips a hidden directory's
        // whole subtree, the same rule `visible_rows` follows.
        if !view.show_hidden && types.is_hidden(node.name()) {
            continue;
        }
        if in_scope(tree, view, scope, &node.path) && query.matches(types, node, tags) {
            hits.push(id);
        }
        if node.is_folder() {
            stack.extend(node.children.iter().rev().copied());
        }
    }
    hits
}

/// The Project panel's two search-result sections: project hits first (in the
/// tree's display order), then Asset Library hits (in binding order).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SearchResults {
    pub project: Vec<NodeId>,
    pub libraries: Vec<LibraryHit>,
}

/// Run the project search and, when a prepared Library index is supplied,
/// append the matching Library entries. The project half is untouched by the
/// Library half: scopes keep filtering the project only.
pub fn search_with_libraries(
    tree: &ProjectTree,
    view: &ProjectView,
    types: &FileTypeRegistry,
    query: &SearchQuery,
    scope: SearchScope,
    tags: &TagIndex,
    libraries: Option<&LibrarySearchIndex>,
) -> SearchResults {
    let project = search_with_tags(tree, view, types, query, scope, tags);
    let libraries = libraries
        .map(|index| index.hits(types, query))
        .unwrap_or_default();
    SearchResults { project, libraries }
}

/// One Asset Library entry matching the Project panel's cross-library search.
///
/// The hit owns its snapshot entry (identity, stable type, content-root-
/// relative path and importability) and the Library's display name, so the
/// content grid can draw its badge without touching the snapshot or the disk.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct LibraryHit {
    /// The bound Library the entry came from.
    pub library: LibraryId,
    /// The Library's display name at snapshot time (badge text).
    pub library_name: String,
    /// The matched entry in the Library snapshot.
    pub entry: LibraryEntry,
    /// The entry file's Tag paths from the same snapshot.
    pub tags: Vec<String>,
}

/// A bound Library that cannot contribute hits yet (no snapshot, or a scan is
/// still in flight). The Project panel shows these as a visible status line
/// instead of pretending the Library returned no matches.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LibrarySearchIssue {
    /// The Library's stable identity.
    pub library: LibraryId,
    /// A short display name to lead the status line with.
    pub name: String,
    /// The complete status message, including range/error detail.
    pub message: String,
}

/// A derived, in-memory search index over the bound Libraries' snapshots.
///
/// Building it reads only metadata already present in
/// [`AssetLibrariesState`]; searching never touches the file system or the
/// network. The caller caches this value under the Libraries' snapshot
/// generation/revision signature and throws it away as soon as that signature
/// changes, so a refreshed snapshot can never be searched through stale data.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LibrarySearchIndex {
    libraries: Vec<SearchableLibrary>,
    issues: Vec<LibrarySearchIssue>,
    bound_libraries: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct SearchableLibrary {
    id: LibraryId,
    name: String,
    entries: Vec<SearchableEntry>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct SearchableEntry {
    entry: LibraryEntry,
    tags: Vec<String>,
    tags_lower: Vec<String>,
}

impl LibrarySearchIndex {
    /// Project the bound Libraries and their current snapshots into a search
    /// index, preserving binding order and each snapshot's entry order.
    pub fn from_state(state: &AssetLibrariesState) -> Self {
        let mut libraries = Vec::new();
        let mut issues = Vec::new();
        for row in &state.libraries {
            let Some(snapshot) = row.snapshot.as_ref() else {
                let name = row.display_name();
                let message = if row.scanning {
                    format!("{name}: scanning…")
                } else if let Some(error) = &row.error {
                    format!("{name}: {error}")
                } else {
                    format!("{name}: no snapshot available")
                };
                issues.push(LibrarySearchIssue {
                    library: row.binding.id,
                    name,
                    message,
                });
                continue;
            };
            let name = snapshot.manifest.name.clone();
            let tags_by_path: HashMap<&str, &Vec<String>> = snapshot
                .files
                .iter()
                .map(|file| (file.path.as_str(), &file.tags))
                .collect();
            let entries = snapshot
                .entries
                .iter()
                .map(|entry| {
                    let tags = tags_by_path
                        .get(entry.path.as_str())
                        .map(|tags| (*tags).clone())
                        .unwrap_or_default();
                    let tags_lower = tags.iter().map(|tag| tag.to_lowercase()).collect();
                    SearchableEntry {
                        entry: entry.clone(),
                        tags,
                        tags_lower,
                    }
                })
                .collect();
            libraries.push(SearchableLibrary {
                id: row.binding.id,
                name,
                entries,
            });
        }
        Self {
            libraries,
            issues,
            bound_libraries: state.libraries.len(),
        }
    }

    /// Libraries that cannot contribute hits right now.
    pub fn issues(&self) -> &[LibrarySearchIssue] {
        &self.issues
    }

    /// How many valid bindings the project has (including ones without a
    /// snapshot yet).
    pub fn bound_libraries(&self) -> usize {
        self.bound_libraries
    }

    /// The matching entries across all Libraries in binding order, then entry
    /// order. An empty query deliberately returns no entries: the cross-library
    /// toggle is only active while there is a search term.
    pub fn hits(&self, types: &FileTypeRegistry, query: &SearchQuery) -> Vec<LibraryHit> {
        if query.is_empty() {
            return Vec::new();
        }
        let mut hits = Vec::new();
        for library in &self.libraries {
            for item in &library.entries {
                let path = item.entry.path.as_str();
                let name = path.rsplit('/').next().unwrap_or(path);
                let file_type = types.lookup(name);
                let candidate = SearchCandidate {
                    name,
                    path,
                    is_folder: false,
                    file_type,
                    extension: file_extension(name),
                    asset_type: Some(item.entry.asset_type.as_str()),
                };
                let tag_matches =
                    |needle: &str| item.tags_lower.iter().any(|tag| tag.contains(needle));
                if query.matches_candidate(&candidate, &tag_matches) {
                    hits.push(LibraryHit {
                        library: library.id,
                        library_name: library.name.clone(),
                        entry: item.entry.clone(),
                        tags: item.tags.clone(),
                    });
                }
            }
        }
        hits
    }
}
