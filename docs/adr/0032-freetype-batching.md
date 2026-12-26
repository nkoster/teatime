# ADR 0032 — FreeType pane batching and instance reuse

## Context

After [idle repaint scheduling](0031-idle-repaints.md), a cursor blink
still rebuilt the whole grid. Each nonempty ASCII row allocated a byte
vector and submitted a separate glow callback. Each submission uploaded
its data and looked up the viewport uniform. Styled ASCII also took the
shaped-cluster lock and consulted a hash map for every cell.

## Decision

Keep [rasterization and shaping](0026-linux-display-and-shaping.md) and
the dual-source shaders and blending unchanged. Defer the instanced draw
across rows. FreeType quads are clipped to integral cell boundaries, so
backgrounds in subsequent rows can precede them. Flush before graphics
and fallback text, before pending strokes and at the end of the grid.
Keep the original clips and decoration order. Paint the cursor afterwards
with its own clip. Sorting all pane content by texture would reorder
overlapping ink and strokes.

Resolve the viewport location when linking the program. Keep the viewport
**value** specific to each paint. Within each atlas, index bold, italic
and combined printable ASCII directly by style and byte after the first
lookup. Share the existing shaped result, including failures, so tile
allocation, exhaustion and fallback decisions stay in their original order.

Keep one [ordered recording](../../crates/teatime/src/gui/terminal/render/cache.rs)
per Linux FreeType pane. Require the same immutable screen and scrollback
page, scroll position, geometry, scale, texture ID, theme, selection and
selection colors, search results and active hit, and link spans including
hover. Weak references distinguish replacement screens and pages without
retaining their contents. An atlas rebuild gets a new texture ID. Replay
graphics and egui fallbacks from cell text and style to avoid retaining
stale egui glyph coordinates. Background opacity and the cursor are
painted live. An LCD/gray transition also changes the atlas.

Share immutable instance bytes between the recording and in-flight draws.
Discard the entire recording above 2 MiB of vector capacity or 4,096
commands, continuing to render the full frame. Two GL buffer and vertex
array pairs per renderer track the most recent submissions by weak
identity. This keeps the grid resident across block cursor draws without
allocating GL resources per pane. Additional panes or mixed draws can
evict earlier uploads and still reuse the CPU data. The default egui
renderer, daemon and wire protocol retain their existing behavior.

## Linux X11 measurements, 2026-12-26

Built the workspace in release mode at `7c98ee3` before editing the renderer.
Repeated the [Xephyr procedure](0031-idle-repaints.md) on the same
i7-11850H, 1920 × 1080 X11 screen and Mesa 25.2.8 llvmpipe. Sized each
window to a verified 189 × 53 PTY grid with Fira Mono for Powerline.
Filled all 10,017 cells with repeating lowercase ASCII and digits, homed
the cursor, or ran interactive `top -d 1`. Used private foreground daemons,
2.3 s warm-up and 8 s samples per case. Ran Terminator independently in
both rounds with its own blink cadence.

The table shows before → after. CPU percentages use process CPU clocks
relative to one core, excluding the workload and X server. GUI ms/frame
divides that process time by swaps, including software rendering threads.
A temporary GL counter recorded swaps, `glDrawArraysInstanced` and
`glDrawElements` in Teatime. XDamage updates agreed with swaps in these
runs. For Terminator only XDamage updates were counted and used as a
frame proxy. These events can coalesce. No frames means no per-frame cost
estimate.

| Renderer | Workload | Updates | GUI CPU % | Daemon CPU % | GUI ms/frame |
| --- | --- | ---: | ---: | ---: | ---: |
| FreeType auto | Blink on | 16 → 16 | 30.925 → 17.899 | 0.002 → 0.002 | 154.62 → 89.49 |
| FreeType auto | Blink off | 0 → 0 | 0.076 → 0.072 | 0.002 → 0.003 | — |
| FreeType auto | `top` | 17 → 15 | 18.612 → 8.468 | 0.159 → 0.133 | 87.59 → 45.16 |
| egui | Blink on | 16 → 16 | 18.167 → 17.392 | 0.002 → 0.002 | 90.83 → 86.96 |
| egui | Blink off | 0 → 0 | 0.066 → 0.069 | 0.002 → 0.002 | — |
| egui | `top` | 15 → 14 | 10.132 → 6.367 | 0.092 → 0.062 | 54.03 → 36.38 |
| Terminator | Blink on | 13 → 13 | 0.087 → 0.092 | — | 0.54 → 0.57 |
| Terminator | Blink off | 0 → 0 | 0.000 → 0.000 | — | — |
| Terminator | `top` | 12 → 9 | 0.519 → 0.279 | — | 3.46 → 2.48 |

| Draws per Teatime frame | Instanced before → after | Indexed before → after |
| --- | ---: | ---: |
| FreeType, cursor hidden by blink | 53 → 1 | 7 → 7 |
| FreeType, visible block over text | 54 → 2 | 8 → 8 |
| FreeType, `top` | 52 → 1 | 8 → 7 |
| egui, cursor hidden by blink or `top` | 0 → 0 | 7 → 7 |
| egui, visible block over text | 0 → 0 | 8 → 8 |

A separate upload trace showed a single 280,476-byte grid upload and
28-byte cursor uploads across repeated blinks. The reduction in draw
calls was repeatable. Process times varied considerably even in controls.
Repeating FreeType in reverse order gave 76.61 → 72.18 ms/frame with
blinking and 54.31 → 54.91 with `top`. These samples do not establish a
fixed percentage improvement or predict hardware GPU performance.

To separate the GUI thread from Mesa workers, repeated each active
FreeType case in baseline, new, new, baseline order. Summed process
CPU and main-thread runtime (Linux task `schedstat`) across the two
eight-second samples per build and divided by total swaps.

| Workload | Swaps | Main thread ms/frame | GUI process ms/frame | GUI CPU % | Daemon CPU % |
| --- | ---: | ---: | ---: | ---: | ---: |
| Blink on | 32 → 32 | 9.11 → 8.48 | 79.42 → 77.29 | 15.883 → 15.458 | 0.002 → 0.002 |
| `top` | 30 → 29 | 2.41 → 1.91 | 46.54 → 49.98 | 8.726 → 9.060 | 0.077 → 0.071 |

The main thread used less CPU in both cases. The full process showed
no consistent reduction with `top`. The number and contents of PTY
updates vary with host activity, and software rendering dominates these
process totals. Terminator remained substantially cheaper.

## Pixel and invalidation checks

Captured the [fixture and display matrix](../../crates/teatime/tests/fixtures/fonts/README.md)
before and after on the same composited X11 desktop with the verified
reference font. The 396 × 23 reference matched both the baseline and
Terminator in all 27,324 RGB channels. Each of the 16 matrix crops had
zero differing pixels across both themes, 88% and 100% opacity and
100%, 125%, 150% and 200% window scale overrides. Coverage and spacing
checks passed.

In Xephyr, compared 760 × 480 terminal crops in a single window per build
with styled text, decorations, box and Powerline graphics, combining
marks, CJK and joined emoji. All 16 states matched before and after and
on repeat paint. They covered initial display, link hover and leave,
selection and clearing, scrolling and returning live, search, changing
the active hit and closing search, switching to light and back to dark,
resizing, then font sizes 18, 14 and 16 to evict and rebuild the atlas.
A separate in-window egui zoom sequence at 100%, 110%, 120% and back
to 100% also matched at every step. Both builds brought history rows
back into view when the grid grew. Moving between physical displays
with different scales remains part of P14.
