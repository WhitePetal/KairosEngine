//! Project search: grammar, scope, visibility, expansion and ordering.
//!
//! Every case builds a `ProjectTree` from `ScanEntry` values by hand — no
//! tempdir, no file system — because `search` is a pure walk over the snapshot.
//! The fixture is one project that exercises every rule at once:
//!
//! ```text
//! .hidden/secret.png              hidden directory: its whole subtree is hidden
//! docs/slides.pptx                unregistered extension (matches as itself)
//! res/readme.md
//! res/models/material.mat         type id "material", label "mat"
//! res/models/notes.xyz            unregistered extension
//! res/models/Suzanne.png          type id "texture", label/extension "png"
//! res/models/Suzanne.png.meta     companion sidecar (hidden)
//! res/shaders/lit.wgsl
//! scripts/main.rs
//! tmp/cache.wgsl
//! tmp/icon.png
//! .gitignore                      hidden dot file
//! AGENTS.md
//! Library/cache/data.bin          system directory (ordered last at the root)
//! Library/Logs/run.log
//! Library/Logs/shot.png
//! ```
//!
//! Expected lists are written as relative paths (not `NodeId`s) so a failure
//! says *what* is wrong, and they are spelled in tree display order: folders
//! before files, names case-insensitively, system roots last, pre-order DFS.

// Link the crates whose file-family declarations the builtin view collects.
use kairos_engine as _;

use kairos_editor_core::project::search::{SearchQuery, SearchScope, search, search_with_tags};
use kairos_editor_core::project::{
    FileTypeRegistry, NodeId, NodeKind, ProjectTree, ProjectView, RelPath, ScanEntry, TagIndex,
};

/// A canonical test path; `parse` is the only public constructor.
fn rel(path: impl AsRef<str>) -> RelPath {
    RelPath::parse(path.as_ref()).expect("test path is canonical")
}

fn dir(path: &str) -> ScanEntry {
    ScanEntry {
        path: rel(path),
        kind: NodeKind::Folder,
    }
}

fn file(path: &str) -> ScanEntry {
    ScanEntry {
        path: rel(path),
        kind: NodeKind::File,
    }
}

/// The fixture project described in the module docs. Entry order is scrambled
/// on purpose: `assemble` owns the display order, not the scan list.
fn entries() -> Vec<ScanEntry> {
    vec![
        dir("tmp"),
        file("tmp/icon.png"),
        file("res/models/Suzanne.png"),
        dir("res"),
        file("res/readme.md"),
        dir("Library"),
        dir("Library/Logs"),
        file("Library/Logs/run.log"),
        dir(".hidden"),
        file(".hidden/secret.png"),
        dir("res/models"),
        file("res/models/material.mat"),
        file(".gitignore"),
        file("Library/Logs/shot.png"),
        file("tmp/cache.wgsl"),
        dir("scripts"),
        file("scripts/main.rs"),
        file("res/models/Suzanne.png.meta"),
        dir("docs"),
        file("docs/slides.pptx"),
        file("AGENTS.md"),
        file("res/models/notes.xyz"),
        dir("res/shaders"),
        file("res/shaders/lit.wgsl"),
        dir("Library/cache"),
        file("Library/cache/data.bin"),
    ]
}

fn tree() -> ProjectTree {
    let mut tree = ProjectTree::default();
    let report = tree.assemble(&entries(), &[String::from("Library")], false);
    assert!(report.is_clean(), "fixture should assemble cleanly");
    tree
}

fn hidden_view() -> ProjectView {
    ProjectView {
        show_hidden: true,
        ..ProjectView::default()
    }
}

/// The visible project in tree display order (`show_hidden` off, `Assets`).
const ASSETS_VISIBLE: &[&str] = &[
    "docs",
    "docs/slides.pptx",
    "res",
    "res/models",
    "res/models/material.mat",
    "res/models/notes.xyz",
    "res/models/Suzanne.png",
    "res/shaders",
    "res/shaders/lit.wgsl",
    "res/readme.md",
    "scripts",
    "scripts/main.rs",
    "tmp",
    "tmp/cache.wgsl",
    "tmp/icon.png",
    "AGENTS.md",
];

/// The system subtree in tree display order: `Library` is a row of its own and
/// the root-level system directory sorts last.
const LIBRARY_VISIBLE: &[&str] = &[
    "Library",
    "Library/cache",
    "Library/cache/data.bin",
    "Library/Logs",
    "Library/Logs/run.log",
    "Library/Logs/shot.png",
];

/// Everything visible with `show_hidden` off (`All`): assets, then Library.
const ALL_VISIBLE: &[&str] = &[
    "docs",
    "docs/slides.pptx",
    "res",
    "res/models",
    "res/models/material.mat",
    "res/models/notes.xyz",
    "res/models/Suzanne.png",
    "res/shaders",
    "res/shaders/lit.wgsl",
    "res/readme.md",
    "scripts",
    "scripts/main.rs",
    "tmp",
    "tmp/cache.wgsl",
    "tmp/icon.png",
    "AGENTS.md",
    "Library",
    "Library/cache",
    "Library/cache/data.bin",
    "Library/Logs",
    "Library/Logs/run.log",
    "Library/Logs/shot.png",
];

