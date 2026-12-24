#!/usr/bin/env python3
"""Makes every icon file from assets/logo.svg and the drawing below.

python3 assets/make.py           make the files (needs rsvg-convert and ImageMagick)
python3 assets/make.py --check   fail if a file is out of date (needs only Python)
"""

import hashlib
import struct
import subprocess
import sys
import zlib
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
LOGO = ROOT / "assets/logo.svg"
HASHES = ROOT / "assets/made.sha256"
TRAY = ROOT / "crates/keepwake-tray/icons"
RESOURCES = [ROOT / "crates/keepwake/icon.res", ROOT / "crates/keepwake-tray/icon.res"]
LINUX = ROOT / "assets/linux/keepwake.png"

VIOLET, AMBER, TILE = "#9b8cff", "#f0a868", "#141118"
APP_SIZE = 256
CORNER_SIZE = 64  # inside the window, at two pixels per point
TRAY_SIZES = [16, 20, 22, 24, 28, 32, 40, 48]
# A tile of this many pixels gets the mark of that width. Larger tiles come from logo.svg.
SMALL_TILES = {16: 14, 20: 16, 24: 20, 32: 28, 48: 40}
WINDOWS_SIZES = [16, 20, 24, 32, 48, 64, 128, 256]
# Every file that this script makes, in the order of made.sha256.
MADE = [
    *(TRAY / f"{name}-{size}.png" for size in TRAY_SIZES for name in ("running", "idle")),
    TRAY / "corner.png",
    TRAY / "window.png",
    LINUX,
    *RESOURCES,
]
UNITS = 27  # the width of the mark in logo.svg

# The mark on the pixel grid, because a scaled logo blurs at these widths. Every number is a pixel:
# height, line, screen (radius, left, right, bottom, end of its right edge), base (top, bottom, radius),
# cup (left, top, right, bottom, radius), gap round the cup, handle (right, top, bottom),
# line of the full cup's handle, line of the empty cup, steam (two lefts, top, bottom, width).
MARKS = {
    14: (12, 1, (1.5, 1, 13, 8, 5), (9, 11, 1.5), (7, 6, 12, 12, 2), 1, (14, 7, 11), 1, 1, (8, 10, 2, 5, 1)),
    16: (13, 1, (2, 1, 15, 9, 6), (10, 12, 1.5), (8, 7, 14, 13, 2.5), 1, (16, 8, 12), 1, 1, (8, 11, 3, 6, 1)),
    20: (16, 2, (3, 1, 18, 12, 8), (13, 15, 2), (9, 9, 16, 16, 3), 1, (20, 10, 15), 1, 1, (9, 12, 4, 8, 1)),
    22: (18, 2, (3, 1, 20, 13, 9), (14, 17, 2.5), (10, 10, 18, 18, 3), 1, (22, 11, 17), 2, 2, (10, 14, 4, 9, 2)),
    24: (20, 2, (3, 1, 22, 14, 9), (15, 18, 2.5), (11, 11, 20, 20, 3.5), 1, (24, 12, 18), 2, 2, (12, 16, 4, 9, 2)),
    28: (23, 2, (3, 1, 25, 17, 11), (18, 21, 3), (14, 13, 24, 23, 4), 1, (28, 14, 21), 2, 2, (15, 19, 5, 11, 2)),
    32: (26, 3, (4, 2, 30, 19, 12), (20, 24, 3.5), (16, 14, 27, 26, 4.5), 2, (32, 16, 24), 2, 2, (18, 22, 6, 12, 2)),
    40: (32, 3, (5, 2, 36, 23, 15), (25, 30, 4), (20, 17, 34, 32, 5.5), 2, (40, 20, 30), 3, 2, (24.5, 29.8, 8.2, 15, 2.5)),
    48: (39, 4, (6, 3, 44, 28, 19), (30, 36, 5), (23, 21, 40, 39, 6.8), 2, (48, 24, 36), 3, 3, (28.3, 34.8, 10, 18.4, 3)),
}
CURVED_STEAM = 40  # Below this width, steam is a zigzag of whole pixels.
STRAIGHT_STEAM = 14


