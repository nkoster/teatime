# ADR 0031 — Idle desktop repaints

## Context

Checking preferences every 500 ms required a root window repaint even
when both files were unchanged. A focused blinking cursor requested a
frame every 240 ms despite changing visibility only every 500 ms. Each
frame rebuilds the visible terminal grid.

## Decision

One task on the desktop's Tokio runtime checks metadata for `config.json`
and `init.lua` every 500 ms. Take the baseline before loading either file.
On a change, queue one reload and wake the root viewport. A pending
notification covers further edits because the UI reads both files when
it can apply them. Automatic reload waits for a clean settings draft.
Consume the notification before reading so edits during validation can
queue another reload. Keep the [existing validation and save rules](0010-layered-configuration-and-lua.md).

Use the same egui clock for cursor visibility and the delay to the next
half-second boundary. Input and output can repaint earlier without
restarting the blink cycle. Only a focused, blinking cursor on the live
screen needs a timer. The daemon and both text renderers are unchanged.

## Alternatives and limits

Polling two paths handles atomic replacement and removal without
platform-specific directory subscriptions. It still costs two metadata
reads per interval and can miss transient changes between samples.
Loading and validating a changed configuration still runs on the UI
thread. A fixed delay after every frame would postpone blinking during
continuous output.

## Linux X11 measurements, 2026-12-26

Compared release builds before (`0dc1fe2`) and after this change on an
Intel i7-11850H with Xephyr at 1920 × 1080 and Mesa llvmpipe. Sized the
windows to the same 189 × 53 PTY grid using Fira Mono for Powerline.
Each run filled the grid with ASCII or ran interactive `top -d 1`.
After 2.3 seconds of warm-up, counted XDamage notifications for eight
seconds and measured each process's CPU time as a percentage of one core.
Counts measure window updates and can coalesce closely spaced repaints.
These short software-rendered samples depend on host load and output.

| Renderer | Workload | Updates before → after | GUI CPU % before → after | Daemon CPU % before → after |
| --- | --- | ---: | ---: | ---: |
| egui | Blink on | 33 → 16 | 40.84 → 12.77 | <0.01 → <0.01 |
| egui | Blink off | 16 → 0 | 18.76 → 0.06 | <0.01 → <0.01 |
| egui | `top` | 26 → 16 | 14.58 → 8.72 | 0.08 → 0.14 |
| FreeType auto | Blink on | 32 → 16 | 36.46 → 14.18 | <0.01 → <0.01 |
| FreeType auto | Blink off | 16 → 0 | 14.07 → 0.06 | <0.01 → <0.01 |
| FreeType auto | `top` | 25 → 16 | 11.37 → 9.77 | 0.08 → 0.13 |
| Terminator | Blink on | 13 | 0.08 | — |
| Terminator | Blink off | 0 | 0.00 | — |
| Terminator | `top` | 10 | 0.31 | — |

Both Teatime renderers also recorded zero updates with the cursor hidden
or the window unfocused. External JSON replacement and Lua creation and
removal updated two terminals and an open Settings window. Invalid Lua
left the last accepted colors intact.

On the composited X11 desktop, the [reference row and display matrix](../../crates/teatime/tests/fixtures/fonts/README.md)
had zero differing RGB pixels between builds across both themes, both
opacity settings and all four scales. The row also matched the fixture.
