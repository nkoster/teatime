# ADR 0034 — Procedural Braille and Unicode block elements

## Context

Previously, `paint_braille_fallback` in `crates/teatime/src/gui/terminal/render.rs`
only ran when `Fonts::has_glyph` returned `false`. With system font fallback
enabled (`egui_system_font_provider`), Linux hosts resolve `U+2800..=U+28FF` to
`FreeMono.ttf`, bypassing the procedural path completely. Font-based Braille
glyphs include font-specific sidebearings and vertical metrics that break
visual continuity across adjacent cells in Braille animations and plots (such as
horizontal spinners).

Separately, only three block elements (`▀`, `▄`, `█`) were drawn procedurally;
the remaining eighths (`▁`–`▇`, `▏`–`▉`, `▔`, `▕`), right half (`▐`), shades
(`░▒▓`), and quadrants (`▖`–`▟`) fell back to mismatched system fonts.

## Decision

Handle all Unicode Braille patterns (`U+2800..=U+28FF`) and all Unicode Block
Elements (`U+2580..=U+259F`) unconditionally in
`crates/teatime/src/gui/box_drawing.rs`, ahead of both the default egui text
renderer and the Linux FreeType renderer:

1. **Braille (`U+2800..=U+28FF`):** Draw each set dot on the exact unrounded
   2 × 4 cell pitch (`rect.width() / 2.0`, `rect.height() / 4.0`) as a filled
   rectangle sized to 60% of the subcell pitch with `round_to_pixels = Some(false)`.
   Keeping exact fractional coordinates with GPU anti-aliasing avoids periodic
   1 px grid seams across multi-cell Braille graphics when cell dimensions are
   fractional (default egui renderer) or not divisible by 2 or 4, while still
   landing on exact pixels when the grid divides evenly. `U+2800` (blank
   Braille) returns `true` without emitting shapes.
2. **Block Elements (`U+2580..=U+259F`):** Draw half blocks, fractional
   eighths, non-overlapping merged quadrants (`▖`–`▟`), and translucent shades
   (`░`/`▒`/`▓` at 25%/50%/75% foreground alpha) on the same rounded physical
   cell grid, matching the existing `▀`/`▄`/`█` midpoint rounding.

Because `paint_cell_graphic` runs before text batching and is replayed by the
Linux FreeType pane cache ([ADR 0032](0032-freetype-batching.md)), both
renderers and the block cursor overlay use the exact same geometry.

## Trade-offs and limits

- Drawing Braille procedurally intentionally overrides any installed Braille
  font so multi-cell animations and charts tile seamlessly, matching VTE.
- Shades (`░▒▓`) use uniform alpha fills rather than stipple patterns to avoid
  moiré artifacts across fractional DPI scales.
- Dashed/diagonal box-drawing characters and legacy computing symbols outside
  `U+2500..=U+259F` and `U+2800..=U+28FF` continue to use font fallback.
