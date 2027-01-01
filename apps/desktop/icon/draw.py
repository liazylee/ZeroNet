#!/usr/bin/env python3
"""Draws the icon of the app for Windows and macOS: the same picture as page/logo.svg.

    python3 apps/desktop/icon/draw.py

Writes meshnet.ico and meshnet.icns beside itself. Needs nothing but Python.
"""

import math
import struct
import zlib
from pathlib import Path

BLUE, WHITE = (11, 98, 196), (255, 255, 255)
CORNERS = [(32, 17), (16, 45), (48, 45)]


def distance_to_box(x, y):
    """How far outside of the rounded square, in its own units of 64."""
    dx, dy = abs(x - 32) - 18, abs(y - 32) - 18
    return math.hypot(max(dx, 0), max(dy, 0)) + min(max(dx, dy), 0) - 14


def distance_to_drawing(x, y):
    """How far outside of the three dots and the lines between them."""
    nearest = min(math.hypot(x - a, y - b) for a, b in CORNERS) - 7
    for i in range(3):
        (ax, ay), (bx, by) = CORNERS[i], CORNERS[(i + 1) % 3]
        dx, dy = bx - ax, by - ay
        along = max(0, min(1, ((x - ax) * dx + (y - ay) * dy) / (dx * dx + dy * dy)))
        nearest = min(nearest, math.hypot(x - ax - along * dx, y - ay - along * dy) - 2)
    return nearest


def draw(size, margin):
    """Rows of RGBA. `margin` is the empty part at each side, from 0 to 0.5."""
    unit = size * (1 - 2 * margin) / 64
    rows = []
    for row in range(size):
        line = bytearray()
        for column in range(size):
            x = (column + 0.5 - size * margin) / unit
            y = (row + 0.5 - size * margin) / unit
            # Half a pixel at each side of an edge is a mixture.
            inside = max(0, min(1, 0.5 - distance_to_box(x, y) * unit))
            white = max(0, min(1, 0.5 - distance_to_drawing(x, y) * unit))
            line += bytes(round(b + (w - b) * white) for b, w in zip(BLUE, WHITE))
            line.append(round(255 * inside))
        rows.append(bytes(line))
    return rows


def png(size, margin=0.0):
    def chunk(kind, data):
        return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))

    pixels = zlib.compress(b"".join(b"\0" + row for row in draw(size, margin)), 9)
    head = struct.pack(">IIBBBBB", size, size, 8, 6, 0, 0, 0)
    return b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", head) + chunk(b"IDAT", pixels) + chunk(b"IEND", b"")


def bitmap(size):
    """The older form, which every program that reads .ico files knows."""
    head = struct.pack("<IiiHHIIiiII", 40, size, 2 * size, 1, 32, 0, 0, 0, 0, 0, 0)
    pixels = b"".join(
        bytes(value for i in range(size) for value in (row[4 * i + 2], row[4 * i + 1], row[4 * i], row[4 * i + 3]))
        for row in reversed(draw(size, 0.0))
    )
    mask = bytes((size + 31) // 32 * 4 * size)
    return head + pixels + mask


def ico(path):
    images = [(size, bitmap(size)) for size in (16, 20, 24, 32, 40, 48, 64)] + [(256, png(256))]
    place = 6 + 16 * len(images)
    head = struct.pack("<HHH", 0, 1, len(images))
    for size, image in images:
        head += struct.pack("<BBBBHHII", size % 256, size % 256, 0, 0, 1, 32, len(image), place)
        place += len(image)
    path.write_bytes(head + b"".join(image for _, image in images))


def icns(path):
    kinds = [(b"ic11", 32), (b"ic12", 64), (b"ic07", 128), (b"ic13", 256), (b"ic08", 256),
             (b"ic14", 512), (b"ic09", 512), (b"ic10", 1024)]
    # Icons on macOS leave a tenth empty at each side.
    images = {size: png(size, 100 / 1024) for _, size in kinds}
    body = b"".join(kind + struct.pack(">I", 8 + len(images[size])) + images[size] for kind, size in kinds)
    path.write_bytes(b"icns" + struct.pack(">I", 8 + len(body)) + body)


if __name__ == "__main__":
    here = Path(__file__).resolve().parent
    ico(here / "meshnet.ico")
    icns(here / "meshnet.icns")
