# ADR 0019 — Fit history slices to the response budget

## Context

[ADR 0009](0009-deep-scrollback-search-and-terminal-fidelity.md) allows up
to 512 stored rows per query and 16 KiB per row. Alternating true colors
can push a valid request past the 4 MiB response limit even when the caller
only wants plain text. The client removes SGR after decoding.

## Decision

Keep the v1 frame layout and encoder limits. The terminal model reserves
the fixed fields and counts length-prefixed rows backwards from the requested
offset before cloning the contiguous range in display order. A stored row
always fits by itself. A full-size row costs 16,386 bytes on the wire, so
even a byte-limited response carries at least 255 rows.

The CLI and GUI follow short slices on fresh connections, keeping the
target and advancing by the actual row count. The client checks each range
and rejects stalled replies or a changed total before presenting the result.
Capture retains its separate 1 MiB budget and explicit truncation reporting.

## Trade-offs

Raising the frame limit would break compatibility with existing readers.
Stripping styles to fill a page would make `history --ansi` depend on the
requested page size. Keeping whole stored rows costs up to two extra
connections for a 512-row request to this daemon, including SSH setup
when remote. Older clients that read once may show fewer rows.

Each query reads the current history. Eviction can keep the total constant
while shifting the range, and a session name can resolve to a different
pane between reads. Clients needing stable line coordinates while output
continues can use [anchored pages](0014-anchored-scrollback.md).
