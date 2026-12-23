#!/usr/bin/env python3
"""Generate the Sorter application icon (PNG + multi-size ICO).

Usage: python scripts/gen_icon.py
Requires Pillow (used only at development/packaging time; the generated
assets/icon.png and assets/icon.ico are checked into the repository).
"""

from __future__ import annotations

from pathlib import Path

from PIL import Image, ImageDraw

ROOT = Path(__file__).resolve().parent.parent
ASSETS = ROOT / "assets"
SIZE = 1024
ICO_SIZES = [16, 24, 32, 48, 64, 128, 256]


def rounded_mask(size: int, radius: int) -> Image.Image:
    mask = Image.new("L", (size, size), 0)
    ImageDraw.Draw(mask).rounded_rectangle((0, 0, size - 1, size - 1), radius=radius, fill=255)
    return mask


def gradient(size: int) -> Image.Image:
    top = (29, 78, 216)  # #1D4ED8
    bottom = (37, 99, 235)  # #2563EB
    image = Image.new("RGB", (size, size), top)
    pixels = image.load()
    for y in range(size):
        t = y / max(size - 1, 1)
        color = tuple(round(top[i] + (bottom[i] - top[i]) * t) for i in range(3))
        for x in range(size):
            # Subtle diagonal highlight.
            d = (x / size + y / size) / 2
            lift = round(10 * (1 - d))
            pixels[x, y] = tuple(min(255, c + lift) for c in color)
    return image


def draw_icon() -> Image.Image:
    base = gradient(SIZE).convert("RGBA")
    base.putalpha(rounded_mask(SIZE, 220))

    draw = ImageDraw.Draw(base)

    # Soft top highlight for depth.
    draw.rounded_rectangle(
        (52, 40, SIZE - 52, SIZE - 52),
        radius=185,
        outline=(255, 255, 255, 38),
        width=10,
    )

    # Folder tab and body.
    white = (255, 255, 255, 255)
    shadow = (13, 34, 100, 60)
    tab = [(205, 265), (430, 265), (500, 345), (205, 345)]
    body = (205, 345, 819, 760)
    draw.rounded_rectangle((205, 305, 819, 760), radius=74, fill=shadow)
    draw.polygon(tab, fill=white)
    draw.rounded_rectangle(body, radius=78, fill=white)

    # Three sorted file lines inside the folder.
    blue = (29, 78, 216, 255)
    lines = [
        (300, 455, 620, 495),
        (300, 535, 720, 575),
        (300, 615, 540, 655),
    ]
    for x0, y0, x1, y1 in lines:
        draw.rounded_rectangle((x0, y0, x1, y1), radius=20, fill=blue)

    # Small accent dot/bar (sorted marker) in the folder's bottom-right.
    draw.ellipse((690, 635, 760, 705), fill=(147, 197, 253, 255))

    return base.resize((256, 256), Image.LANCZOS)


def main() -> None:
    ASSETS.mkdir(parents=True, exist_ok=True)
    icon = draw_icon()
    png_path = ASSETS / "icon.png"
    ico_path = ASSETS / "icon.ico"
    icon.save(png_path, format="PNG", optimize=True)
    icon.save(ico_path, format="ICO", sizes=[(s, s) for s in ICO_SIZES])
    print(f"wrote {png_path} and {ico_path}")


if __name__ == "__main__":
    main()
