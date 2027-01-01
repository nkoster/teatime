# ADR 0030 — Keyboard modes and terminal text decoration

## Context

Editors need to distinguish modified keys and mark diagnostics with colored
underlines. The daemon owns the terminal even when no client is attached.
Older v1 readers reject colon parameters and private keyboard controls.
A TTY attachment forwards bytes from another terminal and reserves Ctrl-]
for detach. Changing that terminal's keyboard mode can break detach.

## Decision

Keep the existing VT model and ANSI projection. The daemon tracks the
[Kitty disambiguation flag](https://sw.kovidgoyal.net/kitty/keyboard-protocol/)
in separate bounded stacks for the primary and alternate screens. It also
tracks [xterm modifyOtherKeys](https://invisible-island.net/xterm/ctlseqs/ctlseqs.html)
levels 1 and 2. Kitty takes precedence. Only the effective settings enter
the GUI projection. Queries, stack operations and application escape
sequences stay on the daemon. A new snapshot restores the current settings
without replaying transitions. TTY clients keep their existing byte path.

Store strike, [underline style and color](https://sw.kovidgoyal.net/kitty/underlines/)
with the cell so diffs, row capture and resize use the same representation.
The GUI paints decorations on the cell grid for both renderers. Negotiate
keyboard settings and extended SGR independently. Legacy clients receive
ordinary underlines and no private keyboard controls.

## Alternatives and limits

Tracking modes in the GUI loses state across detach and would require
forwarding raw PTY controls. A second style map would have to mirror every
grid operation, including reflow. Extending the vendored model increases
each cell from 32 to 37 bytes while retaining its 22 bytes of text.
The existing grid, history and response limits still apply.

The GUI can distinguish presses for the keys exposed by egui. It cannot
reliably distinguish the numeric keypad, recover every keyboard layout
or report physical key releases and associated text. Leave those Kitty flags
disabled. Legacy clients and attached TTYs can still send ambiguous input
to an application that requested enhanced keys.
