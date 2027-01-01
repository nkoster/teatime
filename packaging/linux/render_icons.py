#!/usr/bin/env python3
"""Render Teatime's scalable SVG and optically tuned PNG application icons.

Requires PyCairo (`cairo`) and Pillow (`PIL`). Run from the repository root:

    python3 packaging/linux/render_icons.py

This updates:
- packaging/linux/io.teatime.Terminal.svg          (scalable master vector icon)
- packaging/linux/io.teatime.Terminal.png          (128x128 PNG)
- packaging/linux/icons/<size>x<size>/io.teatime.Terminal.png
  for 16, 22, 24, 32, 48, 64, 256, and 512 px.
"""

import math
from pathlib import Path
import cairo
from PIL import Image

LINUX_DIR = Path(__file__).resolve().parent
ICONS_DIR = LINUX_DIR / "icons"

BG_HEX = "#9333EA"
POT_HEX = "#000000"
PROMPT_HEX = "#14FF1E"

BG_RGB = (147 / 255.0, 51 / 255.0, 234 / 255.0)
POT_RGB = (0.0, 0.0, 0.0)
PROMPT_RGB = (20 / 255.0, 255 / 255.0, 30 / 255.0)

SIZES = (16, 22, 24, 32, 48, 64, 128, 256, 512)

SVG_SOURCE = f"""<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 128 128" width="128" height="128">
  <rect x="6" y="6" width="116" height="116" rx="27" ry="27" fill="{BG_HEX}"/>
  <g fill="{POT_HEX}">
    <circle cx="61.5" cy="34" r="6"/>
    <rect x="58" y="38" width="7" height="4"/>
    <path d="M41.5 48 C41.5 41.2 50.5 38.8 61.5 38.8 C72.5 38.8 81.5 41.2 81.5 48 C81.5 50.4 79.8 51.6 77.2 51.6 L45.8 51.6 C43.2 51.6 41.5 50.4 41.5 48 Z"/>
    <path d="M44.5 50.6 L78.5 50.6 C88.2 55 93.2 64.2 92.2 74.8 C91.3 84.4 86.2 91.2 80.2 94.4 C78.8 96.6 76.4 97.6 72.5 97.6 L50.5 97.6 C46.6 97.6 44.2 96.6 42.8 94.4 C36.8 91.2 31.7 84.4 30.8 74.8 C29.8 64.2 34.8 55 44.5 50.6 Z"/>
    <path d="M37.5 56.8 C21.5 50.6 15 64 21.2 75.4 C24.6 81.6 32.2 83.2 39.2 81.6" fill="none" stroke="{POT_HEX}" stroke-width="7.2" stroke-linecap="round" stroke-linejoin="round"/>
    <path d="M87.2 63.6 C94.8 61.4 97.4 51.8 104.2 49 C107.8 47.5 111 48.6 112.2 50.4 C112.8 51.4 112.2 52.6 110.6 53.6 C106.2 56.6 104.8 66.2 101.2 73.8 C97.8 81.2 91.8 85.4 84.5 86.6 L84.5 63.6 Z"/>
  </g>
  <g fill="none" stroke="{PROMPT_HEX}" stroke-width="4.3" stroke-linecap="round" stroke-linejoin="round">
    <path d="M47.2 64.6 L58.4 71.8 L47.2 79"/>
    <line x1="63.4" y1="80.6" x2="76.4" y2="80.6"/>
  </g>
</svg>
"""


def rounded_rect(
    ctx: cairo.Context, x: float, y: float, w: float, h: float, r: float
) -> None:
    ctx.new_sub_path()
    ctx.arc(x + w - r, y + r, r, -math.pi / 2, 0)
    ctx.arc(x + w - r, y + h - r, r, 0, math.pi / 2)
    ctx.arc(x + r, y + h - r, r, math.pi / 2, math.pi)
    ctx.arc(x + r, y + r, r, math.pi, 3 * math.pi / 2)
    ctx.close_path()


