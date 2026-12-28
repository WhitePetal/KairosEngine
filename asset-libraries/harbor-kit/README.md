# Harbor Kit — local sample Asset Library

Harbor Kit is a small, fully valid local Asset Library used to develop and
debug the editor's Asset Libraries features (search, import, update, publish,
diagnostics and cache invalidation).

Its public remote twin is
[WhitePetal/Kairos-Harbor-Kit](https://github.com/WhitePetal/Kairos-Harbor-Kit),
and the team GitLab has a private twin at
[baiaoxiang/Kairos-Harbor-Kit](https://git.17zjh.com/baiaoxiang/Kairos-Harbor-Kit)
(LibraryId `655fd670-62d9-4bc9-b380-0aa7b9684d61`), used to exercise the
editor's Git source, Update and Publish without cloning content into the
project. Each remote twin has its own manifest `LibraryId`, so all samples can
be bound in the same project.

It lives at the repository root in `asset-libraries/harbor-kit/`, beside the
Rust workspace `KairosEngine/` rather than inside that editor project root. A
local library inside the project root is refused because its `.meta` records
would become project assets.

## Current state

- Manifest id: `ffd2dea0-5003-4024-bf49-a40e1a290b56`, name **Harbor Kit**
- 11 `LibraryEntry` rows, all `importable`
- 1 source family, 0 diagnostics
- The checked-in `kairos.library.index` matches the content (`IndexState::Fresh`)
- Bound as a **project-shared** binding by
  `KairosEngine/kairos.libraries.toml` (`../asset-libraries/harbor-kit`)

## Contents

All entry paths are relative to `content_root = "res"`.

| Path | Type | Hard dependencies |
| --- | --- | --- |
| `materials/brick.mat` | material | `shaders/brick.wgsl`, `textures/brick.png` |
| `materials/planks.mat` | material | `shaders/brick.wgsl`, `textures/planks.png` |
| `materials/iron.mat` | material | `shaders/brick.wgsl` only |
| `materials/props/rope.mat` | material | `shaders/brick.wgsl`, `textures/props/rope.png` |
| `shaders/brick.wgsl` | shader | — |
| `textures/brick.png` | texture | — |
| `textures/planks.png` | texture | — |
| `textures/props/rope.png` | texture | — |
| `audio/bell.audio` | audio | `audio/bell.wav` |
| `audio/bell.wav` | audio_source | — |
| `models/crate.mesh` | mesh | — |

The optional **source family** is `models/crate.glb` → `models/crate.mesh`.
`crate.glb` is not an entry; its `.meta` carries the `ImportRecord` and the
mesh entry's `source_family` digest. Importing `models/crate.mesh` with the
"include source family" block should pull in both the source and the mesh.

The textures are 128×128 (rope: 64×64) generated tiles, `bell.wav` is a short
synthesized bell, and the shader is a copy of the project's demo lit shader.
Meta GUIDs are intentionally fresh: none of these assets share a GUID with the
current project's `res/` assets.

## Useful test scenarios

- **Search (M2):** `brick` matches the material, texture and shader. Try
  `t:material`, `p:props` (the rope pair lives under `props/`), `rope`, or a
  bare `bell` that matches the audio asset and its source.
- **Import (M3, implemented):** double-click a search hit, use the Library
  Browser's Import to Project… menu, or right-click a library result and import
  `materials/brick.mat`; its full closure is the
  material, `textures/brick.png` and `shaders/brick.wgsl`.
  `materials/planks.mat` shares that shader; `materials/iron.mat` needs only
  the shader. Import `models/crate.mesh` with the source family to get the
  optional block. Import `audio/bell.audio` for an audio → audio_source edge.
  The import panel shows the package's assets as an expanded folder tree with
  checkboxes; pressing Import opens the destination folder picker, defaulting
  to the matching project folder (`res` for this sample). The imported file's
  `.meta` records its Library origin (`project.library`) and is the single
  project item after import: Project search shows it with the Library badge
  and opens the project file instead of a duplicate Library result. While
  importing, the dialog shows a progress bar for the fetched/staged files;
  name collisions are automatically numbered (`brick 1.mat`, `brick 2.mat`)
  in the project without renaming anything in the Library.
- **Update (M4, implemented for local and Git libraries):** import `materials/brick.mat`,
  then use **Check for Updates…** on Harbor Kit. Change `textures/brick.png` (or a texture setting in its
  `.meta`), rebuild the index, Refresh. `textures/brick.png`'s `EntryDigest`
  changes while `materials/brick.mat`'s stays the same (it only references the
  texture by GUID). Changing `materials/brick.mat` content changes the
  material digest itself. The update dialog offers fast-forward for clean entries
  and requires **Take Library / Keep Local / Save Local Copy + Take Library** when
  both sides changed. Git libraries use the same dialog; their content is read
  from the pinned commit. Local edits can be pushed back with **Publish to Asset
  Library…** from the Project panel; published library files are stripped of
  `project.library` provenance and the index is regenerated. A Git branch
  binding creates and fast-forward pushes a commit; tag/commit bindings are
  read-only.
- **Diagnostics (tolerant scan):** delete or corrupt a referenced file (or its
  `.meta`), point a material's `shader` at a GUID that is not present, add an
  unknown `asset_type`, or copy a `.meta` to introduce a duplicate GUID.
  Expect the related entries to become not importable with a path-scoped
  diagnostic; other entries remain usable. Rebuild the index after the
  exercise.
- **Publish (M4):** a local library and a Git branch binding are writable; use one as the destination of
  a publish plan from the Project panel's **Publish to Asset Library…** menu.
  Preview shows the closure and the project→library path mapping; publishing
  regenerates this directory's index and advances the project's `.meta` base.
  Keep a copy of this directory first if you want a pristine baseline.
- **Stale index:** edit any source file without rebuilding the index; the
  snapshot must report `IndexState::Stale`, show `index_stale`, and report
  zero importable entries until the index matches the files again.

## Rebuilding `kairos.library.index`

`kairos.library.index` is generated from the `.meta` records and file bytes.
Do **not** hand-edit it. Creating or deleting entries from the editor's
embedded library browser rescans this library and rewrites the index
automatically. For edits made outside the editor, run from the Rust workspace
root (`KairosEngine/`):

```sh
cargo test -p kairos_editor_app --bins regenerate_example_library_index -- --ignored
```

The ignored test removes the old index, scans the content, writes the new
index and verifies that a rescan is `Fresh` and fully importable. The normal
fixture test (`the_checked_in_example_library_is_fresh_and_fully_importable`)
guards the checked-in state.

`kairos_editor_app` has no lib target, so `cargo test-crate kairos_editor_app`
does not work; use the `cargo test -p kairos_editor_app --bins` form above.

## Reset

From the outer repository root (`KairosEngine/`):

```sh
git checkout -- asset-libraries/harbor-kit KairosEngine/kairos.libraries.toml
```

This restores the checked-in content and its shared binding. The library is
disposable test data; removing the binding never touches any imported copy.