/// Everything with `show_hidden` on (`All`): the hidden directory and its child
/// sort first, the companion follows its owner, and `.gitignore` sorts before
/// `AGENTS.md`. The fixture has no other hidden entries.
const ALL_HIDDEN: &[&str] = &[
    ".hidden",
    ".hidden/secret.png",
    "docs",
    "docs/slides.pptx",
    "res",
    "res/models",
    "res/models/material.mat",
    "res/models/notes.xyz",
    "res/models/Suzanne.png",
    "res/models/Suzanne.png.meta",
    "res/shaders",
    "res/shaders/lit.wgsl",
    "res/readme.md",
    "scripts",
    "scripts/main.rs",
    "tmp",
    "tmp/cache.wgsl",
    "tmp/icon.png",
    ".gitignore",
    "AGENTS.md",
    "Library",
    "Library/cache",
    "Library/cache/data.bin",
    "Library/Logs",
    "Library/Logs/run.log",
    "Library/Logs/shot.png",
];

/// Everything visible with `show_hidden` on under `Assets` (no Library).
const ASSETS_HIDDEN: &[&str] = &[
    ".hidden",
    ".hidden/secret.png",
    "docs",
    "docs/slides.pptx",
    "res",
    "res/models",
    "res/models/material.mat",
    "res/models/notes.xyz",
    "res/models/Suzanne.png",
    "res/models/Suzanne.png.meta",
    "res/shaders",
    "res/shaders/lit.wgsl",
    "res/readme.md",
    "scripts",
    "scripts/main.rs",
    "tmp",
    "tmp/cache.wgsl",
    "tmp/icon.png",
    ".gitignore",
    "AGENTS.md",
];

fn strings(expected: &[&str]) -> Vec<String> {
    expected.iter().map(|path| (*path).to_owned()).collect()
}

/// `base` minus the listed paths, in the same order: expected lists that are a
/// full order with a few exclusions stay readable and cannot silently re-order.
fn without(base: &[&str], removed: &[&str]) -> Vec<String> {
    base.iter()
        .filter(|path| !removed.contains(path))
        .map(|path| (*path).to_owned())
        .collect()
}

fn paths(tree: &ProjectTree, ids: &[NodeId]) -> Vec<String> {
    ids.iter()
        .map(|&id| {
            tree.node(id)
                .expect("search only returns ids of the tree it was given")
                .path
                .to_string()
        })
        .collect()
}

/// Run one search against the fixture with the builtin type table.
fn found(tree: &ProjectTree, view: &ProjectView, text: &str, scope: SearchScope) -> Vec<String> {
    let query = SearchQuery::parse(text);
    let ids = search(tree, view, &FileTypeRegistry::builtin(), &query, scope);
    paths(tree, &ids)
}

/// `Assets` scope, `show_hidden` off: the default search the toolbar starts in.
fn assets(text: &str) -> Vec<String> {
    found(&tree(), &ProjectView::default(), text, SearchScope::Assets)
}

fn assets_hidden(text: &str) -> Vec<String> {
    found(&tree(), &hidden_view(), text, SearchScope::Assets)
}

fn all(text: &str) -> Vec<String> {
    found(&tree(), &ProjectView::default(), text, SearchScope::All)
}

fn all_hidden(text: &str) -> Vec<String> {
    found(&tree(), &hidden_view(), text, SearchScope::All)
}

// ---------------------------------------------------------------------------
// file Tags in search
// ---------------------------------------------------------------------------

#[test]
fn a_bare_term_matches_a_tag_path_as_well_as_the_name() {
    assert_eq!(tagged("buffer"), vec!["res/models/material.mat"]);
    assert_eq!(tagged("BUFFER"), vec!["res/models/material.mat"]);
    assert!(
        !assets("buffer").contains(&String::from("res/models/material.mat")),
        "the no-tag search keeps its old meaning"
    );
}

#[test]
fn a_tag_filter_matches_descendants_and_composes_with_exclusion() {
    assert_eq!(
        tagged("tag:CombatSystem"),
        vec!["res/models/material.mat", "scripts/main.rs"]
    );
    assert_eq!(
        tagged("tag:CombatSystem/Buffer"),
        vec!["res/models/material.mat"]
    );
    assert_eq!(
        tagged("tag:CombatSystem -tag:Cooldown"),
        vec!["res/models/material.mat"]
    );
}

#[test]
fn tag_and_bare_terms_share_the_existing_and_semantics() {
    assert_eq!(tagged("combat cooldown"), vec!["scripts/main.rs"]);
    assert_eq!(tagged("tag:Gameplay"), vec!["scripts/main.rs"]);
    assert_eq!(
        tagged("tag:CombatSystem/Buffer,Gameplay"),
        Vec::<String>::new(),
        "tag: is one path substring, not t:'s comma-OR syntax"
    );
}

#[test]
fn the_path_and_type_filters_do_not_suddenly_read_tags() {
    assert!(tagged("p:CombatSystem").is_empty());
    assert!(tagged("t:CombatSystem").is_empty());
}

fn tagged(text: &str) -> Vec<String> {
    let index = TagIndex::from_records(
        [
            (
                rel("res/models/material.mat"),
                vec![String::from("CombatSystem/Buffer")],
            ),
            (
                rel("scripts/main.rs"),
                vec![
                    String::from("CombatSystem/Cooldown"),
                    String::from("Gameplay"),
                ],
            ),
            (rel("res/readme.md"), vec![String::from("Docs")]),
        ],
        1,
    );
    let tree = tree();
    search_with_tags(
        &tree,
        &ProjectView::default(),
        &FileTypeRegistry::builtin(),
        &SearchQuery::parse(text),
        SearchScope::Assets,
        &index,
    )
    .iter()
    .map(|id| tree.node(*id).unwrap().path.to_string())
    .collect()
}

// ---------------------------------------------------------------------------
// query shape
// ---------------------------------------------------------------------------

#[test]
fn the_default_scope_is_assets() {
    assert_eq!(SearchScope::default(), SearchScope::Assets);
}

