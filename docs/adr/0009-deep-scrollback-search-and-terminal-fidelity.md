# 0009. Deep scrollback, server-side search, terminal fidelity and batched rendering

## Context

Through P2, `teatimed` stored only 128 lines of scrollback directly inside
`vt100::Parser`, exposed plain-text history only in a GUI popup modal, clamped
terminal dimensions to `120 × 300`, searched only the live visible viewport in
the GUI, ignored italic attributes and OSC 2/8 metadata, answered only four CSI
device queries, and called `egui::Painter::layout_no_wrap` once per terminal
cell (up to 36,000 layout calls per frame on a busy `120 × 300` screen).

Raising `vt100`'s internal scrollback capacity naively from 128 to 10,000 lines
would make `Screen::clone()` inside `Terminal::advance` clone 10,000 rows
(~25 MiB) on every attached PTY read, collapsing throughput.

## Decision

1. **Zero-internal-scrollback `vt100` parser + bounded `on_scroll` ring buffer.**
   Initialize `vt100::Parser` with `scrollback_capacity = 0` and capture every
   scrolled-off primary-screen row via `vt100::Callbacks::on_scroll` into a
   server-owned `ScrollbackBuffer` (`VecDeque<String>` of self-contained basic
   SGR-formatted rows). Bound retention by both a configurable line limit
   (`--scrollback` / `TEATIME_SCROLLBACK` / `config.terminal.scrollback_lines`,
   default `10_000`, range `0..=50_000`) and a hard per-pane memory ceiling
   (`16 MiB`, with `16 KiB` single-row cap). The model skips pulling rows
   from its internal scrollback when its capacity is zero. See
   [ADR 0024](0024-resize-retention.md).

2. **Negotiated `SCROLLBACK` (bit 5) and `TERMINAL_META` (bit 6) protocol v1 extensions.**
   - `ScrollbackQuery` (tag 31) / `ScrollbackSlice` (tag 32) return paginated
     styled scrollback ranges (up to 512 rows per slice) addressed by offset
     above the live viewport, without acquiring an attachment.
   - `SearchQuery` (tag 33) / `SearchResults` (tag 34) perform server-side
     case-insensitive, case-sensitive, or bounded linear-time regex search
     (`regex` crate with `256 KiB` compiled/DFA size limits, immune to ReDoS)
     across retained scrollback plus the live viewport, returning global line
     coordinates (`0..total_scrollback` for scrollback, `total_scrollback..` for
     live rows) and sanitized excerpts.
   - `TerminalMeta` (tag 35) delivers out-of-band sanitized OSC 2 window titles
     and validated OSC 8 hyperlink spans (`https://`, `http://`, `mailto:`,
     `file://` only; control chars rejected) to clients that negotiate bit 6,
     preserving the security invariant that raw OSC sequences (including OSC 52)
     never enter the ANSI display stream.
     The daemon records the linked cells when an OSC 8 span closes and checks
     them against the live screen after processing PTY output. When any cell in
     a span changes, it drops the span and publishes the updated metadata.
     Metadata shares the display queue and its lag policy so a client cannot
     miss a hyperlink removal and continue receiving display updates.
   - Raise safe `Size` bounds to `500 × 1000` with a plain-text fallback guard
     in `Terminal::snapshot()` so even adversarial colorful grids never exceed
     `MAX_RESPONSE` (4 MiB).

3. **Expanded in-model VT/ANSI device query replies.**
   Extend `teatimed::terminal` callbacks to reply directly over the PTY to
   `DECXCPR` (`CSI ? 6 n`), `XTWINOPS` text-area size (`CSI 18 t`), Kitty
   keyboard query (`CSI ? u` → `CSI ? 0 u`), `DECRQM` (`CSI ? Pm $ p` for modes
   `1`, `25`, `1000`, `1002`, `1003`, `1004`, `1006`, `1049`, `2004`, `2026`),
   and `OSC 10/11` color queries so modern interactive TUIs (Neovim, Vim, less,
   htop, Zsh) start cleanly without query timeouts.

   For mode `2026`, retain the screen and metadata from the beginning of a
   synchronized redraw while continuing to parse PTY output, answer queries,
   and retain history. Diff the completed redraw against the retained screen.
   The frozen screen also serves attachment snapshots and scrollback pages.
   Keeping a bounded screen copy avoids buffering raw PTY output and preserves
   query replies during the redraw. The 250 ms deadline starts at the first
   start marker in the batch. Resize and shell exit also flush the batch.

