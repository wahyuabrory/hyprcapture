"""Draw the icons in assets/icons: fully round lines with the weight and the letters of the Allo typeface.

Each icon below is a set of centre lines with sharp corners. The corners become smooth curves, and all ends are round.

Run: python tools/icons.py   (needs shapely and fonttools)
"""
import math
import re
from pathlib import Path

from fontTools.pens.recordingPen import DecomposingRecordingPen
from fontTools.svgLib.path import parse_path
from fontTools.ttLib import TTFont
from shapely import affinity
from shapely.geometry import LineString, Point, Polygon
from shapely.ops import unary_union

ROOT = Path(__file__).resolve().parent.parent / "assets"
W = 1.75  # Line width on the 24 grid. At 19 px it equals the stem of 13 px Allo Medium.
BOX = 3.2  # Corner of a box, on the centre line.


def flat(ops):
    """Pen commands to lists of points."""
    out, at = [], (0, 0)
    for op, a in ops:
        if op == "moveTo":
            out.append([a[0]])
        elif op == "lineTo":
            out[-1].append(a[0])
        elif op in ("curveTo", "qCurveTo"):
            p = [at, *a]
            for i in range(1, 25):
                t, q = i / 24, p
                while len(q) > 1:
                    q = [((1 - t) * u[0] + t * v[0], (1 - t) * u[1] + t * v[1]) for u, v in zip(q, q[1:])]
                out[-1].append(q[0])
        elif op == "closePath":
            out[-1].append(out[-1][0])
        if a:
            at = a[-1]
    return out


def lines(d):
    pen = DecomposingRecordingPen({})
    parse_path(d, pen)
    return flat(pen.value)


def smooth(p, r):
    """Replace each corner with a curve that starts slowly, so the eye sees no point where the line begins to turn."""
    ring = len(p) > 3 and math.dist(p[0], p[-1]) < 1e-6
    p = [a for a, b in zip(p, p[1:]) if math.dist(a, b) > 1e-6] + ([] if ring else [p[-1]])
    n, out = len(p), []
    for i, b in enumerate(p):
        if not ring and i in (0, n - 1):
            out.append(b)
            continue
        a, c = p[i - 1], p[(i + 1) % n]
        la, lc = math.dist(a, b), math.dist(b, c)
        u, v = [((q[0] - b[0]) / m, (q[1] - b[1]) / m) for q, m in ((a, la), (c, lc))]
        turn = math.pi - math.acos(max(-1, min(1, u[0] * v[0] + u[1] * v[1])))
        if turn < 0.3 or r == 0:
            out.append(b)
            continue
        cut = min(1.25 * r * math.tan(turn / 2), la * (0.95 if not ring and i == 1 else 0.5), lc * (0.95 if not ring and i == n - 2 else 0.5))
        k = 0.36 * cut
        q = [(b[0] + d[0] * m, b[1] + d[1] * m) for d, m in ((u, cut), (u, k), (v, k), (v, cut))]
        for s_ in range(17):
            w = s_ / 16
            f_ = ((1 - w) ** 3, 3 * w * (1 - w) ** 2, 3 * w * w * (1 - w), w**3)
            out.append(tuple(sum(f_[m] * q[m][x] for m in range(4)) for x in (0, 1)))
    return out + out[:1] if ring else out


def s(d, r=0.0):
    """A stroke with round ends."""
    return unary_union([LineString(smooth(p, r)).buffer(W / 2, 16) for p in lines(d)])


def f(d, r=0.0):
    """A filled shape."""
    return unary_union([Polygon(smooth(p, r)).buffer(0) for p in lines(d)])


def rect(x, y, w, h):
    return f"M{x} {y}H{x + w}V{y + h}H{x}Z"


def box(x, y, w, h, r=BOX):
    return s(rect(x, y, w, h), r)


def block(x, y, w, h, r=BOX):
    return f(rect(x, y, w, h), r)


def ring(x, y, r):
    return Point(x, y).buffer(r + W / 2, 32) - Point(x, y).buffer(r - W / 2, 32)


def dot(x, y, r):
    return Point(x, y).buffer(r, 24)


FONTS = {}


def glyph(ch, height, cx=12, cy=12, font="Medium"):
    """A letter or symbol of the font, with this height, centred."""
    t = FONTS.setdefault(font, TTFont(ROOT / "fonts" / f"Allo-{font}.otf"))
    pen = DecomposingRecordingPen(t.getGlyphSet())
    t.getGlyphSet()[t.getBestCmap()[ord(ch)]].draw(pen)
    g = Polygon()
    for p in flat(pen.value):
        g = g.symmetric_difference(Polygon(p).buffer(0))
    k = height / (g.bounds[3] - g.bounds[1])
    g = affinity.scale(g, k, -k, origin=(0, 0))
    b = g.bounds
    return affinity.translate(g, cx - (b[0] + b[2]) / 2, cy - (b[1] + b[3]) / 2)


