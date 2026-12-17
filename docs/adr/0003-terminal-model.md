# 0003. Server-owned VT state and ANSI projection

Use the maintained MIT-licensed vt100 library. Version 0.18 exposes a headless
screen, scrollback, alternate-screen detection, resize, formatted snapshots and
state diffs. The model accepts terminal bytes and the client receives display
sequences generated from that model. A full snapshot replaces the raw stream at
attachment, on resize and when switching buffers. Incremental updates are
generated against the preceding visible screen. The CLI uses the host
terminal's alternate buffer for the duration of the attachment.

An append-only replay journal makes reconnect dependent on retained raw traffic
and exposes untrusted control sequences to the host. A vte-only parser would
require a new terminal model. Alacritty's Apache-2.0 terminal engine offers richer
emulation and damage tracking but would require Teatime to build a presentation
and transport model in the first iteration. It remains relevant for a graphical
renderer. The selected projection has the fidelity of the underlying emulator
and its ANSI formatter, and cloning the screen for diffs has a measurable cost.
The model answers basic device-attribute and cursor-position queries directly
over the PTY. Remaining terminal queries and full application compatibility
need further work and validation.

Antigravity uses cursor backward tabulation (`CSI Ps Z`) when redrawing its
prompt. The server handles it in vt100's unhandled CSI callback using the
engine's fixed eight-column tab spacing. It applies the resulting horizontal
cursor position before parsing the rest of the PTY output in the same read.
Clients receive the resulting cursor and cell updates through the ANSI projection.

References: [vt100 API](https://docs.rs/vt100/latest/vt100/struct.Screen.html),
[vt100 changes](https://docs.rs/crate/vt100/latest/source/CHANGELOG.md),
[alacritty_terminal](https://docs.rs/alacritty_terminal/latest/alacritty_terminal/).
