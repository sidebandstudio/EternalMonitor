#!/usr/bin/env python3
"""Draw the pictures Setup and the Mac's download window show.

The PC and the iPad are the ones on the app's home page
(host/src/gui/desk.rs), so the app takes over the picture Setup ends with.
Change them here and run this again; don't edit the PNG files by hand.

  python3 installer/assets/draw.py CHROME

CHROME is a Chrome or Chromium that can run without a window (chrome-headless-shell).
Setup's pictures are three times the size at 100 % scaling: installer/window.iss
makes them smaller, which is sharp at every scaling. The Mac's come in one and
two times the size, joined into one file by packaging/macos/pack-dmg.py.
"""
import math
import pathlib
import subprocess
import sys
import tempfile

HERE = pathlib.Path(__file__).resolve().parent
MAC = HERE.parents[1] / "packaging/macos"
FONTS = HERE.parents[1] / "host/assets/fonts"

CANVAS, ACCENT = "#0A0A0B", "#E8FF47"
FRAME, STAND, DASHES = "#2B2C31", "#24252A", "#4A4B52"

# Where things are in Setup's picture, in pixels at 100 % scaling.
SCENE = (560, 216)
MONITOR = (52, 10, 284, 160)
IPAD = (356, 46, 160, 110)
PATCH = (338, 22, 196, 158)


def rect(x, y, w, h, fill, radius=0.0, extra=""):
    return f'<rect x="{x:.3f}" y="{y:.3f}" width="{w:.3f}" height="{h:.3f}" rx="{radius:.3f}" fill="{fill}" {extra}/>'


class Drawing:
    def __init__(self):
        self.defs, self.count = [], 0

    def gradient(self, top, bottom):
        self.count += 1
        self.defs.append(
            f'<linearGradient id="g{self.count}" x1="0" y1="0" x2="0" y2="1">'
            f'<stop stop-color="{top}"/><stop offset="1" stop-color="{bottom}"/></linearGradient>')
        return f"url(#g{self.count})"

    def clip(self, x, y, w, h, radius, content):
        self.count += 1
        self.defs.append(f'<clipPath id="c{self.count}">{rect(x, y, w, h, "#000", radius)}</clipPath>')
        return f'<g clip-path="url(#c{self.count})">{content}</g>'

    def night(self, x, y, w, h, radius=0.0):
        """paint_night: the sea under a moon."""
        at = lambda u, v: (x + w * u, y + h * v)
        unit, light, sea = h / 100, "#F4EFD6", y + h * 0.62
        out = [rect(x, y, w, sea - y + 0.5, self.gradient("#0C1420", "#263E52")),
               rect(x, sea, w, y + h - sea, self.gradient("#182B3C", "#080E16"))]
        mx, my = at(0.84, 0.17)
        for size, strength in ((9, 0.05), (6.5, 0.08), (4.2, 1)):
            out.append(f'<circle cx="{mx}" cy="{my}" r="{size * unit}" fill="{light}" opacity="{strength}"/>')
        for u, v, strength in ((.10, .12, .5), (.22, .30, .3), (.33, .09, .4), (.47, .22, .5),
                               (.58, .10, .3), (.67, .34, .35), (.93, .40, .3)):
            sx, sy = at(u, v)
            out.append(f'<circle cx="{sx}" cy="{sy}" r="{0.7 * unit}" fill="{light}" opacity="{strength}"/>')
        for step in range(7):
            part = step / 6
            ly = sea + (y + h - sea) * (0.06 + 0.72 * part)
            half = w * (0.016 + 0.05 * part)
            out.append(rect(mx - half, ly - 0.55 * unit, 2 * half, 1.1 * unit, light, 0,
                            f'opacity="{0.42 - 0.3 * part:.3f}"'))
        for land in (((0, .52), (.10, .50), (.24, .58), (.36, .635), (0, .66)),
                     ((0, .88), (.18, .84), (.42, .93), (.55, 1), (0, 1))):
            points = " ".join("%.3f,%.3f" % at(u, v) for u, v in land)
            out.append(f'<polygon points="{points}" fill="#090F16"/>')
        return self.clip(x, y, w, h, radius, "".join(out))

    def second(self, x, y, w, h, radius):
        """paint_second: a desktop of its own with a window open."""
        at = lambda u, v: (x + w * u, y + h * v)
        out = [rect(x, y, w, h, self.gradient("#4A80A0", "#193E5C"))]
        for hill in (((-.1, .72), (.16, .34), (.44, .72)), ((.55, .72), (.86, .30), (1.15, .72))):
            points = " ".join("%.3f,%.3f" % at(u, v) for u, v in hill)
            out.append(f'<polygon points="{points}" fill="#1C4862"/>')
        out.append(rect(x, y + h * .7, w, h * .3, self.gradient("#346886", "#122E46")))
        unit = min(w, h * 1.33) / 100
        cx, cy = at(.5, .56)
        left, top = cx - 28 * unit, cy - 29 * unit
        out.append(rect(left, top, 56 * unit, 58 * unit, "#F4F2EC", 1.5 * unit))
        block = lambda u, v, bw, bh, color, extra="": out.append(
            rect(left + (5 + u) * unit, top + (5 + v) * unit, bw * unit, bh * unit, color, .6 * unit, extra))
        block(0, 0, 17, 3.2, "#26282C")
        block(0, 5.4, 38, 1.3, "#26282C", 'opacity=".35"')
        block(0, 8, 31, 1.3, "#26282C", 'opacity=".35"')
        out.append(self.night(left + 5 * unit, top + 17 * unit, 46 * unit, 25 * unit))
        for n, color in enumerate(("#1F2F3E", "#4E7890", "#E0A458")):
            block(n * 15.8, 39.5, 14.4, 8, color)
        return self.clip(x, y, w, h, radius, "".join(out))

    def monitor(self, x, y, w, h):
        cx, foot = x + w / 2, y + h
        return "".join((
            rect(cx - 10, foot, 20, 15, STAND), rect(cx - 34, foot + 15, 68, 4, FRAME, 1),
            rect(x, y, w, h, FRAME, 7), self.night(x + 4, y + 4, w - 8, h - 8, 3)))

    def ipad(self, x, y, w, h, shows):
        if shows == "outline":
            return (f'<rect x="{x + 1}" y="{y + 1}" width="{w - 2}" height="{h - 2}" rx="11" fill="none" '
                    f'stroke="{DASHES}" stroke-width="2" stroke-dasharray="6.8 5.5"/>')
        frame = "#33343A" if shows == "dark" else "#3D3F33"
        out = rect(x, y, w, h, frame, 11) + rect(x + 5, y + 5, w - 10, h - 10, "#0D0D0F", 6.5)
        if shows == "second":
            out += self.second(x + 5, y + 5, w - 10, h - 10, 6.5)
            out += (f'<rect x="{x - .75}" y="{y - .75}" width="{w + 1.5}" height="{h + 1.5}" rx="11.7" fill="none" '
                    f'stroke="{ACCENT}" stroke-width="1.5" opacity=".55"/>')
        return out

    def svg(self, w, h, content, view=None):
        view = view or (0, 0, w, h)
        return (f'<svg xmlns="http://www.w3.org/2000/svg" width="{w}" height="{h}" '
                f'viewBox="{" ".join(map(str, view))}"><defs>{"".join(self.defs)}</defs>{content}</svg>')


