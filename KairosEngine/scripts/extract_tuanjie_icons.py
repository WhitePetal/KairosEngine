#!/usr/bin/env python3
"""Extract Project or Inspector icons from a local Unity/Tuanjie editor install.

The engine ships no art for these: Unity's Project browser draws its folder and
asset icons from the editor resources bundle, and the Kairos Project panel is
specified against that look (docs/plan/project-panel). The bundle is a Unity
asset file, so extraction needs UnityPy:

    python -m pip install UnityPy

Usage (from the workspace root):

    python scripts/extract_tuanjie_icons.py
    python scripts/extract_tuanjie_icons.py --editor "D:/UnityInstalls/2022.3.62t6"

    python scripts/extract_tuanjie_icons.py --inspector-only

The script discovers an editor install under the usual Windows and macOS
locations. Inspector mode extracts the original pixels from the Tuanjie
2022.3.62t6 bundle. Project mode downscales each image to its target size: 64x64 for the 18 px row icons and 32x32 for
the 16 px toolbar eye (its @2x source is already 2x). The full-size editor
textures are 256-2048 px and would cost megabytes of texture memory per icon.

Outputs are committed under Preferences/Textures/ so the editor needs no
Python at runtime. Provenance: the extracted artwork is Unity/Tuanjie editor
artwork (see Preferences/Textures/{project,inspector}/README.md).
"""

from __future__ import annotations

import argparse
import sys
from pathlib import Path

# (dark-skin source name, light-skin source name, dark output, light output, px)
# Relative to the textures root; the two skins stay in sibling folders, the same
# layout the Console panel's icons use. Row icons ship at 64 px (a 2x-4x source
# for an 18 px row icon); the toolbar's eye is a 16 px icon, so its 32 px @2x
# source is already 2x and is written as-is.
ICONS = [
    ("d_Folder Icon", "Folder Icon", "project/folder.png", "project/light/folder.png", 64),
    (
        "d_FolderOpened Icon",
        "FolderOpened Icon",
        "project/folder_open.png",
        "project/light/folder_open.png",
        64,
    ),
    (
        "d_DefaultAsset Icon",
        "DefaultAsset Icon",
        "project/file.png",
        "project/light/file.png",
        64,
    ),
    (
        # Unity's scene-visibility eye, open: the hidden-files toggle is on.
        "d_scenevis_visible@2x",
        "scenevis_visible@2x",
        "project/eye_open.png",
        "project/light/eye_open.png",
        32,
    ),
    (
        # The same eye crossed out: dot files and .meta sidecars are filtered.
        "d_scenevis_hidden@2x",
        "scenevis_hidden@2x",
        "project/eye_crossed.png",
        "project/light/eye_crossed.png",
        32,
    ),
    # Per-type row icons (M3). The dark skin's copy of every editor texture is
    # named with a "d_" prefix; the light skin ships under the bare name.
    (
        "d_Texture Icon",
        "Texture Icon",
        "project/types/texture.png",
        "project/types/light/texture.png",
        64,
    ),
    (
        # Models (.fbx/.obj/...) are drawn with the prefab/model icon in Unity's
        # Project browser; the editor resource bundle has no separate mesh icon.
        "d_PrefabModel Icon",
        "PrefabModel Icon",
        "project/types/model.png",
        "project/types/light/model.png",
        64,
    ),
    (
        # A native Mesh asset file (.mesh): the editor's actual Mesh icon (the
        # one its Inspector uses), not the source .glb's model/prefab icon.
        "d_Mesh Icon",
        "Mesh Icon",
        "project/types/mesh_asset.png",
        "project/types/light/mesh_asset.png",
        64,
    ),
    (
        "d_Material Icon",
        "Material Icon",
        "project/types/material.png",
        "project/types/light/material.png",
        64,
    ),
    (
        # A .audio asset file: sliders read as its playback settings. The raw
        # .ogg/.wav source files get the AudioClip note instead (below).
        "d_AudioMixerController Icon",
        "AudioMixerController Icon",
        "project/types/audio.png",
        "project/types/light/audio.png",
        64,
    ),
    (
        # A raw .ogg/.wav audio source file: the AudioClip note.
        "d_AudioClip Icon",
        "AudioClip Icon",
        "project/types/audio_source.png",
        "project/types/light/audio_source.png",
        64,
    ),
    (
        "d_Shader Icon",
        "Shader Icon",
        "project/types/shader.png",
        "project/types/light/shader.png",
        64,
    ),
    # project/types/script.png is deliberately NOT listed: the script row is
    # project-original Rust artwork -- the C# page silhouette with a custom
    # Unity-green 'R' in place of the '#'. A rerun of this script must leave the
    # committed PNGs alone (see Preferences/Textures/project/README.md).
    (
        # .md/.txt/.json are TextAssets in Unity and the Project browser draws
        # them with the TextAsset icon; there is no "d_Document Icon" to use.
        "d_TextAsset Icon",
        "TextAsset Icon",
        "project/types/document.png",
        "project/types/light/document.png",
        64,
    ),
    (
        "d_Font Icon",
        "Font Icon",
        "project/types/font.png",
        "project/types/light/font.png",
        64,
    ),
]

