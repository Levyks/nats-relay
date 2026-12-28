"""Draws the icon of the program, the one of site/static/icon.svg: `python icon/make.py`.

Needs Pillow. The results are in the repository, so a build does not need this.
"""

import struct
from io import BytesIO
from pathlib import Path

from PIL import Image, ImageDraw

HERE = Path(__file__).parent
FINE = 16  # drawn so many times larger, then made small
BARS = [(2, 10, 13), (6, 6, 17), (10, 3, 21), (14, 8, 15), (18, 5, 18), (22, 10, 13)]


def bars(start, step, width, spans):
    return [(start + i * step, top, bottom, width) for i, (top, bottom) in enumerate(spans)]


# Small ones have fewer bars, on whole pixels: anything else is a blur.
GRID = {
    16: bars(3, 4, 2, [(6, 10), (3, 13), (5, 11)]),
    20: bars(3, 4, 2, [(8, 12), (4, 16), (7, 13), (5, 15)]),
    24: bars(3, 4, 2, [(9, 15), (4, 20), (8, 16), (6, 18), (10, 14)]),
    32: bars(5, 4, 2, [(14, 18), (10, 22), (6, 26), (12, 20), (8, 24), (14, 18)]),
    64: bars(10, 8, 4, [(28, 36), (20, 44), (12, 52), (24, 40), (16, 48), (28, 36)]),
}

# A window has one icon, which the system shrinks: the one of 16 pixels, four times larger.
WINDOW = [tuple(4 * v for v in bar) for bar in GRID[16]]


def draw(size, grid=None):
    grid = grid or GRID.get(size)
    unit = size * FINE / 34
    image = Image.new("RGBA", (size * FINE,) * 2, (0x67, 0x4A, 0xCD, 0))
    pen = ImageDraw.Draw(image)
    pen.rounded_rectangle((0, 0, size * FINE - 1, size * FINE - 1), 9 * unit, (0x67, 0x4A, 0xCD, 255))
    for x, top, bottom, width in grid or []:
        box = (x * FINE, top * FINE, (x + width) * FINE - 1, bottom * FINE - 1)
        pen.rounded_rectangle(box, width * FINE / 4, "white")
    if not grid:
        for x, top, bottom in BARS:
            x, top, bottom = ((17 + (v - 12) * 1.05) * unit for v in (x, top, bottom))
            half = 1.05 * unit
            pen.rounded_rectangle((x - half, top - half, x + half, bottom + half), half, "white")
    return image.resize((size, size), Image.Resampling.BOX)


def main():
    sizes = [16, 20, 24, 32, 40, 48, 64, 256]
    pictures = []
    for size in sizes:
        png = BytesIO()
        draw(size).save(png, "PNG", optimize=True)
        pictures.append(png.getvalue())
    head = struct.pack("<HHH", 0, 1, len(sizes))
    at = len(head) + 16 * len(sizes)
    for size, png in zip(sizes, pictures):
        head += struct.pack("<BBBBHHII", size % 256, size % 256, 0, 0, 1, 32, len(png), at)
        at += len(png)
    (HERE / "relay.ico").write_bytes(head + b"".join(pictures))
    (HERE / "window.rgba").write_bytes(draw(64, WINDOW).tobytes())


main()
