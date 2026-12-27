#!/usr/bin/env python3
"""Draw the Project toolbar's project-original icons.

The hidden-files eye comes from the Tuanjie editor resources (see
`extract_tuanjie_icons.py`); the Asset Libraries toggle has no editor art, so
it is drawn here: three books on a shelf, matching the eye's 32x32 canvas and
its translucent ink level on each skin. Like the eye's open / crossed pair,
the toggle has an on icon and a diagonal-slash off icon.

Usage (from the workspace root):

    python scripts/generate_project_toolbar_icons.py
"""

from __future__ import annotations

from pathlib import Path

from PIL import Image, ImageDraw

# Draw at 8x and downsample, so the 32 px output keeps smooth edges.
SCALE = 8
SIZE = 32
SUPERSAMPLED = SIZE * SCALE


def draw_books_on() -> Image.Image:
    """Return the active 32x32 coverage mask (L, 0..255)."""
    canvas = Image.new("L", (SUPERSAMPLED, SUPERSAMPLED), 0)
    draw = ImageDraw.Draw(canvas)

    def p(x: float, y: float) -> tuple[float, float]:
        return (x * SCALE, y * SCALE)

    def rounded(left: float, top: float, right: float, bottom: float, radius: float) -> None:
        draw.rounded_rectangle(
            (*p(left, top), *p(right, bottom)),
            radius=radius * SCALE,
            fill=255,
        )

    # Two upright books and a shelf. The rightmost book is added rotated below.
    rounded(5.0, 12.5, 10.2, 24.0, 1.1)
    rounded(11.2, 8.0, 16.5, 24.0, 1.1)
    rounded(4.0, 23.4, 28.0, 26.2, 1.0)

    # The leaning book: draw upright on its own layer, then rotate clockwise
    # around its centre so its top tilts right and its foot stays on the shelf.
    layer = Image.new("L", (SUPERSAMPLED, SUPERSAMPLED), 0)
    layer_draw = ImageDraw.Draw(layer)
    cx, cy = 21.2, 16.2
    layer_draw.rounded_rectangle(
        (*p(cx - 2.45, cy - 7.8), *p(cx + 2.45, cy + 7.8)),
        radius=1.1 * SCALE,
        fill=255,
    )
    layer = layer.rotate(-13.0, resample=Image.Resampling.BICUBIC, center=p(cx, cy))
    # Keep the book above the shelf's top edge and inside the canvas.
    mask = Image.new("L", (SUPERSAMPLED, SUPERSAMPLED), 0)
    ImageDraw.Draw(mask).rectangle(
        (*p(0.0, 0.0), *p(30.0, 23.6)),
        fill=255,
    )
    canvas.paste(255, (0, 0), Image.composite(layer, Image.new("L", layer.size, 0), mask))

    return canvas.resize((SIZE, SIZE), Image.Resampling.LANCZOS)


def draw_books_off(active: Image.Image) -> Image.Image:
    """Cover the bookshelf with the same clear-banded slash the crossed eye uses."""
    canvas = active.resize((SUPERSAMPLED, SUPERSAMPLED), Image.Resampling.LANCZOS)
    draw = ImageDraw.Draw(canvas)
    start = (4.2 * SCALE, 26.8 * SCALE)
    end = (27.8 * SCALE, 5.2 * SCALE)
    # Clear a band around the slash so it reads as one stroke on top, then draw
    # the slash with round caps.
    draw.line((start, end), fill=0, width=round(5.4 * SCALE))
    for point in (start, end):
        r = 2.7 * SCALE
        draw.ellipse((point[0] - r, point[1] - r, point[0] + r, point[1] + r), fill=0)
    slash = 2.5 * SCALE
    draw.line((start, end), fill=255, width=round(slash))
    r = slash / 2.0
    for point in (start, end):
        draw.ellipse((point[0] - r, point[1] - r, point[0] + r, point[1] + r), fill=255)
    return canvas.resize((SIZE, SIZE), Image.Resampling.LANCZOS)


def write_icon(mask: Image.Image, path: Path, color: tuple[int, int, int], peak_alpha: int) -> None:
    alpha = mask.point(lambda value: round(value * peak_alpha / 255))
    image = Image.new("RGBA", (SIZE, SIZE), (*color, 0))
    image.putalpha(alpha)
    path.parent.mkdir(parents=True, exist_ok=True)
    image.save(path, optimize=True)
    print(f"wrote {path}")


def main() -> None:
    root = Path(__file__).resolve().parent.parent
    textures = root / "Preferences" / "Textures" / "project"
    on = draw_books_on()
    off = draw_books_off(on)
    # Match the hidden eye pair's ink peaks: open 129/107, crossed 115/99
    # (dark skin white / light skin black).
    write_icon(on, textures / "asset_libraries_on.png", (255, 255, 255), 130)
    write_icon(on, textures / "light" / "asset_libraries_on.png", (0, 0, 0), 107)
    write_icon(off, textures / "asset_libraries_off.png", (255, 255, 255), 115)
    write_icon(off, textures / "light" / "asset_libraries_off.png", (0, 0, 0), 99)


if __name__ == "__main__":
    main()
