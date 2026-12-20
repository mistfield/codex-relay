"""Build CodexHUDMotion.ttf with fonttools. The original clock stays in v4."""

from math import cos, radians, sin, tau
from pathlib import Path

from fontTools.fontBuilder import FontBuilder
from fontTools.pens.ttGlyphPen import TTGlyphPen
from fontTools.ttLib import TTFont

ROOT = Path(__file__).parent
FAMILY = "CodexHUDMotion"
FRAMES = 36


def rotate(x, y, angle):
    return x * cos(angle) - y * sin(angle), x * sin(angle) + y * cos(angle)


def pulse(phase):
    """Smooth, staggered peaks, with matching position and velocity at the seam."""
    return (0.5 + 0.5 * cos(phase)) ** 2


def sparkle(pen, x, y, radius, tilt):
    def at(dx, dy):
        u, v = rotate(radius * dx, radius * dy, tilt)
        return round(x + u), round(y + v)

    pen.moveTo(at(0, 1))
    for dx, dy in [(1, 0), (0, -1), (-1, 0), (0, 1)]:
        pen.qCurveTo(at(0.16 * (dx - dy), 0.16 * (dy + dx)), at(dx, dy))
    pen.closePath()


def moon(crescent, phase):
    pen = TTGlyphPen(None)
    angle = radians(8) * sin(phase)

    def place(x, y):
        u, v = rotate(x - 445, y - 340, angle)
        return round(445 + u + 16 * sin(phase)), round(340 + v + 38 * sin(phase - 0.6))

    pen.moveTo(place(*crescent[0]))
    for point in crescent[1:]:
        pen.lineTo(place(*point))
    pen.closePath()
    for x, y, base, amplitude, offset in [
        (649, 520, 65, 82, 0.1),
        (477, 754, 22, 75, 2.2),
        (854, 352, 22, 80, 4.3),
    ]:
        t = phase - offset
        sparkle(pen, *place(x, y), base + amplitude * pulse(t), 0.24 * sin(t))
    return pen.glyph()


def star(phase):
    pen = TTGlyphPen(None)
    sparkle(pen, 421, 334, 205 + 117 * pulse(phase), 0.23 * sin(phase))
    sparkle(pen, 713, 625, 16 + 84 * pulse(phase - 2.5), -0.3 * sin(phase))
    return pen.glyph()


def build():
    with TTFont(ROOT / "CodexHUDv4.ttf") as original:
        glyph = original["glyf"][original.getBestCmap()[0xE90C]]
        crescent = glyph.coordinates[: glyph.endPtsOfContours[0] + 1]

    glyphs = {".notdef": TTGlyphPen(None).glyph(), "space": TTGlyphPen(None).glyph()}
    mapping = {32: "space"}
    for n in range(FRAMES):
        phase = tau * n / FRAMES
        for base, name, shape in [
            (0xEA40, "moon", moon(crescent, phase)),
            (0xEA64, "star", star(phase)),
        ]:
            key = f"{name}{n:02}"
            glyphs[key] = shape
            mapping[base + n] = key
    # Older shells still request the 12 v4 moon positions after Rio reloads.
    for i in range(12):
        mapping[0xE900 + i] = mapping[0xEA40 + 3 * i]
    mapping[0xE90C] = mapping[0xEA40]

    font = FontBuilder(1000, isTTF=True)
    font.setupGlyphOrder(list(glyphs))
    font.setupCharacterMap(mapping)
    font.setupGlyf(glyphs)
    font.setupHorizontalMetrics(
        {k: (1000, getattr(g, "xMin", 0)) for k, g in glyphs.items()}
    )
    font.setupHorizontalHeader(ascent=1020, descent=-300)
    font.setupNameTable({
        "familyName": FAMILY,
        "styleName": "Regular",
        "uniqueFontIdentifier": FAMILY + "-Regular",
        "fullName": FAMILY + " Regular",
        "psName": FAMILY + "-Regular",
        "version": "Version 1.0",
    })
    font.setupOS2(sTypoAscender=1020, sTypoDescender=-300, usWinAscent=1020, usWinDescent=300)
    font.setupPost(isFixedPitch=1)
    font.font["head"].created = font.font["head"].modified = 3_800_000_000
    font.font.recalcTimestamp = False
    font.save(ROOT / (FAMILY + ".ttf"))


if __name__ == "__main__":
    build()
