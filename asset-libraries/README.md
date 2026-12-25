# Sample Asset Libraries

Local-directory Asset Libraries used to develop and manually test the editor's
Asset Libraries features. They live beside the Rust workspace (`KairosEngine/`),
not inside the editor project root: a local library inside the project root is
refused because its `.meta` records would enter the project catalog.

| Library | What it covers |
| --- | --- |
| [Harbor Kit](./harbor-kit/README.md) | 11 importable entries (materials, textures, a shader, audio, a mesh), hard dependency closures and one source family. |

These directories are authoring fixtures, not runtime asset sources. Bind one
from `Assets ▸ Asset Libraries…`, or through `KairosEngine/kairos.libraries.toml`
(Harbor Kit is already bound there).
