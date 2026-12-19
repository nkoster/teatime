# Changelog

All notable changes to Teatime are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [0.1.5] - 2026-12-19

### Added

- **Cursor color** can now follow the terminal text color, use the color
  saved in each theme, or use a custom color across all panes. Changes apply
  immediately from **Settings → Typography & Cursor**.
- **tmux-style shortcuts** let you resize a split with `Ctrl+B` followed by
  `Ctrl+Arrow` and switch to the last active tab with `Ctrl+B` followed by `l`.

### Fixed

- **Settings** now opens inside the terminal in fullscreen and can be closed
  with **Close settings** or Escape. It remains accessible from the menu when
  the tab bar is hidden. Settings controls fit narrow windows and have spacing
  beside their scrollbars.
- **Terminal windows** now show the active terminal's title, falling back to
  the shell path when no title is set. On X11, Teatime requests keyboard focus
  when the launch window appears.
- **Terminal links** show a pointing-hand cursor on hover. On X11, Teatime can
  request focus for the default link handler when a single window matches.
- **Toolbar buttons** stay in place on hover, and the sidebar and settings
  icons are sized to fit their buttons.

### Security

- CI audits both Cargo workspaces for known vulnerabilities and checks
  dependency licenses and sources. External GitHub Actions are pinned to
  full commit SHAs.

## [0.1.4] - 2026-12-17

### Fixed
- **Terminal selection while typing**: Keyboard input now clears the selection
  highlight in the active pane. Typing, committing IME text, and sending
  control keys all clear the highlight before forwarding input to the shell.

## [0.1.3] - 2026-12-17

### Added
- **Scroll-persistent drag selection**: Dragging past the top or bottom edge of
  a terminal pane now auto-scrolls through scrollback, and scrolling with the
  mouse wheel, touchpad, or keyboard while holding the left mouse button keeps
  extending the selection until release—including across multiple scrollback
  pages and between scrollback and the live screen. Settled selections stay
  anchored to their scrollback lines and clear on click or paste.

### Removed
- **First-run setup wizard**: Removed the first-run onboarding wizard so Teatime
  opens directly to a terminal with built-in defaults on first launch. Existing
  configuration files remain compatible—the former `onboarding_complete` field
  is ignored on load and dropped on the next settings save. Icon selection
  remains available in **Settings → General**, and CLI symlink / Linux desktop
  launcher setup remain in **Settings → Advanced**.

## [0.1.2] - 2026-12-17

### Added
- **Agent skill and hook adapters**: `teatime skill setup` now supports
  `claude`, `copilot`, `gemini`, `antigravity`, `cursor`, and `agents`
  adapters alongside `codex` and `opencode`, with corresponding startup hook
  configuration and documentation.
- **Settings About page**: Added an **About** page in the GUI Settings window
  featuring an animated ASCII logo, version information, and links to the
  website and repository.

### Changed
- **Default dark interface and Obsidian palette**: The GUI now defaults to dark
  mode (with Light and Automatic still selectable under **Settings → General →
  Color scheme**), and the default Obsidian terminal foreground is softened to
  `#AAAAAA`.
- **UI typography and context menus**: Bundled Cantarell for sharper UI
  typography and refined terminal context menu layout and width.

### Fixed
- **Right-click context menu during mouse reporting**: Right-clicking a
  terminal pane now opens Teatime's context menu even when an application
  requests mouse reporting. Added a **Report right-clicks** setting
  (`mouse_reporting_right_click`) under **Settings → Terminal & Scrollback** to
  forward right-clicks to terminal applications (with Shift-right-click opening
  Teatime's menu).
- **Terminal selection behavior**: Drag selection trims trailing whitespace on
  each line while preserving indentation and internal spaces, and stale
  selection highlights are cleared when scrolling or pasting.
- **Backward tab stops (`CSI Z`)**: `teatimed` now honors backward tab stops in
  the server terminal model so incremental prompt redraws preserve cursor
  position and existing text, including across split sequences, repeated tab
  stops, and screen margins.
- **Website asset caching**: Cache-busted website stylesheet and scripts per
  release version and read the release version from `www/index.html`.

## [0.1.1] - 2026-12-17

### Added
- **GUI file drag-and-drop**: Dropping files from a file manager onto a Teatime
  window pastes their shell-quoted local paths into the active terminal pane,
  respecting bracketed paste and multiline paste confirmation (supported on
  platforms where `winit` emits file drop events, such as X11 and macOS).

### Fixed
- **Synchronized PTY output (`CSI ? 2026 h` / `l`)**: The daemon now holds the
  visible screen, scrollback pages, and terminal metadata until a synchronized
  redraw completes, preventing tearing and flicker in TUI applications. Pending
  output flushes automatically after a 250 ms deadline, on resize, or at shell
  exit while continuing to answer PTY queries during redraws.
- **Website and installer**: Aligned release download URLs and documentation
  links, refined landing page copy, and added pre-release fallback tag
  resolution to `www/install.sh`.

## [0.1.0] - 2026-12-16

### Added
- Initial release of Teatime, a native Rust terminal emulator and persistent
  session multiplexer.
- Headless daemon (`teatimed`) owning PTYs, child process groups, VT state
  machines, sessions, windows, split panes, bounded scrollback, and server-side
  search.
- Native desktop GUI and headless CLI (`teatime`) with tabs, split panes,
  built-in and custom themes, Lua configuration (`init.lua`), live settings,
  double-click selection, middle-click paste, clickable terminal links, and
  UID-verified client IPC.
- Remote session connectivity over OpenSSH and Tailscale SSH (`tailscale://`),
  multi-client attach with backpressure, and Linux release packaging (tarballs
  and `.deb`).

[0.1.5]: https://github.com/nkoster/teatime/compare/v0.1.4...v0.1.5
[0.1.4]: https://github.com/nkoster/teatime/compare/v0.1.3...v0.1.4
[0.1.3]: https://github.com/nkoster/teatime/compare/v0.1.2...v0.1.3
[0.1.2]: https://github.com/nkoster/teatime/compare/v0.1.1...v0.1.2
[0.1.1]: https://github.com/nkoster/teatime/compare/v0.1.0...v0.1.1
[0.1.0]: https://github.com/nkoster/teatime/releases/tag/v0.1.0
