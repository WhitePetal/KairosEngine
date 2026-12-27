# ProjectPanel / Library Browser — Interaction Parity and Type Contract

> **Status:** requirements aligned 2026-12-27; all rounds implemented and verified.
> **Scope:** ProjectPanel's two-pane browser and AssetLibraries' embedded Library Browser.
> **Research:** [Unity / Tuanjie Project search navigation](../../research/project-window-search-navigation.md).

## 1. Product requirement

The Library Browser is not a reduced copy of ProjectPanel's browser. Both surfaces
present the same two-pane file browser and must stay behaviourally identical
wherever the data model is the same. Differences are limited to:

- the data source: project catalog vs. one local Library snapshot;
- the host effects: project actions vs. Asset Libraries actions;
- deliberately Library-specific labels/scopes and read-only sources.

Consequently the interaction contract is one contract, enforced by shared types
and shared state transitions rather than by two call sites kept in sync by hand.

## 2. Confirmed requirements (2026-12-27)

### 2.1 Unity/Tuanjie baseline

Research against official Unity/Tuanjie manuals, first-party `UnityCsReference`
source (2022.3 / 6000.0 / 6000.3) and the Unity Issue Tracker established:

- Clicking a search result selects it and keeps the search active; it does not
  change the active folder while the filter is up.
- When the user ends the search after selecting a result, the active selected
  item is framed in its **containing folder** (the parent for both files and
  folders): the folder tree reveals that folder, the content pane shows its
  contents and frames the item, and the full selection is retained.
- With multiple selected results only the active/anchor item is framed; the
  selection set is not rewritten. Kairos keeps its anchor-first rule.
- Esc in the search field clears the text and ends editing in one press.
- Picking a tree row clears the search under All / In Assets / In Packages;
  Selected folder keeps the filter.
- `F = Frame selected` exits the filter and frames the active selection.

Official docs are silent on several of these details, and Tuanjie's UI could not
be driven in this environment; the research note labels source-derived and
unverified claims explicitly.

### 2.2 Kairos extensions and exclusions

- `In Library` (and `All` including `Library`) stays as a Kairos extension for the
  project's `Library/` system directory; it is documented as such rather than as
  Unity/Tuanjie parity.
- The local Library Browser uses two scopes: Whole library and Selected folder.
- Git Library sources and their read-only mode are outside this parity slice;
  the local-folder Browser is the editing surface.
- External Open / Open With / Reveal **are** in scope for local Library files:
  they use the same external-launcher policy and the real file path under the
  Library content root.

### 2.3 Required parity matrix

| Area | Required shared behaviour | Status |
|---|---|---|
| Search lifecycle | Ctrl/Cmd+F focus + select-all; live filter; X clear; single-press field Esc; outside-focus Esc; query emptied | Round 1 |
| Search exit locate/reveal | Anchor-or-first selection target; containing-folder parent; keep selection; reveal Tree + Content from one path, applied after actions | Round 1 |
| Tree click during search | Non-Selected-folder closes search and navigates; Selected-folder keeps filtering | Round 1 |
| F = Frame selected | Clears filter and frames active selection in both panes | Round 1 |
| Pointer selection | Replace / Ctrl-toggle / Shift-range / right-click select / blank clear | shared already |
| Keyboard navigation | Tree arrows/Home/End/Enter; content arrow grid/Home/End/Shift/Ctrl+A/Enter/F2/Delete/Esc | Round 2 done |
| Focus + scrolling | Keyboard and search-exit reveal both panes from one path; ProjectPanel reopen reveal (Library view state remains local by design) | Round 2 done |
| Zoom | Content list/grid slider, drag-local preview, double-click reset | Round 2 done |
| Context menu | Open, Open With + chooser, Create, Tag, Rename, Copy Path, Reveal, Delete | Round 3 done |
| Inline editing | Create auto-rename; rename any non-root row; validation; pending reveal after rescan | Round 3 done |
| Drag and move | Tree↔content folder moves, search-result drags, self/name guards, move-blocked dialog | Round 4 done |
| OS drag-out | Dragged file(s) to another app use the same payload policy as ProjectPanel | Round 4 done |
| Host effects | Local Library create/rename/delete/tag/open/reveal/move; scan gate and rewritten index | Rounds 3–4 done |

## 3. Type-driven seam

### 3.1 Implemented in Round 1

- `ProjectState::locate_target()` in core is the single target-selection rule.
- `SearchSession` in `kairos_editor_component::panels::project` owns the search
  query, scope, parsed cache, per-frame focus/Esc flags and pending reveal. Its
  fields are private; panels render the field, sync and dismissal through its
  methods.
- `LocateSink` is the only output of a user search dismissal or Frame Selected.
  `finish_frame` and `frame_selection` compute the target from the sink's
  `ProjectState` and call `LocateSink::locate` themselves, so a caller cannot
  clear a live search and silently forget to locate. The Project panel adapter
  emits `ProjectAction::Locate`; the Library Browser adapter calls
  `ProjectState::locate` on its local projected state.
- Explicit destination changes use `SearchSession::close_for_navigation()`, which
  is a distinct type-level path from a user dismissal.
- `SearchSession::take_reveal` converts one pending path into both
  `RevealTargets` (tree row + content row) on the next frame, after the emitted
  action has landed. Both panes consume the same request; neither surface owns a
  separate search-reveal path.

