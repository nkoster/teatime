# Terminator reference row

![Original Terminator row](terminator.png)

[terminator.png](terminator.png) contains the original 36 cells from the
Linux capture on 2026-12-22. Preserve the spelling of `termeniator` in the
sample. The [measurement record](terminator.json) identifies the source PNG,
font file, library versions and display settings. Only the opaque row is
included. Keep this reference independent of Teatime and of any experimental
renderer.

## Check the fixture

Run the [reference tests](../../font_reference.rs) from the repository root
on Linux with the default GUI feature. They need no display, installed font
or original screenshot.

```sh
cargo test -p teatime --test font_reference
```

The digest covers 27,324 RGB bytes in row-major order, starting at the top
left, without alpha or padding. If the original screenshot is available,
check its SHA-256 against the record and verify the crop independently with
ImageMagick. The final hash must equal `rgb8_sha256`.

```sh
sha256sum "$SCREENSHOT"
convert "$SCREENSHOT" -crop 396x23+56+72 +repage -depth 8 RGB:- | sha256sum
```

## Capture a Teatime window on Linux

The [X11 test](capture.py) needs Python 3, Pillow, python-xlib and a
visible 24-bit or 32-bit X11 desktop with BGRX byte order and desktop
OpenGL 3.3. Keep the test window unobscured. From the repository root run

```sh
cargo build --workspace
export TEATIME_REFERENCE_FONT="$HOME/.local/share/fonts/FuraMono-Regular Powerline.otf"
export TEATIME_CAPTURE_PNG="$PWD/target/p14-row.png"
python3 crates/teatime/tests/fixtures/fonts/capture.py
cargo test -p teatime --test font_reference -- --ignored --exact compare_capture
```

The script verifies the font checksum and starts a private foreground
daemon with a temporary shell and GUI configuration. At scale 1, use
`terminal.font_size = 14 × 96 / 72` in logical pixels and
`terminal.line_height = 1.23`. FreeType rounds the em to 1195/64 px.
The toolbar is below the terminal, so 8 px of padding place the row at
(8, 8). The script reads two stable frames from that client window and
compares the unscaled crop to the fixture. The Rust test checks the
saved file independently. The 2026-12-23 Linux Mint run had zero differing
channels. This test covers the window framebuffer before display scaling.

## Compare a capture

Use the recorded font file and face at 14 pt and 96 dpi. The FreeType
experiment used 1195/64 pixels per em, light hinting, horizontal RGB and the
default LCD filter. The subpixel order records the Cinnamon preference.
The physical panel order was not measured.

Draw the following row with no cursor, selection or prompt. Start each glyph
at column × 11 physical pixels, with the baseline 18 pixels below the top.
Use `#AAAAAA` on opaque black.

```text
## Dit is termeniator font rendering
```

Extract exactly 396 × 23 physical pixels as an opaque 8-bit RGB or RGBA PNG.
Keep the original scale and channel values. Pass absolute paths to the
opt-in test because Cargo runs it in the crate directory.

```sh
TEATIME_REFERENCE_FONT="/path/to/FuraMono-Regular Powerline.otf" \
TEATIME_CAPTURE_PNG="/path/to/captured-row.png" \
cargo test -p teatime --test font_reference -- --ignored --exact compare_capture
```

The test checks the supplied font's SHA-256 and requires zero differing RGB
channels. The caller must verify which font the renderer actually loaded.
The regular workspace tests check fixture integrity and comparison sensitivity.
The live window test is opt-in and needs the recorded font.

## Display and text matrix

On the reference X11 setup, enable desktop compositing, use Xft RGB and
slight hinting, install Droid Sans Fallback and Noto Color Emoji and keep
the test window fully on one untransformed output. With the debug binaries
and reference font from the capture procedure, run

```sh
python3 -B crates/teatime/tests/fixtures/fonts/matrix.py
TEATIME_CJK_FONT=/usr/share/fonts/truetype/droid/DroidSansFallbackFull.ttf \
    cargo test -p teatime --bin teatime gui::freetype -- --include-ignored
```

The [matrix](matrix.py) starts a separate foreground daemon and window for
each case. The first row uses neutral text on black to detect LCD coverage.
The second uses the active theme and separates bold, italic, a combining
accent, a wide CJK character, a joined emoji and a final X with empty
columns. The test checks for visible ink in each span, empty gaps, light
and dark backgrounds and distinct opacity results. It cannot distinguish
a missing-glyph symbol from the intended glyph. The separate Rust test
checks actual CJK fallback through a supplied outline font.

On 2026-12-23 all 16 combinations of Paper and Obsidian, 88% and 100%
opacity and the four X11 scale overrides passed on one Linux Mint display.

| Window scale | Cell pixels | Opaque coverage | 88% coverage |
| --- | --- | --- | --- |
| 100% | 11 × 23 | RGB | Gray |
| 125% | 14 × 29 | Gray | Gray |
| 150% | 17 × 34 | Gray | Gray |
| 200% | 22 × 46 | RGB | Gray |

The original X11 comparison still matched all 27,324 channels.
The scale override changes window metrics on the same display. Unit tests
simulate different output orders, straddling a boundary and atlas rebuilds.
A physical mixed-DPI move remains to be tested. Move a window with selected
text across the boundary in both directions. Check the same word under the
pointer after each resize, cursor and selection edges, box lines and
Powerline triangles. Confirm gray coverage during the crossing and the
correct order after settling on each known panel.