def desk(shows):
    """Setup's whole picture, with the iPad in one of its states."""
    drawing = Drawing()
    w, h = SCENE
    drawing.defs.append(
        f'<radialGradient id="floor"><stop stop-color="#17181A"/>'
        f'<stop offset="1" stop-color="{CANVAS}"/></radialGradient>'
        f'<radialGradient id="live"><stop stop-color="{ACCENT}" stop-opacity=".16"/>'
        f'<stop offset="1" stop-color="{ACCENT}" stop-opacity="0"/></radialGradient>')
    content = (rect(0, 0, w, h, CANVAS)
               + f'<ellipse cx="{w / 2}" cy="{h * .72}" rx="{w * .5}" ry="{h * .28}" fill="url(#floor)"/>'
               + drawing.monitor(*MONITOR))
    if shows == "second":
        # It ends within the part that changes, so that part has no edge.
        px, py, pw, ph = PATCH
        content += (f'<ellipse cx="{px + pw / 2}" cy="{py + ph / 2}" rx="{pw / 2}" ry="{ph / 2}" '
                    'fill="url(#live)"/>')
    content += drawing.ipad(*IPAD, shows)
    return drawing, content


def mac():
    """The Mac's window: the app goes to Applications. Finder draws the two icons
    and their names, which are dark in a light Finder and light in a dark one."""
    drawing = Drawing()
    w, h = 640, 400
    cx, cy = w / 2, 186
    arrow = (f'<path d="M{cx - 44} {cy}H{cx + 40}M{cx + 22} {cy - 20}l20 20l-20 20" fill="none" '
             f'stroke="#A9BD1E" stroke-width="6" stroke-linecap="round" stroke-linejoin="round"/>')
    return drawing, rect(0, 0, w, h, "#8E8F96") + arrow


def shoot(chrome, svg, w, h, scale, out):
    with tempfile.TemporaryDirectory() as folder:
        page = pathlib.Path(folder, "page.html")
        page.write_text(f"<style>*{{margin:0}}svg{{display:block}}</style>{svg}", encoding="utf-8")
        subprocess.run([chrome, "--headless", "--no-sandbox", "--hide-scrollbars", f"--force-device-scale-factor={scale}",
                        f"--window-size={w},{h}", f"--screenshot={out}", page.as_uri()],
                       check=True, capture_output=True)
    print(out.relative_to(HERE.parents[1]))


def main():
    chrome = sys.argv[1]
    drawing, content = desk("outline")
    shoot(chrome, drawing.svg(*SCENE, content), *SCENE, 3, HERE / "desk.png")
    x, y, w, h = PATCH
    for shows in ("dark", "second"):
        drawing, content = desk(shows)
        shoot(chrome, drawing.svg(w, h, content, PATCH), w, h, 3, HERE / f"ipad-{shows}.png")
    if len(sys.argv) > 2:
        drawing, content = mac()
        for scale in (1, 2):
            shoot(chrome, drawing.svg(640, 400, content), 640, 400, scale, pathlib.Path(sys.argv[2], f"mac-{scale}x.png"))


if __name__ == "__main__":
    main()
