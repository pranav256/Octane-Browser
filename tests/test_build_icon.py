"""Check icon packaging and reject incomplete raster output."""

import importlib.util
from pathlib import Path
import struct
import unittest


ROOT = Path(__file__).resolve().parent.parent
SPEC = importlib.util.spec_from_file_location("build_icon", ROOT / "scripts" / "build-icon.py")
builder = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(builder)


class IconTests(unittest.TestCase):
    def test_generated_icon_contains_every_original_png(self):
        icon = (ROOT / "resources" / "volteia.ico").read_bytes()
        self.assertEqual(struct.unpack("<HHH", icon[:6]), (0, 1, len(builder.SIZES)))
        images = []
        offset = 6 + 16 * len(builder.SIZES)
        for index, size in enumerate(builder.SIZES):
            width, height, colors, reserved, planes, bits, length, position = struct.unpack_from(
                "<BBBBHHII", icon, 6 + 16 * index)
            self.assertEqual((width or 256, height or 256, colors, reserved, planes, bits),
                             (size, size, 0, 0, 1, 32))
            self.assertEqual(position, offset)
            png = icon[position:position + length]
            self.assertEqual(builder.png_size(png), (size, size))
            images.append((size, png))
            offset += length
        self.assertEqual(offset, len(icon))
        self.assertEqual(builder.icon_bytes(images), icon)
        self.assertEqual(images[-1][1], (ROOT / "resources" / "volteia-logo.png").read_bytes())
        social = (ROOT / "resources" / "volteia-social.png").read_bytes()
        self.assertEqual(builder.png_size(social), (1280, 640))
        self.assertLess(len(social), 1024 * 1024)

    def test_invalid_images_cannot_be_packaged(self):
        with self.assertRaises(ValueError):
            builder.icon_bytes([])
        with self.assertRaises(ValueError):
            builder.png_size(b"not a png")
        wrong = b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR" + struct.pack(">II", 1, 1)
        with self.assertRaises(ValueError):
            builder.png_size(wrong[:16])
        with self.assertRaises(ValueError):
            builder.icon_bytes([(size, wrong) for size in builder.SIZES])


if __name__ == "__main__":
    unittest.main()