/// The component layer imports the search API from the `project::search`
/// module; the project root re-exports the same items for `project::*`
/// callers. Pin both paths and the exact `search` signature.
#[test]
fn the_search_api_is_reachable_from_the_module_and_the_project_root() {
    use kairos_editor_core::project::{
        SearchQuery as ReexportedQuery, SearchScope as ReexportedScope, search as reexported,
    };

    // The module path compiles with exactly this signature:
    let through_module: fn(
        &ProjectTree,
        &ProjectView,
        &FileTypeRegistry,
        &SearchQuery,
        SearchScope,
    ) -> Vec<NodeId> = search;
    let through_reexport: fn(
        &ProjectTree,
        &ProjectView,
        &FileTypeRegistry,
        &ReexportedQuery,
        ReexportedScope,
    ) -> Vec<NodeId> = reexported;

    let tree = tree();
    let view = ProjectView::default();
    let query = ReexportedQuery::parse("t:png");
    assert_eq!(
        through_module(
            &tree,
            &view,
            &FileTypeRegistry::builtin(),
            &query,
            SearchScope::Assets
        ),
        through_reexport(
            &tree,
            &view,
            &FileTypeRegistry::builtin(),
            &query,
            ReexportedScope::Assets
        )
    );
    assert_eq!(
        paths(
            &tree,
            &through_module(
                &tree,
                &view,
                &FileTypeRegistry::builtin(),
                &query,
                ReexportedScope::default()
            )
        ),
        strings(&["res/models/Suzanne.png", "tmp/icon.png"])
    );
}

/// An unscanned project is a bare root: no rows, so no scope can find a hit.
#[test]
fn an_empty_project_has_no_search_hits_in_any_scope() {
    let tree = ProjectTree::default();
    let view = ProjectView::default();
    for scope in [
        SearchScope::All,
        SearchScope::Assets,
        SearchScope::Library,
        SearchScope::SelectedFolder,
    ] {
        assert_eq!(
            found(&tree, &view, "", scope),
            Vec::<String>::new(),
            "{scope:?}"
        );
        assert_eq!(
            found(&tree, &view, "t:folder", scope),
            Vec::<String>::new(),
            "{scope:?}"
        );
    }
}

/// Blank text has no terms. A half-typed or value-less filter (`t:`, `p:`, a
/// lone `-`) is also dropped instead of making the list blink empty.
#[test]
fn blank_and_empty_terms_parse_to_an_empty_query() {
    for text in [
        "", "   ", "\t\n", "t:", "p:", "t:   ", "p:  ", "-", "- ", "-t:", "-p:", "t:,,,", "t: ,",
    ] {
        assert!(
            SearchQuery::parse(text).is_empty(),
            "`{text}` carries no effective term"
        );
    }
    for text in ["Suzanne", "t:mat", "p:res", "-t:meta", "-readme"] {
        assert!(
            !SearchQuery::parse(text).is_empty(),
            "`{text}` is an effective filter"
        );
    }
    assert!(SearchQuery::default().is_empty());
}

/// An empty `t:` / `p:` is dropped without swallowing the term after it: a
/// value never starts with `-` or another `t:`/`p:` prefix, so `t: -p:tmp` is
/// just the exclusion and a trailing `t:` leaves the preceding term in force.
#[test]
fn an_empty_filter_does_not_swallow_the_next_term() {
    assert_eq!(assets("t: -p:tmp"), assets("-p:tmp"));
    assert_eq!(assets("-t: -p:tmp"), assets("-p:tmp"));
    assert_eq!(assets("p: -t:folder"), assets("-t:folder"));
    assert_eq!(assets("t: p:res"), assets("p:res"));
    assert_eq!(assets("t: t:mat"), assets("t:mat"));
    assert_eq!(assets("Suzanne t:"), strings(&["res/models/Suzanne.png"]));
    assert_eq!(assets("Suzanne p:"), strings(&["res/models/Suzanne.png"]));
    // The empty prefix is still a delimiter: the comma-valued `t:` before the
    // exclusion drops out rather than hiding `-p:tmp`.
    assert_eq!(assets("t: , -p:tmp"), assets("-p:tmp"));
}

/// Equivalent text parses to equal values, so the panel can key its result
/// cache on the parsed query instead of the raw string.
#[test]
fn equivalent_text_parses_to_equal_queries() {
    assert_eq!(SearchQuery::parse(""), SearchQuery::default());
    assert_eq!(
        SearchQuery::parse("t:Material"),
        SearchQuery::parse("t: material")
    );
    assert_eq!(
        SearchQuery::parse("  Suzanne   PNG "),
        SearchQuery::parse("suzanne png")
    );
    // The `t:`/`p:` prefix is case-insensitive, as is its value.
    assert_eq!(SearchQuery::parse("T:Mat"), SearchQuery::parse("t:mat"));
    // Term order is part of the parsed value (the text differed), even though
    // AND makes the two queries match the same nodes.
    assert_ne!(SearchQuery::parse("a b"), SearchQuery::parse("b a"));
}

/// A blank query filters nothing — but scope and visibility still apply, and
/// the result is the tree's display order, root-level system directory last.
#[test]
fn a_blank_query_lists_every_visible_asset_in_tree_order() {
    for text in ["", "   ", "\t\n", "t:", "p:", "-", "-t:", "t:,,,", "t: ,"] {
        assert_eq!(assets(text), strings(ASSETS_VISIBLE), "query `{text}`");
    }
}

#[test]
fn the_scope_still_applies_when_the_query_is_empty() {
    assert_eq!(all(""), strings(ALL_VISIBLE));
    assert_eq!(
        found(&tree(), &ProjectView::default(), "", SearchScope::Library),
        strings(LIBRARY_VISIBLE)
    );
    assert_eq!(all_hidden(""), strings(ALL_HIDDEN));
    assert_eq!(assets_hidden(""), strings(ASSETS_HIDDEN));
}

