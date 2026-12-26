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

1. **Braille (`U+2800..=U+28FF`):** Draw each set dot on a physical-pixel
   2 × 4 cell grid (`(rect * scale).round()`) as a crisp filled rectangle with
   uniform dot dimensions (~60% of the subcell pitch, leaving at least 1 px of
   separation on each axis) centered in each subcell. This keeps cross-cell and
   intra-cell gaps equal within at most one physical pixel both horizontally
   and vertically and prevents dots from touching across cell boundaries.
   `U+2800` (blank Braille) returns `true` without emitting shapes.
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