def steam(width, x, top, bottom, line, colour):
    if width >= CURVED_STEAM:
        first, last, bend = top + line / 2, bottom - line / 2, 1.1 * width / UNITS
        step = (last - first) * 0.34
        curve = f"M{x} {last}c{-bend} {-step} {bend} {-2 * step} 0 {first - last}"
        return f'<path d="{curve}" fill="none" stroke="{colour}" stroke-width="{line}" stroke-linecap="round"/>'
    end = (bottom - top) // 3
    middle = bottom - top - 2 * end
    out = 0 if width == STRAIGHT_STEAM else 1
    parts = [(x, top, end), (x + out, top + end, middle), (x, bottom - end, end)]
    return "".join(f'<rect x="{a}" y="{b}" width="{line}" height="{h}" fill="{colour}"/>' for a, b, h in parts)


def mark(width, full, laptop, cup):
    """The computer and the cup. `full` is the running state."""
    height, line, screen, base, mug, gap, handle, handle_line, empty_line, vapour = MARKS[width]
    radius, left, right, bottom, cut = screen
    base_top, base_bottom, base_radius = base
    x0, y0, x1, y1, r = mug
    handle_right, handle_top, handle_bottom = handle

    def body(inset):
        a, b, c, d, e = x0 + inset, y0 + inset, x1 - inset, y1 - inset, r - inset
        return f"M{a} {b}H{c}V{d - e}A{e} {e} 0 0 1 {c - e} {d}H{a + e}A{e} {e} 0 0 1 {a} {d - e}Z"

    half = line / 2
    drawing = (
        f'<mask id="m"><rect width="{width}" height="{height}" fill="#fff"/>'
        f'<rect x="{x0}" y="{cut}" width="{width}" height="{height}"/>'
        f'<path d="{body(0)}" stroke="#000" stroke-width="{2 * gap}"/></mask><g mask="url(#m)">'
        f'<rect x="{left + half}" y="{half}" width="{right - left - line}" height="{bottom - line}" '
        f'rx="{radius - half}" fill="none" stroke="{laptop}" stroke-width="{line}"/>'
        f'<path d="M0 {base_top}H{width}V{base_bottom}H{base_radius}'
        f'A{base_radius} {base_bottom - base_top} 0 0 1 0 {base_top}Z" fill="{laptop}"/></g>'
    )
    line = handle_line if full else empty_line
    half = line / 2
    top, low, far = handle_top + half, handle_bottom - half, handle_right - half
    r = min((low - top) / 2, far - x1) * 0.75
    drawing += (
        f'<path d="M{x1 - half} {top}H{far - r}A{r} {r} 0 0 1 {far} {top + r}V{low - r}'
        f'A{r} {r} 0 0 1 {far - r} {low}H{x1 - line}" fill="none" stroke="{cup}" stroke-width="{line}"/>'
    )
    r = mug[4]
    if full:
        first, second, top, bottom, line = vapour
        drawing += f'<path d="{body(0)}" fill="{cup}"/>'
        drawing += "".join(steam(width, x, top, bottom, line, cup) for x in (first, second))
    else:
        drawing += f'<path fill-rule="evenodd" d="{body(0)}{body(empty_line)}" fill="{cup}"/>'
    return height, drawing


def centred(size, width, full, laptop, cup, behind=""):
    height, drawing = mark(width, full, laptop, cup)
    at = f"translate({(size - width) // 2} {(size - height) // 2})"
    return (
        f'<svg xmlns="http://www.w3.org/2000/svg" width="{size}" height="{size}">'
        f'{behind}<g transform="{at}">{drawing}</g></svg>'
    )


def rgba(svg, size):
    png = subprocess.run(
        ["rsvg-convert", "-w", str(size), "-h", str(size)], input=svg.encode(), capture_output=True, check=True
    ).stdout
    pixels = subprocess.run(
        ["magick", "png:-", "-depth", "8", "rgba:-"], input=png, capture_output=True, check=True
    ).stdout
    assert len(pixels) == size * size * 4, f"{size}: {len(pixels)} bytes"
    return pixels


