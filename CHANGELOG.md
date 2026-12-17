# Changelog

All notable changes to Teatime are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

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

[0.1.1]: https://github.com/nkoster/teatime/compare/v0.1.0...v0.1.1
[0.1.0]: https://github.com/nkoster/teatime/releases/tag/v0.1.0
