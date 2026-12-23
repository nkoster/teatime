"""Opt-in X11 checks for the reference display, its Xft RGB setting and fonts."""

import hashlib
import os
from pathlib import Path
import tempfile

from capture import REFERENCE, run


# Neutral ink on black makes channel differences observable. The second row
# uses the active theme, with empty cells between independently styled spans.
TEXT = ("  ##  0O  1lI  rn  m   \x1b[0m\r\n"
        " \x1b[1mi\x1b[0m  \x1b[3mi\x1b[0m  x\u0301  界  👩‍💻  X")
SPANS = [(1, 2), (4, 5), (7, 8), (10, 12), (14, 18), (20, 21)]


def check(image, width, height, theme, lcd):
    neutral = image.crop((0, 0, width * 22, height))
    colored = any(r != g or g != b for r, g, b in neutral.getdata())
    if not neutral.getbbox() or colored != lcd:
        raise AssertionError(f"unexpected first row, LCD={colored}, expected {lcd}")
    row = image.crop((0, height, width * 22, height * 2))
    background = row.getpixel((0, 0))
    if (sum(background) > 3 * 128) != (theme == "light"):
        raise AssertionError(f"unexpected {theme} background {background}")
    occupied = set()
    for col in range(22):
        cell = row.crop((col * width, 0, (col + 1) * width, height))
        if any(p != background for p in cell.getdata()):
            occupied.add(col)
    for start, end in SPANS:
        if not occupied.intersection(range(start, end)):
            raise AssertionError(f"empty span {start}..{end}, occupied {occupied}")
        occupied.difference_update(range(start, end))
    if occupied:
        raise AssertionError(f"ink in blank columns {occupied}")
    return background


if __name__ == "__main__":
    font = Path(os.environ["TEATIME_REFERENCE_FONT"]).resolve()
    if hashlib.sha256(font.read_bytes()).hexdigest() != REFERENCE["font"]["sha256"]:
        raise ValueError("Reference font checksum mismatch")
    for scale, width, height in [(1, 11, 23), (1.25, 14, 29), (1.5, 17, 34), (2, 22, 46)]:
        for theme in ("dark", "light"):
            backgrounds = set()
            for opacity in (1, 0.88):
                print(f"{scale=} {theme=} {opacity=}", flush=True)
                with tempfile.TemporaryDirectory(prefix="tt-matrix-") as directory:
                    frame = run(Path(directory), font, (22 * width, 2 * height), scale=scale,
                                opacity=opacity, mode="freetype-auto", theme=theme, text=TEXT)
                lcd = scale in (1, 2) and opacity == 1
                backgrounds.add(check(frame, width, height, theme, lcd))
            if len(backgrounds) != 2:
                raise AssertionError("no opacity change, check desktop compositing")
