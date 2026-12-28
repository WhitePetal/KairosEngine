# Editor

The host and authoring tool built on the Kairos engine.

## Language

**Editor**:
The authoring layer on the Kairos engine: the panels, the docking UI, the UI context, and the project browser. It is a [`Layer`] on the engine's frame loop (`kairos_engine::runtime`), not a host of its own: it borrows the engine while it draws and never drives the loop. The editor depends on the engine; the engine never depends on the editor in return — that one-way edge is the boundary between `kairos_editor` and `kairos_engine`.
*Avoid*: engine, app

**Engine**:
The runtime: ECS, rendering, physics, audio, input, and the window/frame loop (`EngineRunner`) behind `Engine`. It knows nothing of panels or the project browser.
*Avoid*: editor, app

**Layer**:
The host-specific half of the engine's frame loop: egui state and the UI pass for the editor, nothing at all for a game build. The loop owns the `Engine`; a layer only borrows it. The seam is four methods — `window_created`, `window_event`, `render`, `on_exit`.
*Avoid*: host, plugin, backend

**install**:
The editor's single entry point for mounting what only the editor needs — its own asset stores, syntax settings, texture-edit store, and camera controller — onto the engine's rails. Called exactly once, from `Editor::new`, after `Engine::new`.
*Avoid*: bootstrap, setup, init

**External launcher**:
The program a file family opens with when the user has an opinion: a typed [`LauncherProgram`](../kairos_editor_core/src/external_launchers.rs) (label, absolute path or command name, argv template with `$FILE`). Stored per machine, not per project.
*Avoid*: external tool, open-with program, handler

**Effective launcher**:
The resolution of one file family — user override, else the first sniffed application, else the type table's fallback — plus the source badge and any missing-program warning. Pure function [`effective_launcher`](../kairos_editor_core/src/external_launchers.rs); the panel draws it, the project reducer opens with it.
*Avoid*: current program, open target

**Sniffing**:
The background pass that looks for known IDEs on this machine (Cursor, VS Code, Zed, JetBrains...) and offers them as launcher candidates. It only checks fixed paths and `PATH`/bin dirs; it never runs `--version`.
*Avoid*: detection probe, IDE scan

## Asset Libraries

**Asset Library**:
An external directory (or a Git snapshot of one) with a `kairos.library.toml` manifest. It is a discovery, search and import source — not a runtime asset source and not the project's `Library/` directory. A local directory's content root can also be edited in place (create, rename-after-create, delete) by the embedded Library Browser, which rescans and rewrites the index; the Git library's browser remains read-only and its writes go through branch publish commits. Its contents stay outside the project catalog until an explicit Import copies them in.
*Avoid*: library, project, asset source, the project `Library/`

**LibraryBinding**:
"I know this library exists" — one `(LibraryId, source)` declaration in the shared `kairos.libraries.toml` or the machine-local `Library/asset_libraries.toml`. It copies no asset and creates no runtime dependency. A duplicate `LibraryId` across the two files is an error, never resolved by order. Not Blender's live Link.
*Avoid*: library link, mount, AssetSource

**LibrarySnapshot**:
The metadata-only view of one `LibraryRevision`: manifest, `LibraryEntry` records, `EntryDigest`s, dependency edges, optional source families, file→byte-digest table, browse-only directory paths (including empty directories; never part of `kairos.library.index` or the revision) and diagnostics. The checked-in form is `kairos.library.index` (RON v1); it holds no file bytes. Search and plans read it; content is fetched separately by path and digest.
*Avoid*: library catalog, mirror, clone

**LibraryRevision**:
The opaque version of a snapshot. A Git source uses its resolved commit; a local directory derives it from the canonical manifest, the path+byte-digest of every file and the diagnostics. Never stored in an `AssetRef`.

**LibraryEntry**:
One library file carrying a `project.asset` record: identity `(LibraryId, AssetGuid)`, stable `AssetTypeId`, content-root-relative path, `EntryDigest`, dependency specs, optional source family and importability. A source file is not an entry; it can belong to a `SourceFamily`.

**EntryDigest**:
The versioned update-comparison summary of an entry: BLAKE3 over its `AssetTypeId`, content digest and canonical definition (the parsed loader/processor action). Paths, mtime, `ImportRecord` and cache data are excluded. Different versions are never compared.

**LibraryProvenance / LibraryOrigin**:
The Library origin and update baseline stored in an imported asset's own `.meta` `project.library`: library id/name, source GUID, last-synced base digest, revision and optional source-family digest. The old `kairos.library-imports.toml` ledger was removed.

**Import**:
Copy the selected entries and their complete hard dependency closure from a library snapshot into the project, preserving GUID and type and keeping the content-root-relative layout. A snapshot, not a subscription. Import conflicts on different-GUID target paths are numbered locally without changing the Library. (M3, implemented; explicit Attach/Re-import/replace confirmations are not.)

**Update**:
An explicit three-way comparison (base / local / library current) for an asset with a `LibraryOrigin`. Never automatic, never a field-level merge. Fast-forward, converged and Keep Local advance the `.meta` baseline; conflicts require Take Library, Keep Local or Save Local Copy + Take Library; structural changes are reported as NeedsReimport and never rewritten in place. (M4, local and Git remote libraries implemented through the same interface; explicit Re-import entry is not.)

**Publish**:
  Write the project asset's closure into a local or Git library, preserving GUIDs, stripping project provenance from library `.meta` files, regenerating the library index and producing a new revision. Existing GUIDs update at their existing library path; successful publish also advances the project `.meta` base/revision. A Git branch binding creates one normal commit and fast-forward pushes it without force; a tag/commit binding is read-only. (M4, local and Git remote libraries implemented; explicit Re-import entry is not.)

## File Tags

**TagIndex**:
The in-memory index of Tag paths and file assignments derived from a project's
`.meta` files or from one Library snapshot. It changes at a revision on every
file tag change and is an index cache, not a Tag definition registry.

**Tag picker**:
The shared ProjectPanel / Library Browser `Tag` submenu: a filtered hierarchy
of all existing tags with tri-state checkboxes, `Create Tag…`, and no editing
of folders. ProjectPanel merges the current project with all bound Library
snapshots; the Library Browser shows only the selected Library's snapshot.

**Library Tag edit**:
A local-Library file operation that edits the top-level `tags` list in a
`.meta`, then rescans and rewrites `kairos.library.index` under that Library's
existing single-operation gate. It is a file metadata change, not an asset
content update and not part of `EntryDigest`.