def draw_teapot_silhouette(
    ctx: cairo.Context, handle_width: float = 7.2, knob_boost: float = 0.0
) -> None:
    ctx.set_source_rgb(*POT_RGB)

    ctx.new_path()
    ctx.arc(61.5, 34.0, 6.0 + knob_boost, 0, 2 * math.pi)
    ctx.fill()
    ctx.new_path()
    ctx.rectangle(58.0, 38.0, 7.0, 4.0)
    ctx.fill()

    ctx.new_path()
    ctx.move_to(41.5, 48.0)
    ctx.curve_to(41.5, 41.2, 50.5, 38.8, 61.5, 38.8)
    ctx.curve_to(72.5, 38.8, 81.5, 41.2, 81.5, 48.0)
    ctx.curve_to(81.5, 50.4, 79.8, 51.6, 77.2, 51.6)
    ctx.line_to(45.8, 51.6)
    ctx.curve_to(43.2, 51.6, 41.5, 50.4, 41.5, 48.0)
    ctx.close_path()
    ctx.fill()

    ctx.new_path()
    ctx.move_to(44.5, 50.6)
    ctx.line_to(78.5, 50.6)
    ctx.curve_to(88.2, 55.0, 93.2, 64.2, 92.2, 74.8)
    ctx.curve_to(91.3, 84.4, 86.2, 91.2, 80.2, 94.4)
    ctx.curve_to(78.8, 96.6, 76.4, 97.6, 72.5, 97.6)
    ctx.line_to(50.5, 97.6)
    ctx.curve_to(46.6, 97.6, 44.2, 96.6, 42.8, 94.4)
    ctx.curve_to(36.8, 91.2, 31.7, 84.4, 30.8, 74.8)
    ctx.curve_to(29.8, 64.2, 34.8, 55.0, 44.5, 50.6)
    ctx.close_path()
    ctx.fill()

    ctx.save()
    ctx.set_line_width(handle_width)
    ctx.set_line_cap(cairo.LINE_CAP_ROUND)
    ctx.set_line_join(cairo.LINE_JOIN_ROUND)
    ctx.new_path()
    ctx.move_to(37.5, 56.8)
    ctx.curve_to(21.5, 50.6, 15.0, 64.0, 21.2, 75.4)
    ctx.curve_to(24.6, 81.6, 32.2, 83.2, 39.2, 81.6)
    ctx.stroke()
    ctx.restore()

    ctx.new_path()
    ctx.move_to(87.2, 63.6)
    ctx.curve_to(94.8, 61.4, 97.4, 51.8, 104.2, 49.0)
    ctx.curve_to(107.8, 47.5, 111.0, 48.6, 112.2, 50.4)
    ctx.curve_to(112.8, 51.4, 112.2, 52.6, 110.6, 53.6)
    ctx.curve_to(106.2, 56.6, 104.8, 66.2, 101.2, 73.8)
    ctx.curve_to(97.8, 81.2, 91.8, 85.4, 84.5, 86.6)
    ctx.line_to(84.5, 63.6)
    ctx.close_path()
    ctx.fill()


def draw_prompt_master(ctx: cairo.Context, stroke_w: float = 4.3) -> None:
    ctx.save()
    ctx.set_source_rgb(*PROMPT_RGB)
    ctx.set_line_width(stroke_w)
    ctx.set_line_cap(cairo.LINE_CAP_ROUND)
    ctx.set_line_join(cairo.LINE_JOIN_ROUND)

    ctx.new_path()
    ctx.move_to(47.2, 64.6)
    ctx.line_to(58.4, 71.8)
    ctx.line_to(47.2, 79.0)
    ctx.stroke()

    ctx.new_path()
    ctx.move_to(63.4, 80.6)
    ctx.line_to(76.4, 80.6)
    ctx.stroke()
    ctx.restore()


