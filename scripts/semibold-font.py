"""Make the semibold font of the interface (crates/app/assets/fonts) from Inter.

    pip install fonttools
    python scripts/semibold-font.py crates/app/assets/fonts/InterVariable.ttf \
        crates/app/assets/fonts/InterSemiBold.ttf

GPUI draws a variable font at its default weight only: what stands out needs a
font of its own, in the same family.
"""

import sys

from fontTools.ttLib import TTFont
from fontTools.varLib import instancer

source, target = sys.argv[1:]
font = instancer.instantiateVariableFont(TTFont(source), {"opsz": 14, "wght": 600})
font["OS/2"].usWeightClass = 600
for record in font["name"].names:
    if record.nameID == 2:
        record.string = "SemiBold"
    elif record.nameID == 4:
        record.string = "Inter Variable SemiBold"
    elif record.nameID == 6:
        record.string = "InterVariable-SemiBold"
font.save(target)
