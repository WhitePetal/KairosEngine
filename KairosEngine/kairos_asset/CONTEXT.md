# Asset system

Loading, storing, and handing out assets by handle.

## Language

**Project asset**:
A durable, referencable piece of authored content with one asset guid and one stable asset
type. Its canonical value lives in an asset file; runtime stores hold loaded views of it.
*Avoid*: resource, runtime value

**Asset**:
A loadable piece of content — texture, mesh, material, sound, and so on — that the engine owns and hands out by handle.
*Avoid*: resource, file

**Asset id**:
The runtime identity of a loaded asset value. It is not persisted and does not name a project
asset across runs; a weak handle carries only an id and neither keeps the value loaded nor
proves it exists.
*Avoid*: project identity, guid

**Asset reference** (`AssetRef`):
A durable reference to a project asset by its asset guid. Resolution through the project catalog
finds the asset's current file; a path is never a fallback identity.
*Avoid*: asset path, link

**Asset type** (`AssetTypeId`):
The stable content type a project asset declares in its record — for example `texture`, `shader`,
`material`, or `mesh`. Independent of file suffix, loader, runtime representation, and editor
file type.
*Avoid*: file type, extension

**Runtime view**:
A loaded representation produced from an asset — the resolved `Material`, the runtime `Mesh`, a
`Texture`. One asset may have several views in different runtime stores; a view is not a second
project asset and has no asset guid of its own.
*Avoid*: sub-asset, variant asset

**Asset view** (`AssetView`):
A runtime representation addressed by the full asset id of its source. Each
`AssetViews<V>` store publishes and retires its values independently. A strong
`Handle<V>` keeps the source alive and expresses demand for that view. A snapshot
keeps one specific publication alive while newer content can replace it.

**Asset revision** (`AssetRevision`):
The runtime stamp of accepted source content. Restoring the same representation
after eviction preserves it. A slot generation distinguishes recycled identities,
and a load request id orders in-flight work.

**Derived product**:
An output of a processor or bake stored under `Library/` for a particular build. It is
rebuildable, has no project identity, and is never the target of a durable asset reference.
*Avoid*: processed asset, baked asset

**Asset record** (`ProjectRecord`):
The file's project-level facts, carried in the `project` field of its single `<file>.meta`
sidecar. It holds the optional asset identity (guid and stable asset type) and the optional
import record; a source-only file has only the latter.
*Avoid*: asset document, manifest

**Handle**:
A reference to an asset. A strong handle keeps the asset loaded while it lives; a weak handle names it without keeping it alive.
*Avoid*: pointer, reference, Arc

**Handle template** (`HandleTemplate<A>`):
The template-layer stand-in for a handle: a path to load from, a handle to clone, or an inline value to add. Lets a component definition name an asset before a runtime handle exists.
*Avoid*: asset reference, handle path

**Asset store** (`Assets<A>`):
The collection of loaded values for one asset type, addressed by handle or id.
*Avoid*: asset manager, asset cache

**Asset server**:
The single entry point for loading assets and obtaining handles.
*Avoid*: asset manager

**Asset registration**:
Making an asset type known to the engine before anything loads it, so its store exists from the start rather than appearing on first use.
*Avoid*: lazy setup, on-demand creation

**Asset loader**:
The per-format code that turns bytes plus settings into an asset value.
*Avoid*: importer, parser, decoder

**Asset source**:
A named root that asset paths are resolved against; the default source is the project's asset folder.
*Avoid*: virtual file system, mount

**Embedded asset**:
An asset whose bytes are compiled into the binary, read from the `embedded` source rather than the filesystem; editing its source file can hot-reload it with the `embedded_watcher` feature.
*Avoid*: baked asset, bundled asset

**Asset path**:
An asset's address: a source, a path within that source, and optionally a label.
*Avoid*: file path, URL

**Labeled asset**:
A secondary asset a loader produces alongside its primary asset, addressed by a label appended to the same path. Distinct from a sub-asset, which has its own asset guid and is produced for a source file.
*Avoid*: child asset, sub-resource

**Asset dependency**:
Another asset that must finish loading before this one is ready. Direct dependencies are declared by the loader; recursive dependencies are all those reached transitively.
*Avoid*: reference, link

**Loader dependency**:
A path whose value a loader read while loading, recorded as a processing input rather than as a loaded-handle edge. Unlike an asset dependency it is not a readiness signal; when the asset is processed it becomes one of the processed asset's `process_dependencies`, so a change to any of them re-runs processing.
*Avoid*: direct dependency, direct load

**Processor** (`Process`):
The code that turns a source asset into a processed one, configured per asset by an `AssetAction::Process` sidecar.
*Avoid*: importer, converter, build step

**Asset processor** (`AssetProcessor`):
The background body that drives processors: it scans every processed source, writes the processed outputs, and reacts to source changes. It is not an ECS system — it is started once in `Startup` and then runs on the IO task pool.
*Avoid*: processor (for the `Process` implementation), build system