### 3.2 Implemented in Round 2

- `BrowserReveal` owns the single pending path and its activation pass (now or
  after actions). `SearchSession::reveal_now` lets keyboard/create/rename code
  queue the same reveal without reintroducing per-panel scroll fields.
- `browser_keyboard::{tree_keyboard, content_keyboard}` produce one exhaustive
  `BrowserKeyOutcome` (`selection`, `toggle_folder`, `navigate`, `open_file`,
  `rename`, `delete`); both adapters destructure every field so a new command
  cannot silently be handled by only one panel. The binders call
  `SearchSession::close_for_navigation`/`reveal_now` themselves.
- `ZoomControl` + `ZoomSink` own slider geometry, conversion, local drag preview
  and completed-gesture timing; ProjectPanel's sink emits
  `ProjectAction::SetContentIconSize`, Browser's sink writes the local view.
- Library Browser now supports tree editing for F2 rename cancel/commit and
  exposes the shared zoom slider in its status row.

### 3.3 Implemented in Round 3

- `browser_menu::BrowserMenuCommand` is the one context-menu command vocabulary
  (Open, Open With, Open With Browse, Create, Rename, Copy Path, Reveal, Delete).
  `browser_menu::items` owns the item order and `BrowserMenuTargets::resolve`
  owns eligibility, selection scoping, create destination and tag/delete target
  sets; both panels destructure the same command exhaustively. Tag stays a
  caller-drawn submenu because its choices come from different indexes.
- `OpenFileRef::{Project, Library{library, path}}` is the single file identity
  used by Open, Open With, the Ask queue and the native picker. Core resolves
  effective launcher policy once (`reduce::project::open_file_request`) for both
  surfaces; Library files resolve to `binding.root + snapshot.content_root` and
  carry `OpenIntent` into `AssetLibrariesEffect::Open`. Reveal is
  `AssetLibrariesEffect::Reveal`; host failures land in the owning surface's
  notice (Library) or status bar (Project).
- Library Browser now opens real files on double-click / Enter / menu, offers
  Open With candidates and the picker, copies the content-relative path, reveals
  files/folders in the OS file manager and renames any non-root row from either
  pane.

### 3.4 Implemented in Round 4

- `browser_drag` owns the whole pointer drag/move session: selection-scoped
  payload normalization, nearest-folder tree drops, content-folder-only drops,
  cross-pane target resolution, local ghost state, `DragAdvance` output,
  move-blocked dialog, OS drag-out pointer-left detection and preview-icon
  selection. Both panels feed the same `PaneDrag` signals and map the single
  `DragAdvance` to their own action outbox.
- `LibraryFileOperation::Move(Move)` carries the type-level proof produced by
  `plan_move` over a tree built from the current Library snapshot. The reducer
  refuses self-nesting and name collisions with the same messages as
  ProjectPanel, keeps the scan gate, and the host applies the existing
  `FsOpKind::Move` implementation (sidecars travel, index is rewritten and the
  completion scans fresh).
- The Library Browser now plans drags for its highlight and blocked-name dialog,
  moves files between folders in either pane, emits `MoveEntriesRequested`,
  keeps the moved entries selected and reveals the destination after the
  replacement snapshot, cancels a drag on Escape, and emits
  `DragOutRequested` with real paths under the Library content root when the
  pointer leaves the window.
- `AssetLibrariesEffect::DragOut` is executed by the app's `EffectExecutor`
  (the service has no window handle), using the same native drag session as
  ProjectPanel; failures land in the Asset Libraries notice.

### 3.5 Round 5 verification (done)

Round 5 verified the shared seams with the full suites: `kairos_editor_core`
117 passed, `kairos_editor_component` 418 passed (the pre-existing failing
`panels::external_launchers` tests remain excluded: 52 filtered), and
`kairos_editor_widgets` unit tests 275 passed. The app suite passed 202 tests
with one pre-existing Windows path-separator expectation in
`source_import_tests` (untouched by this work); the app's pre-existing
Windows-only test cfg workaround in `external_launchers/install.rs` was
temporary and is not part of the diff. `cargo check --workspace` passes.

Known intentional differences remain limited to the data source (project vs
one Library snapshot), Library-only scan/read-only gates, Library-specific Tag
scopes and delete-dialog wording, and the documented Kairos search-scope
extensions.

## 4. Delivery rounds

1. **Round 1 — search, locate, reveal, ProjectPanel calibration (done).** Shared
   `SearchSession`; ProjectPanel single-press field Esc, tree-click rule and F;
   Library Browser exit-search locate + reveal; regression tests and docs.
2. **Round 2 — keyboard/focus/zoom (done).** Tree and content keyboard binders shared
   between both surfaces; focus restoration and reveal; zoom slider in the
   Library status bar.
3. **Round 3 — menus and editing (done).** Shared context-menu model and
   `OpenFileRef`; arbitrary rename, Open/Open With/Reveal/Copy Path and library
   host open/reveal effects.
4. **Round 4 — drag/move and OS drag-out (done).** Shared drag session,
   `Move` library file operation with atomic index rebuild, same
   validation/dialog wording, host drag-out routing.
5. **Round 5 — consolidation (done).** Full regression, matrix verification,
   and documentation cleanup.
