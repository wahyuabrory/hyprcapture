"""Draw the icons in assets/icons with the shapes of the Allo typeface.

Allo Medium has soft square line ends, crisp inside corners and a stem of 0.1065 em.
Each icon below is a set of centre lines. They become outlines with the same ends, corners and weight.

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
W = 1.9  # Line width on the 24 grid. At 19 px it equals the stem of 14 px Allo Medium.
SOFT = 0.35 * W  # The end of a stem in Allo: a radius of 76 on a width of 218.
BOX = 1.0  # Corner of a box, on the centre line: round outside, crisp inside.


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


def soft(g, r=SOFT):
    """Round the outside corners only."""
    return g.buffer(-r, join_style="mitre", mitre_limit=8).buffer(r, quad_segs=12)


def s(d):
    """A stroke. Closed lines have no ends."""
    out = []
    for p in lines(d):
        ring = len(p) > 3 and math.dist(p[0], p[-1]) < 1e-6
        if ring:
            p = Polygon(p).exterior
            g = p.buffer(W / 2, join_style="mitre", mitre_limit=4)
        else:
            g = LineString(p).buffer(W / 2, cap_style="square", join_style="mitre", mitre_limit=4)
        out.append(soft(g))
    return unary_union(out)


def f(d, r=SOFT):
    """A filled shape."""
    return soft(unary_union([Polygon(p).buffer(0) for p in lines(d)]), r)


def rr(x, y, w, h, r=BOX):
    return f"M{x + r} {y}H{x + w - r}A{r} {r} 0 0 1 {x + w} {y + r}V{y + h - r}A{r} {r} 0 0 1 {x + w - r} {y + h}H{x + r}A{r} {r} 0 0 1 {x} {y + h - r}V{y + r}A{r} {r} 0 0 1 {x + r} {y}Z"


def box(x, y, w, h, r=BOX):
    return s(rr(x, y, w, h, r))


def block(x, y, w, h, r=BOX + W / 2):
    return f(rr(x, y, w, h, r), 0.01)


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


FRAME = s("M4 8.6V5A1 1 0 0 1 5 4H8.6M15.4 4H19A1 1 0 0 1 20 5V8.600M20 15.4V19A1 1 0 0 1 19 20H15.4M8.6 20H5A1 1 0 0 1 4 19V15.4")
PAGE = s("M13.5 3.6H6.500A1 1 0 0 0 5.5 4.6V19.4A1 1 0 0 0 6.500 20.4H17.500A1 1 0 0 0 18.5 19.4V8.6Z")
LENS = ring(10.4, 10.4, 6.4) | s("M15.2 15.2 19.8 19.8")
TURN = s("M5.2 8.900A7.500 7.500 0 1 1 4.6 13.4M4.6 4.6V9.2H9.2")
BACK = s("M8.4 4.300 4.3 8.400 8.4 12.5M4.600 8.400H14.3A5.300 5.300 0 0 1 14.3 19H9")
ERASER = s("M9.300 19.500 3.7 13.9A.6.6 0 0 1 3.7 13L13.1 3.600A.6.6 0 0 1 14 3.600L20.2 9.800A.6.6 0 0 1 20.2 10.7L11.4 19.500M8.500 8.300 15.7 15.5M9.300 19.500H20")
DISC = ring(12, 12, 8.2)

ICONS = {
    "add": s("M12 5.2V18.800M5.200 12H18.800"),
    "add_capture": FRAME | s("M12 9.4V14.600M9.4 12H14.6"),
    "ads_click": s("M10.200 10.200 19.6 13.9 15.3 15.3 13.900 19.600Z") | s("M9.3 3.900V5.600M3.900 9.300H5.6M5.500 5.500 6.700 6.700M13.1 5.500 11.900 6.700M5.500 13.1 6.700 11.900"),
    "arrow_selector_tool": s("M4.900 4.900 19.2 10.4 12.4 12.4 10.4 19.200Z"),
    "aspect_ratio": box(3.5, 5, 17, 14) | s("M7.5 11.300V9H9.8M16.500 12.700V15H14.2"),
    "auto_fix_high": ring(12, 8.6, 4.8) | ring(8.6, 14.9, 4.8) | ring(15.4, 14.9, 4.8),
    "blur_on": unary_union([block(x, y, 5, 5, SOFT) for x, y in [(3.6, 3.6), (15.4, 3.6), (9.5, 9.5), (3.6, 15.4), (15.4, 15.4)]]),
    "center_focus_strong": FRAME | dot(12, 12, 3.6),
    "chat_bubble": s("M4.700 4.500H19.300A1 1 0 0 1 20.300 5.500V15.500A1 1 0 0 1 19.300 16.500H12.300L7.700 20.300V16.500H4.700A1 1 0 0 1 3.700 15.500V5.500A1 1 0 0 1 4.700 4.500Z"),
    "check": s("M5.200 12.800 9.700 17.300 18.900 7.100"),
    "circle": DISC,
    "circle_fill1": dot(12, 12, 9.15),
    "clone": s("M4 6.500V5A1 1 0 0 1 5 4H6.500M10.500 4H12A1 1 0 0 1 13 5V6.500M6.500 13H5A1 1 0 0 1 4 12V10.500") | block(10, 10, 11, 11),
    "close": s("M6.300 6.300 17.7 17.7M17.700 6.300 6.300 17.700"),
    "content_copy": box(9, 9, 11.2, 11.2) | s("M15 9V4.800A1 1 0 0 0 14 3.800H4.800A1 1 0 0 0 3.800 4.800V14A1 1 0 0 0 4.800 15H9"),
    "content_cut": ring(6.6, 6.8, 2.7) | ring(6.6, 17.2, 2.7) | s("M9 8.700 19.400 17.100M9 15.300 19.400 6.900"),
    "content_paste": s("M8.600 5.200H6A1 1 0 0 0 5 6.200V19.400A1 1 0 0 0 6 20.400H18A1 1 0 0 0 19 19.400V6.200A1 1 0 0 0 18 5.200H15.400") | box(8.8, 3.6, 6.4, 3.6, 0.4),
    "counter_1": DISC | glyph("1", 8.4),
    "crop": s("M7.200 3.900V15.800A1 1 0 0 0 8.200 16.800H20.100M3.900 7.200H15.800A1 1 0 0 1 16.800 8.200V20.100"),
    "crop_square": box(4, 4.8, 16, 14.4, 0.02),
    "dark_mode": s("M19.900 14.400A8.200 8.200 0 1 1 9.600 4.100A6.600 6.600 0 0 0 19.900 14.400Z"),
    "delete": s("M4.900 6.700H19.100M9 6.500V4.600A1 1 0 0 1 10 3.600H14A1 1 0 0 1 15 4.600V6.500M6.200 7 7 19.500A1 1 0 0 0 8 20.400H16A1 1 0 0 0 17 19.500L17.800 7"),
    "document_scanner": FRAME | s("M8.900 10.100H15.100M8.900 13.900H12.300"),
    "edit": s("M4.200 19.800 5.100 15.500 16.500 4.100 19.900 7.500 8.500 18.900ZM13.400 7.200 16.800 10.600"),
    "file_open": PAGE | s("M13.300 4V8.700H18"),
    "fit_screen": FRAME | box(8.6, 9.5, 6.8, 5, 0.3),
    "flip": s("M12 4.500V5.600M12 11.450V12.550M12 18.400V19.500") | s("M8.300 7.300V16.700H4.200Z") | f("M14.750 4.700V17.650H21.200Z"),
    "flip_to_back": box(4, 4, 10.8, 10.8) | f("M17.400 9H19A2 2 0 0 1 21 11V19A2 2 0 0 1 19 21H11A2 2 0 0 1 9 19V17.400H15.4A2 2 0 0 0 17.400 15.4Z", 0.3),
    "flip_to_front": block(3.2, 3.2, 11.6, 11.6) | s("M18 9.200H19A1 1 0 0 1 20 10.200V19A1 1 0 0 1 19 20H10.200A1 1 0 0 1 9.200 19V18"),
    "folder_open": s("M4.500 4.800H9.500L12 7.500H19.500A1 1 0 0 1 20.500 8.500V18.200A1 1 0 0 1 19.500 19.200H4.500A1 1 0 0 1 3.500 18.200V5.800A1 1 0 0 1 4.500 4.800Z"),
    "format_align_center": s("M4.500 5.800H19.500M7.800 10H16.200M4.500 14.200H19.500M7.800 18.400H16.200"),
    "format_align_left": s("M4.500 5.800H19.500M4.500 10H13M4.500 14.200H19.500M4.500 18.400H13"),
    "format_align_right": s("M4.500 5.800H19.500M11 10H19.500M4.500 14.200H19.500M11 18.400H19.500"),
    "format_bold": glyph("B", 14.4, font="SemiBold"),
    "format_italic": s("M10.700 5.300H16.400M7.600 18.700H13.300M13.700 5.300 10.300 18.700"),
    "gesture": s("M4 8C6.500 4 10 4 10 8S5 14 5 17.500S10 21 12.500 16S17 9 19 9S20.500 14 17.500 17.500"),
    "grid_view": s("M12 4 20.200 8.300 12 12.600 3.800 8.300ZM4.300 12.300 12 16.300 19.700 12.300M4.300 16.100 12 20.100 19.700 16.100"),
    "hide_text": s("M4.600 8V5H15.400V8M10 5V11.300M4.600 15.200H19.400M4.600 19.200H13.500"),
    "highlight": block(3.2, 7.9, 17.6, 8.2) | s("M5 4.300H19M5 19.700H13.400"),
    "horizontal_rule": s("M4.500 12H19.500"),
    "image": box(3.5, 4.5, 17, 15) | dot(8.3, 9.1, 1.6) | s("M4 17 9.200 12.300 12.500 15.300 15.200 12.900 20 17.200"),
    "ink_eraser": ERASER,
    "ink_highlighter": s("M9.300 11.300 16.500 4.100 20.300 7.900 13.100 15.100ZM9.300 11.300 7.300 16.900 13.100 15.100M4.500 20.200H15.500"),
    "keyboard": box(3, 5.8, 18, 12.4) | dot(7.4, 10.1, 1.25) | dot(12, 10.1, 1.25) | dot(16.6, 10.1, 1.25) | s("M9.200 14.200H14.800"),
    "keyboard_arrow_down": s("M6.700 9.300 12 14.600 17.300 9.300"),
    "lens_blur": s("M12 3.900C15.300 7.500 18.200 10.500 18.200 14.200A6.200 6.200 0 0 1 5.800 14.200C5.800 10.500 8.700 7.500 12 3.900Z") | s("M9.200 14.400A2.800 2.800 0 0 0 11.800 17"),
    "light_mode": ring(12, 12, 3.7) | s("M12 4V4.700M12 19.300V20M4 12H4.700M19.300 12H20M6.300 6.300 6.800 6.800M17.200 17.200 17.700 17.700M17.700 6.300 17.200 6.800M6.800 17.200 6.300 17.700"),
    "mic": box(8.8, 3.6, 6.4, 11, 3.19) | s("M5.200 12A6.800 6.800 0 0 0 18.800 12M12 18.900V20.200"),
    "mood": DISC | dot(9.1, 10.1, 1.4) | dot(14.9, 10.1, 1.4) | s("M9 14.700A4 4 0 0 0 15 14.700"),
    "more_horiz": dot(5.6, 12, 1.65) | dot(12, 12, 1.65) | dot(18.4, 12, 1.65),
    "north_east": s("M6 18 18 6M9 6H18V15"),
    "note_add": PAGE | s("M12 11.400V16.600M9.400 14H14.600"),
    "open_in_full": s("M5.600 18.400 18.400 5.600M12.200 5.600H18.400V11.800M11.800 18.400H5.600V12.200"),
    "palette": DISC | dot(8.4, 10.6, 1.4) | dot(12, 8.3, 1.4) | dot(15.6, 10.6, 1.4),
    "pause": s("M8.300 5.700V18.300M15.700 5.700V18.300"),
    "play": s("M7.400 5V19L18.700 12Z"),
    "print": s("M7.300 8.300V4H16.700V8.300M7.300 16.900H4.500A1 1 0 0 1 3.500 15.900V9.300A1 1 0 0 1 4.500 8.300H19.500A1 1 0 0 1 20.500 9.300V15.900A1 1 0 0 1 19.500 16.900H16.700") | box(7.3, 13.2, 9.4, 7, 0.3),
    "push_pin": s("M8.800 4.200H15.200M9.700 4.200V9.500L6.500 13.200V14.700H17.500V13.200L14.300 9.500V4.200M12 14.900V19.800"),
    "radio_button_checked": DISC | dot(12, 12, 4.1),
    "rectangle": box(3.5, 6.5, 17, 11),
    "rectangle_fill1": block(3.05, 3.85, 17.9, 16.3),
    "redo": mirror(BACK),
    "remove": FRAME | s("M9.600 9.600 14.400 14.400M14.400 9.600 9.600 14.400"),
    "restart_alt": TURN | dot(12, 12, 1.7),
    "rotate_left": TURN,
    "rotate_right": mirror(TURN),
    "rounded_corner": box(4, 4.8, 16, 14.4, 5.2),
    "ruler_h": s("M4 7.500V16.500M20 7.500V16.500M4 12H20"),
    "ruler_v": s("M7.500 4H16.500M7.500 20H16.500M12 4V20"),
    "save": s("M12 4.500V14.500M7.200 10.200 12 15 16.800 10.200M4 16.500V19A1 1 0 0 0 5 20H19A1 1 0 0 0 20 19V16.500"),
    "screenshot_monitor": box(3.5, 4, 17, 12.4) | s("M9 20H15M12 16.600V20"),
    "search": LENS,
    "select_all": FRAME | s("M11.800 4H12.200M11.800 20H12.200M4 11.800V12.200M20 11.800V12.200"),
    "select_window": box(3.5, 4.5, 17, 15) | s("M4 9.300H20"),
    "star": s("M12 4 14.500 9.200 20.200 9.900 16 13.900 17.100 19.500 12 16.800 6.900 19.500 8 13.900 3.800 9.900 9.500 9.200Z"),
    "stop": block(5.5, 5.5, 13, 13),
    "swap_calls": s("M6.800 18.600C6.800 11.500 11.500 6.800 18.600 6.800M15.400 3.400 18.800 6.800 15.400 10.200M3.400 15.400 6.800 18.800 10.200 15.400"),
    "swap_vert": s("M12 4.500V19.500M7.800 8.300 12 4.100 16.200 8.300M7.800 15.700 12 19.900 16.200 15.700"),
    "text_fields": glyph("T", 14.4),
    "trending_up": s("M4.900 19.100C4.900 12 9.500 7.500 18.600 7.500M14.600 3.300 18.800 7.500 14.600 11.700"),
    "tune": s("M4.500 7.800H11.700M17.500 7.800H19.500M4.500 16.200H6.500M12.300 16.200H19.500") | ring(14.6, 7.8, 2.6) | ring(9.4, 16.2, 2.6),
    "undo": BACK,
    "volume_up": s("M3.800 9.200H7.200L12.100 4.900V19.100L7.200 14.800H3.800Z") | s("M15.900 9.400A4 4 0 0 1 15.900 14.600M18.500 6.800A7.800 7.800 0 0 1 18.500 17.200"),
    "wallpaper": box(3.5, 4.5, 17, 15) | block(7.5, 8.5, 9, 7, SOFT),
    "zoom_in": LENS | s("M10.400 8.300V12.500M8.300 10.400H12.500"),
}


def num(v):
    return re.sub(r"\.?0+$", "", f"{v:.2f}")


def write(name, g):
    g = g.simplify(0.015)
    rings = [r for p in getattr(g, "geoms", [g]) for r in [p.exterior, *p.interiors]]
    d = "".join("M" + " ".join(f"{num(x)} {num(y)}" for x, y in r.coords[:-1]) + "Z" for r in rings)
    (ROOT / "icons" / f"{name}_24px.svg").write_text(f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="#000"><path fill-rule="evenodd" d="{d}"/></svg>\n', newline="\n")


for name, g in ICONS.items():
    write(name, g)
old = {p.name[:-9] for p in (ROOT / "icons").glob("*.svg")} - ICONS.keys()
print(len(ICONS), "icons", "not drawn:", old)
