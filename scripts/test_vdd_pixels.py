"""Exercise the same CoreGraphics decoder used before retaining simulator evidence."""

import json
from pathlib import Path
import struct
import subprocess
import sys
import tempfile
import unittest
import zlib


def chunk(kind, data):
    return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))


def fixture(defect):
    # A half-scale, letterboxed Pattern-Window.ps1 in a synthetic viewer.
    w, h, border = 1210, 834, 30
    colors = [bytes(rgb) for rgb in ((210, 40, 50), (35, 180, 80), (40, 70, 210), (180, 180, 180))]
    if defect == "swap":
        colors[0], colors[2] = colors[2], colors[0]
    blank = bytes(1 + w * 3)
    raw = bytearray(blank * border)
    for y in range(h):
        left, right = colors[:2] if y < h // 2 else colors[2:]
        row = bytearray(left * (w // 2) + right * (w // 2))
        if y < 12:
            row = bytearray(w * 3)
        elif defect != "no stripe":
            row[3 * 300:3 * 330] = bytes((255, 122, 26)) * 30
        if defect == "unrelated" and y < h // 2:
            row[:3 * 135] = bytes((233, 220, 178)) * 135
        raw.extend(b"\0" + row)
    raw.extend(blank * border)
    size = struct.pack(">IIBBBBB", w, h + 2 * border, 8, 2, 0, 0, 0)
    return (b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", size) +
            chunk(b"IDAT", zlib.compress(raw)) + chunk(b"IEND", b""))


@unittest.skipUnless(sys.platform == "darwin", "The simulator pixel check uses CoreGraphics")
class VirtualPictureTests(unittest.TestCase):
    def test_only_the_correct_four_fields_and_stripe_are_accepted(self):
        with tempfile.TemporaryDirectory() as folder:
            path = Path(folder) / "fixture.png"
            for defect in (None, "swap", "unrelated", "no stripe", "wrong mode"):
                with self.subTest(defect=defect):
                    path.write_bytes(fixture(defect))
                    size = "1920x1080" if defect == "wrong mode" else "2420x1668"
                    check = subprocess.run([Path(__file__).with_name("pixels.sh"), path,
                                            "--video", size, "--assert-vdd-pattern"],
                                           capture_output=True, text=True, timeout=90)
                    if defect:
                        self.assertNotEqual(check.returncode, 0)
                    else:
                        self.assertEqual(check.returncode, 0, check.stderr)
                        pixels = json.loads(check.stdout)["verified_field_pixels"]
                        self.assertEqual(len(pixels), 4)
                        self.assertGreater(min(pixels), 200000)
