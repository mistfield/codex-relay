"""Build CodexHUDMotion.ttf with fonttools. The classic icons stay in v4."""

from math import cos, pi, radians, sin, sqrt, tau
from pathlib import Path

from fontTools.fontBuilder import FontBuilder
from fontTools.pens.ttGlyphPen import TTGlyphPen
from fontTools.ttLib import TTFont

ROOT = Path(__file__).parent
FAMILY = "CodexHUDMotion"
FRAMES = 36
POUR_FRAMES = 16
TURN_FRAMES = 32
GLASS_FRAMES = POUR_FRAMES + TURN_FRAMES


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


def hourglass(n):
    pen = TTGlyphPen(None)
    # The last step of the eased half-turn lands on the first pouring pose.
    turn = max(0, (n - POUR_FRAMES) / TURN_FRAMES)
    angle = -pi * turn**2 * (3 - 2 * turn)

    def at(x, y):
        # Even the outer rim control points fit at every angle at this size.
        # Keep the glass rigid and rotate around the centre of the cell.
        u, v = rotate(x, y, angle)
        return round(500 + 0.98 * u), round(355 + 0.98 * v)

    # Trace the outside clockwise and the open glass counterclockwise.
    pen.moveTo(at(-270, 398))
    for d in (1, -1):
        pen.lineTo(at(270 * d, 398 * d))
        pen.qCurveTo(at(310 * d, 398 * d), at(310 * d, 358 * d))
        pen.qCurveTo(at(310 * d, 318 * d), at(270 * d, 318 * d))
        pen.lineTo(at(264 * d, 318 * d))
        pen.qCurveTo(at(264 * d, 170 * d), at(148 * d, 73 * d))
        pen.qCurveTo(at(34 * d, 0), at(148 * d, -73 * d))
        pen.qCurveTo(at(264 * d, -170 * d), at(264 * d, -318 * d))
        pen.lineTo(at(270 * d, -318 * d))
        pen.qCurveTo(at(310 * d, -318 * d), at(310 * d, -358 * d))
        pen.qCurveTo(at(310 * d, -398 * d), at(270 * d, -398 * d))
    pen.closePath()
    pen.moveTo(at(197, 318))
    for d in (1, -1):
        pen.lineTo(at(-197 * d, 318 * d))
        pen.qCurveTo(at(-197 * d, 200 * d), at(-105 * d, 122 * d))
        pen.qCurveTo(at(-32 * d, 60 * d), at(-32 * d, 0))
        pen.qCurveTo(at(-32 * d, -60 * d), at(-105 * d, -122 * d))
        pen.qCurveTo(at(-197 * d, -200 * d), at(-197 * d, -318 * d))
    pen.closePath()

    # Scale by the square root so the sand area transfers at a steady rate.
    # The full lower pile is exactly the first frame upside down.
    progress = min(n / POUR_FRAMES, 1)
    for d, fraction in ((1, 1 - progress), (-1, progress)):
        if not fraction:
            continue
        size = sqrt(fraction)
        w = d * 151 * size
        base = 54 + 194 * size if d == 1 else -248
        tip = base - d * 194 * size
        pen.moveTo(at(-w, base))
        if d == 1 and progress > 0:
            pen.qCurveTo(at(0, base - 22 * sin(pi * progress)), at(w, base))
        else:
            pen.lineTo(at(w, base))
        pen.qCurveTo(at(0.74 * w, tip + d * 83 * size), at(0, tip))
        pen.qCurveTo(at(-0.74 * w, tip + d * 83 * size), at(-w, base))
        pen.closePath()

    # Each grain accelerates until it reaches the rising pile.
    for start in range(1, POUR_FRAMES, 4):
        if n < start:
            break
        y = 28 - 5 * (n - start + 1) ** 2
        if y <= -248 + 194 * sqrt(progress) + 22:
            continue
        pen.moveTo(at(0, y + 22))
        pen.qCurveTo(at(22, y + 22), at(22, y - 22), at(0, y - 22))
        pen.qCurveTo(at(-22, y - 22), at(-22, y + 22), at(0, y + 22))
        pen.closePath()
    if 4 < n < POUR_FRAMES:
        t = (n - 4) / (POUR_FRAMES - 4)
        sparkle(pen, 846, 396 + 90 * t, 105 * sin(pi * t) ** 2, 0.25 * sin(tau * t))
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
    # Repeat the hourglass across the old clock range. Both versions of
    # Relay can use the same code points with either Rio symbol map.
    for n in range(GLASS_FRAMES):
        glyphs[f"hourglass{n:02}"] = hourglass(n)
    for n in range(288):
        mapping[0xE910 + n] = f"hourglass{n % GLASS_FRAMES:02}"
    # Older shells still request the 12 v4 moon positions after Rio reloads.
    for i in range(12):
        mapping[0xE900 + i] = mapping[0xEA40 + 3 * i]
    mapping[0xE90C] = mapping[0xEA40]

    font = FontBuilder(1000, isTTF=True)
    font.font["head"].fontRevision = 1.2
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
        "version": "Version 1.2",
    })
    font.setupOS2(sTypoAscender=1020, sTypoDescender=-300, usWinAscent=1020, usWinDescent=300)
    font.setupPost(isFixedPitch=1)
    font.font["head"].created = font.font["head"].modified = 3_800_000_000
    font.font.recalcTimestamp = False
    font.save(ROOT / (FAMILY + ".ttf"))


if __name__ == "__main__":
    build()
