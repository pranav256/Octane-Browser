"""Render the polygon-only Octane SVG into the native Windows icon."""

from pathlib import Path
import struct
import xml.etree.ElementTree as ET
import zlib


ROOT = Path(__file__).resolve().parent.parent
SOURCE = ROOT / "resources" / "octane-logo.svg"


def color(value):
    return tuple(bytes.fromhex(value.removeprefix("#")))


def contains(x, y, points):
    inside = False
    previous = points[-1]
    for current in points:
        ax, ay = previous
        bx, by = current
        if (ay > y) != (by > y) and x < (bx - ax) * (y - ay) / (by - ay) + ax:
            inside = not inside
        previous = current
    return inside


def chunk(name, payload):
    return struct.pack(">I", len(payload)) + name + payload + struct.pack(">I", zlib.crc32(name + payload))


def render(size, background, polygons):
    samples = 4 if size <= 64 else 2
    pixels = bytearray()
    for row in range(size):
        pixels.append(0)
        for column in range(size):
            total = [0, 0, 0]
            covered = 0
            for sy in range(samples):
                y = (row + (sy + 0.5) / samples) * 64 / size
                for sx in range(samples):
                    x = (column + (sx + 0.5) / samples) * 64 / size
                    dx, dy = max(16 - x, x - 48, 0), max(16 - y, y - 48, 0)
                    if dx * dx + dy * dy > 256:
                        continue
                    shade = background
                    for points, fill in polygons:
                        if contains(x, y, points):
                            shade = fill
                    covered += 1
                    for channel in range(3):
                        total[channel] += shade[channel]
            pixels.extend(round(value / covered) if covered else 0 for value in total)
            pixels.append(round(255 * covered / (samples * samples)))
    header = struct.pack(">IIBBBBB", size, size, 8, 6, 0, 0, 0)
    return b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", header) + chunk(b"IDAT", zlib.compress(pixels, 9)) + chunk(b"IEND", b"")


def main():
    svg = ET.parse(SOURCE).getroot()
    assert svg.attrib["viewBox"] == "0 0 64 64" and svg[0].attrib["rx"] == "16"
    background = color(svg[0].attrib["fill"])
    polygons = [
        ([tuple(map(float, point.split(","))) for point in node.attrib["points"].split()], color(node.attrib["fill"]))
        for node in list(svg)[1:]
    ]
    assert len(polygons) == 2 and contains(12, 32, polygons[0][0])
    assert not any(contains(32, 32, points) for points, _ in polygons)
    images = [(size, render(size, background, polygons)) for size in [16, 24, 32, 48, 64, 128, 256]]
    offset = 6 + 16 * len(images)
    directory = bytearray(struct.pack("<HHH", 0, 1, len(images)))
    for size, image in images:
        directory.extend(struct.pack("<BBBBHHII", size % 256, size % 256, 0, 0, 1, 32, len(image), offset))
        offset += len(image)
    icon = directory + b"".join(image for _, image in images)
    destination = ROOT / "resources" / "octane.ico"
    destination.write_bytes(icon)
    (ROOT / "resources" / "octane-logo.png").write_bytes(images[-1][1])
    assert destination.read_bytes() == icon
    print(f"Built {destination.name}: {len(images)} sizes, {len(icon)} bytes")


if __name__ == "__main__":
    main()
