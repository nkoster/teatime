# ADR 0033 — Unicode emoji presentation for terminal and UI text

## Context

In `egui` 0.38.0, `egui_system_font_provider` resolves script-less (`Common`)
characters in a fixed generic-family order (`Monospace`/`SansSerif`, then
`SystemUi`, then `Emoji`) and inspects only the first character of a grapheme
cluster. On Linux hosts with `DejaVu Sans Mono`, `DejaVu Sans`, or `FreeMono`,
BMP emoji with `Emoji_Presentation = Yes` (`⚡`, `✅`, `❌`, `✨`, `⭐`) and
emoji variation sequences (`⚠️` = `U+26A0 U+FE0F`) match monochrome outlines
in those text fonts and never reach `Noto Color Emoji`.

Separately, `epaint::text::Family` caches fallback faces per base `char` rather
than per grapheme cluster and always checks configured and already-discovered
faces before consulting `FontProvider`s. Changing `FontProvider` lookup order
alone therefore cannot separate `⚠` from `⚠️` inside one family or override
monochrome BMP outlines already present in a user's monospace font.

In the opt-in Linux FreeType renderer ([ADR 0026](0026-linux-display-and-shaping.md)),
`Atlas::append` only delegated clusters containing `U+200D` or `U+FE0F` to egui,
so bare BMP emoji such as `⚡` were shaped and rasterized as monochrome masks.

## Decision

Install one highest-priority `epaint::text::GlyphRasterizer`
(`teatime::color_emoji`) on the `egui::Context` at GUI startup:

1. **Unicode presentation rules:** Reuse `epaint::text::has_emoji_presentation`
   (UTS #51) with a guard requiring `U+20E3` for ASCII keycap bases
   (`0`–`9`, `#`, `*`) so stray `1\u{fe0f}` or `a\u{fe0f}` stays text. Explicit
   text presentation (`U+FE0E`, e.g. `⚡︎`) and text-default symbols (`⚠`, `♥`,
   `✔`, `©`) return `None` immediately and follow the normal font chain.
2. **Cross-platform color font discovery:** Spawn one background thread at GUI
   startup that queries `fontique` for `GenericFamily::Emoji` (Fontconfig
   `emoji` on Linux/FreeBSD, `Apple Color Emoji` on macOS). Filter matches with
   `read_fonts` to faces containing a color table supported by `epaint`
   (`COLR`, `CBDT`+`CBLC`, or `sbix`), bounded to at most 4 faces. This excludes
   monochrome fallback fonts returned by Fontconfig's `emoji` sort chain when
   no color emoji font is installed or after the primary emoji font.
3. **Bounded rasterization:** Rasterize matched clusters lazily through a
   private `epaint::text::Fonts` instance configured with only the discovered
   color emoji faces (`max_texture_side = 1024`, transfer function off, no
   system font provider) and `begin_pass` eviction. Require non-empty color
   output (`is_color == true`); otherwise return `None` so callers fall back
   cleanly to their normal font family.
4. **Terminal cell placement:** In the default egui terminal renderer, align
   fitting color emoji to the primary font baseline while centering them
   horizontally within their 1- or 2-column cell span; only shrink and clip to
   the physical cell span when the ink bounds exceed it (matching VTE/Terminator
   and keeping the grid invariant). Enable adjacent wide ZWJ joining
   (`joined_emoji`, capped at 64 bytes) for both the default egui renderer and
   the Linux FreeType renderer across all platforms, still splitting whenever
   styles differ or a visible cursor intersects the span. In the Linux FreeType
   renderer, delegate all clusters matching `wants_color_emoji` to egui's
   `paint_fallback`, which is already replayed by the pane cache
   ([ADR 0032](0032-freetype-batching.md)).

The daemon, wire protocol, and `vt100` terminal model remain unchanged.

## Trade-offs and limits

- Using a highest-priority `GlyphRasterizer` covers both terminal text and all
  UI chrome (`FontFamily::Proportional`, including tab titles, sidebar names,
  dialogs, and settings) without per-widget changes or new dependencies, and
  avoids `epaint::text::Family` per-`char` cache collisions between `⚠` and
  `⚠️` within the same string.
- Rasterizing through a private `epaint::text::Fonts` adds up to one bounded
  1024 × 1024 RGBA8 staging atlas in memory once an emoji is rendered, plus a
  copy of each unique color glyph into egui's main font atlas (cached there per
  cluster, family, and physical size).
- Emoji fonts relying exclusively on OpenType `SVG ` tables are not supported
  by `epaint` and are skipped by the color-table filter.
- Hosts with no color emoji font installed fall back to the existing monochrome
  monospace and UI font chains without errors or extra allocations.
