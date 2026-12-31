"""Make the italic font of the interface (crates/app/assets/fonts) from Inter.

    pip install fonttools
    python scripts/italic-font.py crates/app/assets/fonts/InterVariable.ttf \
        crates/app/assets/fonts/InterItalic.ttf

The letters of Inter Italic are those of Inter, slanted by 9.4 degrees. GPUI
slants none by itself on Linux: what is said in italics needs a font.
"""

import math
import sys

from fontTools.pens.recordingPen import DecomposingRecordingPen
from fontTools.pens.transformPen import TransformPen
from fontTools.pens.ttGlyphPen import TTGlyphPen
from fontTools.ttLib import TTFont
from fontTools.varLib import instancer

ANGLE = 9.4

source, target = sys.argv[1:]
font = instancer.instantiateVariableFont(TTFont(source), {"opsz": 14, "wght": 400})
slant = (1, 0, math.tan(math.radians(ANGLE)), 1, 0, 0)
glyphs, glyf = font.getGlyphSet(), font["glyf"]
drawn = {}
for name in font.getGlyphOrder():
    glyph = glyf[name]
    if glyph.isComposite() and not any(hasattr(c, "transform") for c in glyph.components):
        # those it is made of are slanted: it only has to place them
        for part in glyph.components:
            part.x += round(slant[2] * part.y)
        continue
    # one that turns others around would turn their slant too
    parts = DecomposingRecordingPen(glyphs)
    glyphs[name].draw(parts)
    pen = TTGlyphPen(None)
    parts.replay(TransformPen(pen, slant))
    drawn[name] = pen.glyph()
for name, glyph in drawn.items():
    glyf[name] = glyph
for name in font.getGlyphOrder():
    glyph = glyf[name]
    glyph.recalcBounds(glyf)
    width, _ = font["hmtx"][name]
    font["hmtx"][name] = (width, getattr(glyph, "xMin", 0))
# hints are for upright letters
for table in ("fpgm", "prep", "cvt ", "gasp", "HVAR", "STAT", "MVAR"):
    if table in font:
        del font[table]
font["post"].italicAngle = -ANGLE
font["OS/2"].fsSelection = font["OS/2"].fsSelection & ~0x40 | 0x01
font["head"].macStyle |= 0x02
font["name"].names = [r for r in font["name"].names if r.nameID not in (16, 17, 25)]
for record in font["name"].names:
    if record.nameID == 2:
        record.string = "Italic"
    elif record.nameID == 4:
        record.string = "Inter Variable Italic"
    elif record.nameID == 6:
        record.string = "InterVariable-Italic"
font.save(target)