def mirror(g):
    return affinity.scale(g, -1, 1, origin=(12, 12))


FRAME = s("M4 8.6V4H8.6M15.4 4H20V8.600M20 15.4V20H15.4M8.6 20H4V15.4", BOX)
PAGE = s("M13.5 3.6H5.5V20.4H18.5V8.6Z", 2.8)
LENS = ring(10.4, 10.4, 6.4) | s("M15.2 15.2 19.8 19.8")
TURN = s("M5.2 8.900A7.500 7.500 0 1 1 4.6 13.4M4.6 4.6V9.2H9.2")
BACK = s("M8.4 4.300 4.3 8.400 8.4 12.5M4.600 8.400H14.3A5.300 5.300 0 0 1 14.3 19H9")
ERASER = s("M9 19.700 3.300 14 13.600 3.700 20.600 10.700 11.600 19.700", 2) | s("M8.400 8.900 15.500 16M9 19.700H20")
DISC = ring(12, 12, 8.2)

ICONS = {
    "add": s("M12 5.2V18.800M5.200 12H18.800"),
    "add_capture": FRAME | s("M12 9.4V14.600M9.4 12H14.6"),
    "ads_click": s("M10.200 10.200 20 13.900 15.700 15.700 13.900 20Z", 1.2) | s("M9.300 3.600V5.800M3.600 9.300H5.800M5.300 5.300 6.900 6.900M13.300 5.300 11.800 6.800M5.300 13.300 6.800 11.800"),
    "arrow_selector_tool": s("M4.300 4.300 19.900 10.300 12.800 12.800 10.300 19.900Z", 1.3),
    "aspect_ratio": box(3.5, 5, 17, 14) | s("M7.5 11.300V9H9.8M16.500 12.700V15H14.2"),
    "auto_fix_high": ring(12, 8.6, 4.8) | ring(8.6, 14.9, 4.8) | ring(15.4, 14.9, 4.8),
    "blur_on": unary_union([block(x, y, 5.4, 5.4, 1.4) for x, y in [(3.3, 3.3), (15.3, 3.3), (9.3, 9.3), (3.3, 15.3), (15.3, 15.3)]]),
    "center_focus_strong": FRAME | dot(12, 12, 3.6),
    "chat_bubble": s("M3.700 4.300H20.300V16.500H12.400L7.900 20.300V16.500H3.700Z", 2.6),
    "check": s("M5.200 12.800 9.700 17.300 18.900 7.100"),
    "circle": DISC,
    "circle_fill1": dot(12, 12, 9.15),
    "clone": s("M3.800 6.600V3.800H6.600M10.600 3.800H13.400V6.600M6.600 13.400H3.800V10.600", 2.8) | block(9.8, 9.8, 11.2, 11.2),
    "close": s("M6.300 6.300 17.7 17.7M17.700 6.300 6.300 17.700"),
    "cloud_upload": s("M7.200 18.600H6.800A4.200 4.200 0 0 1 6.400 10.300A5.700 5.700 0 0 1 17.500 9.400A3.900 3.900 0 0 1 17.400 17.200H16.600") | s("M12 20.200V12.200M8.800 15.200 12 12 15.200 15.200"),
    "content_copy": box(9, 9, 11.300, 11.300) | s("M15 9V3.700H3.700V15H9", BOX),
    "content_cut": ring(6.6, 6.8, 2.7) | ring(6.6, 17.2, 2.7) | s("M9 8.700 19.400 17.100M9 15.300 19.400 6.900"),
    "content_paste": s("M8.600 5.200H5V20.400H19V5.200H15.400", BOX) | box(8.7, 3.4, 6.6, 3.7, 1.6),
    "counter_1": DISC | glyph("1", 8.4),
    "crop": s("M7.200 3.900V16.800H20.100M3.900 7.200H16.800V20.100", 2.6),
    "crop_square": box(4, 4.8, 16, 14.4, 0.9),
    "dark_mode": s("M19.900 14.400A8.200 8.200 0 1 1 9.600 4.100A6.600 6.600 0 0 0 19.900 14.400Z", 0.5),
    "delete": s("M4.500 6.700H19.500") | s("M9 6.500V3.600H15V6.500", 1.8) | s("M6 6.900 6.900 20.400H17.100L18 6.900", 2.8) | s("M10.300 11V16M13.700 11V16"),
    "document_scanner": FRAME | s("M8.900 10.100H15.100M8.900 13.900H12.300"),
    "edit": s("M4.100 19.900 5 15.600 16.500 4.100 19.900 7.500 8.400 19Z", 1.4) | s("M13.600 7 17 10.400"),
    "file_open": PAGE | s("M13.300 3.800V8.700H18.200", 1.4),
    "fit_screen": FRAME | box(8.4, 9.3, 7.2, 5.4, 1.5),
    "flip": s("M12 4V5.500M12 11.250V12.750M12 18.500V20") | s("M8.500 6.800V17H3.900Z", 1.1) | f("M14.600 4.800V17.900H21.300Z", 1.6),
    "flip_to_back": box(3.8, 3.8, 11, 11) | (block(9.2, 9.2, 11.8, 11.8, 3.6) - f(rect(2.200, 2.200, 14.2, 14.2), 4.4)),
    "flip_to_front": block(3, 3, 11.8, 11.8, 3.6) | s("M17.900 9.200H20.200V20.200H9.200V17.900", 2.8),
    "folder_open": s("M3.500 4.600H9.600L12 7.300H20.500V19.400H3.500Z", 2.6),
    "format_align_center": s("M4.500 5.800H19.500M7.800 10H16.200M4.500 14.200H19.500M7.800 18.400H16.200"),
    "format_align_left": s("M4.500 5.800H19.500M4.500 10H13M4.500 14.200H19.500M4.500 18.400H13"),
    "format_align_right": s("M4.500 5.800H19.500M11 10H19.500M4.500 14.200H19.500M11 18.400H19.500"),
    "format_bold": glyph("B", 14.4, font="SemiBold"),
    "format_italic": s("M10.700 5.300H16.400M7.600 18.700H13.300M13.700 5.300 10.300 18.700"),
    "gesture": s("M4 8C6.500 4 10 4 10 8S5 14 5 17.500S10 21 12.500 16S17 9 19 9S20.500 14 17.500 17.500"),
    "grid_view": s("M12 3.700 20.600 8.200 12 12.700 3.400 8.200Z", 1.1) | s("M4 12.200 12 16.400 20 12.200M4 16.100 12 20.300 20 16.100", 1.1),
    "hide_text": s("M4.600 8V5H15.400V8M10 5V11.300M4.600 15.200H19.400M4.600 19.200H13.500"),
    "highlight": block(3.2, 7.9, 17.6, 8.2) | s("M5 4.300H19M5 19.700H13.400"),
    "horizontal_rule": s("M4.500 12H19.500"),
    "image": box(3.5, 4.3, 17, 15.4, 3.4) | dot(8.3, 9, 1.6) | s("M4 17 9.200 12.100 12.600 15.300 15.200 12.900 20 17.100", 1.2),
    "ink_eraser": ERASER,
    "ink_highlighter": s("M9.300 11.200 16.800 3.700 20.700 7.600 13.200 15.100Z", 1.6) | s("M9.300 11.200 7.300 17.100 13.200 15.100", 1) | s("M4.300 20.300H15.700"),
    "keyboard": box(3, 5.8, 18, 12.4) | dot(7.4, 10.1, 1.25) | dot(12, 10.1, 1.25) | dot(16.6, 10.1, 1.25) | s("M9.200 14.200H14.800"),
    "keyboard_arrow_down": s("M6.700 9.300 12 14.600 17.300 9.300"),
    "lens_blur": s("M12 3.900C15.300 7.500 18.200 10.500 18.200 14.200A6.200 6.200 0 0 1 5.800 14.200C5.800 10.500 8.700 7.500 12 3.900Z") | s("M9.200 14.400A2.800 2.800 0 0 0 11.800 17"),
    "light_mode": ring(12, 12, 3.7) | s("M12 4V4.700M12 19.300V20M4 12H4.700M19.300 12H20M6.300 6.300 6.800 6.800M17.200 17.200 17.700 17.700M17.700 6.300 17.200 6.800M6.800 17.200 6.300 17.700"),
    "mic": (LineString([(12, 6.7), (12, 11.5)]).buffer(3.3 + W / 2, 24) - LineString([(12, 6.7), (12, 11.5)]).buffer(3.3 - W / 2, 24)) | s("M5.200 12A6.800 6.800 0 0 0 18.800 12M12 18.900V20.200"),
    "mood": DISC | dot(9.1, 10.1, 1.4) | dot(14.9, 10.1, 1.4) | s("M9 14.700A4 4 0 0 0 15 14.700"),
    "more_horiz": dot(5.6, 12, 1.65) | dot(12, 12, 1.65) | dot(18.4, 12, 1.65),
    "north_east": s("M6 18 18 6M9 6H18V15"),
    "note_add": PAGE | s("M12 11.400V16.600M9.400 14H14.600"),
    "open_in_full": s("M5.600 18.400 18.400 5.600M12.200 5.600H18.400V11.800M11.800 18.400H5.600V12.200"),
    "pause": s("M8.300 5.700V18.300M15.700 5.700V18.300"),
    "play": s("M7 4.200V19.800L19.700 12Z", 1.6),
    "print": s("M7.300 8.200V3.800H16.700V8.200", 1.8) | s("M7.300 16.900H3.500V8.200H20.500V16.900H16.700", 2.8) | box(7.3, 13.2, 9.4, 7.1, 1.7),
    "push_pin": s("M8.500 3.900H15.500M12 15V20.300") | s("M9.600 3.900V9.400L5.700 14.900H18.300L14.400 9.400V3.900", 1.3),
    "radio_button_checked": DISC | dot(12, 12, 4.1),
    "rectangle": box(3.5, 6.5, 17, 11),
    "rectangle_fill1": block(3.05, 3.85, 17.9, 16.3),
    "redo": mirror(BACK),
    "remove": FRAME | s("M9.600 9.600 14.400 14.400M14.400 9.600 9.600 14.400"),
    "restart_alt": TURN | dot(12, 12, 1.7),
    "rotate_left": TURN,
    "rotate_right": mirror(TURN),
    "rounded_corner": box(4, 4.8, 16, 14.4, 5.4),
    "ruler_h": s("M4 7.500V16.500M20 7.500V16.500M4 12H20"),
    "ruler_v": s("M7.500 4H16.500M7.500 20H16.500M12 4V20"),
    "save": s("M12 4V14.700") | s("M7.300 10.300 12 15 16.700 10.300") | s("M4 16.200V20H20V16.200", 3),
    "screenshot_monitor": box(3.5, 4, 17, 12.4) | s("M9 20H15M12 16.600V20"),
    "search": LENS,
    "select_all": FRAME | s("M11.800 4H12.200M11.800 20H12.200M4 11.800V12.200M20 11.800V12.200"),
    "select_window": box(3.5, 4.3, 17, 15.4, 3.4) | s("M3.800 9.300H20.200"),
    "star": s("M12 3.300 14.700 8.900 20.800 9.700 16.300 13.900 17.400 20 12 17.100 6.600 20 7.700 13.900 3.200 9.700 9.300 8.900Z", 0.9),
    "stop": block(5.3, 5.3, 13.4, 13.4, 3.4),
    "swap_calls": s("M6.800 18.600C6.800 11.500 11.500 6.800 18.600 6.800M15.400 3.400 18.800 6.800 15.400 10.200M3.400 15.400 6.800 18.800 10.200 15.400"),
    "swap_vert": s("M12 4.500V19.500M7.800 8.300 12 4.100 16.200 8.300M7.800 15.700 12 19.900 16.200 15.700"),
    "text_fields": glyph("T", 14.4),
    "trending_up": s("M4.900 19.100C4.900 12 9.500 7.500 18.600 7.500M14.600 3.300 18.800 7.500 14.600 11.700"),
    "tune": s("M4.500 7.800H11.700M17.500 7.800H19.500M4.500 16.200H6.500M12.300 16.200H19.500") | ring(14.6, 7.8, 2.6) | ring(9.4, 16.2, 2.6),
    "undo": BACK,
    "videocam": box(3.3, 6.4, 12.0, 11.2, 2.8) | s("M15.4 10.3 20.5 7.4V16.6L15.4 13.7", 1.2),
    "volume_up": s("M3.500 9.100H7L12.200 4.300V19.700L7 14.900H3.500Z", 1.1) | s("M15.800 9.300A4 4 0 0 1 15.800 14.700M18.500 6.600A7.900 7.900 0 0 1 18.500 17.400"),
    "wallpaper": box(3.5, 4.3, 17, 15.4, 3.4) | block(7.3, 8.1, 9.4, 7.8, 1.8),
    "zoom_in": LENS | s("M10.400 8.300V12.500M8.300 10.400H12.500"),
}


def num(v):
    return re.sub(r"\.?0+$", "", f"{v:.2f}")


def write(name, g):
    g = g.simplify(0.012)
    rings = [r for p in getattr(g, "geoms", [g]) for r in [p.exterior, *p.interiors]]
    d = "".join("M" + " ".join(f"{num(x)} {num(y)}" for x, y in r.coords[:-1]) + "Z" for r in rings)
    (ROOT / "icons" / f"{name}_24px.svg").write_text(f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="#000"><path fill-rule="evenodd" d="{d}"/></svg>\n', newline="\n")


for name, g in ICONS.items():
    write(name, g)
old = {p.name[:-9] for p in (ROOT / "icons").glob("*.svg")} - ICONS.keys()
print(len(ICONS), "icons", "not drawn:", old)