4. **GUI inline scrollback, deep search and row-run batched rendering.**
   - Add an asynchronous per-pane scrollback fetch worker and cache in
     `crates/teatime/src/gui/terminal.rs` supporting smooth mouse-wheel and
     `Shift+PageUp/PageDown/Home/End` scrolling, styled scrollback rendering,
     scrollback text selection/copy, and jump-to-match from the Find bar (`Aa` /
     `.*`).
   - Replace per-cell `rect_filled` and `layout_no_wrap` calls with two-pass
     row-run batching (`build_row_runs`): coalesce contiguous equal-background
     cells into single rectangles and merge contiguous same-style ASCII cells
     into single text runs (with native `egui::TextFormat` italics and
     underlines), while keeping wide/non-ASCII/combining cells positioned at
     exact column coordinates to prevent glyph-width drift.
   - Keep ANSI projection (`vt100` diffing) rather than replacing it with a
     custom structured cell-delta wire format at this stage: measured benchmarks
     show `on_scroll` decoupling already keeps attached 80×24 throughput at
     ~30 MiB/s with 10,000 retained lines (within ~7% of detached parsing) and
     row-run batching addresses the dominant GUI rendering bottleneck without
     complicating the TTY client path.

## Clarification on scrollback accounting

The 16 MiB ceiling in decision 1 applies to the sum of the stored row
strings' byte lengths, including SGR formatting. Spare string capacity,
container and row metadata, screen buffers and queues consume additional
memory. See the [operational limits](../architecture.md#operational-limits).

## Follow-up on text placement

The GUI anchors each glyph or cell cluster to its terminal column. Batching text
by foreground color made egui round positions relative to each run, so a moving
color boundary could shift glyphs even when their columns stayed fixed.

The renderer batches adjacent backgrounds and submits text shapes together.
It reuses the same color-independent layout for repeated ASCII cells in a pane
during each paint pass. A text shape per cell adds CPU work for uniform rows.
egui can batch adjacent shapes that use the same font texture and clip
rectangle.

Continuous Unicode box drawing uses the same physical cell boundaries as
backgrounds and block characters. The GUI draws the straight strokes and
junctions as pixel-aligned rectangles, including mixed weights and double
lines. Rounded corners use antialiased curves that meet the straight strokes
at the cell boundary. This keeps frames connected across changes in terminal
line height, font and display scale.

Terminal bold uses the bundled [Hack Bold 3.003](https://github.com/source-foundry/Hack/releases/tag/v3.003)
face with the default font. A configured font uses its variable weight axis
or a heavier face from the same installed family, style and width. The
regular face still determines the cell grid. When a bold face lacks a glyph
or is unavailable, the renderer overprints the regular outline at a fixed
physical-pixel offset. Color glyphs keep their own weight.

A focused block cursor redraws the resolved foreground with the normal cell
painter and clips that overlay to the same pixel bounds as its fill. It uses
both columns of a wide glyph, including when the cursor is on its second
column. A pending wrap displays the cursor at the right margin.

The client selects egui's font coverage curve from the brightness ordering of
the terminal palette's foreground and background. Custom palettes follow
their actual colours. egui shares the font atlas with the interface, so the
same curve applies to both when their palettes differ.

## Measured benchmark baseline (`cargo bench -p teatimed --bench terminal`)

- Before (128-line `vt100` internal scrollback):
  - `80×24 attached=false`: `42.30 MiB/s`
  - `80×24 attached=true`: `35.55 MiB/s`
- After (10,000-line `on_scroll` SGR ring buffer, `0.33 MiB` retained):
  - `80×24 attached=false`: `31.98 MiB/s`
  - `80×24 attached=true`: `29.71 MiB/s` (~7% diff overhead despite 78× deeper scrollback)
  - `120×300 attached=true`: `9.42 MiB/s`
  - `200×400 attached=true`: `5.34 MiB/s`
  - Server-side search over 9,977 scrollback lines: `0.57 ms` (case-sensitive),
    `0.65 ms` (case-insensitive), `10.43 ms` (regex).

## Alternatives and trade-offs

- **Migrating to `alacritty_terminal` and structured cell-damage deltas:**
  Offers richer SGR attributes (curly underlines, strikethrough) and eliminates
  `Screen::clone()` on very large grids, at the cost of re-implementing ANSI
  serialization for the headless TTY client and replacing the terminal engine.
  Deferred unless profiling shows `vt100` diffing or missing SGR features become
  a real bottleneck on target workloads.
- **Storing plain text only in scrollback:** Slightly faster on `on_scroll` and
  smaller in memory, but would lose colors/bold/italic when scrolling up inline
  in the GUI or running `teatime history --ansi`. Storing compact basic SGR
  takes only `~0.33 MiB` for 10,000 typical lines and preserves visual fidelity.

## Known limitations at the time of this decision

[ADR 0029](0029-primary-screen-reflow.md) adds bounded reflow near the live
screen. [ADR 0030](0030-terminal-input-and-decoration.md) extends the local
VT model with text decorations and keyboard state, including Kitty query
replies that report the active disambiguation flag.

- `vt100 0.18` does not model SGR strikethrough or underline color/style
  variants; those remain subject to upstream `vt100` support or a future
  emulator migration.
- Scrollback rows are captured at their width when scrolled off; reflow on
  horizontal window resize is not performed on historical scrollback lines.
- OSC 8 hyperlink clicking opens validated `http://`/`https://` URIs via
  `xdg-open` (Linux) or `open` (macOS); `file://` and `mailto:` are validated on
  the wire and underlined on hover but not auto-launched on click.
