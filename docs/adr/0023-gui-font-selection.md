# ADR 0023 — Use the renderer's font libraries for terminal font selection

## Context

[RustSec advisory RUSTSEC-2026-0192](https://rustsec.org/advisories/RUSTSEC-2026-0192)
reports that `ttf-parser` no longer receives fixes. Keeping `fontdb` 0.24
would also retain a [subset of the old parser](https://docs.rs/crate/fontdb/0.24.0/source/src/ttf_parser/mod.rs)
in the path that scans installed fonts.

## Decision

Use [Fontique](https://github.com/linebender/parley) for system discovery
and style matching and [read-fonts](https://github.com/googlefonts/fontations)
for indexed OpenType tables. Both projects shipped updates in late 2026.
The versions already used by the renderer, Fontique 0.13 and read-fonts
0.46, support stable Rust from 1.88 and 1.85 respectively and offer MIT or
Apache-2.0 licensing. Both direct dependencies belong to the GUI feature.
The daemon and headless client have no font dependencies.

Fontique chooses the preferred face within a family. Teatime checks the
file size, table bounds, layout metrics, character map and fixed-pitch flag
for each selectable face. When the flag is zero, use the preferred cmap
subtable to look up all 95 printable ASCII characters. Each must map to
a nonzero, in-range glyph with the same positive horizontal advance as
space. This admits Fira Mono for Powerline with its wider symbols. Missing
or malformed required tables still fail validation.

Keep the collection index with the file and
repeat validation on selection because the file may have changed.
Use the weight axis first. For static bold, look up the selected face's
typographic and legacy family names, then match style and width and choose
the heavier weight closest to 700, with a minimum of 600.

## Trade-offs and limits

A separate parser or a custom system font scanner would duplicate work
already done by the GUI stack. Fontique follows platform font discovery,
so the available families can differ from a fixed directory scan. It does
not expose fixed pitch. Building the picker therefore costs an extra read
of each candidate file. The picker caches metadata only. The 16 MiB limit
applies to files loaded by Teatime, including the whole collection for
an indexed face. It does not govern the platform's font discovery or
egui's independent fallback for missing glyphs.

The checks reject malformed layout data and out-of-bounds tables. They
do not validate every glyph or independently measure every advance.
If a matching bold face is unavailable the renderer can still synthesize
bold using the chosen regular face.
