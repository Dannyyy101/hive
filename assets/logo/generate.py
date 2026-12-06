#!/usr/bin/env python3
"""Draws the Hive logo: an uneven fragment of honeycomb whose cells hold
different amounts of honey.

Writes three SVGs, each tuned for a size range, and renders the app
icons from them:

    hive.svg        64 px and up (the master)
    hive-small.svg  32-48 px: fewer, bolder cells
    hive-tiny.svg   16-24 px: no outlines or honey levels, empty cells dimmed
    hive.ico        all of the above, for Windows (rendered with rsvg-convert)
    hive.png        hive.svg at 512 px, the Dock icon on macOS
    hive.icns       all of the above incl. Retina sizes, for the macOS app
                    bundle of release builds (packaging/macos/bundle.sh)

Run from anywhere: python3 assets/logo/generate.py
"""

import math
import shutil
import struct
import subprocess
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
SQRT3 = math.sqrt(3)

# Same values as src/theme.rs: BG, BORDER, ACCENT.
BG = "#12131a"
BG_TOP = "#1d1f2a"
BORDER = "#282b38"
ACCENT = "#f5b544"
HONEY_TOP = "#f8c463"
HONEY_BOTTOM = "#e8992b"
HONEY_SURFACE = "#fde3a7"

DEFS = (
    "<defs>"
    f'<linearGradient id="bg" x1="0" y1="0" x2="0" y2="1">'
    f'<stop offset="0" stop-color="{BG_TOP}"/><stop offset="1" stop-color="{BG}"/>'
    "</linearGradient>"
    f'<linearGradient id="honey" x1="0" y1="0" x2="0" y2="1">'
    f'<stop offset="0" stop-color="{HONEY_TOP}"/><stop offset="1" stop-color="{HONEY_BOTTOM}"/>'
    "</linearGradient>"
    "</defs>"
)

# Cells as (q, r, honey) on a flat-topped axial grid. honey: 1 = full,
# 0 = empty (outline only), in between = filled up to that height,
# -1 = empty but drawn as a dim solid cell (outlines vanish at tiny sizes).
LARGE = [
    (0, 0, 1), (-1, 1, 1), (-1, 0, 1), (1, -1, 1),
    (-1, 2, 0.85), (0, 1, 0.62), (1, 0, 0.35),
    (0, -1, 0), (2, -1, 0), (1, 1, 0),
]  # fmt: skip
SMALL = [(0, 0, 1), (-1, 1, 1), (1, -1, 1), (0, 1, 0.5), (1, 0, 0)]
TINY = [(0, 0, 1), (-1, 1, 1), (1, -1, 1), (0, 1, -1), (1, 0, -1)]


def corners(cx, cy, r):
    return [
        (cx + r * math.cos(math.radians(60 * i)), cy + r * math.sin(math.radians(60 * i)))
        for i in range(6)
    ]


def points(cs):
    return " ".join(f"{x:.1f},{y:.1f}" for x, y in cs)


def cell(cx, cy, r, honey, stroke, idx):
    p = points(corners(cx, cy, r))
    edge = f'stroke-width="{stroke}" stroke-linejoin="round"'
    if honey < 0:
        return f'<polygon points="{p}" fill="{ACCENT}" fill-opacity="0.38" stroke="{ACCENT}" stroke-opacity="0.38" {edge}/>'
    if honey >= 1:
        return f'<polygon points="{p}" fill="url(#honey)" stroke="url(#honey)" {edge}/>'
    out = f'<polygon points="{p}" fill="{ACCENT}" fill-opacity="0.07" stroke="{ACCENT}" stroke-opacity="0.6" {edge}/>'
    if honey > 0:
        height = r * SQRT3 + stroke / 2
        top = cy + height / 2 - honey * height
        x, w = cx - r - stroke, 2 * r + 2 * stroke
        out += (
            f'<clipPath id="cell{idx}"><polygon points="{p}"/></clipPath>'
            f'<g clip-path="url(#cell{idx})">'
            f'<rect x="{x:.1f}" y="{top:.1f}" width="{w:.1f}" height="{cy + r - top + stroke:.1f}" fill="url(#honey)"/>'
            f'<rect x="{x:.1f}" y="{top:.1f}" width="{w:.1f}" height="{max(4, stroke * 0.6):.1f}" fill="{HONEY_SURFACE}" fill-opacity="0.9"/>'
            "</g>"
        )
    return out


