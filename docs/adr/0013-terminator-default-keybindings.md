# ADR 0013 — Terminator-compatible default keybindings and split-pane ergonomics

## Context

[ADR 0007](0007-action-dispatcher-and-keybindings.md) introduced Teatime's typed
action catalog and two-chord `Prefix` (`Ctrl+B …`) keybinding engine, but left
split-screen creation, pane navigation, pane zooming, and tab switching bound
only behind `Prefix` chords while omitting keyboard pane resizing, reverse pane
cycling, automatic aspect-ratio splitting, and tab reordering. Users familiar
with GNOME Terminator expect direct single-chord shortcuts for split-pane
workflows without entering prefix mode first.

## Decision

1. **Adopt Terminator-compatible direct keybindings as built-in defaults.**
   In `crates/teatime-config/src/keybind.rs`, add direct single-chord built-in
   bindings matching GNOME Terminator's standard split, pane, tab, and window
   defaults:
   - Splits: `Ctrl+Shift+O` (`pane.split` `down` / Terminator `split_horiz`),
     `Ctrl+Shift+E` (`pane.split` `right` / Terminator `split_vert`), and
     `Ctrl+Shift+A` (`pane.split` `auto` / Terminator `split_auto`).
   - Pane focus & cycling: `Alt+Left/Right/Up/Down` (`pane.focus`),
     `Ctrl+Tab` and `Ctrl+Shift+N` (`pane.focus_next`), `Ctrl+Shift+Tab` and
     `Ctrl+Shift+P` (`pane.focus_previous`).
   - Pane resize & zoom: `Ctrl+Shift+Left/Right/Up/Down` (`pane.resize`),
     `Ctrl+Shift+X` (`pane.zoom`).
   - Pane & window lifecycle: `Ctrl+Shift+W` (`pane.close` detach),
     `Ctrl+Shift+Q` (`client.window.close`), `Ctrl+Shift+I`
     (`client.window.new`).
   - Tabs: `Ctrl+Shift+T` (`client.tab.new`), `Ctrl+PageDown` / `Ctrl+PageUp`
     (`client.tab.next` / `client.tab.previous`), `Ctrl+Shift+PageDown` /
     `Ctrl+Shift+PageUp` (`client.tab.move` `right` / `left`), `Ctrl+Alt+A`
     (`client.tab.rename`).
   Preserve existing standard and Teatime defaults (`Ctrl+Shift+C`,
   `Ctrl+Shift+V`, `Ctrl+Shift+F`, `F11`, `Ctrl+,`, `Ctrl+Shift+B`,
   `Ctrl+Shift+R`) and keep all two-chord `Prefix` (`Ctrl+B …`) bindings active
   alongside the direct shortcuts.

2. **Extend the typed action catalog and layout engine.**
   Add `pane.focus_previous`, `pane.resize { direction }`,
   `SplitDirection::Auto`, and `client.tab.move { direction }` to
   `crates/teatime-config/src/action.rs` (automatically exposing them to JSON,
   Lua, CLI `teatime action`, and `-C/--client` IPC). Implement pure layout
   operations in `crates/teatime/src/gui/layout.rs`:
   - `Pane::resize` adjusts the innermost enclosing split matching the
     requested axis by `5%` (`RESIZE_STEP = 0.05`), clamped to `[0.15, 0.85]`,
     matching Terminator's "move parent dragbar" behavior.
   - `Pane::auto_split_axis` splits along the longer rendered dimension of the
     active pane (`Axis::Horizontal` when `width >= height`, `Axis::Vertical`
     otherwise) using the tracked terminal canvas size.
   - `Pane::focus_previous` cycles leaves in reverse order;
     `Window::move_active_tab` swaps the active tab left or right within bounds.

3. **Prioritize direct and user-defined shortcuts in UI hints and intercept
   bound strokes before PTY forwarding.**
   Update `build_shortcut_hints` in `crates/teatime/src/gui/mod.rs` to prefer
   user overrides over built-ins and single-chord shortcuts over two-chord
   `Prefix` bindings. Keep keyboard interception in `dispatch_egui_events`
   ahead of widget and terminal event handling so bound strokes (including
   `Ctrl+Tab`, `Ctrl+Shift+Tab`, `Alt+Arrow`, `Ctrl+Shift+Arrow`, and
   `Ctrl+Alt+A`) never leak bytes to the PTY. Update `migrate_v1_shortcuts` so
   customized v1 `new_window`/`close_window` entries disable the updated
   built-in defaults (`Ctrl+Shift+I`/`Ctrl+Shift+Q`).

## Alternatives considered

- **Adding a selectable keybinding preset instead of changing defaults:** Keeps
  both tmux and Terminator camps separate, but adds schema/UI complexity and
  leaves out-of-the-box split shortcuts undiscovered. Because Terminator's
  direct chords do not collide with `Ctrl+B` prefix chords, supporting both
  simultaneously avoids a preset switch while remaining fully overridable in
  `config.json` and `init.lua`.
- **Adding separate `client.font.*` zoom actions for `Ctrl++`/`-`/`0`:**
  Deferred because `egui`'s built-in keyboard zoom already handles `Ctrl++`,
  `Ctrl+-`, and `Ctrl+0` interactively and `terminal.font_size` remains
  configurable in Settings, JSON, and Lua.

## Trade-offs

- `Ctrl+Shift+W` now detaches the active pane (Terminator `close_term`) instead
  of closing the entire window (`Ctrl+Shift+Q`), and `Ctrl+Shift+N` now cycles
  to the next pane instead of opening a new window (`Ctrl+Shift+I`). Users who
  prefer the previous mappings can override them in `config.json` or `init.lua`.
- `Ctrl+Shift+R` stays bound to `client.config.reload` rather than Terminator's
  terminal reset.
- Terminal applications that rely on `Alt+Arrow` or `Ctrl+Tab` will have those
  chords intercepted unless the user disables or rebinds those entries.

## tmux-style resize and tab switching

`Prefix Ctrl+Arrow` invokes the same `pane.resize` action as the direct
shortcut, including its 5% step. `Prefix l` invokes `client.tab.last`, which
switches back to the last active tab in the current window. Selecting that tab
remembers the one it came from. The history is kept in the GUI window for its
lifetime and adjusted when tabs are removed or moved. It starts fresh when a
saved layout is restored.

When a configured prefix is also the second stroke of a built-in sequence,
pressing it twice sends it through to the terminal. An explicit user binding
can override this behavior.
