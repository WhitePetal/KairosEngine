# Sample Asset Libraries

Local-directory Asset Libraries used to develop and manually test the editor's
Asset Libraries features. They live beside the Rust workspace (`KairosEngine/`),
not inside the editor project root: a local library inside the project root is
refused because its `.meta` records would enter the project catalog.

| Library | What it covers |
| --- | --- |
| [Harbor Kit](./harbor-kit/README.md) | 11 importable entries (materials, textures, a shader, audio, a mesh), hard dependency closures and one source family. |
| [Kairos-Harbor-Kit (GitHub)](https://github.com/WhitePetal/Kairos-Harbor-Kit) | The same Harbor Kit content published as a Git remote sample for Asset Libraries testing. |
| [Kairos-Harbor-Kit (GitLab)](https://git.17zjh.com/baiaoxiang/Kairos-Harbor-Kit) | A private GitLab remote twin used to exercise the same Git Update/Publish path against the team's GitLab. |

These directories are authoring fixtures, not runtime asset sources. Bind one
from `Assets ▸ Asset Libraries…`, or through `KairosEngine/kairos.libraries.toml`
(Harbor Kit is already bound there).

## Remote Git sample

`https://github.com/WhitePetal/Kairos-Harbor-Kit.git` is the public remote twin of
Harbor Kit; `git@git.17zjh.com:baiaoxiang/Kairos-Harbor-Kit.git` is the GitLab sample
with its own manifest id `655fd670-62d9-4bc9-b380-0aa7b9684d61`. Add either from
`Assets ▸ Asset Libraries… ▸ + ▸ Add Git Repository…`: enter the
repository URL (HTTPS, SSH or local path), wait for **Fetch Branches**, then choose a
branch and confirm with **Add**. The editor fetches only the manifest and
`kairos.library.index`, pins the resolved commit as the snapshot revision, and caches the
metadata under `Library/asset_libraries/git/`. **Refresh** fetches the latest commit's
metadata explicitly. While the add is in flight, the Libraries list shows a placeholder row with an animated progress bar.
Once bound, a Git library's metadata snapshot opens in the same embedded Library Browser
in read-only mode: folders, the content grid, search and Copy Path work, while Create,
Rename, Delete, Tag editing, Reveal, drag/drop and opening uncached content are not
offered. File bytes are fetched on demand only when import/content access is wired.
Import to Project… is wired: it fetches just the selected entry's dependency closure
from the pinned commit, verifies every file digest, stages the copy, writes the
Library origin and update baseline into each imported asset's own `.meta` (there is no
separate ledger file). Remote
preview/opening of uncached bytes is still not offered.
The import dialog shows a file-progress bar while the closure is fetched and staged;
colliding project names are automatically numbered (`name 1.ext`, `name 2.ext`) in the
project without changing the Library source.

Both local and Git libraries support M4 Update / Publish through the same interface.
Use **Check for Updates…** in a library's detail header to compare imported project assets against the library
(base / local / current); conflicts must be resolved explicitly with **Take Library**,
**Keep Local**, or **Save Local Copy + Take Library**. In the Project panel,
**Publish to Asset Library…** publishes the selected project assets and their
dependency closure into a local library or a Git branch binding: new GUIDs are added, existing GUIDs update
their existing library path, library `.meta` files never carry project provenance,
and `kairos.library.index` is regenerated. Publishing to Git creates one normal commit
on the bound branch and fast-forward pushes it (the commit message is editable and
auto-generated; push is never forced); tag/commit-pinned bindings stay read-only.
The in-editor Library Browser remains read-only for Git libraries.

The remote twin has its own manifest `LibraryId`
(`927a771d-16a1-4d7b-a1e7-6094bfe0bf04`), so it can be bound alongside the local
`harbor-kit/` sample in the same project. Add it from the UI, or write the shared binding:

```toml
version = 1

[[libraries]]
id = "927a771d-16a1-4d7b-a1e7-6094bfe0bf04"

[libraries.source]
type = "git"
url = "https://github.com/WhitePetal/Kairos-Harbor-Kit.git"
reference = "main"
```

The checked-in binding stays on the local sample for offline development; the GitHub URL
and the ignored `the_github_harbor_kit_sample_binds_as_a_real_remote_library` test cover
the remote flow.
