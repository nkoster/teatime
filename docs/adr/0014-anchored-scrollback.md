# ADR 0014 — Anchored scrollback pages

## Context

The desktop requests scrollback pages by distance from the live screen. That
distance changes when new rows arrive. A retained-row count also stops reflecting
progress once the daemon starts evicting old rows. The live display and the history
reply arrive independently, which can move the boundary through a viewport while
the user is reading it.

## Decision

Negotiate `SCROLLBACK_PAGE` for single-request pages addressed by a pane-local
line number. The daemon keeps a counter alongside its bounded history and
returns the retained range and any live rows in the same reply. The client
keeps its requested and displayed top rows while a page is in flight. Normal
live display still uses the attachment stream. The existing relative-history
messages remain available for older clients and servers.

## Trade-offs

Retained-row offsets alone would preserve the position only until the first
eviction. Keeping a full client-side history would duplicate server state and
increase memory and transfer costs. The negotiated page needs one counter per
pane and caches a bounded range in the client. A page may clamp to the oldest
row when an anchor has been evicted. Older daemons lack stable line numbers, so
their relative-history fallback cannot track evictions. The daemon can send
plain text for oversized rows to keep an entire page within the frame limit.
