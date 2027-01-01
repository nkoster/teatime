# ADR 0024 — Retain terminal cells when resizing

[ADR 0029](0029-primary-screen-reflow.md) supersedes the clipping policy for
completed lines on the primary screen.

## Context

The daemon's terminal engine truncated each active row when its width shrank.
It also discarded rows below the cursor when reducing height. The discarded
text was missing from later snapshots and from scrollback.

## Decision

The daemon uses a local copy of vt100 0.18.1 with retention in the grid. A
smaller viewport clips physical rows. The model keeps their original cells
and reveals them when the viewport grows. A wide glyph at a column boundary
is kept as a pair. Retention applies to the primary and alternate screens.
Explicit terminal erase operations can clear cells outside the viewport.
The [vendored code](../../crates/vendor/vt100) comes from
[upstream commit fb0f54e](https://github.com/doy/vt100-rust/commit/fb0f54ec7222f4805f33cd3ca530229e0a0fe6ad)
and retains its MIT license.

Primary screen rows pushed above the viewport enter the existing bounded
scrollback with their retained columns. Capture can read complete rows from
the current screen buffer while it is narrow. Display snapshots and updates
still describe the visible grid using the negotiated dimensions.

## Trade-offs

Reflow would let a narrower pane immediately show the entire logical line.
It would also require reassigning physical history coordinates and remapping
cursor positions and selections across the resulting rows. Retaining physical
rows preserves those coordinates and keeps resize snapshots compatible with
existing clients. Previously wrapped lines retain their physical breaks.

The model retains cells from previous viewport sizes in each buffer. The
protocol bounds this storage to 500 rows and 1,000 columns per buffer.
Snapshot and diff generation share the clipped cells and rows until they
change. Scrollback and capture still have their configured retention and
byte limits.

A separate journal of resize snapshots would store duplicate text and could
reintroduce stale rows after the application edited the live screen. Retaining
cells in the model lets them follow their original rows as those rows scroll or
are explicitly erased.
