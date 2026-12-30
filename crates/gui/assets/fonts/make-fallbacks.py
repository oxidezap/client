"""Regenerate the two small fallback faces with fonttools 4.69.1."""

from pathlib import Path

from fontTools.fontBuilder import FontBuilder
from fontTools.pens.ttGlyphPen import TTGlyphPen
from fontTools.ttLib import TTFont
from fontTools.varLib.instancer import instantiateVariableFont

ROOT = Path(__file__).parent


def static_text():
    source = TTFont(ROOT / "open-sans/OpenSans.ttf", recalcTimestamp=False)
    defaults = {axis.axisTag: axis.defaultValue for axis in source["fvar"].axes}
    face = instantiateVariableFont(source, defaults)
    assert source.getBestCmap() == face.getBestCmap()
    for record in face["name"].names:
        if record.nameID in (1, 3, 4, 6, 16):
            name = "OxideZapFallback-Regular" if record.nameID == 6 else "OxideZap Fallback"
            record.string = name.encode(record.getEncoding())
    face.save(ROOT / "open-sans/OxideZapFallback.ttf")


def emoji_anchor():
    # GPUI measures the width of 'm' before accepting a primary face.
    # Leave digits and symbols unmapped so fallback sees the whole emoji.
    font = FontBuilder(1000, isTTF=True)
    names = [".notdef", "m"]
    font.setupGlyphOrder(names)
    font.setupCharacterMap({109: "m"})
    font.setupGlyf({name: TTGlyphPen(None).glyph() for name in names})
    font.setupHorizontalMetrics({name: (1000, 0) for name in names})
    font.setupHorizontalHeader(ascent=800, descent=-200)
    font.setupNameTable({
        "familyName": "OxideZap Emoji Anchor",
        "styleName": "Regular",
        "psName": "OxideZapEmojiAnchor",
        "fullName": "OxideZap Emoji Anchor",
    })
    font.setupOS2(sTypoAscender=800, sTypoDescender=-200, usWinAscent=800, usWinDescent=200)
    font.setupPost()
    font.setupMaxp()
    font.font["head"].created = font.font["head"].modified = 3600000000
    font.font.recalcTimestamp = False
    font.save(ROOT / "noto-color-emoji/OxideZapEmojiAnchor.ttf")


if __name__ == "__main__":
    static_text()
    emoji_anchor()