// ---------------------------------------------------------------------------
// bare terms
// ---------------------------------------------------------------------------

/// A bare term without `/` is a case-insensitive substring of the row's own
/// name; with `/` it is a case-insensitive substring of the relative path.
#[test]
fn bare_terms_match_names_case_insensitively() {
    for query in ["Suzanne", "suzanne", "SUZANNE", "zann"] {
        assert_eq!(
            assets(query),
            strings(&["res/models/Suzanne.png"]),
            "query `{query}`"
        );
    }

    let cases: &[(&str, &[&str])] = &[
        ("readme", &["res/readme.md"]),
        ("README", &["res/readme.md"]),
        // No slash: only the name counts. The `models` folder matches itself,
        // not the entries inside it.
        ("models", &["res/models"]),
        ("models -t:folder", &[]),
        ("AGENTS", &["AGENTS.md"]),
        ("notes.xyz", &["res/models/notes.xyz"]),
        ("no-such-name", &[]),
        // A slash makes it a path substring: the folder and everything below
        // it, in pre-order.
        (
            "res/models",
            &[
                "res/models",
                "res/models/material.mat",
                "res/models/notes.xyz",
                "res/models/Suzanne.png",
            ],
        ),
        (
            "res/mod",
            &[
                "res/models",
                "res/models/material.mat",
                "res/models/notes.xyz",
                "res/models/Suzanne.png",
            ],
        ),
        (
            "RES/MOD",
            &[
                "res/models",
                "res/models/material.mat",
                "res/models/notes.xyz",
                "res/models/Suzanne.png",
            ],
        ),
        // The folder itself does not contain the trailing separator.
        (
            "res/",
            &[
                "res/models",
                "res/models/material.mat",
                "res/models/notes.xyz",
                "res/models/Suzanne.png",
                "res/shaders",
                "res/shaders/lit.wgsl",
                "res/readme.md",
            ],
        ),
        ("models/Suzanne", &["res/models/Suzanne.png"]),
    ];
    for (query, expected) in cases {
        assert_eq!(assets(query), strings(expected), "query `{query}`");
    }
}

// ---------------------------------------------------------------------------
// t: file-type filters
// ---------------------------------------------------------------------------

/// `t:` accepts the type table's three names for a family — id, label, any
/// extension — all case-insensitively, plus the literal `folder` for
/// directories.
#[test]
fn type_filters_match_ids_labels_extensions_and_folders() {
    let cases: &[(&str, &[&str])] = &[
        // `FileType::id` ("material"), label ("mat") and extension ("mat").
        ("t:material", &["res/models/material.mat"]),
        ("t:Material", &["res/models/material.mat"]),
        ("t:mat", &["res/models/material.mat"]),
        ("t:MAT", &["res/models/material.mat"]),
        // The prefix is case-insensitive too.
        ("T:Material", &["res/models/material.mat"]),
        // `FileType::id` ("texture") and label/extension ("png").
        ("t:texture", &["res/models/Suzanne.png", "tmp/icon.png"]),
        ("t:png", &["res/models/Suzanne.png", "tmp/icon.png"]),
        ("t:PNG", &["res/models/Suzanne.png", "tmp/icon.png"]),
        ("t:md", &["res/readme.md", "AGENTS.md"]),
        ("t:rs", &["scripts/main.rs"]),
        ("t:wgsl", &["res/shaders/lit.wgsl", "tmp/cache.wgsl"]),
        // Unregistered types still match their extension, case-insensitively.
        ("t:pptx", &["docs/slides.pptx"]),
        ("t:PPTX", &["docs/slides.pptx"]),
        ("t:xyz", &["res/models/notes.xyz"]),
        ("t:no-such-type", &[]),
        // Folders are their own pseudo-type; the folder row itself is a hit.
        (
            "t:folder",
            &["docs", "res", "res/models", "res/shaders", "scripts", "tmp"],
        ),
        (
            "t:Folder",
            &["docs", "res", "res/models", "res/shaders", "scripts", "tmp"],
        ),
    ];
    for (query, expected) in cases {
        assert_eq!(assets(query), strings(expected), "query `{query}`");
    }
}

