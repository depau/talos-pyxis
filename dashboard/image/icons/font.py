#!/usr/bin/env python3
"""Build "Pyxis Icons", a TrueType font of the SVG icons here, for text-only places (waybar's workspace buttons).

    font.py <out.ttf>

Each icon is filled paths (SVG, y down), scaled from its viewBox to the 1000-unit em; cut-outs run the other way
round, so the nonzero fill rule makes them holes. Codepoints are in the private use area, listed below.
"""
import re
import sys
from pathlib import Path

from fontTools.fontBuilder import FontBuilder
from fontTools.pens.cu2quPen import Cu2QuPen
from fontTools.pens.transformPen import TransformPen
from fontTools.pens.ttGlyphPen import TTGlyphPen
from fontTools.svgLib.path import parse_path

GLYPHS = {"home": 0xE000, "aang": 0xE001, "zuko": 0xE002}
ASCENT, DESCENT = 880, 120  # the 1000-unit box sits on the baseline like a capital with a slight descent

here = Path(__file__).parent
fb = FontBuilder(1000, isTTF=True)
fb.setupGlyphOrder([".notdef", *GLYPHS])
fb.setupCharacterMap({cp: name for name, cp in GLYPHS.items()})
glyphs = {".notdef": TTGlyphPen(None).glyph()}
for name in GLYPHS:
    svg = (here / f"{name}.svg").read_text()
    x0, y0, w, h = map(float, re.search(r'viewBox="([^"]+)"', svg).group(1).split())
    pen = TTGlyphPen(None)
    # viewBox to em, y flipped (SVG is y-down), cubic curves to TrueType's quadratic ones; flipping reverses
    # the contours' direction, so reverse them back to TrueType's clockwise outlines
    k = 1000 / max(w, h)
    flip = TransformPen(pen, (k, 0, 0, -k, -x0 * k, ASCENT + y0 * k))
    for d in re.findall(r' d="([^"]+)"', svg):
        parse_path(d, Cu2QuPen(flip, max_err=1, reverse_direction=True))
    glyphs[name] = pen.glyph()
fb.setupGlyf(glyphs)
glyf = fb.font["glyf"]
fb.setupHorizontalMetrics({n: (1000 if n in GLYPHS else 500, getattr(glyf[n], "xMin", 0)) for n in glyphs})
fb.setupHorizontalHeader(ascent=ASCENT, descent=-DESCENT)
fb.setupNameTable({"familyName": "Pyxis Icons", "styleName": "Regular"})
fb.setupOS2(sTypoAscender=ASCENT, sTypoDescender=-DESCENT, usWinAscent=ASCENT, usWinDescent=DESCENT)
fb.setupPost()
fb.save(sys.argv[1])
