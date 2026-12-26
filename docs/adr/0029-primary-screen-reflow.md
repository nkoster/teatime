# ADR 0029 — Reflow completed lines on the primary screen

## Context

After a command such as `ls -l` exits, its output stays in the server's
terminal model. Resizing the PTY tells the running shell about the new
dimensions. The shell can redraw its prompt, but the file listing would
still be clipped at the right margin under [ADR 0024](0024-resize-retention.md).

## Decision

During resize, the daemon joins automatically wrapped rows above the active
logical line and splits them at the new cell width. Explicit line breaks
remain separate. Wide glyphs move as a unit and keep their cell attributes.
The next resize snapshot carries the result to every attached client.
The shell controls its input line, including any continuation rows. The
alternate screen and the area below the cursor retain their physical layout.
A single column uses clipping because a wide glyph needs two cells.

Overflow goes to the existing bounded history. The daemon restores recent
history when space opens up, including a wrapped prefix at the top of the
screen. A resize reads at most 4,096 history rows and stops after reaching
500,000 replay columns. Older rows retain their recorded widths. History
limits also apply to output displaced during a resize.

## Trade-offs

Client-only wrapping would give the display and the PTY different cursor
coordinates. Rebuilding the entire history would make resize work scale with
session length. Reflow near the live edge limits that work. A very long line
can span the restoration limit and history rows replay with their stored
formatting and truncation limits.

The live edge can move back when rows return to the screen. Older retained
rows keep their coordinates. The daemon invalidates a pending history stream
when restoration could reuse a coordinate. The desktop clears a selection
when its column coordinates become stale.