/// The broad type names users reach for must behave the same for every family
/// group: `t:mesh` finds `.glb` sources and native `.mesh` assets, and
/// `t:audio` finds `.audio` assets and `.ogg`/`.wav` source clips. Nobody needs
/// to know the internal `audio_source` id to find a sound file; the old exact
/// ids stay available for narrowing.
#[test]
fn t_audio_covers_audio_assets_and_audio_sources_like_t_mesh_covers_glb_and_mesh() {
    let mut tree = ProjectTree::default();
    let report = tree.assemble(
        &[
            dir("res"),
            file("res/Blip.audio"),
            file("res/Score.ogg"),
            file("res/Sine.wav"),
            file("res/Ball.glb"),
            file("res/Ball.mesh"),
            file("res/Suzanne.png"),
        ],
        &[],
        false,
    );
    assert!(report.is_clean(), "fixture should assemble cleanly");
    let view = ProjectView::default();
    let types = FileTypeRegistry::builtin();
    let found = |text: &str| {
        paths(
            &tree,
            &search(
                &tree,
                &view,
                &types,
                &SearchQuery::parse(text),
                SearchScope::Assets,
            ),
        )
    };

    // `t:mesh` is the established broad name: both mesh families match.
    assert_eq!(found("t:mesh"), strings(&["res/Ball.glb", "res/Ball.mesh"]));
    assert_eq!(found("t:Mesh"), strings(&["res/Ball.glb", "res/Ball.mesh"]));
    assert_eq!(found("t:mesh_asset"), strings(&["res/Ball.mesh"]));
    assert_eq!(found("t:glb"), strings(&["res/Ball.glb"]));

    // `t:audio` now does the same for audio: asset files and source clips both
    // answer to the human name, without typing the internal `audio_source`.
    assert_eq!(
        found("t:audio"),
        strings(&["res/Blip.audio", "res/Score.ogg", "res/Sine.wav"])
    );
    assert_eq!(
        found("t:Audio"),
        strings(&["res/Blip.audio", "res/Score.ogg", "res/Sine.wav"])
    );
    // Exact selectors still narrow: the source-only id.
    assert_eq!(
        found("t:audio_source"),
        strings(&["res/Score.ogg", "res/Sine.wav"])
    );

    // Exclusions and comma alternatives see the same broad alias.
    assert_eq!(
        found("t:audio -t:audio_source"),
        strings(&["res/Blip.audio"])
    );
    assert_eq!(found("t:mesh -t:mesh_asset"), strings(&["res/Ball.glb"]));
    assert_eq!(
        found("-t:audio"),
        strings(&["res", "res/Ball.glb", "res/Ball.mesh", "res/Suzanne.png"]),
        "the broad alias also applies to an exclusion, leaving only non-audio entries"
    );
    assert_eq!(
        found("t:audio,mesh"),
        strings(&[
            "res/Ball.glb",
            "res/Ball.mesh",
            "res/Blip.audio",
            "res/Score.ogg",
            "res/Sine.wav",
        ])
    );
}

/// `.toml` became a first-class family, so `t:toml` reaches it through the
/// registry (not only through the unknown-extension fallback), and a sibling
/// with another extension is not swept in. Case-insensitive as every `t:` term.
#[test]
fn t_toml_matches_the_new_family_and_not_its_neighbours() {
    let mut tree = ProjectTree::default();
    let report = tree.assemble(
        &[
            dir("res"),
            file("res/Cargo.toml"),
            file("res/deny.toml"),
            file("res/Cargo.lock"),
            file("res/readme.md"),
        ],
        &[],
        false,
    );
    assert!(report.is_clean(), "fixture should assemble cleanly");
    let view = ProjectView::default();
    let types = FileTypeRegistry::builtin();
    let found = |text: &str| {
        paths(
            &tree,
            &search(
                &tree,
                &view,
                &types,
                &SearchQuery::parse(text),
                SearchScope::Assets,
            ),
        )
    };

    assert_eq!(
        found("t:toml"),
        strings(&["res/Cargo.toml", "res/deny.toml"])
    );
    assert_eq!(
        found("t:Toml"),
        strings(&["res/Cargo.toml", "res/deny.toml"])
    );
    assert_eq!(
        found("-t:toml"),
        strings(&["res", "res/Cargo.lock", "res/readme.md"]),
        "the family filter excludes both TOML files and nothing else"
    );
}

/// Comma-separated alternatives are ORed; empty alternatives are ignored, so a
/// trailing or doubled comma is harmless.
#[test]
fn comma_separated_type_alternatives_are_ored() {
    let cases: &[(&str, &[&str])] = &[
        (
            "t:mat,png",
            &[
                "res/models/material.mat",
                "res/models/Suzanne.png",
                "tmp/icon.png",
            ],
        ),
        // Alternative order does not change the result order: tree order wins.
        (
            "t:png,mat",
            &[
                "res/models/material.mat",
                "res/models/Suzanne.png",
                "tmp/icon.png",
            ],
        ),
        ("t:mat,", &["res/models/material.mat"]),
        (
            "t:,,,mat,,png,",
            &[
                "res/models/material.mat",
                "res/models/Suzanne.png",
                "tmp/icon.png",
            ],
        ),
        (
            "t:mat,md",
            &["res/models/material.mat", "res/readme.md", "AGENTS.md"],
        ),
        // A folder alternative and a file alternative in one list.
        (
            "t:folder,mat",
            &[
                "docs",
                "res",
                "res/models",
                "res/models/material.mat",
                "res/shaders",
                "scripts",
                "tmp",
            ],
        ),
        (
            "t:folder,png",
            &[
                "docs",
                "res",
                "res/models",
                "res/models/Suzanne.png",
                "res/shaders",
                "scripts",
                "tmp",
                "tmp/icon.png",
            ],
        ),
    ];
    for (query, expected) in cases {
        assert_eq!(assets(query), strings(expected), "query `{query}`");
    }
}

/// `t: Material` puts a space after the colon; the value is the next token. The
/// same holds for `p:` and for the negated forms — and a list may follow the
/// space as one token.
#[test]
fn a_filter_may_follow_its_colon_after_a_space() {
    let cases: &[(&str, &[&str])] = &[
        ("t: Material", &["res/models/material.mat"]),
        ("t:   Material", &["res/models/material.mat"]),
        (
            "t: mat,png",
            &[
                "res/models/material.mat",
                "res/models/Suzanne.png",
                "tmp/icon.png",
            ],
        ),
        (
            "p: res/models",
            &[
                "res/models",
                "res/models/material.mat",
                "res/models/notes.xyz",
                "res/models/Suzanne.png",
            ],
        ),
        (
            "p:   models",
            &[
                "res/models",
                "res/models/material.mat",
                "res/models/notes.xyz",
                "res/models/Suzanne.png",
            ],
        ),
    ];
    for (query, expected) in cases {
        assert_eq!(assets(query), strings(expected), "query `{query}`");
    }

    // The exclusion form takes the same post-colon space: with hidden files
    // shown, `Suzanne` matches the owner and its `.meta`; `-t: meta` drops the
    // companion, exactly like `-t:meta`.
    assert_eq!(
        assets_hidden("Suzanne"),
        strings(&["res/models/Suzanne.png", "res/models/Suzanne.png.meta"])
    );
    assert_eq!(
        assets_hidden("Suzanne -t: meta"),
        strings(&["res/models/Suzanne.png"])
    );
    assert_eq!(
        assets_hidden("Suzanne -t:meta"),
        strings(&["res/models/Suzanne.png"])
    );
}

