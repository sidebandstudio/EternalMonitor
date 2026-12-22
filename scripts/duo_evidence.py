#!/usr/bin/env python3
"""Prepare Duo CI evidence for a public artifact. This file lives only on
feat/iphone-duo.

  duo_evidence.py screens SHOTS_DIR OUT_DIR
      Copy the duo-* screenshots test_ios.sh exported, named after their
      attachments, keeping only the chunks that draw pixels.
"""
import json
import pathlib
import re
import struct
import sys

# Text, EXIF and other metadata chunks are dropped; these only draw pixels.
PIXEL_CHUNKS = {b"IHDR", b"PLTE", b"IDAT", b"IEND", b"tRNS"}


def pixel_png(data):
    if data[:8] != b"\x89PNG\r\n\x1a\n":
        sys.exit("Not a PNG")
    kept, offset = [data[:8]], 8
    while offset < len(data):
        length, kind = struct.unpack(">I4s", data[offset:offset + 8])
        end = offset + 12 + length
        if kind in PIXEL_CHUNKS:
            kept.append(data[offset:end])
        offset = end
    return b"".join(kept)


def screens(shots, out):
    out.mkdir(parents=True, exist_ok=True)
    manifest = json.loads((shots / "manifest.json").read_text())
    names = []
    for test in manifest:
        for item in test.get("attachments", []):
            name = item.get("suggestedHumanReadableName", "")
            match = re.match(r"(duo-[a-z0-9-]+)_", name)
            if match and item["exportedFileName"].endswith(".png"):
                target = out / f"{match[1]}.png"
                target.write_bytes(pixel_png((shots / item["exportedFileName"]).read_bytes()))
                names.append(target.name)
    if not names:
        sys.exit("No duo-* screenshots in " + str(shots))
    print(f"{len(names)} screenshots: " + ", ".join(sorted(names)))


def main():
    if len(sys.argv) == 4 and sys.argv[1] == "screens":
        screens(pathlib.Path(sys.argv[2]), pathlib.Path(sys.argv[3]))
    else:
        sys.exit(__doc__)


if __name__ == "__main__":
    main()
