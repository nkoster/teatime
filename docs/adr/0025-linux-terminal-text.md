# ADR 0025 — Opt-in FreeType rendering for Linux terminal cells

## Context

The [Terminator row](../../crates/teatime/tests/fixtures/fonts/README.md)
provides a reproducible Linux target. Fractional column advances and the
shared egui coverage curve affect the current output. Changing the shared
atlas would also change interface text. A single alpha cannot attenuate
the three destination channels independently for LCD glyphs.

## Decision

Keep egui as the default. The [startup settings](../configuration.md#experimental-linux-terminal-renderer)
enable an experimental path only in the Linux GUI. It takes the same
validated font bytes and collection index used by egui. The daemon,
headless client and protocol retain their existing responsibilities.

Use the system FreeType through a small C adapter compiled against local
headers. The reference machine has FreeType 2.11.1. The freetype-rs 0.39
binding requires a newer system library and 0.36 silently builds a bundled
copy here. System linkage preserves the reference rasterizer and follows
distribution fixes. The existing MIT or Apache-2.0 licensed Cargo build tools
`cc` and `pkg-config` are optional GUI dependencies. The adapter owns the
FreeType handles only during rasterization and copies bounded masks and
metrics into caller-owned storage.

Use light hinting, the rounded M advance, rounded configured line height
and a baseline derived from the scaled ascent and descent. Snap pane
bounds in physical pixels. Use the same grid for resize, pointer input,
text, selection, cursor and graphic cells. Render regular printable ASCII
from ten by ten tiles, up to 192 px per tile at 128 px per em. Cache two
RGBA8 textures across windows, at most 29,491,200 bytes of cached texels.
An in-flight paint callback retains its texture until it completes.
Font identity, physical size, row height and mask mode determine reuse.

A glow callback draws instanced quads and fetches exact mask texels.
Desktop OpenGL 3.3 dual-source blending applies premultiplied ink and
attenuates the destination by each channel's coverage in display code
values. The RGB mode requests FreeType's default LCD filter. Grayscale
uses identical coverage in all channels. Gamma applies to these masks
alone. A translucent pane or an unavailable LCD filter uses grayscale.
Unsupported contexts or failed atlas creation use egui.

## Evidence and limits

On 2026-12-23 the Teatime X11 window matched all 9,108 reference pixels
with 11 × 23 px cells and an 18 px baseline. This result covers one row,
font, size, palette and rendering environment. It establishes neither
readability nor performance. RGB mode assumes the user has verified the
panel order and 1:1 presentation. Automatic display preferences, BGR,
shaping and cross-display validation remain open. Bold, italic,
non-ASCII, missing and oversized glyphs still use the existing paths.

[ADR 0026](0026-linux-display-and-shaping.md) extends this prototype with
display preferences, BGR, a larger bounded atlas and cell-local shaping.