# Bundle file names used by the Unity and Tuanjie editors respectively.
BUNDLES = ("tuanjie editor resources", "unity editor resources")

SEARCH_ROOTS = (
    "/Applications/Tuanjie/Hub/Editor",
    "/Applications/Unity/Hub/Editor",
    r"D:\UnityInstalls",
    r"C:\Program Files\Unity\Hub\Editor",
    r"C:\Program Files\Tuanjie\Hub\Editor",
    r"D:\Unity",
    r"C:\Program Files\Unity",
)


def find_editor(explicit: str | None) -> Path:
    """The version folder of a Windows or macOS editor install."""
    candidates: list[Path] = []
    if explicit:
        candidates.append(Path(explicit))
    for root in SEARCH_ROOTS:
        base = Path(root)
        if base.is_dir():
            candidates.extend(sorted((p for p in base.iterdir() if p.is_dir()), reverse=True))
    for editor in candidates:
        if bundle_path(editor) is not None:
            return editor
    raise SystemExit(
        "no Unity/Tuanjie editor found; pass --editor <install root> "
        "(the version folder containing Editor, Unity.app or Tuanjie.app)"
    )


def bundle_path(editor: Path) -> Path | None:
    for resources in (
        editor / "Editor" / "Data" / "Resources",
        editor / "Tuanjie.app" / "Contents" / "Resources",
        editor / "Unity.app" / "Contents" / "Resources",
    ):
        for name in BUNDLES:
            path = resources / name
            if path.is_file():
                return path
    return None


def inspector_icons(env, textures: Path) -> int:
    # The skins have identical Texture2D names. Only the container paths
    # distinguish the dark and light versions of IN LockButton.
    sources = {"copy.png": "tuanjieai/assistant/resources/icons/icon-copy.png"}
    for folder, skin, prefix in [("", "dark", "d_"), ("light/", "light", "")]:
        root = f"builtin skins/{skin}skin/images/"
        sources.update({
            folder + "locked.png": root + "in lockbutton on@2x.png",
            folder + "unlocked.png": root + "in lockbutton@2x.png",
            folder + "tag.png": root + "assetlabelicon@2x.png",
            folder + "locate.png": f"stylesheets/northstar/images/{prefix}pick@2x.png",
        })
    missing = set(sources.values()).difference(env.container)
    if missing:
        raise SystemExit(f"Inspector requires Tuanjie 2022.3.62t6, missing: {sorted(missing)}")
    for name, source in sources.items():
        out = textures / "inspector" / name
        out.parent.mkdir(parents=True, exist_ok=True)
        env.container[source].read().image.save(out, optimize=True)
        print(f"  {source} -> {out}")
    return len(sources)


def extract(editor: Path, textures: Path, inspector_only: bool = False) -> int:
    import UnityPy  # noqa: PLC0415 - optional, only needed by this tool
    from PIL import Image

    bundle = bundle_path(editor)
    if bundle is None:
        raise SystemExit(f"no editor resources bundle under {editor}")
    print(f"reading {bundle}")
    env = UnityPy.load(str(bundle))

    if inspector_only:
        return inspector_icons(env, textures)

    wanted: dict[str, tuple[Path, str, int]] = {}
    for dark_name, light_name, dark_out, light_out, size in ICONS:
        wanted[dark_name] = (textures / dark_out, "dark", size)
        wanted[light_name] = (textures / light_out, "light", size)

    written: set[str] = set()
    for obj in env.objects:
        if obj.type.name != "Texture2D":
            continue
        data = obj.read()
        name = data.m_Name
        target = wanted.get(name)
        if target is None:
            continue
        image = data.image
        if image is None:
            print(f"  {name}: no decodable image")
            continue
        out, skin, size = target
        image = image.convert("RGBA").resize((size, size), Image.LANCZOS)
        if out.name == "eye_open.png":
            # The visible-eye source is about 30% fainter than the crossed eye.
            # The hidden-files toggle lights its segment while on, so the open
            # eye has to stay the brighter foreground in exactly that state.
            # Lift its alpha to the crossed eye's weight and use the skin's
            # full-strength ink (white on dark, black on light).
            ink = 255 if skin == "dark" else 0
            pixels = [
                (ink, ink, ink, min(255, round(alpha * 1.45))) if alpha else (r, g, b, alpha)
                for r, g, b, alpha in image.getdata()
            ]
            image.putdata(pixels)
        out.parent.mkdir(parents=True, exist_ok=True)
        image.save(out, optimize=True)
        print(f"  {name:24s} {skin:5s} {size:2d}px -> {out.relative_to(textures.parent.parent)}")
        written.add(name)

    missing = sorted(set(wanted) - written)
    if missing:
        raise SystemExit(f"missing textures: {missing}")
    return len(written)


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--editor", help="editor version folder")
    parser.add_argument("--inspector-only", action="store_true", help="extract only Inspector icons from Tuanjie")
    parser.add_argument(
        "--textures",
        default=str(Path(__file__).resolve().parent.parent / "Preferences" / "Textures"),
        help="textures root to write into",
    )
    args = parser.parse_args()
    editor = find_editor(args.editor)
    count = extract(editor, Path(args.textures), args.inspector_only)
    print(f"{count} icons written from {editor}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
