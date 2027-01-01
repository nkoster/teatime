# Changelog

All notable changes to Teatime are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.1.15] - 2027-01-01

### Added

- **Live read-only viewing.** Use `teatime attach --read-only` or
  `teatime pane attach ID --read-only` (locally or over SSH) to watch a
  pane without sending input or changing its PTY size. Viewers navigate
  scrollback locally with **Page Up**, **Page Down**, **Home**, **End**
  and arrow keys, stay pinned to the original pane, and yield to
  exclusive writer attachments. Requires both peers to negotiate the
  `READ_ONLY` protocol capability.
- **UID-scoped capture and viewer sockets.** Foreground daemons accept
  `--agent-capture UID:SESSION[,SESSION...]:/path/to.sock` and
  `--viewer UID:SESSION[,SESSION...]:/path/to.sock` to grant one separate
  local Unix account capture-only or live read-only access to the first
  session published under each listed name. Clients connect with
  `--owner-uid` so both peers verify kernel UIDs before exchanging frames.

### Security

- **Breaking change.** Local and remote attachments require `RESUME_PANE`
  on both the client and running daemon. Automatic SSH recovery verifies
  the original daemon, session and pane before attaching or resizing.
  If the pane is gone, select a target again. See the
  [upgrade guide](docs/packaging.md#upgrade-and-rollback) to protect
  running sessions.
- **SSH agent forwarding disabled.** Teatime disables SSH agent forwarding
  even when `ForwardAgent yes` is configured. You can still use your local
  SSH agent to log in.
- **Two-account Linux isolation tests.** Added CI and test coverage
  verifying that a second Unix UID cannot access private daemon or desktop
  control sockets and is restricted to granted sessions and operations on
  capture and viewer sockets.

### Documentation

- Added ADRs 0038–0040 covering verified pane resume, UID-scoped capture
  grants, and live read-only viewers, and expanded the security, agents,
  protocol, remote, and packaging documentation.

## [0.1.14] - 2027-01-01

### Changed

- **Returning to live output.** A down arrow replaces the **Live** label
  in scrollback. Click the arrow or the row counter to follow new output.
  The “Scroll to bottom” tooltip appears on hover once per pane.

### Fixed

- **Midnight Commander colors.** The built-in `Teatime` theme now uses
  Terminator's Ambience palette for all 16 ANSI colors. This darkens the
  blue panels and teal menus in `mc` and also affects ANSI text in the shell.
- **Vertical alignment in single and zoomed panes.** Teatime now shares
  leftover space above and below the terminal rows in all window modes,
  just as it does in split panes.

## [0.1.13] - 2026-12-29

### Fixed

- **Fuzz smoke tests for alternate-screen snapshots.** Updated the
  `terminal` and `frames` fuzz targets and seed corpora to validate
  display projections through negotiated `ALTERNATE_SCREEN` protocol
  frames so `Snapshot` prefixes and `Update` restrictions are checked
  against the wire decoder.

## [0.1.12] - 2026-12-29

### Added

- **Mouse wheel scrolling in alternate-screen pagers.** With **Mouse
  reporting** enabled, scrolling over alternate-screen applications that
  do not request mouse tracking (such as `less` or `glow -p`) sends
  unmodified Up and Down arrows without changing pane focus. Hold Shift to
  suppress forwarding. Requires a daemon that negotiates the
  `ALTERNATE_SCREEN` protocol capability so snapshots preserve the active
  screen buffer.

### Fixed

- **Shell exit status under full display queues.** The daemon now reserves
  an attachment channel slot for `Exit` so clients still receive the final
  shell exit status after queued display output instead of seeing EOF when
  the display queue is full.
- **Non-finite mouse wheel input.** The desktop client filters non-finite
  mouse wheel deltas before egui processes them.

## [0.1.11] - 2026-12-27

### Added

- **Drag panes within a tab.** Drag a desktop pane by its six-dot grip to
  swap it with another pane or place it along an edge in the same tab while
  keeping its terminal attachment intact.
- **Enhanced keyboard modes.** Applications can request Kitty keyboard
  disambiguation or xterm `modifyOtherKeys` levels 1 and 2 in the desktop
  client. TTY attachments keep their existing input behavior.
- **Strikethrough and styled underlines.** Terminal text supports
  strikethrough and colored single, double, curly, dotted and dashed
  underlines across live output, resize and scrollback.
- **Procedural Braille and block elements.** The desktop client draws
  Braille patterns and block elements directly on the cell grid with
  uniform dot pitch across fractional cell sizes.

### Changed

- **Vertical alignment in split panes.** Split panes share leftover space
  above and below the terminal rows, keeping the cursor and mouse input
  aligned with the text.
- **Lower desktop CPU usage.** The desktop watches configuration files in
  the background, repaints idle terminals for cursor blinking only when the
  focused cursor changes visibility, and batches FreeType rows while
  reusing pane instances across repaints.

### Fixed

- **Reflow on resize.** On the primary screen, the daemon rewraps completed
  shell output above the active line when a pane resizes and restores recent
  history as space opens up. The desktop matches cached scrollback pages to
  both grid dimensions and clears stale selections when width changes.
- **Color emoji rendering.** The desktop client renders Unicode emoji
  presentation sequences and ZWJ clusters in color.

### Security

- **Atomic private Unix sockets.** The daemon and desktop control server
  now publish private Unix domain sockets atomically with mode `0600`.

## [0.1.10] - 2026-12-24

### Changed

- **Active tab styling.** Active tabs are styled as neutral elevated pills
  instead of using an accent bar, keeping the accent color reserved for
  the focused split pane border.
- **Toolbar sidebar button.** Replaced the toolbar application icon with a
  vector sidebar toggle that fills its left panel when the sidebar is open.

### Fixed

- **Double-click selection across soft wraps.** Double-clicking either part
  of a word split by automatic line wrapping selects and copies the whole
  word across visible rows. Scrollback supports this when both peers
  negotiate `SCROLLBACK_WRAPS` and the wrap width is unchanged.

## [0.1.9] - 2026-12-23

### Added

- **Multi-size and scalable application icons.** Added a scalable SVG and
  optically tuned PNG icon sizes from 16×16 to 512×512. Teatime publishes
  multi-size X11 window icons and installs the full hicolor icon set in
  packages and the Linux installer.

### Changed

- **Default dark theme renamed to Teatime.** The default dark theme is now
  **Teatime** with a `#000000` terminal background. Existing JSON and Lua
  configurations referencing `Obsidian` migrate automatically unless a
  custom `Obsidian` theme is defined.
- **Unified Classic application icon.** Removed the icon picker and runtime
  recoloring, using the Classic icon across windows, launchers, the toolbar
  sidebar button, Settings and About. Legacy `appearance.icon` entries are
  ignored on load.

### Fixed

- **History during continuous output.** The CLI and desktop now read one
  stable range across large replies when the daemon supports `HISTORY_STREAM`.
  If an unread row expires or the pane closes, the request fails without
  showing a partial result. Older daemons retain relative pagination.
- **Unicode search.** Find and `teatime search` match composed and decomposed
  accents in case-insensitive literal searches. Highlights and excerpts
  preserve the original terminal cells and text.
- **Settings layout and typography.** Settings text now matches menu
  typography and wraps long navigation labels.

## [0.1.8] - 2026-12-23

### Added

- **Experimental Linux terminal rendering.** Close all Teatime windows
  and run `TEATIME_TEXT_RENDERER=freetype-auto teatime` to try FreeType
  and HarfBuzz with your desktop font settings. Running sessions persist.
  The renderer requires desktop OpenGL 3.3. The default remains egui.
- **Display-aware text rendering.** On compatible X11 displays, the new
  renderer can use RGB or BGR subpixel smoothing. It uses grayscale on
  Wayland, at fractional scales, with translucent panes or when the display
  layout is uncertain. Set `TEATIME_TEXT_GAMMA` between `0.5` and `2.0`
  to adjust stroke weight. Values below `1.0` make thin strokes heavier.

### Changed

- **Menus, tabs and dialogs** use light hinting to sharpen the bundled
  Cantarell font at each display scale.
- **Linux GUI packages** now require FreeType and HarfBuzz at runtime.
  The Debian package declares both dependencies. The headless daemon
  remains independent of the font libraries.

### Fixed

- **Monospace font detection** now accepts fonts that lack a fixed-pitch
  flag when all 95 printable ASCII characters have the same positive width.
- **Linux builds** now link the rasterizer before its font libraries so
  GNU ld can resolve their symbols with `--as-needed` enabled.

## [0.1.7] - 2026-12-22

### Changed

- **Terminal selection colors** now swap the foreground and background of
  selected cells by default, including cells with ANSI colors. Turn off
  **Reverse selection colors** in **Settings → Themes** to use the theme's
  selection color.

### Fixed

- **Pane contents survive resizing.** When a pane shrinks, the daemon keeps
  clipped cells on both the primary and alternate screens and reveals them
  when the pane grows again. Wide characters stay intact, and
  `teatime capture` can read rows and columns retained outside the viewport.
  Existing line breaks are preserved.
- **Website installer commands** now select the advertised pre-release
  explicitly. Running the installer without a tag still selects the latest
  stable release.

### Documentation

- Added a desktop screenshot to the README and website and updated the
  roadmap with the Linux release validation criteria.
- Documented terminal resize retention and capture behavior in ADR 0024
  and the protocol reference.

## [0.1.6] - 2026-12-20

### Added

- **Daemon version reporting**: `teatimed --version` now prints the release
  and protocol versions so the Linux installer can verify both executables
  before replacing them. The daemon reads the scrollback setting only when
  started without an explicit scrollback limit.
- **Release verification and candidate workflow**: Linux tarballs now ship
  with `.sha256` checksum files. Platform validation runs manual release
  candidate builds with dependency audits, fuzz smoke tests, offline
  documentation checks, installer tests, and recorded package digests.

### Fixed

- **Pane-scoped history and search in the GUI**: History dialogs and search
  now target the attached pane and track attachment generations, preventing
  stale replies, cached rows, or highlights from carrying over across splits,
  reconnects, or reused pane IDs.
- **Shared PTY viewport sizing**: The daemon now recomputes shared row and
  column minima after detach, disconnect, or slow-client eviction—including
  when the command queue is full—and delivers replacement snapshots without
  recursion or out-of-order frames.
- **Scrollback pagination within frame limits**: Oversized styled scrollback
  slices now return complete rows within the protocol frame limit. Both the
  CLI and GUI follow short replies from the same target while rejecting
  stalled or inconsistent ranges.
- **Unicode terminal search**: Case-insensitive literal searches now match
  Greek sigma forms consistently and map matches back to original cells,
  including combining marks and wide glyphs, across both the live screen and
  scrollback.
- **Session termination race**: `Kill` now tracks each session by its first
  window generation and waits for any concurrent unpublished pane or window
  spawn to be terminated and reaped before acknowledging completion.
- **Linux installer verification and rollback**: `www/install.sh` stays on
  the latest stable release unless an explicit `--version` tag is provided,
  verifies the tarball SHA-256 and both programs' release and protocol
  versions before replacement, serializes updates, and attempts rollback on
  replacement errors.
- **Website downloads**: The landing page now defaults to the Linux tarball
  command, aligns download hints and the `install.sh` preview with the
  installer, highlights pre-release status and upgrade guidance, and aligns
  session and cleanup guarantees with daemon behavior.

### Security

- **GUI font libraries**: Replaced unmaintained `ttf-parser` and `fontdb`
  dependencies (`RUSTSEC-2026-0192`) with `fontique` and `read-fonts`,
  reusing the renderer's font stack for system font discovery and validated
  OpenType metadata inspection.

### Documentation

- Added ADRs 0017–0023 covering attachment-scoped reads, shared PTY sizing,
  scrollback slice budgets, the Linux installer, release candidates, session
  kill and pane publication coordination, and GUI font selection.
- Expanded `README.md`, `docs/packaging.md`, `docs/protocol.md`,
  `docs/architecture.md`, `docs/desktop.md`, `docs/remote.md`,
  `docs/security.md`, and `docs/configuration.md` with operational limits,
  platform coverage, upgrade and rollback procedures, SSH proxy setup, and
  pre-release guidance.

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

[Unreleased]: https://github.com/nkoster/teatime/compare/v0.1.15...HEAD
[0.1.15]: https://github.com/nkoster/teatime/compare/v0.1.14...v0.1.15
[0.1.14]: https://github.com/nkoster/teatime/compare/v0.1.13...v0.1.14
[0.1.13]: https://github.com/nkoster/teatime/compare/v0.1.12...v0.1.13
[0.1.12]: https://github.com/nkoster/teatime/compare/v0.1.11...v0.1.12
[0.1.11]: https://github.com/nkoster/teatime/compare/v0.1.10...v0.1.11
[0.1.10]: https://github.com/nkoster/teatime/compare/v0.1.9...v0.1.10
[0.1.9]: https://github.com/nkoster/teatime/compare/v0.1.8...v0.1.9
[0.1.8]: https://github.com/nkoster/teatime/compare/v0.1.7...v0.1.8
[0.1.7]: https://github.com/nkoster/teatime/compare/v0.1.6...v0.1.7
[0.1.6]: https://github.com/nkoster/teatime/compare/v0.1.5...v0.1.6
[0.1.5]: https://github.com/nkoster/teatime/compare/v0.1.4...v0.1.5
[0.1.4]: https://github.com/nkoster/teatime/compare/v0.1.3...v0.1.4
[0.1.3]: https://github.com/nkoster/teatime/compare/v0.1.2...v0.1.3
[0.1.2]: https://github.com/nkoster/teatime/compare/v0.1.1...v0.1.2
[0.1.1]: https://github.com/nkoster/teatime/compare/v0.1.0...v0.1.1
[0.1.0]: https://github.com/nkoster/teatime/releases/tag/v0.1.0
