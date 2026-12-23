"""Make the emoji font of the app (crates/app/assets/fonts) from Twemoji.

    npm pack twemoji-colr-font@15.0.3 && tar xzf twemoji-colr-font-15.0.3.tgz
    pip install fonttools brotli
    python scripts/emoji-font.py package/twemoji.woff2 crates/app/assets/fonts/HearthEmoji.ttf

GPUI only takes a font as a fallback if it has an "m", which it measures: this
one gets an empty one, and a name of its own.
"""

import sys

from fontTools.ttLib import TTFont

source, target = sys.argv[1:]
font = TTFont(source)
font.flavor = None
font["post"].formatType = 3.0  # without the names of the glyphs
space = font.getBestCmap()[ord("0")]
for table in font["cmap"].tables:
    if table.isUnicode():
        table.cmap[ord("m")] = space
for record in font["name"].names:
    if record.nameID in (1, 3, 4, 16):
        record.string = "Hearth Emoji"
    elif record.nameID == 6:
        record.string = "HearthEmoji"
font.save(target)