// ---------------------------------------------------------------------------
// p: directory-path filters
// ---------------------------------------------------------------------------

/// `p:` matches directory paths only: a folder through its own path, a file
/// through its parent directory. A file's own name can never satisfy it.
#[test]
fn path_filters_match_directory_paths_only() {
    let cases: &[(&str, &[&str])] = &[
        (
            "p:models",
            &[
                "res/models",
                "res/models/material.mat",
                "res/models/notes.xyz",
                "res/models/Suzanne.png",
            ],
        ),
        (
            "p:res/models",
            &[
                "res/models",
                "res/models/material.mat",
                "res/models/notes.xyz",
                "res/models/Suzanne.png",
            ],
        ),
        (
            "p:res",
            &[
                "res",
                "res/models",
                "res/models/material.mat",
                "res/models/notes.xyz",
                "res/models/Suzanne.png",
                "res/shaders",
                "res/shaders/lit.wgsl",
                "res/readme.md",
            ],
        ),
        ("p:docs", &["docs", "docs/slides.pptx"]),
        ("p:scripts", &["scripts", "scripts/main.rs"]),
        // No directory is called `png` or `Suzanne`: the files with those names
        // do not match, because a file contributes only its parent directory.
        ("p:png", &[]),
        ("p:Suzanne", &[]),
        // A root-level file has the empty directory path, and even a file whose
        // full relative path contains the term is not a directory path.
        ("p:AGENTS", &[]),
        ("p:res/models/Suzanne.png", &[]),
        // `p:tmp` matches the `tmp` folder itself; excluding folders leaves the
        // two files that sit inside it.
        ("p:tmp -t:folder", &["tmp/cache.wgsl", "tmp/icon.png"]),
        (
            "p:models -t:folder",
            &[
                "res/models/material.mat",
                "res/models/notes.xyz",
                "res/models/Suzanne.png",
            ],
        ),
    ];
    for (query, expected) in cases {
        assert_eq!(assets(query), strings(expected), "query `{query}`");
    }
}

/// A `p:` term has no power outside its scope: `p:library` matches nothing in
/// `Assets` because no non-system directory path contains "library".
#[test]
fn a_directory_filter_respects_the_scope() {
    assert_eq!(assets("p:library"), strings(&[]));
    assert_eq!(all("p:library"), strings(LIBRARY_VISIBLE));
}

// ---------------------------------------------------------------------------
// exclusion and AND
// ---------------------------------------------------------------------------

#[test]
fn negative_terms_exclude_matching_items() {
    let cases: &[(&str, &[&str])] = &[
        ("t:png -p:tmp", &["res/models/Suzanne.png"]),
        ("t:png -p:res", &["tmp/icon.png"]),
        ("t:wgsl -p:tmp", &["res/shaders/lit.wgsl"]),
        ("t:wgsl -p: res", &["tmp/cache.wgsl"]),
        ("t:mat -t:png", &["res/models/material.mat"]),
        ("t:png -t:png", &[]),
        // Comma alternatives are ORed under a `-t:` too.
        ("t:png -t:mat,png", &[]),
        ("t:folder -t:folder", &[]),
        ("md -readme", &["AGENTS.md"]),
        (
            "t:folder -res/mod",
            &["docs", "res", "res/shaders", "scripts", "tmp"],
        ),
    ];
    for (query, expected) in cases {
        assert_eq!(assets(query), strings(expected), "query `{query}`");
    }

    // A lone negation keeps everything it does not match.
    assert_eq!(
        assets("-t:folder"),
        strings(&[
            "docs/slides.pptx",
            "res/models/material.mat",
            "res/models/notes.xyz",
            "res/models/Suzanne.png",
            "res/shaders/lit.wgsl",
            "res/readme.md",
            "scripts/main.rs",
            "tmp/cache.wgsl",
            "tmp/icon.png",
            "AGENTS.md",
        ])
    );
    assert_eq!(
        assets("-readme"),
        without(ASSETS_VISIBLE, &["res/readme.md"])
    );
    assert_eq!(
        assets("-p:tmp"),
        without(ASSETS_VISIBLE, &["tmp", "tmp/cache.wgsl", "tmp/icon.png"])
    );
}

/// Exclusions apply to hidden entries only when they are visible, exactly like
/// positive terms: with the eye switch on, `-t:meta` really removes the
/// companion from the result.
#[test]
fn negative_terms_apply_to_hidden_items_when_they_are_shown() {
    assert_eq!(
        assets_hidden("-t: meta"),
        without(ASSETS_HIDDEN, &["res/models/Suzanne.png.meta"])
    );
    assert_eq!(
        assets("-t:meta"),
        strings(ASSETS_VISIBLE),
        "nothing hidden is in the result to exclude"
    );
}