def tile(size):
    if size not in SMALL_TILES:
        return rgba(LOGO.read_text(), size)
    ground = f'<rect width="{size}" height="{size}" rx="{size * 7 / 32}" fill="{TILE}"/>'
    return rgba(centred(size, SMALL_TILES[size], True, VIOLET, AMBER, ground), size)


def png(pixels, size):
    def chunk(name, data):
        return struct.pack(">I", len(data)) + name + data + struct.pack(">I", zlib.crc32(name + data))

    rows = b"".join(b"\0" + pixels[y * size * 4 : (y + 1) * size * 4] for y in range(size))
    header = struct.pack(">IIBBBBB", size, size, 8, 6, 0, 0, 0)
    return (
        b"\x89PNG\r\n\x1a\n"
        + chunk(b"IHDR", header)
        + chunk(b"IDAT", zlib.compress(rows, 9))
        + chunk(b"IEND", b"")
    )


def bitmap(pixels, size):
    """The form of a small icon inside a Windows program: the rows from the bottom up, then a mask."""
    colours, mask = b"", b""
    for y in reversed(range(size)):
        row = pixels[y * size * 4 : (y + 1) * size * 4]
        colours += b"".join(bytes((row[i + 2], row[i + 1], row[i], row[i + 3])) for i in range(0, len(row), 4))
        bits = "".join("1" if row[i + 3] == 0 else "0" for i in range(0, len(row), 4)).ljust((size + 31) // 32 * 32, "0")
        mask += int(bits, 2).to_bytes(len(bits) // 8, "big")
    return struct.pack("<IiiHHIIiiII", 40, size, size * 2, 1, 32, 0, len(colours) + len(mask), 0, 0, 0, 0) + colours + mask


def resource(images):
    """A compiled Windows resource file with one icon, which the linker takes as it is."""
    ICON, GROUP, FIRST = 3, 14, 1

    def entry(kind, number, data, flags=0x1010, language=0x0409):
        header = struct.pack("<IIHHHHIHHII", len(data), 32, 0xFFFF, kind, 0xFFFF, number, 0, flags, language, 0, 0)
        return header + data + b"\0" * (-len(data) % 4)

    out = entry(0, 0, b"", 0, 0)
    group = struct.pack("<HHH", 0, 1, len(images))
    for number, (size, data) in enumerate(images, 1):
        out += entry(ICON, number, data)
        group += struct.pack("<BBBBHHIH", size % 256, size % 256, 0, 0, 1, 32, len(data), number)
    return out + entry(GROUP, FIRST, group)


def make():
    TRAY.mkdir(exist_ok=True)
    files = {}
    for size in TRAY_SIZES:
        for name, full in (("running", True), ("idle", False)):
            files[TRAY / f"{name}-{size}.png"] = png(rgba(centred(size, size, full, "#000", "#000"), size), size)
    app = png(tile(APP_SIZE), APP_SIZE)
    files[TRAY / "corner.png"] = png(tile(CORNER_SIZE), CORNER_SIZE)
    files[TRAY / "window.png"] = files[LINUX] = app
    images = [(size, (bitmap if size <= 48 else png)(tile(size), size)) for size in WINDOWS_SIZES]
    for path in RESOURCES:
        files[path] = resource(images)
    assert set(files) == set(MADE), "MADE does not list the files that this script makes"
    for path, data in files.items():
        path.write_bytes(data)
    HASHES.write_text(hashes())


def hashes():
    paths = [Path(__file__).resolve(), LOGO, *MADE]
    lines = (f"{hashlib.sha256(p.read_bytes()).hexdigest()}  {p.relative_to(ROOT).as_posix()}\n" for p in paths)
    return "".join(lines)


def check():
    if not all(path.exists() for path in MADE) or hashes() != HASHES.read_text():
        sys.exit("An icon file is missing or out of date. Run 'python3 assets/make.py' and commit the result.")


if __name__ == "__main__":
    check() if sys.argv[1:] == ["--check"] else make()
