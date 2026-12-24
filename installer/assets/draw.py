#!/usr/bin/env python3
"""Draw the pictures Setup and the Mac's download window show.

Change them here and run this again; don't edit the PNG files by hand.

  python3 installer/assets/draw.py CHROME

CHROME is a Chrome or Chromium that can run without a window (chrome-headless-shell).
Setup's picture is three times the size at 100 % scaling: installer/window.iss
makes it smaller, which is sharp at every scaling. The Mac's comes in one and
two times the size (packaging/macos/disk-window.py).
"""
import base64
import pathlib
import subprocess
import sys
import tempfile

ROOT = pathlib.Path(__file__).resolve().parents[2]
CANVAS, ACCENT = "#0A0A0B", "#E8FF47"


def glow(name, cx, cy, rx, ry, middle):
    """Light that is gone at rx and ry, without an edge."""
    stops = "".join(f'<stop offset="{part / 10}" stop-color="{middle}" stop-opacity="{(1 - part / 10) ** 1.6:.3f}"/>'
                    for part in range(11))
    return (f'<defs><radialGradient id="{name}">{stops}</radialGradient></defs>'
            f'<ellipse cx="{cx}" cy="{cy}" rx="{rx}" ry="{ry}" fill="url(#{name})"/>')


def setup():
    """The top of Setup's page (PageWidth x PictureHeight): the logo in its light.
    The light is gone at the edges, because the title bar above has one color."""
    icon = base64.b64encode((ROOT / "host/assets/icon_256.png").read_bytes()).decode()
    return 700, 250, (
        f'<rect width="700" height="250" fill="{CANVAS}"/>'
        '<defs><linearGradient id="top" x1="0" y1="0" x2="0" y2="1"><stop stop-color="#000"/>'
        '<stop offset=".22" stop-color="#fff"/></linearGradient>'
        '<mask id="below"><rect width="700" height="250" fill="url(#top)"/></mask></defs>'
        f'<g mask="url(#below)">{glow("far", 350, 80, 330, 170, "#2B3010")}{glow("near", 350, 74, 130, 120, "#3E4614")}</g>'
        f'<image x="298" y="22" width="104" height="104" href="data:image/png;base64,{icon}"/>')


def mac():
    """The Mac's window: the app goes to Applications. Finder draws the two icons, and
    their names in black, also in dark mode: that is what the plates are for."""
    return 660, 440, (
        '<rect width="660" height="440" fill="#0D0D0F"/>' + glow("floor", 330, 220, 420, 250, "#2A2F12")
        + f'<g transform="translate(266 153)" fill="none" stroke="{ACCENT}" stroke-width="3.4" '
        'stroke-linecap="round" stroke-linejoin="round"><path d="M4 22h104" stroke-dasharray="3 11"/>'
        '<path d="M100 8l16 14-16 14"/></g>'
        + "".join(f'<rect x="{x - 62}" y="241" width="124" height="25" rx="12.5" fill="#D3D6C8"/>' for x in (161, 499)))


def shoot(chrome, picture, scale, out):
    w, h, content = picture
    with tempfile.TemporaryDirectory() as folder:
        page = pathlib.Path(folder, "page.html")
        page.write_text(f'<style>*{{margin:0}}svg{{display:block}}</style><svg xmlns="http://www.w3.org/2000/svg" '
                        f'width="{w}" height="{h}">{content}</svg>', encoding="utf-8")
        subprocess.run([chrome, "--headless", "--no-sandbox", "--hide-scrollbars", f"--force-device-scale-factor={scale}",
                        f"--window-size={w},{h}", f"--screenshot={out}", page.as_uri()],
                       check=True, capture_output=True)
    print(out.relative_to(ROOT))


def main():
    shoot(sys.argv[1], setup(), 3, ROOT / "installer/assets/logo.png")
    for scale in (1, 2):
        shoot(sys.argv[1], mac(), scale, ROOT / f"packaging/macos/disk-window-{scale}x.png")


if __name__ == "__main__":
    main()