def svg(cells, *, size, margin, fill, gap, stroke, radius=0.225, outline=True):
    """`margin` around the background tile, the comb taking `fill` of the
    tile; `gap` and `stroke` in grid units where a cell's radius is 100."""
    s = 100
    r = s - gap / SQRT3 - stroke / 2
    body, extent = "", []
    for i, (q, rr, honey) in enumerate(cells):
        x, y = s * 1.5 * q, s * SQRT3 * (rr + q / 2)
        body += cell(x, y, r, honey, stroke, i)
        extent += corners(x, y, r + stroke / 2)
    xs = [x for x, _ in extent]
    ys = [y for _, y in extent]
    tile = size - 2 * margin
    k = tile * fill / max(max(xs) - min(xs), max(ys) - min(ys))
    tx = size / 2 - k * (min(xs) + max(xs)) / 2
    ty = size / 2 - k * (min(ys) + max(ys)) / 2
    border = f' stroke="{BORDER}" stroke-width="{size / 256:.0f}"' if outline else ""
    return (
        f'<svg xmlns="http://www.w3.org/2000/svg" width="{size}" height="{size}" viewBox="0 0 {size} {size}">'
        f"{DEFS}"
        f'<rect x="{margin}" y="{margin}" width="{tile}" height="{tile}" rx="{tile * radius:.1f}" fill="url(#bg)"{border}/>'
        f'<g transform="translate({tx:.1f} {ty:.1f}) scale({k:.4f})">{body}</g>'
        "</svg>\n"
    )


def ico(entries, path):
    """Packs (size, png bytes) pairs into an .ico (PNG entries, Vista+)."""
    header = struct.pack("<HHH", 0, 1, len(entries))
    offset = len(header) + 16 * len(entries)
    directory, data = b"", b""
    for size, png in entries:
        dim = 0 if size >= 256 else size
        directory += struct.pack("<BBBBHHII", dim, dim, 0, 0, 1, 32, len(png), offset)
        offset += len(png)
        data += png
    path.write_bytes(header + directory + data)


# icns entry types holding PNG data: (type, pixel size, point size). The
# point size picks the SVG tuned for how big the icon appears on screen,
# so 16 pt @2x still uses the tiny variant.
ICNS_TYPES = [
    (b"icp4", 16, 16), (b"ic11", 32, 16),
    (b"icp5", 32, 32), (b"ic12", 64, 32),
    (b"ic07", 128, 128), (b"ic13", 256, 128),
    (b"ic08", 256, 256), (b"ic14", 512, 256),
    (b"ic09", 512, 512), (b"ic10", 1024, 512),
]  # fmt: skip


def icns(entries, path):
    """Packs (type, png bytes) pairs into an .icns file."""
    body = b"".join(kind + struct.pack(">I", 8 + len(png)) + png for kind, png in entries)
    path.write_bytes(b"icns" + struct.pack(">I", 8 + len(body)) + body)


def render(size, src):
    return subprocess.run(
        ["rsvg-convert", "-w", str(size), "-h", str(size), str(HERE / src)],
        check=True, capture_output=True,
    ).stdout  # fmt: skip


def source_for(points):
    """The SVG drawn for an icon shown at `points` on screen."""
    if points <= 24:
        return "hive-tiny.svg"
    if points <= 48:
        return "hive-small.svg"
    return "hive.svg"


def main():
    files = {
        "hive.svg": svg(LARGE, size=1024, margin=100, fill=0.66, gap=26, stroke=12),
        "hive-small.svg": svg(SMALL, size=256, margin=0, fill=0.84, gap=34, stroke=22, radius=0.2, outline=False),
        "hive-tiny.svg": svg(TINY, size=256, margin=0, fill=0.86, gap=40, stroke=10, radius=0.2, outline=False),
    }  # fmt: skip
    for name, text in files.items():
        (HERE / name).write_text(text)

    if shutil.which("rsvg-convert") is None:
        sys.exit("rsvg-convert not found (brew install librsvg); SVGs written, icons not")
    ico_sizes = [16, 20, 24, 32, 40, 48, 64, 128, 256]
    ico([(size, render(size, source_for(size))) for size in ico_sizes], HERE / "hive.ico")
    icns(
        [(kind, render(pixels, source_for(points))) for kind, pixels, points in ICNS_TYPES],
        HERE / "hive.icns",
    )
    subprocess.run(
        ["rsvg-convert", "-w", "512", "-h", "512", "-o", str(HERE / "hive.png"), str(HERE / "hive.svg")],
        check=True,
    )  # fmt: skip


if __name__ == "__main__":
    main()
