# ADR 0028 — Preserve automatic line breaks in scrollback

## Context

The live terminal records whether text continued at the right margin.
[Anchored scrollback pages](0014-anchored-scrollback.md) render each row
independently, losing that distinction. Inferring a wrap from a full row
would join unrelated words when a program printed a newline at the margin.

## Decision

Keep the original wrap width with each retained row. When both peers
negotiate [`SCROLLBACK_WRAPS`](../protocol.md#scrollback-and-search), send
one width per row in the same snapshot as the history and live text.
The desktop follows a wrap only at that width. The client still owns word
boundaries, highlighting and clipboard text. A double-click scans visible
rows in both directions. Drag selection uses the same break information
when copying.

## Trade-offs

The new response adds two bytes per row, at most 1 KiB within the existing
frame limit. The daemon keeps the previous response format for older
clients. Older daemons, truncated rows and changes in wrap width leave a
selection boundary between rows. This avoids guessing or reflowing history.