**Processed asset**:
The output a processor writes for a source asset, loadable in place of it; its `.meta` action is always a load.
*Avoid*: imported asset, output asset

**Process dependency**:
An asset's value a processor read while processing this one, recorded so a change to it re-runs processing.
*Avoid*: load dependency, input

**Processor gating**:
The rule that a read of a processed asset waits until the processor has finished writing it, holding that asset's file transaction lock so a half-written file is never read. A failed or non-existent processed asset reads as not found.
*Avoid*: blocking read, synchronization

**Asset saver** (`AssetSaver`):
The per-format code that turns an asset value back into bytes, the inverse of an asset loader.
*Avoid*: exporter, encoder, serializer

**Asset transformer** (`AssetTransformer`):
The processing step that converts a loaded asset from one asset type into another, between loading and saving it.
*Avoid*: converter, mapper

**Load state**:
How far an asset has got — not loaded, loading, loaded, or failed. Tracked for the asset itself, its direct dependencies, and its recursive dependencies.
*Avoid*: status, progress

**Untyped load**:
A load started without a statically known asset type: the path is resolved to a loader first, and the result is handed back through a `LoadedUntypedAsset` wrapper rather than a typed handle.
*Avoid*: dynamic asset, erased asset

**Folder load**:
A load of a whole directory: the folder is walked recursively, each file it holds is resolved through the untyped-load path, and the result is a `LoadedFolder` asset listing the handles of everything found.
*Avoid*: directory load, folder scan

**Meta sidecar**:
A file beside a resource — `<file>.meta` — carrying two distinct sections: its asset record
(project identity and import ledger) and its loader/processor action with settings.
*Avoid*: config, manifest

**Asset event**:
A notification that an asset was added, modified, removed, released, or finished loading together with all its dependencies.
*Avoid*: signal, message

**Asset changed** (`AssetChanged<A>`):
A query filter that matches entities holding a component whose asset changed since the system last ran; it reacts to the asset itself changing even when the component did not.
*Avoid*: dirty filter, change detector

**Asset id component** (`AsAssetId`):
A component that names the asset it uses — in practice a handle — so the asset-changed filter can look through it to the asset's identity.
*Avoid*: handle wrapper, asset reference

**Source file**:
A file an importer reads to produce one or more assets — a `.glb`, a `.png`, a `.mat`. It is not an asset itself (`.glb` is not a mesh); distinct from an asset source, which is a root.
*Avoid*: source document, container, bundle, collection

**Sub-asset**:
An asset a source file produces, with its own asset guid and kind — a mesh or model from a `.glb`. "Sub" is provenance, not a loading address; distinct from a labeled asset.
*Avoid*: source document, file id, child asset

**Asset file**:
The file that holds an asset's value. Its identity and stable type live in the sibling
`<file>.meta` record, in the same sidecar as its loader/processor settings.
*Avoid*: asset document, document store

**Asset kind**:
The vocabulary an importer uses for what a source offers — mesh, skeleton, animation clip,
material, texture, model — independent of the source format. It is the import candidate's
classification, not the persistent asset type. Distinct from a file type, which is about
showing and opening a file.
*Avoid*: file type, extension family

**Asset guid** (`AssetGuid`):
An asset's persistent identity, independent of its path or its source. It is stored once in its
own asset record and referenced by asset references. A copy in glTF `extras` or an import record
is only a matching hint; a reimport uses it to find the same asset after a rename or reorder.
*Avoid*: path id, file id

**Import record** (`ImportRecord`):
The ledger of what one source file produced, carried in the source file's `.meta` project
record: one entry per asset with its asset guid, kind, source locator and base fingerprint.
*Avoid*: manifest, asset map

**Source locator**:
Where an asset sits inside its source file (for example `mesh/0`). A hint for matching a reimport; never an asset's identity.
*Avoid*: label, sub-asset id

**File tag** (`TagPath`):
A file-level label whose identity is its full `/`-separated path, for example
`CombatSystem/Buffer`. It lives in the top-level `tags` list of the file's
`.meta`; it is not asset identity, loader settings, or part of `EntryDigest`.
A tag-only sidecar has no asset action and behaves like no sidecar to the
asset server. *Avoid*: category, label, project tag table

**Tag index**:
The derived per-project or per-Library in-memory view of file tags. It is
rebuilt from `.meta` metadata and is not a second persistent Tag definition
store. *Avoid*: tag registry, tag database

**Base fingerprint**:
The `Fingerprint` of an imported asset's content at its last successful sync. Compared with the current source and asset fingerprints to tell which side moved.
*Avoid*: checksum, version

**Fingerprint** (`Fingerprint`):
A fixed-size digest of an asset's semantic value, not of the file bytes — two tools resaving the same content must agree.
*Avoid*: file hash, checksum
