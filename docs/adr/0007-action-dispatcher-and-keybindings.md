# 0007. Unified action dispatcher, keybinding engine and multiplexer UX

## Context

The initial desktop milestone encoded GUI actions in a private `gui::Action`
enum, stored seven fixed shortcuts in `config::Shortcuts`, and modeled window
tabs as bare `Pane` trees without tab titles, pane zooming, directional
navigation, balancing, sidebar toggling, or context menus. To support the
multiplexer workflow in `FEATURES.md` and prepare cleanly for server-owned
multiplexing (P2) and layered Lua configuration (P4), Teatime needs a single
typed action catalog and keybinding state machine independent of `egui`.

## Decision

1. **GUI-free typed action catalog (`crates/teatime/src/action.rs`).**
   Define `Action` with canonical dotted names (`pane.focus`, `pane.balance`,
   `pane.move`, `pane.move_to_new_tab`, `pane.focus_next`, `pane.zoom`,
   `pane.close`, `pane.go_to`, `pane.split`, `pane.send_key`, `client.tab.*`,
   `client.find.open`, `client.config.reload`, `client.sidebar.toggle`, and
   window/clipboard actions) plus validated structured arguments. Keeping the
   action model outside `#[cfg(feature = "gui")]` lets headless builds validate
   and inspect bindings and prepares directly for `-C/--client` IPC in P2.

2. **Two-chord prefix keybinding engine (`crates/teatime/src/keybind.rs`).**
   Model bindings as 1- or 2-stroke sequences where `Prefix` expands to the
   configured leader key (default `Ctrl+B`, configurable timeout `200–10000 ms`).
   Prefix pass-through is expressed declaratively as `Prefix Prefix` →
   `pane.send_key` rather than hardcoded special cases. In GUI prefix mode,
   bare printable characters match via `Event::Text` so shifted punctuation
   (`%`, `"`, `!`, `&`) behaves reliably across international keyboard layouts.

3. **Schema v2 migrations and source provenance (`file:line`).**
   - `config.json` advances to version `2`, replacing `shortcuts` with
     `keybindings` (`prefix`, `prefix_timeout_ms`, bounded `bindings` list up
     to 128 entries). `Config::load` migrates `v0 → v1 → v2` losslessly so
     customized v1 shortcuts become explicit overrides and disable replaced
     defaults.
   - `desktop.json` advances to version `2`, wrapping each tab in
     `Tab { title, root, zoomed }` and adding per-window `sidebar_visible`.
     `Desktop::load` migrates v1 layouts losslessly.
   - `Config::active_bindings` layers user overrides onto built-in defaults and
     records `BindingSource::Builtin` or `BindingSource::File { path, line }`,
     exposed via `teatime config bindings [--json]` and Settings → Keyboard
     shortcuts.

4. **Pure geometric pane operations and desktop UX.**
   Implement directional `pane.focus`, `pane.move`, proportional `pane.balance`,
   `pane.move_to_new_tab`, `pane.zoom`, and `pane.go_to` directly on `Pane`/`Tab`
   in `gui/layout.rs` using normalized unit rectangles so all layout operations
   are deterministic and unit-tested without a display server. Add a toggleable
   host-grouped sidebar, pane/tab context menus (including mixed-host splits),
   a `pane.go_to` numeric overlay, tab rename modal, and a live visible-screen
   find bar (`client.find.open`).

## Alternatives and trade-offs

- **Keeping `Shortcuts` alongside a second keybinding table:** Rejected to avoid
  duplicate configuration models and conflicting shortcut handlers. Lossless v1
  migration preserves existing user configs cleanly.
- **Deferring `client.find.open` entirely to P3:** Rather than shipping a stub,
  `client.find.open` searches and highlights matches on the active visible
  screen immediately, and will extend to server-side deep scrollback in P3.

## Known limitations

- Multiplexing layouts remain client-side (`desktop.json`) until P2 moves
  canonical `Session → Window → Pane` ownership and multi-client attachment
  policy into `teatimed` and `teatime-protocol`.
- `client.find.open` currently searches only the live visible terminal viewport;
  deep scrollback search belongs to P3.