/// Every term has to accept the node: AND across type, path, name and
/// exclusions. Whitespace separates terms, so `t:mat png` is type mat AND name
/// png, not an OR list.
#[test]
fn terms_are_combined_with_and() {
    let cases: &[(&str, &[&str])] = &[
        ("t:png Suzanne", &["res/models/Suzanne.png"]),
        ("Suzanne p:models", &["res/models/Suzanne.png"]),
        ("Suzanne p:tmp", &[]),
        ("t:folder models", &["res/models"]),
        (
            "t:mat,png p:res",
            &["res/models/material.mat", "res/models/Suzanne.png"],
        ),
        (
            "res/mod -t:folder",
            &[
                "res/models/material.mat",
                "res/models/notes.xyz",
                "res/models/Suzanne.png",
            ],
        ),
        ("t:mat png", &[]),
        ("res/models p:png", &[]),
    ];
    for (query, expected) in cases {
        assert_eq!(assets(query), strings(expected), "query `{query}`");
    }
}

// ---------------------------------------------------------------------------
// hidden visibility
// ---------------------------------------------------------------------------

/// Dot files and companion sidecars are candidates only while the eye switch
/// is on; a hidden directory takes its whole subtree with it.
#[test]
fn hidden_items_are_searched_only_when_they_are_shown() {
    let tree = tree();
    let visible = ProjectView::default();
    let hidden = hidden_view();

    let cases: &[(&str, &[&str], &[&str])] = &[
        (
            "Suzanne",
            &["res/models/Suzanne.png"],
            &["res/models/Suzanne.png", "res/models/Suzanne.png.meta"],
        ),
        ("meta", &[], &["res/models/Suzanne.png.meta"]),
        ("t:meta", &[], &["res/models/Suzanne.png.meta"]),
        ("t:companion", &[], &["res/models/Suzanne.png.meta"]),
        ("secret", &[], &[".hidden/secret.png"]),
        ("gitignore", &[], &[".gitignore"]),
        (
            "t:folder",
            &["docs", "res", "res/models", "res/shaders", "scripts", "tmp"],
            &[
                ".hidden",
                "docs",
                "res",
                "res/models",
                "res/shaders",
                "scripts",
                "tmp",
            ],
        ),
        (
            // A png inside a hidden directory stays hidden with the directory,
            // and the `.png.meta` companion never counts as a png.
            "t:png",
            &["res/models/Suzanne.png", "tmp/icon.png"],
            &[
                ".hidden/secret.png",
                "res/models/Suzanne.png",
                "tmp/icon.png",
            ],
        ),
        (
            "png",
            &["res/models/Suzanne.png", "tmp/icon.png"],
            &[
                ".hidden/secret.png",
                "res/models/Suzanne.png",
                "res/models/Suzanne.png.meta",
                "tmp/icon.png",
            ],
        ),
    ];
    for (query, off, on) in cases {
        assert_eq!(
            found(&tree, &visible, query, SearchScope::Assets),
            strings(off),
            "hidden off: `{query}`"
        );
        assert_eq!(
            found(&tree, &hidden, query, SearchScope::Assets),
            strings(on),
            "hidden on: `{query}`"
        );
    }

    // The hidden subtree is skipped before scope and query are asked: neither
    // `All` nor `Assets` leaks `.hidden/secret.png` while the eye is off.
    assert_eq!(all("secret"), strings(&[]));
    assert_eq!(all_hidden("secret"), strings(&[".hidden/secret.png"]));
    assert!(!all("t:png").contains(&String::from(".hidden/secret.png")));
}

// ---------------------------------------------------------------------------
// scope
// ---------------------------------------------------------------------------

#[test]
fn scopes_restrict_which_directories_are_searched() {
    let tree = tree();
    let visible = ProjectView::default();

    assert_eq!(
        found(&tree, &visible, "t:png", SearchScope::Assets),
        strings(&["res/models/Suzanne.png", "tmp/icon.png"])
    );
    assert_eq!(
        found(&tree, &visible, "t:png", SearchScope::Library),
        strings(&["Library/Logs/shot.png"])
    );
    assert_eq!(
        found(&tree, &visible, "t:png", SearchScope::All),
        strings(&[
            "res/models/Suzanne.png",
            "tmp/icon.png",
            "Library/Logs/shot.png"
        ]),
        "All appends the system subtree after the assets"
    );

    // Library is exactly the system subtree, its root row included.
    assert_eq!(
        found(&tree, &visible, "", SearchScope::Library),
        strings(LIBRARY_VISIBLE)
    );
    assert_eq!(
        found(&tree, &visible, "t:folder", SearchScope::Library),
        strings(&["Library", "Library/cache", "Library/Logs"])
    );
    assert_eq!(
        found(&tree, &visible, "t:folder", SearchScope::All),
        strings(&[
            "docs",
            "res",
            "res/models",
            "res/shaders",
            "scripts",
            "tmp",
            "Library",
            "Library/cache",
            "Library/Logs",
        ]),
        "system roots sort last at the root, so Library comes after the assets"
    );
}

