# ADR 0026 — Linux display preferences and terminal shaping

## Context

[ADR 0025](0025-linux-terminal-text.md) matched the reference row using
one font and explicit RGB. Other outputs can have different pixel orders
or transforms. A styled letter or combining mark can extend past its cell.
The server has already assigned the columns, including wide continuations.
Neither a fallback font nor a change in coverage may move those columns.

## Decision

Keep egui as the default. In the [opt-in Linux renderer](../configuration.md#experimental-linux-terminal-renderer)
read Fontconfig's monospace preferences at startup, then apply Xft resource
overrides on X11. Map disabled, slight and medium hinting to unhinted,
light and normal FreeType loading. Full hinting uses the LCD target for
horizontal masks and normal loading for gray. Always measure the M advance
with the grayscale target. Use FreeType's default LCD filter and reverse
the red and blue coverage values for BGR.

Use the existing x11rb dependency for RandR and X resources. Cache output
geometry, refresh on RandR events and check the current viewport on every
batch. Require one containing, unrotated output with an identity transform,
no resampling filter and an opaque pane. Accept an explicit horizontal order
or desktop preference on an output with unspecified order. Otherwise use
the output's reported order. Conflicting reports, mirrored or overlapping
outputs, fractional scales, missing geometry and Wayland use gray. This
conservative rule can discard LCD on direct fractional framebuffers. RandR
cannot establish the physical panel layout or detect every external scaler.

Retain the 94 preloaded ASCII masks. For other outline text, shape one
cell at a time with [HarfBuzz and FreeType](https://harfbuzz.github.io/integration-freetype.html).
Use glyph IDs, offsets and advances only inside that cell. Prefer the
selected static bold face, then synthetic weight. Use synthetic slant.
Consult the existing egui font provider for a fallback covering the whole
cell. Fit shaped ink to the available span, retry in gray if filtering
widens the glyph and reduce the raster size if necessary. Clip mask quads
including their texture coordinates at cell edges.

Use egui for variable bold, color emoji, variation selector 16, ZWJ
sequences and unsupported or oversized clusters. Fit and clip the fallback
to its original span. Join adjacent wide ZWJ components only when paint
attributes agree and no visible cursor intersects them. Preserve every
server column, including the original positions of subsequent characters.
The client continues to draw box and Powerline graphics separately.

## Ownership and bounds

Only the Linux GUI links Fontconfig and the system HarfBuzz library.
HarfBuzz is [maintained upstream](https://github.com/harfbuzz/harfbuzz/releases)
under a [permissive license](https://github.com/harfbuzz/harfbuzz/blob/main/COPYING).
Prefer pkg-config and development headers. On runtime-only installations
link the Linux soname directly with a small declaration subset of the
[stable C API](https://harfbuzz.github.io/install-harfbuzz.html). The
reference host uses this path with HarfBuzz 2.7.4. The C adapter borrows
font and text bytes, destroys HarfBuzz objects before releasing the face
and returns only caller-owned metrics and pixels. A second bundled font
engine would add build and maintenance costs.

Each atlas holds at most 24 × 24 tiles and 2048 × 2048 RGBA8 pixels.
Cache two atlases, at most 32 MiB of texels excluding in-flight paints.
Key them by regular and bold face identity, physical size, line height,
hinting and channel order. Limit a shaped request to 64 UTF-8 bytes and
16 glyphs. Each width and style combination caches at most 512 results
including misses. Never overwrite referenced tiles. Once full, use egui
for uncached text until the atlas is rebuilt. This can change the appearance
of a long CJK session. Cache misses currently reopen the font face.
Measure those costs before choosing a default.

## Alternatives and remaining validation

Shaping entire lines could improve contextual joining and ligatures, but
would require mapping clusters back to partially selected, styled and
cursor-covered cells. This prototype does not implement cross-cell script
shaping or bidirectional reordering. The [Linux matrix](../../crates/teatime/tests/fixtures/fonts/README.md)
checks framebuffer placement. Moving a real window between different
physical displays, verifying panel order and measuring readability remain open.

For macOS, keep the same client boundary as the Linux batch. Return
physical cell metrics, accept text, style and the assigned rectangle, then
flush the draw list. A native adapter could create a CTLine for the span,
inspect [its glyph runs](https://developer.apple.com/documentation/coretext/ctlinegetglyphruns%28_%3A%29)
and use the [font and positions of each run](https://developer.apple.com/documentation/coretext/ctrun)
for fallback. Draw through [CTFontDrawGlyphs](https://developer.apple.com/documentation/coretext/ctfontdrawglyphs%28_%3A_%3A_%3A_%3A_%3A%29)
in a bounded bitmap context, converting the coordinate origin once.
Evaluate gray masks and color emoji separately on Apple hardware.
This is a design proposal. No CoreText backend has been built or tested.
