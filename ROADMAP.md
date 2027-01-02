# Teatime roadmap

**Latest pre-release · v0.1.15 · Roadmap updated 2027-01-02**

**Next, build the [headless soak test](#headless-soak-test)** for `teatimed`
to establish a baseline for resource use and input latency. The built-in
`Teatime` theme now matches [Midnight Commander colors in Terminator](#midnight-commander-colors).

The next release milestone is to validate one Linux candidate on **x86_64
and aarch64**. The [support matrix](docs/packaging.md#support-matrix)
describes what has been verified for each platform and transport.

In v0.1.11, you can [drag desktop panes within a tab](#p6-native-desktop).
The daemon [rewraps completed output on resize](#p3-terminal-and-scrollback)
and the desktop refreshes scrollback and clears stale selections.
The [GUI refactoring, idle repaint changes and FreeType batching](#p12-maintenance-and-performance)
are complete. Executable protocol examples and latency measurements remain open.

| Milestone | Status | Scope |
| --- | --- | --- |
| [P0–P8](#product-milestones) | Core features implemented, follow-ups open | Core features, native desktop, remote access and automation |
| [P9](#p9-reliability-and-release-preparation) | Implemented in v0.1.6 | Correctness fixes, installer, documentation and candidate workflow |
| [P10](#p10-linux-release-validation) | Open | Establish the headless baseline, validate the candidate packages and record the joint release decision |
| [P11](#p11-history-and-unicode-search) | Implemented in v0.1.9 | Stable History results during output and equivalent Unicode spellings |
| [P12](#p12-maintenance-and-performance) | In progress | GUI refactoring, idle repaints and FreeType batching complete. Protocol examples and latency open |
| [P13](#p13-additional-platforms) | Proposed | Native macOS and FreeBSD validation |
| [P14](#p14-terminal-font-rendering) | X11 matrix verified | Physical display transitions, readability and rendering performance still to test |
| [P15](#p15-protocol-security) | Complete on Linux | SSH agent forwarding disabled, verified pane recovery, two-account isolation tests, restricted captures and live read-only attachments |
| [P16](#p16-session-discoverability-and-naming) | Complete | Human-friendly `teatime list`, `SESSION_INFO` metadata, short default GUI names (`AUTO_SESSION_NAME`) and `teatime rename` (`SESSION_RENAME`) |
| [P17](#p17-portable-remote-deployment) | Implemented (live cross-arch SSH checks open) | Static musl CI builds, two-stage cross-arch bundling, standalone musl archives, automatic SSH payload selection, ADR and docs complete; live Debian/Alpine cross-arch checks remain under acceptance criteria |

[PROJECT.md](PROJECT.md) describes the design goals and the
[development phases](docs/roadmap.md) give the high-level sequence.
[FEATURES.md](FEATURES.md) records the original reference inventory.
Use the [changelog](CHANGELOG.md) for changes by version. The
[original gap analysis and P0–P8 plan](https://github.com/nkoster/teatime/blob/908b0d71677296b9126da787d9b06e847fc38ef5/ROADMAP.md)
preserves the pre-P0 inventory, design alternatives and original acceptance
criteria. Its feature counts describe the starting point.

## P10 Linux release validation

The proposed first stable release covers local sessions and OpenSSH on
Linux. Tailscale SSH remains experimental pending a live tailnet test.
macOS and FreeBSD have packaging scripts and remain unsupported.

### Headless soak test

- [ ] **Automate the workload.** Start a foreground `teatimed` release build
  with a private temporary directory and Unix socket. Run eight concurrent
  sessions for one hour. Keep some shells producing continuous output while
  clients page through and search scrollback, resize terminals, disconnect
  and reattach. Repeatedly close and replace other sessions.
- [ ] **Check session continuity and cleanup.** Verify that reattaching
  restores the same shell PID and current screen. Check that closed sessions
  release their children and names. After closing all sessions, compare
  process and descriptor counts with the idle baseline, then verify clean
  daemon shutdown.
- [ ] **Measure the daemon.** Sample CPU use, resident memory, open file
  descriptors and child process counts at idle, during warm-up, throughout
  sustained load and after cleanup. Measure p50 and p95 latency from sending
  input over the socket to receiving the corresponding screen update. Use a
  unique response from the child so terminal echo cannot satisfy the probe.
- [ ] **Generate a report automatically.** Record the commit, host, workload
  settings and command needed to repeat the run. Include the time series,
  latency percentiles, timeouts and failed checks. Flag sustained growth
  after scrollback fills, stalls and resources left behind. Investigate
  anomalies before using the run as a baseline for [P12](#p12-maintenance-and-performance).

### Candidate checklist

- [ ] **Build one candidate.** Run [Platform validation](.github/workflows/platforms.yml)
  manually on the selected commit. Check both native Linux builds and
  downstream packaging stages, desktop, glibc headless and static musl checks,
  installer and documentation checks, both fuzz targets and both dependency
  audits. Verify the [candidate manifest](docs/packaging.md#build-a-candidate)
  against the run summary, then check all ten versioned files (desktop
  tarballs, `.deb` packages, standalone musl tarballs and checksum sidecars)
  against the manifest. Use those files throughout the review.
- [ ] **Install, upgrade and roll back.** Test the tarball and Debian package
  on clean systems for both architectures. Check runtime libraries, launcher,
  configuration and both executable versions. Follow the
  [upgrade and rollback procedure](docs/packaging.md#upgrade-and-rollback)
  in both directions. Check shell PIDs with mixed client and daemon versions
  and verify that an explicit daemon stop ends the sessions.
- [ ] **Exercise X11 and Wayland separately.** Record the compositor and
  rendering environment. Check first launch, regular and bold text, scaling,
  focus, input, selection, clipboard, splits and multiple windows.
  [Rearrange panes](docs/desktop.md#rearranging-panes) in a tab with local
  and SSH sessions. Verify that each attachment keeps its original shell.
  After closing or forcibly stopping the client, reconnect and check shell PIDs
  and screen contents against the [desktop criteria](docs/desktop.md#desktop-acceptance-criteria).
- [ ] **Run interactive applications.** Exercise Bash, Zsh, Vim, Neovim,
  less, htop and interactive SSH. Check resize, alternate screen, mouse input,
  wide characters, paste and restoration of the original TTY settings.
  At an idle shell prompt, narrow and widen the window after `ls -l`.
  Check [line wrapping, scrollback and selection](#p3-terminal-and-scrollback).
- [ ] **Exercise concurrent clients.** Mix viewport sizes, scroll during
  output and disconnect a client. Race session termination against splits
  and new windows. Check the surviving viewports, shell cleanup, immediate
  name reuse and final session and descriptor counts.
- [ ] **Interrupt a live OpenSSH connection.** With the active pane unchanged,
  verify that reconnect restores the same shell and a fresh snapshot without
  replaying input. Check shell exit and explicit refusal separately. See
  [remote recovery](docs/remote.md#test-and-attach).
- [ ] **Repeat the [headless soak test](#headless-soak-test)** with the
  candidate packages on both architectures. Compare runs on the same host
  with the same workload and keep the reports with the candidate manifest.
- [ ] **Review and decide.** Record the support scope, test results, accepted
  limitations and release notes. The maintainer and reviewer must both
  approve the same commit, version and manifest SHA-256 before publication.
  A changed commit, rebuild or lost packages require a fresh review under
  the [publishing procedure](docs/packaging.md#publishing).

Before promoting [Tailscale SSH](docs/remote.md#tailscale-ssh) beyond
experimental status, test it on two authorized nodes. Verify allowed access,
policy refusal and recovery after an interruption. Current automated tests
use a simulated Tailscale CLI.

### Earlier verification

These results come from different development commits. The checklist above
tracks the packages selected for release.

| Commit | Evidence from 2026-12-20 |
| --- | --- |
| `19c4012` | All seven interactive applications restored the primary screen and TTY settings on Linux x86_64. The htop 3.3.0 filter stopped at a pasted wide character, also reproduced in a direct PTY. The SSH exercise used a local server. |
| `b63aee2` | On Linux x86_64, 360 split races and 360 new-window races with session termination left no surviving shells. The session name was immediately reusable in every round. |
| `e935b42` | [Native Linux builds](https://github.com/nkoster/teatime/actions/runs/50674684490), [fuzz smoke tests](https://github.com/nkoster/teatime/actions/runs/50674684500) and [dependency audits](https://github.com/nkoster/teatime/actions/runs/50674684525) passed. Local X11 and Wayland checks used virtual displays and software rendering on x86_64. |

## Product milestones

The [five-crate workspace](docs/architecture.md) uses
[protocol v1](docs/protocol.md) with negotiated capabilities. The headless
daemon owns sessions, server windows and panes, PTYs, processes, terminal
state and scrollback. Clients own presentation and interaction. The original
decisions cover the [headless runtime](docs/adr/0001-headless-runtime.md),
[wire encoding](docs/adr/0002-wire-encoding.md), [terminal model](docs/adr/0003-terminal-model.md)
and [process cleanup guarantees](docs/adr/0004-bounded-lifecycle.md).

A [desktop split](docs/desktop.md#splits-and-attachments) opens a separate
named session. A server split adds a pane to the same session. An existing
attachment keeps its shell when another client selects a pane. Reconnecting
by session name selects the pane active at that time.

The acceptance criteria below describe behavior to check when changing each
feature. Open proposals and deferred alternatives are separate from the
[Linux candidate checklist](#candidate-checklist).

| Area | Related work |
| --- | --- |
| [P0 · CLI and daemon lifecycle](#p0-cli-and-daemon-lifecycle) | Headless operation and SSH targets |
| [P1 · Actions and bindings](#p1-actions-and-bindings) | Desktop actions and proposed TTY prefix support |
| [P2 · Multiplexing](#p2-multiplexing) | Shared panes, GUI control and proposed creation options |
| [P3 · Terminal and scrollback](#p3-terminal-and-scrollback) | Terminal compatibility, rendering and synchronization |
| [P4 · Configuration](#p4-configuration) | Lua, migration and desktop integration |
| [P5 · Remote sessions](#p5-remote-sessions) | Reconnect, remote installation and experimental Tailscale SSH |
| [P6 · Native desktop](#p6-native-desktop) | Layout, pane dragging, dialogs and terminal space |
| [P7 · Automation and distribution](#p7-automation-and-distribution) | Agent adapters, scripting and platform validation |
| [P8 · Keyboard workflows](#p8-keyboard-workflows) | Direct shortcuts, prefix bindings and focus |

### P0 CLI and daemon lifecycle

[ADR 0006](docs/adr/0006-server-lifecycle-and-cli.md) defines the shared
CLI and desktop transport. Both builds accept local paths, `unix://` URIs,
configured host labels and SSH targets through `-S/--server`. The headless
CLI uses the same remote `teatime proxy` as the GUI. In v0.1.11, the
daemon and GUI [publish private Unix sockets](crates/teatime-unix/src/lib.rs)
atomically with mode `0600` (commit `9a266f2`).

**Acceptance criteria**

- Exercise `teatime server run` and `teatimed --foreground`, detached
  `start`, bounded log rotation and `logs --follow`. Check Linux user
  service installation and removal with `install` and `uninstall`.
- Check that negotiated `SERVER_CONTROL` reports PID, uptime and session
  counts. Verify the selected socket and protocol version. After local
  `stop`, check shell reaping and socket removal separately from the
  shutdown acknowledgement. Test a stale socket and a competing daemon.
- Cover `--autostart`, `--autostart=false`, `--no-autostart`, `--timeout` on
  connections and requests, `--color`, repeated `-v`, subcommand help, JSON output
  and invalid flags. Run the [CLI tests](crates/teatime/tests/commands.rs)
  with and without the GUI. Exercise remote session commands and check that
  failed SSH handshakes surface bounded diagnostics.

**Deferred decision.** Revisit `clap` if maintaining the handwritten
[parser](crates/teatime/src/cli.rs) becomes costly. Compare subcommand help,
error handling, dependency features and headless build size first.

### P1 Actions and bindings

The GUI, configuration loader and CLI share a [typed action catalog](crates/teatime-config/src/action.rs).
[ADR 0007](docs/adr/0007-action-dispatcher-and-keybindings.md) introduced
one- and two-stroke bindings, prefix timeouts and binding provenance.

**Acceptance criteria**

- Test directional focus and movement, focus cycling, balance, zoom,
  numbered jumps, splitting on a selected host, moving a pane to a new
  tab and closing a view. Detaching a view must leave its shell running.
- Exercise tab creation, indexed selection, next and previous, rename and
  close. Save and reload a [desktop layout](crates/teatime/src/gui/layout.rs)
  and compare tab titles, split proportions, zoom, sidebar visibility and
  session identities. Check local, SSH and mixed-host tab labels.
- Exercise Find, configuration reload, sidebar toggle and pane and tab
  context menus. Verify host grouping, connection status and discovery of
  detached sessions through the session picker.
- Test prefix timeout, `Prefix Prefix` pass-through via `pane.send_key`,
  conflicts and overrides. Compare action arguments and binding sources
  in Settings and `teatime config bindings`, including file and line for
  user-defined bindings.

**Open proposals**

- Extend configurable prefix handling to TTY attachments. Today
  [TTY input](crates/teatime/src/main.rs) reserves `Ctrl-]` for detach
  and forwards ordinary input. Define which actions work without a GUI
  and test timeout, pass-through, custom prefixes and detach. Preserve
  ordinary shell input for users who rely on the current behavior.
- Evaluate showing detached sessions directly alongside open views in
  the host sidebar. Check that the same name on different hosts resolves
  to the intended session and that unavailable hosts are distinguishable
  from hosts with no sessions.

### P2 Multiplexing

[ADR 0008](docs/adr/0008-server-multiplexing-and-client-ipc.md) extends
protocol v1 with `MULTIPLEX` and `MULTI_ATTACH`. Each daemon owns its
session, window and pane trees. The desktop can combine views from different
hosts. Each GUI exposes a separate, same-UID control socket under
`$XDG_RUNTIME_DIR/teatime/clients/`.

**Acceptance criteria**

- Exercise layout queries, splits, new windows, pane selection, resizing,
  renaming and closing by ID. Preserve legacy named sessions and exclusive
  attachment. Validate active IDs and reject duplicate and oversized trees.
- Share a pane between clients with different sizes. Compare `stty size`
  with the snapshots after resize, detach, disconnect and slow-client
  eviction. Check synchronized output, continued input and independent
  backpressure. Verify shell cleanup on pane exit, session kill and daemon
  shutdown in the [headless suite](crates/teatimed/tests/headless.rs).
- Discover clients with `teatime clients`. Dispatch a live action using
  `-C/--client` by ID and by label. Check ambiguous targets, peer UID
  isolation and rejection of malformed or oversized [control messages](crates/teatime/src/control.rs).

**Open proposals**

- Evaluate explicit initial working directories and validated login-shell
  choices for session and pane creation. Current Linux inheritance uses a
  source pane on the same daemon. The [trust boundary](docs/security.md)
  excludes client-supplied executable paths, environments and directories
  on the wire. Document validation and rejection behavior before extending it.
- Evaluate configurable session and pane limits within explicit memory
  ceilings. Current [limits](docs/architecture.md#operational-limits) are
  16 sessions, 16 windows per session, 16 panes per window and 64 panes
  per daemon. Test exhaustion, cleanup and compatibility with older readers
  before raising any protocol bound.

### P3 Terminal and scrollback

[ADR 0009](docs/adr/0009-deep-scrollback-search-and-terminal-fidelity.md)
describes the server-owned history buffer, terminal metadata and rendering
trade-offs. The daemon retains 10,000 rows per pane by default, configurable
from 0 to 50,000, with a 16 MiB limit on stored row data per pane.

**Selection and resize**

- **v0.1.10.** Double-clicking a word selects it across visible soft wraps.
  In scrollback this requires negotiated `SCROLLBACK_WRAPS` and a matching
  wrap width. Explicit newlines remain word boundaries. See
  [ADR 0028](docs/adr/0028-scrollback-wraps.md).
- **v0.1.11.** On the primary screen, the daemon rewraps completed
  output above the active logical line and restores recent history as
  space opens up. The shell controls the input line. The alternate screen
  keeps its physical layout. If restoration could reuse line numbers, the
  daemon invalidates the pending History stream. [ADR 0029](docs/adr/0029-primary-screen-reflow.md)
  documents the limits on history restoration.
- The desktop checks both rows and columns before reusing a cached
  [scrollback page](crates/teatime/src/gui/terminal/scrollback.rs) or
  accepting a reply. A width change clears the selection so copying
  cannot use stale coordinates.

**Acceptance criteria**

- Narrow and widen a pane after a command finishes. Check explicit line
  breaks, wide glyphs, styles and restored rows in the
  [resize snapshots](crates/teatimed/tests/headless.rs). Resize while
  scrolled back, then [select and copy the rewrapped text](crates/teatime/src/gui/terminal/selection/tests.rs).
- Exercise keyboard and wheel scrolling, styled history, selection and copy.
  Search retained rows and the live screen with exact, case-insensitive
  and regex queries. Verify bounded matches, forward and reverse navigation,
  highlights and jumps to the correct terminal cells. See [P11](#p11-history-and-unicode-search)
  for the pagination and normalization checks.
- Check alternate screen restoration, mouse reporting, bracketed paste,
  wide and combining characters, dim and italic text, device replies and
  synchronized redraw. At up to 500 rows by 1,000 columns, keep responses
  within 4 MiB. Check sanitized OSC 2 titles and validated OSC 8 links.
  Opening a link requires a user action.
- Compare parser and display-diff throughput and GUI frame latency before
  and after optimizations on busy output and large grids. Check glyph
  positions across color boundaries, font fallback and scaling changes.

**Implemented in v0.1.11**

- [x] Extend the [automated PTY suite](crates/teatimed/tests/compatibility/apps.rs)
  to Zsh, Vim, Neovim and htop. Check resizing, bracketed paste, mouse input,
  wide-character search, screen recovery and TTY settings. Run
  `cargo test -p teatimed --test compatibility` to repeat the checks.
  Missing programs produce a skip notice. Linux CI installs all four.
- [x] Support Kitty escape-code disambiguation (flag 1) and xterm
  `modifyOtherKeys` levels 1 and 2 for desktop input. Test mode queries,
  nested changes, reset and legacy input. TTY attachments continue to
  forward bytes from the outer terminal. [ADR 0030](docs/adr/0030-terminal-input-and-decoration.md)
  records the unsupported keyboard features.
- [x] Preserve strikethrough and colored single, double, curly, dotted and
  dashed underlines across snapshots, updates, resize and scrollback.
  [Protocol v1](docs/protocol.md#keyboard-modes-and-text-decoration) negotiates
  the extensions separately. Older clients receive straight underlines.

**Rendering.** The GUI batches backgrounds and anchors glyphs to terminal
columns. [P14](#p14-terminal-font-rendering) covers glyph caching, shaping
and display scaling while preserving cell alignment and cursor placement.
Keep `cosmic-text` as an alternative for comparison.

**Deferred protocol choices.**
Use [P12 measurements](#p12-maintenance-and-performance) to decide whether
to revisit screen cloning and client-side ANSI parsing. Compare structured
cell deltas or a different terminal model with the current ANSI projection,
including TTY support, resynchronization cost and wire compatibility.

### P4 Configuration

[ADR 0010](docs/adr/0010-layered-configuration-and-lua.md) puts validation,
XDG storage, migrations and binding provenance in `teatime-config`. The
CLI and GUI apply defaults, `config.json` and then `init.lua`. The independent
daemon has no Lua dependency. A restricted Lua 5.4 VM provides
`teatime.config`, `teatime.bind`, `teatime.theme` and `teatime.remote`.

**Acceptance criteria**

- Test schema upgrades, atomic writes and conflicting edits. Verify Lua
  precedence, effective binding arguments and file and line information.
  Exercise the file watcher and `client.config.reload` on replacement and
  removal of either file. Reject malformed, looping and over-budget Lua
  while retaining the last valid settings and live attachments.
- Compare preview and applied results for all three [import formats](docs/configuration.md#import-settings)
  using the [CLI migration tests](crates/teatime/tests/commands.rs).
  Cover tmux prefix, bindings, history and mouse settings, Ghostty fonts,
  palettes, opacity and themes, and Herdr bindings and mouse settings.
  Report skipped directives, preserve unrelated preferences and ensure
  `teatime config migrate` with `--dry-run` leaves files unchanged.
- Verify that first launch opens a terminal with built-in defaults. The
  [v0.1.3 change](CHANGELOG.md#013---2026-12-17) retired the setup wizard.
  The import command can discover existing
  source files. Windows and the launcher use the Classic icon. Advanced settings
  offer the CLI symlink and Linux launcher and preserve existing files.

### P5 Remote sessions

[ADR 0011](docs/adr/0011-remote-transport-and-tailscale.md) keeps the daemon
on a private Unix socket. Both OpenSSH and Tailscale SSH run the same proxy.
An established TTY or desktop attachment with [verified pane identity](docs/adr/0038-verified-pane-resume.md)
retries transient transport loss with exponential backoff and jitter for up to 60 seconds.

**Acceptance criteria**

- Exercise `teatime remote` add, list, remove, test and install. Check the
  [proxy prerequisite](docs/remote.md#prepare-the-destination), explicit
  replacement confirmation, Linux architecture, SHA-256, execution and
  protocol checks before replacing the remote binary. Exercise optional
  user service setup separately.
- Interrupt the proxy. Keep the last screen visible with reconnect status,
  discard input during recovery and resume on a fresh snapshot. Test
  cancellation, retry expiry, missing sessions and explicit refusal.
  The [proxy loss test](crates/teatime/tests/restore.rs) uses a local
  stand-in. [P10](#p10-linux-release-validation) covers live validation.
- Exercise `teatime server tailscale` status, auth, enable and disable.
  Verify node identity and policy refusal on a live tailnet before
  expanding support. Keep the experimental status visible until then.
- Check untrusted output, escape filtering and resource limits against the
  [threat model](docs/security.md). Run [frame and terminal fuzz tests](.github/workflows/fuzz-smoke.yml)
  and [protocol and layout property tests](crates/teatime-protocol/tests/properties.rs).
  Review authentication, authorization and parser coverage before introducing
  any transport outside the SSH boundary.

### P6 Native desktop

The [optional desktop](docs/adr/0005-native-desktop.md) uses eframe, winit
and Glow. The client owns themes, appearance, native windows and layout.
The [desktop guide](docs/desktop.md#desktop-acceptance-criteria) describes
the first-launch, layout and integration checks.

**Implemented in v0.1.11**

- [x] [Drag panes within a tab](docs/desktop.md#rearranging-panes) to swap
  views or place one along any edge of another. Commit `0294186` keeps
  previews local to the window and preserves attachments. Moving between
  tabs or native windows is outside the [design](docs/adr/0035-desktop-pane-drag.md).
- [x] Center full terminal rows vertically in split panes. Commit `81e6bfe`
  keeps painting and mouse coordinates aligned without changing the PTY size.

Development checks on Linux x86_64 used Xephyr for X11 and nested Muffin
for Wayland at 100% and 120% UI scale. Local shell PIDs, pane IDs and
attachment counts stayed stable. The preview caused no resizes. The
[release checklist](#candidate-checklist) still covers mixed local and SSH
sessions on both Linux architectures.

**Acceptance criteria**

- Check neutral light and dark palettes, legible contrast in Classic and
  Glass, consistent spacing, typography, focus and hover states, and live
  theme preview. Verify saved theme names, import and export remain usable.
- Compare visible terminal rows and columns at a fixed window size and
  scale. Exercise a single compact bar above, below, left and right,
  configurable padding, single-tab auto-hide and thin split dividers.
  Check that the active pane stays identifiable and moving the bar
  preserves the layout and attachments.
- [Check pane dragging](docs/pane-drag-and-drop.md#acceptance-tests) with
  unequal splits, scrollback and inactive panes. Verify cancellation,
  focus after release, final `stty size` and saved layout restoration.
- Open Find, prefix hints, pane numbers, reconnect indicators and transient
  messages. Verify that overlays leave the PTY dimensions unchanged.
- Exercise the grouped settings window, host sidebar and pane and tab
  context menus, including shortcut hints. Check Enter, Escape and explicit
  cancellation in the session picker, tab rename, session termination,
  multiline paste and History dialogs. Cancelling must never end a session
  or send a pending paste.

#### Midnight Commander colors

Implemented in the unreleased build. The built-in `Teatime` theme uses
Terminator's Ambience [ANSI palette](crates/teatime-config/src/config.rs).

| Area in `mc` | Previous Teatime | Teatime and Terminator |
| --- | --- | --- |
| File panels (ANSI blue, 4) | `#6AA3F8` | `#3465A4` |
| Menu bar, file selection and function keys (ANSI cyan, 6) | `#5EC4D4` | `#06989A` |

- [x] Verified light text (`#EEEEEC`) on blue and teal, dark labels
  (`#2E3436`) on teal and yellow text (`#FCE94F`) on the dark selected
  menu row (`#2E3436`).
- [x] Compared Teatime and Terminator 2.1.3 at full opacity using `mc`
  4.8.30, the default skin, the same directory and a 96×28 grid. Checked
  both panels, borders, headings, selected file and function keys, then
  opened F2 and moved the selection down one entry.
- [x] Added a palette regression test and checked all 16 ANSI foregrounds
  on black. The change affects every application using the `Teatime` theme.
  Other themes, user palettes, indexed colors 16–255 and true color are unchanged.

### P7 Automation and distribution

[ADR 0012](docs/adr/0012-agent-skill-and-hook-registry.md) separates
provider-specific setup from the shared CLI. The negotiated `AGENT_IO`
capability supports bounded capture and one-shot input without a temporary
attachment or resize.

**Acceptance criteria**

- Verify one JSON result per successful management command and useful
  stderr and exit codes on failure. Cover sessions, windows, panes, GUI tab
  actions, config, migration and remote hosts. Check capture limits,
  truncation reporting and `pane send-key` and `pane send-text` against
  the intended pane. Acknowledgement means the daemon queued input.
- Run `teatime skill setup` with a private temporary home for each
  [adapter](docs/agents.md). Verify the default Codex target, explicit
  `--agent` selection, read-only `--check`, fresh installs, content hashes,
  repeat runs reporting `unchanged`, hook merging and `skipped` for adapters
  without hooks. Preserve unrelated files. Include migration and remote
  setup workflows in each installation.
- Check Linux desktop assets, tarballs and Debian packages on both native
  architectures under [P10](#p10-linux-release-validation). The original
  macOS and FreeBSD validation work remains open under [P13](#p13-additional-platforms).

### P8 Keyboard workflows

[ADR 0013](docs/adr/0013-terminator-default-keybindings.md) adds direct
Terminator-compatible shortcuts alongside the configurable prefix. The
[default binding tables](docs/configuration.md#default-keybindings) list
the individual chords. The [binding engine](crates/teatime-config/src/keybind.rs)
and [desktop dispatcher](crates/teatime/src/gui/actions.rs) share the action catalog.

**Acceptance criteria**

- Test `Ctrl+Shift+O` for a down split, `Ctrl+Shift+E` for right and
  `Ctrl+Shift+A` for automatic splitting. Automatic splits go right when
  width is at least height and down otherwise. Check directional focus,
  both cycling directions, zoom and pane detach.
- Check that `pane.resize` adjusts the nearest matching split by five
  percentage points within 15–85%. Exercise direct and prefix shortcuts
  and CLI dispatch to a running GUI. Verify that `client.tab.move` stops
  at either end and previous-tab history survives reorder and removal.
- Test tab creation, selection, rename and navigation, new and closed
  windows, clipboard, Find, fullscreen, sidebar, settings and reload.
  Bound strokes must reach the intended action before widget focus
  traversal or PTY forwarding. Check for duplicate or conflicting defaults.
- Respect user overrides in menu hints, then prefer direct shortcuts over
  prefix sequences. Compare Settings and CLI binding lists. Preserve
  customized shortcuts across the v1 to v2 migration, later schema
  upgrades, JSON and Lua overrides and external imports.

### Desktop input regressions (highest priority)

The original desktop regression fixes are complete. Keep these checks when
changing keyboard handling, layout or scrolling.

- With at least three panes, repeated `Ctrl+Tab` and `Ctrl+Shift+Tab` cycle
  in both directions and wrap. Each selected terminal receives input immediately.
- A keyboard split in either direction focuses the new terminal without a click.
- Wheel and touchpad scrolling follow the input direction and distance.
  New output preserves the top visible row while it remains available.
  Scrolling to the bottom resumes live output. Older daemons lack the stable
  line numbers used by [anchored scrolling](docs/adr/0014-anchored-scrollback.md).

Later desktop changes added [working directory inheritance](docs/adr/0015-inherit-shell-working-directory.md)
on Linux when the source shell directory is available, and
[one desktop owner per local socket](docs/adr/0016-single-owner-desktop-launch.md)
so a second launch opens a new window without restoring the same layout twice.

## P9 Reliability and release preparation

The [v0.1.6 changes](CHANGELOG.md#016---2026-12-20) cover the following
fixes and release tooling.

- **Pane identity.** History, Find and scrolling use the attached pane ID
  when available and discard stale replies. Older daemons can only resolve
  the session name. See [ADR 0017](docs/adr/0017-attachment-scoped-reads.md).
- **Shared terminal size.** After detach, disconnect or eviction of a slow
  client, the daemon recomputes the minimum rows and columns independently
  and updates the remaining clients. See [ADR 0018](docs/adr/0018-shared-pty-size.md).
- **History and search.** The CLI and desktop follow short replies containing
  whole stored rows within the 4 MiB frame limit. Case-insensitive literal
  search matches all Greek sigma forms and highlights the original cells.
  See [ADR 0019](docs/adr/0019-scrollback-slice-budget.md) and the
  [search rules](docs/protocol.md#scrollback-and-search).
- **Linux installation and review.** The installer verifies the archive and
  both binaries and attempts rollback on replacement errors. Pre-releases
  require an explicit tag. The manual workflow assembles a candidate for
  review. See [ADR 0020](docs/adr/0020-linux-installer.md) and
  [ADR 0021](docs/adr/0021-linux-release-candidates.md).
- **Session termination.** A successful kill waits for shell cleanup even
  when a split or new window is starting. See [ADR 0022](docs/adr/0022-session-kill-and-pane-publication.md).
- **Font selection.** The desktop uses Fontique and read-fonts for regular
  and bold faces. See [ADR 0023](docs/adr/0023-gui-font-selection.md).
- **Documentation.** The [first session walkthrough](README.md#try-a-persistent-shell),
  [operational limits](docs/architecture.md#operational-limits) and package
  guide cover session lifetime and upgrade behavior. CI checks
  [local links and configuration examples](.github/workflows/test_docs.py).

## P11 History and Unicode search

[ADR 0027](docs/adr/0027-stable-history-and-unicode-search.md) records
the protocol decision, compatibility limits and search benchmarks.

- [x] **Keep History stable during continuous output.** The CLI and desktop
  negotiate `HISTORY_STREAM` for a single pane and absolute line range.
  They preserve complete rows and ANSI styling across 4 MiB frames or
  report failure without partial output. Tests cover growth, eviction,
  pane closure, interruptions and older daemons.
- [x] **Match equivalent Unicode spellings.** Case-insensitive literal
  search uses NFC on screen and in history. Tests cover both spellings of
  `é`, original excerpts, wide cells, reordered accents, and unchanged
  case-sensitive and regex behavior. The benchmark covers ASCII and mixed
  Unicode rows.

## P12 Maintenance and performance

- [x] Split the desktop and terminal modules while preserving layout,
  input and attachment regression tests. Commit `b1ec9c2` separated
  [desktop controls, sessions and window rendering](crates/teatime/src/gui/mod.rs).
  Commit `63ef0e2` separated [terminal input, rendering, scrollback,
  selection and attachment handling](crates/teatime/src/gui/terminal.rs).
- [ ] Add executable [protocol](docs/protocol.md) examples and run them in
  CI alongside the existing documentation checks.
- [ ] Use the [headless soak test](#headless-soak-test) to compare daemon
  resource use and socket round-trip latency across builds on the same host
  before changing scheduling or copying. The existing
  [terminal benchmark](crates/teatimed/benches/terminal.rs) excludes socket
  and GUI costs.
- [ ] Separately measure p50 and p95 latency from input to visible desktop
  output with multiple clients and concurrent searches. The headless
  measurement ends before rendering.

### CPU reduction paths (maximized terminal workloads)

Both client changes were measured on X11 with Mesa llvmpipe and a
189 × 53 terminal grid. The tests compared release builds at idle with
cursor blinking on and off and with interactive `top -d 1`. They tracked
window updates and measured GUI and daemon CPU use separately.

- [x] **Eliminate unnecessary repaints.** The background
  [preference watcher](crates/teatime/src/gui/preferences.rs) wakes the UI
  when `config.json` or `init.lua` changes. [Cursor blinking](crates/teatime/src/gui/terminal/view.rs)
  schedules the next 500 ms visibility change. The
  [X11 measurements](docs/adr/0031-idle-repaints.md) recorded no idle
  updates with a hidden, unfocused or non-blinking cursor and verified
  external edits across open windows.
- [x] **Reduce FreeType rendering costs.** The Linux renderer batches
  [glyphs](crates/teatime/src/gui/freetype/mod.rs) across rows, draws the
  cursor separately and reuses [pane instances](crates/teatime/src/gui/terminal/render/cache.rs)
  on unchanged views. [X11 measurements](docs/adr/0032-freetype-batching.md)
  recorded one instanced grid draw for 189 × 53 ASCII cells and zero
  pixel differences on the reference row and all 16 display cases.

With FreeType enabled, the GUI main thread used less CPU per frame in
the blink and `top` tests. Total GUI process CPU under `top` varied between
runs. For future comparisons, repeat the same workloads with egui, FreeType
and Terminator on the same host. Keep rasterization, hinting, LCD filtering,
HarfBuzz shaping and dual-source blending unchanged during performance
work. Check [FreeType output](#p14-terminal-font-rendering) against the
[reference fixture and display matrix](crates/teatime/tests/fixtures/fonts/README.md)
and require zero differing pixels under identical conditions.

## P13 Additional platforms

- [ ] Validate macOS and FreeBSD independently. For each target, reproduce a
  native build, run PTY lifecycle and reconnect tests, exercise a desktop
  session and install the package on a clean system. Record the architecture
  and results in the [support matrix](docs/packaging.md#support-matrix)
  before claiming support.
- [ ] Check the macOS application bundle and FreeBSD archive and port
  metadata on native hosts. Exercise peer credentials, service support,
  platform paths, window integration and compositor behavior. Extend CI
  to cover formatting, Clippy, GUI and headless tests and release builds
  for each supported OS and architecture.

## P14 Terminal font rendering

Match the sharpness of Terminator on Linux while preserving the terminal
grid across displays. The GUI uses egui by default and offers an opt-in
FreeType terminal renderer on Linux. The daemon, headless client and
wire protocol remain unchanged.

### Linux reference and prototype

- [x] Reproduce a 36-cell line from Terminator 2.1.1 with VTE 0.68.0.
  Separate Pango/Cairo and FreeType experiments matched all 9,108 pixels
  of the reference screenshot outside Teatime. The broader study compared
  twelve rendering variants across three fonts and five sizes.
- [x] Preserve the original crop, font checksum, library versions and
  display settings in a [reference fixture](crates/teatime/tests/fixtures/fonts/README.md)
  independent of the renderer.
  Use Fira Mono for Powerline Regular at 14 pt and 96 dpi, 11 × 23 pixel
  cells, an 18 pixel baseline and `#AAAAAA` text on opaque black.
- [x] Extend [font selection](docs/adr/0023-gui-font-selection.md) to check
  glyph advances when the fixed-pitch flag is unset. Accept the reference
  font while retaining file validation and rejecting proportional faces.
- [x] Rasterize with FreeType into a bounded GPU glyph atlas. Support
  grayscale and per-channel LCD masks with contrast settings independent
  of the interface. Use one physical pixel grid for glyphs, the cursor,
  selections, mouse hit testing, box drawing and Powerline separators.
- [x] Compare the final Teatime framebuffer against the fixture with light
  hinting, horizontal RGB subpixels and FreeType's default LCD filter.
  The [X11 capture](crates/teatime/tests/fixtures/fonts/README.md)
  matched all 27,324 RGB channel values on the reference setup.
  [ADR 0025](docs/adr/0025-linux-terminal-text.md) records the opt-in
  renderer and its limits.

### Display and text coverage

- [x] Read Fontconfig and Xft preferences. Use filtered LCD on opaque,
  untransformed X11 outputs with known RGB or BGR order. Fall back to
  grayscale for transparency, resampling or unknown display geometry.
- [x] Verify the [X11 matrix](crates/teatime/tests/fixtures/fonts/README.md#display-and-text-matrix)
  for light and dark themes at 88% and 100% opacity and window scales of
  100%, 125%, 150% and 200%. Simulate output changes and atlas rebuilds.
- [x] Prototype HarfBuzz shaping within server-defined cells on Linux.
  Exercise bold, italic, combining marks, wide CJK, joined emoji and fallback
  fonts. [ADR 0026](docs/adr/0026-linux-display-and-shaping.md) describes
  glyph fitting, fallback and the proposed CoreText interface.
- [x] Render [color emoji and joined sequences](docs/adr/0033-emoji-presentation.md)
  when a suitable color font is available. Preserve explicit text presentation.
- [x] Draw [Braille and block elements](docs/adr/0034-procedural-braille-and-block-elements.md)
  directly on the terminal grid in both renderers. Keep Braille dot spacing
  uniform across fractional cells.
- [ ] Move a window between physical displays with different scales and
  verify text, selections and hit targets after each transition.
- [ ] Evaluate CoreText on native Apple hardware as part of
  [P13](#p13-additional-platforms).

### Choosing the default

- [ ] Run blind comparisons against Terminator and the current renderer
  at equal physical size, font and contrast. Record reading time, errors
  on pairs such as `0/O`, `1/l/I` and `rn/m`, and preference per display.
- [ ] Measure startup time, atlas memory and p50, p95 and p99 frame times
  during rapid scrolling with cold and warm caches on the same hardware.
- [ ] Before changing the default, pass the reference and regression tests
  and document readability, performance, trade-offs and fallback behavior
  in an [architecture decision record](docs/adr/).

## P15 Protocol security

The current [trust boundary](docs/security.md) is the Unix account. Any
process with the same UID and access to the private daemon socket can control all
sessions. [Protocol capabilities](docs/protocol.md#capability-negotiation)
describe supported features. Clients can request any supported capability.

Separate Unix accounts can receive capture or live viewing grants on dedicated sockets.

### High priority

- [x] **Prevent unintended SSH agent forwarding.** Both SSH transports
  pass `-a`. The [local OpenSSH test](crates/teatime/tests/fixtures/ssh-agent.sh)
  verifies agent login with `ForwardAgent yes` and checks that the remote
  proxy receives no forwarded socket. The Tailscale adapter uses a simulated
  CLI in the [transport tests](crates/teatime/tests/commands.rs).
- [x] **Resume only the original pane.** All attachments require
  `RESUME_PANE` on both peers. The server checks its instance ID, session
  generation and pane ID before resuming or resizing. Local
  [TTY](crates/teatime/tests/restore.rs) and [GUI](crates/teatime/src/gui/terminal/attachment_tests.rs)
  tests switch the active pane during a disconnect. Tests cover daemon
  restarts, reused IDs, recreated sessions and refusal of older peers.
  Replacing a pane requires explicit selection. See [ADR 0038](docs/adr/0038-verified-pane-resume.md).
- [x] **Restrict AI agents and other limited clients.** A separate Unix UID
  can [capture selected sessions](docs/agents.md#share-captures-with-a-separate-account).
  The daemon checks the endpoint, UID, operation and session. The
  [two-account test](crates/teatime/src/control/account_isolation.rs) requests
  all capabilities, checks rejected input and management, and demonstrates
  why an owner shell would bypass isolation. See [ADR 0039](docs/adr/0039-agent-capture.md).

### Medium priority

- [x] **Test isolation across Unix accounts.** The [Linux integration
  test](crates/teatime/src/control/account_isolation.rs) uses two UIDs to
  check directory permissions, socket permissions and peer credentials
  independently. The daemon and GUI reject the other account, and clients
  reject servers under the wrong UID. See the [test instructions](docs/security.md#testing-account-isolation).
- [x] **Offer read-only access to selected sessions.** The [TTY viewer](README.md#live-read-only-viewing)
  follows one pane and reads its history. [PTY tests](crates/teatimed/tests/headless.rs)
  and [TTY tests](crates/teatime/tests/restore.rs) check local resizing,
  detach, verified recovery and unchanged shell geometry. The two-account
  test rejects input, management and access outside the grant, including
  by pane ID. See [ADR 0040](docs/adr/0040-live-viewers.md).

## P16 Session discoverability and naming

Today `teatime list` prints raw `<name>\t<pid>` lines and the desktop creates
sessions with opaque `shell-<timestamp_hex>-<gui_pid_hex>-<serial_hex>` names
in [layout.rs](crates/teatime/src/gui/layout.rs). Both the CLI listing and the
desktop [session picker](crates/teatime/src/gui/dialogs.rs) lack the context
needed to tell sessions apart or type short names for `attach` and `kill`.

Keep all wire extensions negotiated and backward compatible with older clients
and daemons. Update [protocol v1](docs/protocol.md), the [threat model](docs/security.md)
and an [architecture decision record](docs/adr/) when implementing each step.

### 1. Human-friendly `teatime list` output

- [x] **Format interactive output as an aligned table.** When stdout is a TTY,
  print column headers (`SESSION`, `STATE`, `PANES`, `AGE`, `TITLE`, `PID`),
  align columns, apply `--color` styling and truncate `TITLE` to the terminal
  width with an ellipsis. Print `No active sessions.` with exit code `0` when
  no sessions exist. Against older daemons without rich metadata, render a
  clean two-column `SESSION` and `PID` table instead of empty placeholder columns.
- [x] **Preserve scriptability.** When stdout is not a TTY (pipes and
  redirects), keep the existing headerless `<name>\t<pid>` output so existing
  scripts and [CLI tests](crates/teatime/tests/commands.rs) continue to work.
  Extend `teatime list --json` additively while preserving the existing `name`
  and `pid` fields (`windows`, `panes`, `attachments`, `age_secs`, `title`,
  `cwd` when negotiated).

### 2. Server-owned session metadata (`SESSION_INFO`)

See [ADR 0041](docs/adr/0041-session-metadata-listing.md).

- [x] **Negotiate rich session summaries.** Add a protocol capability bit
  (`SESSION_INFO`) and bounded request/response frames (`ListDetails` /
  `SessionDetails`) alongside legacy `List` / `Sessions` in
  [teatime-protocol](crates/teatime-protocol/src/lib.rs). Each entry carries:
  `name`, active-pane `pid`, `windows` count, `panes` count, total
  `attachments`, monotonic `age_secs` from `SessionEntry` creation, sanitized
  OSC 2 `title` (up to `MAX_TITLE`, 64 bytes) and sanitized `cwd` (bounded to
  256 UTF-8 bytes without control characters; empty when unavailable).
- [x] **Keep listing non-blocking and portable.** Track `created_at: Instant`
  and cached active-pane titles in [server.rs](crates/teatimed/src/server.rs)
  so a busy or stalled shell cannot block `teatime list`. Isolate Linux
  `/proc/<pid>/cwd` string lookup behind the existing OS boundary in
  [pty.rs](crates/teatimed/src/pty.rs) and fall back cleanly on non-Linux hosts.
- [x] **Keep restricted sockets isolated.** Exclude `SESSION_INFO` from
  agent-capture and live-viewer socket negotiation so session names, titles
  and working directories cannot leak across Unix accounts.
- [x] **Surface metadata in the desktop picker.** Update the
  [session picker dialog](crates/teatime/src/gui/dialogs.rs) to show state,
  pane count, age and title/CWD alongside each session name, with graceful
  fallback for older daemons.

### 3. Readable default GUI session names

See [ADR 0042](docs/adr/0042-session-naming-and-rename.md).

- [x] **Allocate short names (`shell-1`, `shell-2`, …).** Stop generating
  `shell-<timestamp>-<pid>-<serial>` names for new desktop sessions. Assign
  the lowest unused `shell-<N>` name (server-assigned under the session lock
  when supported, with a bounded client-side retry fallback on `Exists` for
  older daemons).
- [x] **Keep existing layouts compatible.** Continue opening and displaying
  saved `desktop.json` layouts that reference legacy `shell-<hex>-…` names,
  and simplify [sidebar](crates/teatime/src/gui/sidebar.rs) and tab labels
  for short `shell-<N>` names.

### 4. Session renaming (`SESSION_RENAME`)

See [ADR 0042](docs/adr/0042-session-naming-and-rename.md).

- [x] **Add `RenameSession` to protocol and daemon.** Negotiate
  `SESSION_RENAME` on the owner socket and add `RenameSession(old, new)`
  returning `Ok` (including `old == new`), `Missing`, `Exists` or `Invalid`.
  Validate `new` with `Name`, update the session map and every `PaneEntry`
  atomically under the registry lock and preserve `SessionEntry.generation` so
  active attachments and verified `ResumePane` / `ResumeView` identities keep
  working uninterrupted.
- [x] **Preserve [P15](#p15-protocol-security) grant invariants.** Reject
  renaming any session bound to an active `--agent-capture` or `--viewer`
  grant in [grants.rs](crates/teatimed/src/grants.rs) (`Invalid`), and never
  let a rename consume `pending_captures` or `pending_views` for the target
  name. Reject `RenameSession` on restricted sockets.
- [x] **Expose rename in CLI and GUI.** Add `teatime rename <OLD|HOST/OLD> <NEW>`
  (with `-S/--server`, `--json` and `--timeout`) in [main.rs](crates/teatime/src/main.rs)
  and wire a `session.rename` action in the desktop that updates the open
  layout, terminal map, focus and persisted `desktop.json` after daemon
  acknowledgement.

**Acceptance criteria**

- Unit, property and fuzz tests cover `ListDetails`, `SessionDetails` and
  `RenameSession` framing, length caps, control-character sanitization and
  malformed frames.
- Headless integration tests in [headless.rs](crates/teatimed/tests/headless.rs)
  verify rich listing across attached/detached multi-pane sessions, stalled
  shells, older-client compatibility, atomic rename during active attachments,
  `ResumePane` continuity after rename, rename races with `Kill`/`SplitPane`,
  and P15 two-account isolation (restricted sockets cannot list metadata,
  rename sessions or hijack pending grants).
- CLI and desktop tests cover TTY table alignment, truncation, empty state,
  piped TSV compatibility, additive `--json`, short default GUI names
  (`shell-1`, `shell-2`, …), legacy `desktop.json` compatibility and GUI
  rename persistence.

## P17 Portable remote deployment

Today `teatime remote install` defaults to `env::current_exe()` in
[remote.rs](crates/teatime/src/remote.rs). On a Linux desktop host, that
executable is dynamically linked against the local glibc version and graphical
libraries (`libfontconfig`, `libfreetype`, `libharfbuzz`), so deploying it to
an older or minimal Linux server fails during the remote `--version`
verification step.

Keep the remote architecture unchanged: one `~/.local/bin/teatime` executable
on the destination provides `teatime proxy`, daemon autostart, `teatime server`
service management and the full CLI (`list`, `attach`, `server logs`). Ship
statically linked headless musl binaries for **both x86_64 and aarch64** in
every Linux desktop package. From either desktop architecture,
`teatime remote install HOST --yes` selects the destination's binary without
`--binary`, a separate download or a local Rust toolchain. Preserve explicit
`--binary PATH` overrides, SHA-256
verification and the [candidate review trust boundary](docs/adr/0021-linux-release-candidates.md).
See [ADR 0043](docs/adr/0043-portable-remote-deployment.md) for the packaging
layout and payload discovery rules.

### 1. Build and verify static headless musl binaries

- [x] **Enable musl builds on both Linux runners.** Install `musl-tools` and
  add the native `<arch>-unknown-linux-musl` Rust target in
  [platforms.yml](.github/workflows/platforms.yml) for `linux-x86_64` and
  `linux-aarch64`.
- [x] **Keep the glibc headless release check.** Retain
  `cargo build --locked --release -p teatime --no-default-features` and the
  existing headless workspace tests in [verify.sh](.github/workflows/verify.sh).
- [x] **Add a separate musl release check.** On each Linux runner, build the
  locked workspace with `--release --no-default-features --target
  <arch>-unknown-linux-musl`. Use `readelf` to check the ELF architecture and
  absence of `PT_INTERP` and `NEEDED` entries. Run the native binaries with
  `--version` to compare release and wire protocol versions with the desktop build.

### 2. Bundle both remote architectures in every Linux desktop package

- [x] **Split CI build/test and packaging into two stages.** Update
  [platforms.yml](.github/workflows/platforms.yml) and
  [verify.sh](.github/workflows/verify.sh) so the parallel native jobs
  (`linux-x86_64` and `linux-aarch64`) build, test and verify their native
  desktop and musl binaries first and upload their artifacts with hashes. A
  downstream packaging matrix (`needs` both native jobs) collects both musl
  binaries on each native runner, checks that they come from the same commit
  and workflow run, match the native builders' SHA-256 hashes and agree on
  release and protocol versions, then runs packaging, installer tests and
  `candidate.py record`. Fail CI packaging if either binary is missing or
  mismatched.
- [x] **Install the headless binaries beside the desktop binary.** Update
  [package.sh](packaging/package.sh), [Makefile](Makefile) and
  [install.sh](www/install.sh) so CI Linux desktop tarballs and `.deb` packages
  always include both `libexec/teatime/teatime-linux-x86_64` and
  `libexec/teatime/teatime-linux-aarch64` under the installation prefix. For
  local `make release` and `make package` runs, install the native musl binary
  and include the other architecture when provided or already built, without
  requiring a cross-C toolchain for vendored Lua 5.4 on developer hosts. Keep
  the desktop client and daemon native to the installation host.
- [x] **Publish standalone musl archives in the candidate workflow.** Add
  `teatime-<version>-linux-<arch>-musl.tar.gz`, its `.sha256` sidecar and
  stable `teatime-linux-<arch>-musl.tar.gz` aliases to
  [candidate.py](packaging/linux/candidate.py) so headless servers can also be
  installed directly (including an optional `--headless` flag in
  [install.sh](www/install.sh)). Keep `candidate.py record` verifying static
  linkage and versions on the native builder and keep `candidate.py stage`
  strictly copy-only over manifest-verified hashes.

### 3. Default `teatime remote install` to the bundled static payload

- [x] **Identify the destination over SSH.** When `--binary` is omitted in
  [remote.rs](crates/teatime/src/remote.rs), check `uname -s` and `uname -m`
  before upload. Accept only Linux on `x86_64` or `aarch64`, map the result to
  a fixed local filename and retain the remote architecture check at install
  time. Skip this pre-upload probe when `--binary PATH` is supplied so explicit
  overrides keep a single SSH round-trip, and enforce `--timeout` consistently
  across the probe and upload steps.
- [x] **Select the matching binary.** Give `--binary PATH` precedence.
  Otherwise resolve `../libexec/teatime/teatime-linux-<arch>` relative to the
  directory containing `current_exe()`, then try the checkout build at
  `target/<arch>-unknown-linux-musl/release/teatime`. Fall back to
  `current_exe()` only if it is statically linked and matches the destination.
  Check the selected ELF architecture before uploading only that binary.
- [x] **Keep the remote install script POSIX/BusyBox-compatible.** Replace the
  GNU-specific `mv -fT` in [remote.rs](crates/teatime/src/remote.rs) with a
  portable replacement sequence (refusing a directory at `$dir/teatime` before
  `mv -f -- "$staged" "$dir/teatime"`) so atomic replacement works on Alpine
  Linux (BusyBox) as well as GNU/Debian hosts.
- [x] **Surface clear diagnostics for incompatible dynamic binaries.** Detect
  dynamically linked ELF images or annotate remote `GLIBC_` / missing
  shared-library failures with a hint pointing to the bundled static payload,
  `make static-release` or `--binary PATH`.

### 4. Documentation and release checklist

- [x] **Update remote and packaging documentation.** Document both bundled
  binaries, SSH selection, local build prerequisites, standalone musl archives
  and the updated candidate asset set in
  [docs/remote.md](docs/remote.md), [docs/packaging.md](docs/packaging.md),
  [README.md](README.md) and the [P10 candidate checklist](#candidate-checklist).

**Acceptance criteria**

- Native Linux CI on `x86_64` and `aarch64` passes the existing glibc headless
  release build and tests. Both musl builds have zero `PT_INTERP` or `NEEDED`
  entries and match the desktop release and protocol versions.
- Offline tests in [test_installer.py](packaging/linux/test_installer.py) and
  [test_candidate.py](packaging/linux/test_candidate.py) verify that every
  desktop tarball and `.deb` contains both binaries with the same hashes as
  their respective standalone builds. Cover installation and rollback of both
  binaries, standalone musl archives, checksum sidecars and manifest/stage integrity.
- CLI tests in [commands.rs](crates/teatime/tests/commands.rs) cover automatic
  selection for all four desktop/server architecture pairs, `--binary` override
  precedence (skipping the pre-upload SSH probe), dynamic-binary diagnostics,
  POSIX/BusyBox replacement behavior and remote checksum and protocol checks.
  Unsupported targets and wrong-architecture binaries fail clearly before upload.
- Interrupt an upload and simulate checksum and protocol failures. Verify that
  the previously installed executable remains intact and usable in each case.
- Run `teatime remote install HOST --yes` without `--binary` from a newer-glibc
  desktop to an older Debian server and to Alpine Linux. Cover both directions
  of cross-architecture deployment (`x86_64` → `aarch64` and `aarch64` → `x86_64`).
- On each destination, run `teatime remote test HOST`, create a session, detach
  and reattach. Verify the same shell PID and screen contents. Include a host
  without systemd to exercise daemon autostart without `--enable-service`.
- Upgrade the remote executable with a session active. Verify the running
  daemon and shell keep their PIDs and the client can detach and reattach
  to that session after the upgrade.

## Engineering checks

Follow [AGENTS.md](AGENTS.md) and [PROJECT.md](PROJECT.md) for every
milestone. Keep the daemon graphics-free, keep Unix APIs outside the protocol
and terminal model, and bound queues and wire sizes. Update the protocol,
[threat model](docs/security.md) and decision records as their contracts change.

Use stable Rust, checked sizes before allocation, cancellation-safe I/O and
explicit error handling. Document unsafe Unix calls at their boundary and
test observable behavior. Review new dependencies for maintenance, license,
platform support and enabled features. Exercise malformed frames, disconnect,
resize, child exit and shutdown using private fixtures and foreground daemons.

Run the [workspace checks](PROJECT.md#testing-and-quality-assurance) for
each implementation milestone, including the separate headless build.

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo build --workspace --release
cargo build --release -p teatime --no-default-features
```

The [platform verification script](.github/workflows/verify.sh) also checks
the locked headless test suite, documentation and packages. See the
[candidate procedure](docs/packaging.md#build-a-candidate) for the combined
release checks.