/// `SelectedFolder` is the subtree rooted at `view.active`, in tree order. The
/// active folder itself is part of its subtree (so `t:folder` with `res` active
/// lists `res`, `res/models`, `res/shaders`); an absent active directory or the
/// root as the active directory means the whole tree, system directories
/// included.
#[test]
fn selected_folder_scope_is_the_subtree_of_the_active_directory() {
    let tree = tree();
    let scoped = |active: Option<&str>, query: &str, show_hidden: bool| {
        let view = ProjectView {
            active: active.map(rel),
            show_hidden,
            ..ProjectView::default()
        };
        found(&tree, &view, query, SearchScope::SelectedFolder)
    };

    // No active directory (or the root as active) is the whole tree, Library
    // included — the root is the empty prefix.
    assert_eq!(scoped(None, "", false), strings(ALL_VISIBLE));
    assert_eq!(scoped(Some(""), "", false), strings(ALL_VISIBLE));
    assert_eq!(
        scoped(None, "t:png", false),
        strings(&[
            "res/models/Suzanne.png",
            "tmp/icon.png",
            "Library/Logs/shot.png"
        ])
    );

    // The active folder's subtree includes the folder itself.
    assert_eq!(
        scoped(Some("res/models"), "", false),
        strings(&[
            "res/models",
            "res/models/material.mat",
            "res/models/notes.xyz",
            "res/models/Suzanne.png",
        ])
    );
    assert_eq!(
        scoped(Some("res/models"), "t:folder", false),
        strings(&["res/models"])
    );
    assert_eq!(
        scoped(Some("res"), "t:folder", false),
        strings(&["res", "res/models", "res/shaders"])
    );
    assert_eq!(
        scoped(Some("res"), "t:png", false),
        strings(&["res/models/Suzanne.png"])
    );
    assert_eq!(
        scoped(Some("tmp"), "t:png", false),
        strings(&["tmp/icon.png"])
    );
    assert_eq!(scoped(Some("docs"), "t:png", false), strings(&[]));
    assert_eq!(
        scoped(Some("scripts"), "t:folder", false),
        strings(&["scripts"])
    );

    // Expansion is irrelevant to the scope as well: a collapsed active folder
    // is still searched through.
    assert_eq!(
        scoped(Some("res/models"), "Suzanne", false),
        strings(&["res/models/Suzanne.png"])
    );
    // Hidden rules still apply inside the scope.
    assert_eq!(
        scoped(Some("res/models"), "Suzanne", true),
        strings(&["res/models/Suzanne.png", "res/models/Suzanne.png.meta"])
    );
    // A stale active path is not "no active directory": nothing is under it.
    assert_eq!(scoped(Some("gone"), "t:folder", false), strings(&[]));
}

/// The scope follows `view.active` only — never the selection. That is what
/// lets a search result be clicked (`SelectContent`, which leaves `active`
/// alone) without the `Selected folder` scope drifting under the user.
#[test]
fn selected_folder_scope_follows_active_not_the_selection() {
    let tree = tree();
    let view = ProjectView {
        active: Some(rel("res/models")),
        selection: [rel("Library"), rel("tmp/icon.png")].into_iter().collect(),
        ..ProjectView::default()
    };

    assert_eq!(
        found(&tree, &view, "t:png", SearchScope::SelectedFolder),
        strings(&["res/models/Suzanne.png"])
    );
}

// ---------------------------------------------------------------------------
// expansion and order
// ---------------------------------------------------------------------------

/// Search walks the whole tree regardless of `view.expanded`: a hit inside a
/// collapsed folder is found, the view is not mutated (the ancestors are not
/// forced open), and the result order is the display order in both cases.
#[test]
fn searching_ignores_expansion_and_keeps_tree_order() {
    let tree = tree();
    let types = FileTypeRegistry::builtin();
    let collapsed = ProjectView::default();
    let mut expanded = ProjectView::default();
    for path in [
        "docs",
        "res",
        "res/models",
        "res/shaders",
        "scripts",
        "tmp",
        "Library",
        "Library/cache",
        "Library/Logs",
    ] {
        expanded.expanded.insert(rel(path));
    }
    let expanded_before = expanded.expanded.clone();

    for query in [
        "",
        "Suzanne",
        "t:png",
        "t:folder",
        "res/mod",
        "p:res/models",
    ] {
        let parsed = SearchQuery::parse(query);
        let from_collapsed = search(&tree, &collapsed, &types, &parsed, SearchScope::All);
        let from_expanded = search(&tree, &expanded, &types, &parsed, SearchScope::All);
        assert_eq!(
            from_collapsed, from_expanded,
            "`{query}` must not depend on which folders are open"
        );
        // Both views still describe the same ordered result.
        assert_eq!(
            paths(&tree, &from_collapsed),
            paths(&tree, &from_expanded),
            "`{query}` result paths"
        );
    }
    assert!(
        collapsed.expanded.is_empty(),
        "searching a collapsed view never expands it"
    );
    assert_eq!(
        expanded.expanded, expanded_before,
        "searching an expanded view never changes it either"
    );

    // The fixture starts fully collapsed; this hit lives two closed folders
    // deep and still comes back.
    assert_eq!(
        paths(
            &tree,
            &search(
                &tree,
                &collapsed,
                &types,
                &SearchQuery::parse("Suzanne"),
                SearchScope::All,
            ),
        ),
        strings(&["res/models/Suzanne.png"])
    );
}

/// The forms the acceptance list names, end to end on one project, all in the
/// default scope (`Assets`) with hidden files off. `-t:meta` filters nothing
/// here because nothing hidden is a candidate; the hidden variant is pinned in
/// `negative_terms_apply_to_hidden_items_when_they_are_shown`.
#[test]
fn the_acceptance_query_forms_land_on_the_expected_hits() {
    let models = [
        "res/models",
        "res/models/material.mat",
        "res/models/notes.xyz",
        "res/models/Suzanne.png",
    ];
    let cases: &[(&str, &[&str])] = &[
        ("Suzanne", &["res/models/Suzanne.png"]),
        ("t: Material", &["res/models/material.mat"]),
        ("t:mat", &["res/models/material.mat"]),
        (
            "t:mat,png",
            &[
                "res/models/material.mat",
                "res/models/Suzanne.png",
                "tmp/icon.png",
            ],
        ),
        ("-t:meta", ASSETS_VISIBLE),
        ("p:res/models", &models),
        ("res/mod", &models),
    ];
    for (query, expected) in cases {
        assert_eq!(assets(query), strings(expected), "query `{query}`");
    }
}
