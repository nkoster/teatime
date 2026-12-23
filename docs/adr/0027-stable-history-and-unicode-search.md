# ADR 0027 — Stable History reads and Unicode search

## Context

The slices in [ADR 0019](0019-scrollback-slice-budget.md) preserve complete
styled rows, but their offsets move with the live screen. A full buffer can
lose rows without changing its length. In a 512-row CLI read across two
replies, two new rows caused two omissions and two duplicates even while
all requested rows remained available. A session can also change active
panes between queries.

Literal search previously lowercased individual characters. The two
spellings of `café` looked identical but yielded different hits. A match in
normalized text can start or end at a different byte offset in the original.

## Decision

Negotiate `HISTORY_STREAM` with `SCROLLBACK` for one query and one or more
slice responses on the same connection. The daemon resolves the pane once
and keeps its command sender. The first read fixes the absolute start and
end, first live line and retained count. The pane reads each remaining
interval against its current oldest line. The connection task waits for
each write before asking for another chunk. Closing the pane or evicting
unread rows ends the stream with `Missing`.

The CLI and desktop check every slice against the original count, expected
offset and remaining limit. They present rows only after the entire range
arrives. Each frame stays within 4 MiB. At 16 KiB per stored row and 512
rows per request, the daemon sends at most three frames of row data.
Clients without the new bit still receive one slice per request. A new
client connecting to an older daemon retains the relative-offset fallback
and its limitations. The [wire rules](../protocol.md#scrollback-and-search)
also cover legacy plain history and independent viewport scrolling.

For case-insensitive literals, lowercase both sides with the existing sigma
rule and compare NFC text using [unicode-normalization](https://docs.rs/unicode-normalization/0.1.26/unicode_normalization/).
For an accent-only query, compare canonical decompositions so an accent
remains individually searchable. Keep the original text for excerpts and
cell widths. On matching rows, count decomposed characters to align each
match with the original byte spans. This handles case expansions and
composed characters. Reordered zero-width accents share their base cell.
The desktop uses the same matcher for provisional visible results. Exact
and regex searches keep their previous semantics.

## Alternatives and trade-offs

[Viewport pages](0014-anchored-scrollback.md) can clamp an evicted anchor,
include live rows and drop styling to fit a frame. History needs complete
stored rows and explicit failure. Copying an entire snapshot could hold
8 MiB of row data per slow reader. The chosen design keeps at most one
chunk in flight per request and allows normal eviction to continue. Users
can retry with a fresh range after eviction.

Normalizing each entire mixed row more than doubled the first measured
search time. ASCII starters allow independent normalization of Unicode
runs together with the preceding ASCII starter. Pure ASCII rows use
ASCII lowercase. This avoids normalizing long ASCII spans and storing a
byte map for every scanned row.

## Local measurements

On Linux x86_64 (Intel i7-11850H), the extended
[terminal benchmark](../../crates/teatimed/benches/terminal.rs) searched
9,977 retained rows and the live screen for `timed out` with 10 hits.
Each value is the median of six runs of 50 searches, alternating order
on one CPU. The baseline uses the same benchmark with the matcher from
`3eeed7b`. These timings exclude the socket and desktop.

| Case-insensitive literal search | Before (ms/query) | After (ms/query) |
| --- | ---: | ---: |
| ASCII | 0.68 | 0.64 |
| Mixed ASCII, CJK, Greek and both accent spellings | 5.27 | 4.83 |