def render_size(size: int) -> Image.Image:
    surface = cairo.ImageSurface(cairo.FORMAT_ARGB32, size, size)
    ctx = cairo.Context(surface)
    ctx.set_antialias(cairo.ANTIALIAS_BEST)

    if size >= 48:
        pad_px = round(size * 6.0 / 128.0)
        radius_px = size * 27.0 / 128.0
        ctx.set_source_rgb(*BG_RGB)
        rounded_rect(
            ctx,
            float(pad_px),
            float(pad_px),
            float(size - 2 * pad_px),
            float(size - 2 * pad_px),
            radius_px,
        )
        ctx.fill()

        scale = size / 128.0
        ctx.save()
        ctx.scale(scale, scale)
        draw_teapot_silhouette(ctx, handle_width=7.2, knob_boost=0.0)
        draw_prompt_master(ctx, stroke_w=4.3 if size >= 64 else 4.8)
        ctx.restore()

    elif size == 32:
        ctx.set_source_rgb(*BG_RGB)
        rounded_rect(ctx, 1.0, 1.0, 30.0, 30.0, 6.5)
        ctx.fill()

        ctx.save()
        ctx.translate(16.0, 16.2)
        ctx.scale(32.0 / 128.0 * 1.06, 32.0 / 128.0 * 1.06)
        ctx.translate(-62.5, -65.5)
        draw_teapot_silhouette(ctx, handle_width=8.2, knob_boost=0.4)
        ctx.restore()

        ctx.save()
        ctx.set_source_rgb(*PROMPT_RGB)
        ctx.set_line_width(1.6)
        ctx.set_line_cap(cairo.LINE_CAP_ROUND)
        ctx.set_line_join(cairo.LINE_JOIN_ROUND)
        ctx.new_path()
        ctx.move_to(11.8, 15.6)
        ctx.line_to(14.9, 17.6)
        ctx.line_to(11.8, 19.6)
        ctx.stroke()
        ctx.new_path()
        ctx.move_to(16.6, 20.0)
        ctx.line_to(20.2, 20.0)
        ctx.stroke()
        ctx.restore()

    elif size == 24:
        ctx.set_source_rgb(*BG_RGB)
        rounded_rect(ctx, 1.0, 1.0, 22.0, 22.0, 5.0)
        ctx.fill()

        ctx.save()
        ctx.translate(12.0, 12.2)
        ctx.scale(24.0 / 128.0 * 1.09, 24.0 / 128.0 * 1.09)
        ctx.translate(-62.5, -65.5)
        draw_teapot_silhouette(ctx, handle_width=8.6, knob_boost=0.6)
        ctx.restore()

        ctx.save()
        ctx.set_source_rgb(*PROMPT_RGB)
        ctx.set_line_width(1.3)
        ctx.set_line_cap(cairo.LINE_CAP_ROUND)
        ctx.set_line_join(cairo.LINE_JOIN_ROUND)
        ctx.new_path()
        ctx.move_to(9.1, 11.4)
        ctx.line_to(11.5, 13.0)
        ctx.line_to(9.1, 14.6)
        ctx.stroke()
        ctx.set_line_width(1.2)
        ctx.new_path()
        ctx.move_to(12.8, 15.4)
        ctx.line_to(15.5, 15.4)
        ctx.stroke()
        ctx.restore()

    elif size == 22:
        ctx.set_source_rgb(*BG_RGB)
        rounded_rect(ctx, 1.0, 1.0, 20.0, 20.0, 4.5)
        ctx.fill()

        ctx.save()
        ctx.translate(11.0, 11.2)
        ctx.scale(22.0 / 128.0 * 1.09, 22.0 / 128.0 * 1.09)
        ctx.translate(-62.5, -65.5)
        draw_teapot_silhouette(ctx, handle_width=8.8, knob_boost=0.7)
        ctx.restore()

        ctx.save()
        ctx.set_source_rgb(*PROMPT_RGB)
        ctx.set_line_width(1.2)
        ctx.set_line_cap(cairo.LINE_CAP_ROUND)
        ctx.set_line_join(cairo.LINE_JOIN_ROUND)
        ctx.new_path()
        ctx.move_to(8.3, 10.4)
        ctx.line_to(10.5, 11.9)
        ctx.line_to(8.3, 13.4)
        ctx.stroke()
        ctx.set_line_width(1.15)
        ctx.new_path()
        ctx.move_to(11.7, 14.4)
        ctx.line_to(14.2, 14.4)
        ctx.stroke()
        ctx.restore()

    elif size == 16:
        ctx.set_source_rgb(*BG_RGB)
        rounded_rect(ctx, 0.0, 0.0, 16.0, 16.0, 3.6)
        ctx.fill()

        ctx.save()
        ctx.translate(8.0, 8.2)
        ctx.scale(16.0 / 128.0 * 1.10, 16.0 / 128.0 * 1.10)
        ctx.translate(-62.5, -65.5)
        draw_teapot_silhouette(ctx, handle_width=9.2, knob_boost=0.9)
        ctx.restore()

        ctx.save()
        ctx.set_source_rgb(*PROMPT_RGB)
        ctx.set_line_width(1.05)
        ctx.set_line_cap(cairo.LINE_CAP_ROUND)
        ctx.set_line_join(cairo.LINE_JOIN_ROUND)
        ctx.new_path()
        ctx.move_to(5.8, 7.5)
        ctx.line_to(7.6, 8.75)
        ctx.line_to(5.8, 10.0)
        ctx.stroke()
        ctx.set_line_width(1.0)
        ctx.set_line_cap(cairo.LINE_CAP_SQUARE)
        ctx.new_path()
        ctx.move_to(8.5, 10.5)
        ctx.line_to(10.5, 10.5)
        ctx.stroke()
        ctx.restore()

    surface.flush()
    buf = bytes(surface.get_data())
    raw = Image.frombuffer("RGBA", (size, size), buf, "raw", "BGRA", 0, 1).copy()
    px = raw.load()
    for y in range(size):
        for x in range(size):
            r, g, b, a = px[x, y]
            if a == 0:
                px[x, y] = (0, 0, 0, 0)
            elif a < 255:
                px[x, y] = (
                    min(255, round(r * 255 / a)),
                    min(255, round(g * 255 / a)),
                    min(255, round(b * 255 / a)),
                    a,
                )
    return raw


def main() -> None:
    svg_path = LINUX_DIR / "io.teatime.Terminal.svg"
    svg_path.write_text(SVG_SOURCE, encoding="utf-8")

    for size in SIZES:
        image = render_size(size)
        if size == 128:
            target = LINUX_DIR / "io.teatime.Terminal.png"
        else:
            target = ICONS_DIR / f"{size}x{size}" / "io.teatime.Terminal.png"
            target.parent.mkdir(parents=True, exist_ok=True)
        image.save(target, format="PNG", optimize=True)
        print(f"Wrote {target.relative_to(LINUX_DIR.parent.parent)} ({target.stat().st_size} bytes)")


if __name__ == "__main__":
    main()
