# Teatime — Feature Gap Analysis & Implementation Roadmap

This document provides a comprehensive, evidence-based feature gap analysis of the Teatime codebase against [FEATURES.md](FEATURES.md), [PROJECT.md](PROJECT.md), and [AGENTS.md](AGENTS.md), followed by a prioritized, dependency-ordered implementation roadmap.

> **Relationship to existing roadmap:** This document expands and operationalizes the high-level phases in [docs/roadmap.md](docs/roadmap.md) with concrete feature mappings, architectural prerequisites, protocol/crate impacts, and acceptance criteria.
>
> **Latest completed work:** [Desktop input regressions](#desktop-input-regressions-highest-priority), including immediate focus after keyboard splits.
>
> **Implementation progress:** **P0** ([ADR 0006](docs/adr/0006-server-lifecycle-and-cli.md)), **P1** ([ADR 0007](docs/adr/0007-action-dispatcher-and-keybindings.md)), **P2** ([ADR 0008](docs/adr/0008-server-multiplexing-and-client-ipc.md)), **P3** ([ADR 0009](docs/adr/0009-deep-scrollback-search-and-terminal-fidelity.md)), **P4** ([ADR 0010](docs/adr/0010-layered-configuration-and-lua.md)), **P6 (Desktop UI/UX Redesign & Maximum Terminal Space)**, and **P8** ([ADR 0013](docs/adr/0013-terminator-default-keybindings.md)) are implemented and verified. **P5** ([ADR 0011](docs/adr/0011-remote-transport-and-tailscale.md)) is implemented, with live tailnet verification pending. **P7** ([ADR 0012](docs/adr/0012-agent-skill-and-hook-registry.md)) is implemented and tested locally on Linux x86_64 (native CI results for the other targets are pending).

---

## 1. Executive Summary & Architectural Baseline

### Current Workspace Architecture

Teatime currently consists of four Rust crates (`edition = "2024"`, workspace version `0.1.0`):

| Crate | Responsibility | Key Properties |
|---|---|---|
| `crates/teatime-protocol` | Versioned binary wire protocol (`v1`), framing, validated `Name` and `Size`, `FrameReader` | `#![forbid(unsafe_code)]`; zero Unix or terminal deps; bounded frames (`4097 B` req / `4 MiB` resp); cancellation-safe reader |
| `crates/teatime-unix` | Shared Unix helpers (`effective_uid`, `default_socket`, `verify_peer`, `terminal_size`, `PollFile`) | Thin `libc` boundary; `AsyncFd`-backed non-blocking I/O |
| `crates/teatimed` | Persistent headless session daemon (`serve`, PTY spawn/reap, `vt100` terminal model, Unix socket listener) | Zero graphics deps; 1 Tokio task per session; `0o700`/`0o600` socket + `flock` lease; peer UID check; bounded queues (`32` conns, `16` sessions, `128` scrollback lines) |
| `crates/teatime` | Unified CLI (`new`, `list`, `attach`, `kill`, `server`, `proxy`, `config`) + optional `gui` (`eframe`/winit/Glow) | Optional `gui` feature; XDG atomic JSON config/state; OpenSSH `teatime proxy` bridge (currently `#[cfg(feature = "gui")]`); client-side multi-window/tab/split layout |

### Verified Architectural Strengths to Preserve

1. **Strict server ownership of PTYs & processes:** `teatimed` owns PTY allocation, `setsid`/`TIOCSCTTY`, signal reset, process-group termination, deterministic leader reaping, and terminal state machines. Closing or crashing a client preserves sessions.
2. **Presentation-free daemon:** `teatimed` has no graphics, display-server, or UI dependencies; `teatime` builds cleanly without GUI via `--no-default-features`.
3. **Bounded resources & explicit safety boundaries:** Checked wire sizes before allocation, bounded queues with lag eviction, `O_NOFOLLOW` lock files, UID verification on both server and client, documented `unsafe` blocks, and strong headless integration tests (`crates/teatimed/tests/headless.rs`, `crates/teatime/tests/restore.rs`, `crates/teatime/tests/commands.rs`).
4. **Atomic versioned storage:** XDG-compliant config (`config.json`) and layout state (`desktop.json`) with `flock` + optimistic conflict detection and atomic rename + `fsync`.

### Original gap analysis across `FEATURES.md`

Sections 1–3 capture the baseline before P0. The implementation status above
links to the accepted decisions for completed milestones.

| Status | Count | Summary |
|---|---:|---|
| **Fully implemented** | 7 | Standalone GUI app, multi-tab/pane windows, first-run onboarding (visual), JSON config validation/reload, remote host registry, local Unix domain socket, server-owned PTY/process lifecycle & attach/detach survival |
| **Partially implemented** | 23 | Split panes, tab selection/creation, pane close/detach, settings (missing context menus), appearance (missing icon selector), config migration (v0→v1 only), host grouping, server `run`/`start`, `--socket`/`--autostart`/hardcoded timeouts/`--help`, remote GUI shells, mixed-host data model, agent CLI surface, manual reconnect, scrollback/VT/Unicode/clipboard, security & test suite |
| **Not implemented** | 26 | Sidebar & toggle, integration/permission setup, most `pane.*` and `client.*` actions, prefix sequences, binding listing with source locations, external config importers (tmux/Herd/Ghostty), `server status/logs/stop/install/uninstall`, `--color`/`-v`, remote install, `skill setup` & agent hooks, search UI |
| **Requires architectural changes** | 6 | Unified CLI+GUI action dispatcher & server-owned multiplexing topology, Lua configuration (`init.lua`) layered with GUI settings, dynamic action-mapped keybindings, global `-C/--client` targeting & client-control IPC, Tailscale node/transport integration, and multi-client / deep-scrollback synchronization |

*(Note: Individual actions and subcommands are tracked per item in Section 2; cross-cutting architectural dependencies are explicitly flagged where an item cannot be implemented cleanly without structural changes.)*

---

## 2. Comprehensive Feature Gap Analysis

Every feature and table entry in [FEATURES.md](FEATURES.md) is mapped below to its exact implementation status.

### 2.1 Desktop Client and Onboarding

| Feature (`FEATURES.md`) | Status | Evidence in Codebase | Gap & Engineering Notes |
|---|---|---|---|
| Standalone graphical terminal application | **Fully implemented** | `crates/teatime/src/gui/mod.rs`, `terminal.rs`, `packaging/linux/io.teatime.Terminal.desktop` | Launches via `teatime` or `teatime gui`, auto-starts local `teatimed`, renders ANSI projection via Glow/winit, supports Wayland & X11. |
| Native desktop window, tab bar, terminal panes and sidebar | **Partially implemented** | `crates/teatime/src/gui/mod.rs` (`toolbar`, `PaneView`), `layout.rs` (`Window`, `Pane::Split`) | Native multi-window (`MAX_WINDOWS = 6`), movable toolbar/tab strip (`Above`/`Below`/`Left`/`Right`), and draggable split panes exist. **Missing:** dedicated collapsible sidebar independent of the tab bar. |
| Multiple terminals and tabs | **Fully implemented** | `crates/teatime/src/gui/layout.rs`, `gui/mod.rs` | Multiple windows, tabs, and split panes work; bounded by `MAX_SESSIONS = 16` across the desktop and daemon. |
| Toggle sidebar visibility | **Not implemented** | — | No sidebar component or visibility state in `Desktop`/`Config`, and no toggle action/shortcut. |
| Context menus and graphical settings | **Partially implemented** | `crates/teatime/src/gui/settings.rs` (14 settings pages) | Dedicated Settings window is thoroughly implemented (`Ctrl+,` or `teatime config`). **Missing:** right-click context menus on terminal panes and tabs (copy/paste, split, rename, detach, history, kill). |
| Appearance settings and application icon selection | **Partially implemented** | `crates/teatime/src/config.rs`, `gui/settings.rs`, `gui/mod.rs:130-134` | Automatic/Light/Dark app & terminal schemes, Classic/Glass translucency + blur, toolbar placement, built-in & custom theme editor/import/export are implemented. **Missing:** selectable application icons (PNG icon is hardcoded via `include_bytes!`). |
| First-run onboarding | **Fully implemented** | `crates/teatime/src/gui/settings.rs:424-473`, `gui/mod.rs:437-444` | Shows on first launch (`!config.onboarding_complete`) with appearance, interface style, toolbar placement, theme selector, and live preview. *(Onboarding extensions for integrations/migration are tracked separately below.)* |
| Integration and permission setup | **Not implemented** | `Makefile` (`install-desktop`), `packaging/linux/` | Only manual `make install-desktop` exists. No in-app or CLI guided setup for desktop entry installation, shell integration, boot service registration, or agent permissions. |
| Existing configuration migration | **Partially implemented** | `crates/teatime/src/config.rs:231-250` | Only migrates internal Teatime `config.json` v0 → v1. **Missing:** migration/import from external tools (tmux, Ghostty, Herd) and onboarding import flow. |
| Group terminal entries by local and remote host | **Partially implemented** | `crates/teatime/src/gui/mod.rs:1287-1304, 1346-1350` | `Sessions` toolbar menu groups remote host actions by label and tabs append `· SSH`. **Missing:** unified sidebar/session browser grouping live/detached sessions and open terminals by local vs. remote host. |

### 2.2 Multiplexer and Action Dispatcher

> **Cross-cutting architectural status: Requires architectural changes.**
> Currently `crates/teatime/src/gui/mod.rs:288-301` defines a private GUI-only `enum Action` with 12 variants, and window/tab/pane layouts live solely in client-side `desktop.json` (`crates/teatime/src/gui/layout.rs`). Meanwhile `teatimed` manages only flat single-PTY sessions (`BTreeMap<Name, Entry>`) with exclusive single-client attachment. Fulfilling both [PROJECT.md](PROJECT.md) (server-owned session/window/pane management, concurrent clients) and [FEATURES.md](FEATURES.md) (shared GUI+CLI action dispatcher with structured parameters) requires: (1) extracting a unified, typed action dispatcher, (2) moving canonical multiplexer topology into `teatime-protocol`/`teatimed`, and (3) adding client-control IPC for `client.*` actions.

| Action | Behavior | Status | Current State & Gap |
|---|---|---|---|
| `pane.focus` | Focus left/right/up/down | **Not implemented** | Focus only changes on mouse click (`PaneView::show`). No directional spatial traversal over `Pane::Split` tree or keybinding. |
| `pane.balance` | Balance pane sizes | **Not implemented** | `Pane::Split.share` is mouse-draggable (`0.15..=0.85`), with no equalize/balance tree operation. |
| `pane.move` | Move pane directionally | **Not implemented** | No pane swap or directional reparenting in `layout::Pane`. |
| `pane.move_to_new_tab` | Move pane into a new tab | **Not implemented** | No operation to extract a pane leaf from a split tree into a new tab while preserving its live attachment. |
| `pane.focus_next` | Focus next pane | **Not implemented** | No cyclic pane focus traversal or shortcut. |
| `pane.zoom` | Zoom pane | **Not implemented** | No per-tab zoomed-pane toggle state in `Window` or `PaneView`. |
| `pane.close` | Close pane | **Partially implemented** | `Action::Detach` removes the active pane from layout (preserving shell); `Action::End` kills the shell after confirmation. Not exposed as a named action/keybinding, and lacks unified semantics between pane lifecycle and session lifecycle. |
| `pane.go_to` | Navigate to pane | **Not implemented** | Panes have no stable numeric IDs/indices, visual overlay labels, or direct jump action. |
| `pane.split` | Split pane right/down | **Partially implemented** | `Action::Split(Axis::Horizontal \| Vertical)` works via GUI `View` menu (`layout.rs:57-77`). Missing keybinding, CLI/dispatcher entry point, direction options, and server-side layout ownership. |
| `pane.send_key` | Send a key to terminal | **Not implemented** | No action or CLI command to synthesize/inject key input into a targeted pane/session (required for prefix pass-through and automation/agents). |
| `client.tab.goto` | Select tab by index | **Partially implemented** | `Action::Select(usize)` works on tab button clicks (`gui/mod.rs:1024, 1356`). Missing keyboard shortcuts (`1..9`), CLI dispatch, and named action. |
| `client.tab.close` | Close tab | **Not implemented** | Only single-pane `Action::Detach` exists; no action closes an entire tab (including all split panes within it). |
| `client.tab.rename` | Rename tab | **Not implemented** | `Window.tabs` is `Vec<Pane>` with no tab title field; titles are derived from `tab.first().name` (`gui/mod.rs:1340-1350`). |
| `client.tab.previous` | Previous tab | **Not implemented** | No previous-tab navigation action or shortcut. |
| `client.tab.next` | Next tab | **Not implemented** | No next-tab navigation action or shortcut. |
| `client.tab.new` | Create tab | **Partially implemented** | `Action::Tab(None)` works via `+ Tab` button and `Ctrl+Shift+T`. Not exposed via unified action dispatcher or CLI. |
| `client.find.open` | Open search interface | **Not implemented** | No search overlay, no regex/substring matcher over viewport or scrollback, no match highlighting. |
| `client.config.reload` | Reload configuration | **Partially implemented** | GUI polls `config.json` every `500 ms` (`refresh_preferences`) and Settings → Advanced has a reload button. Missing named action, keybinding, and CLI trigger. |
| `client.sidebar.toggle` | Toggle sidebar | **Not implemented** | No sidebar exists. |

### 2.3 Configuration

| Feature (`FEATURES.md`) | Status | Evidence in Codebase | Gap & Engineering Notes |
|---|---|---|---|
| Lua configuration (`~/.config/teatime/init.lua`) | **Requires architectural changes** | `crates/teatime/src/config.rs` (JSON-only) | Currently uses strict `serde_json` (`config.json`) with bidirectional GUI editing and optimistic file locking. Adding Lua (`mlua`) requires a layered configuration architecture (shared `teatime-config` crate, clear precedence between GUI-managed JSON and programmatic Lua, bounded/sandboxed execution, and reload semantics). |
| User-defined keybindings mapped to named actions with structured parameters | **Requires architectural changes** | `crates/teatime/src/config.rs:114-168` (`Shortcuts`) | `Shortcuts` is a fixed 7-field struct supporting only single-chord `Ctrl\|Shift\|Alt` + ASCII/F1–F12. Requires replacing with a dynamic binding table coupled to the unified Action Dispatcher. |
| Prefix sequences and prefix pass-through | **Not implemented** | `crates/teatime/src/main.rs:30` (hardcoded `Ctrl-]` in TTY), `gui/terminal.rs` | No leader/prefix key state machine, chord timeout, or prefix pass-through (`pane.send_key`) in GUI or TTY. |
| Configuration validation and reload | **Fully implemented** | `config.rs:268-342`, `main.rs:214`, `gui/mod.rs:645-668` | Full schema & semantic validation (`teatime config validate`), atomic saves with conflict detection, and live GUI reload. *(Will need extension for Lua/keybinding validation when added.)* |
| List active bindings with arguments, source file and line number | **Not implemented** | — | No binding introspection CLI/GUI view and no source-location provenance tracking (`file:line`) in the config loader. |
| Migration from tmux, Herd and Ghostty configurations | **Not implemented** | `config.rs:235-247` (internal v0→v1 only) | No parsers or migration converters for `.tmux.conf`, Ghostty, or Herd configurations. |

### 2.4 Server Lifecycle and IPC

#### Server Subcommands

| Subcommand | Behavior | Status | Evidence & Gap |
|---|---|---|---|
| `run` | Foreground server | **Partially implemented** | `teatime server` (`main.rs:176-182`) and `teatimed --foreground` run in the foreground, but there is no `teatime server <subcommand>` CLI namespace. |
| `start` | Persistent server | **Partially implemented** | `client::start_local` (`client.rs:123-180`) spawns a detached `setsid()` server logging to `state/logs/server.log`, but only internally for GUI and `proxy`—no `teatime server start` CLI command. |
| `status` | Server status | **Not implemented** | No CLI command or protocol metadata endpoint to report daemon liveness, PID, socket, version, uptime, or session count. |
| `logs` | Detached server logs | **Not implemented** | Detached server writes to `$XDG_STATE_HOME/teatime/logs/server.log`, but there is no `teatime server logs` reader/tailer or log rotation bound. |
| `tailscale` | Manage server Tailscale node | **Requires architectural changes** | Not implemented. Requires transport abstraction, security boundary ADR, and parser fuzzing gate before exposing any network transport beyond OpenSSH (see `docs/security.md`). |
| `stop` | Stop server | **Not implemented** | Daemon handles `SIGINT`/`SIGTERM`/`SIGHUP`, but there is no `teatime server stop` command or authenticated shutdown protocol message. |
| `install` | Start at boot and keep running | **Not implemented** | No OS service installer (Linux `systemd --user` unit, macOS `launchd` plist, FreeBSD rc/supervision). |
| `uninstall` | Disable automatic startup | **Not implemented** | No OS service removal command. |

#### IPC and Global CLI Options

| Feature (`FEATURES.md`) | Status | Evidence in Codebase | Gap & Engineering Notes |
|---|---|---|---|
| Local Unix domain socket (`$XDG_RUNTIME_DIR/teatime/control.sock`) | **Fully implemented** | `crates/teatime-unix/src/lib.rs:20-30`, `crates/teatimed/src/socket.rs` | Uses `$XDG_RUNTIME_DIR/teatime/control.sock` (typically `/run/user/<uid>/teatime/control.sock`), `0o700` dir, `0o600` socket, `flock` lease, and UID peer verification. Minor gap: does not yet parse `unix://` URI syntax. |
| Global `-S/--server` selects server by label or address | **Partially implemented** | `crates/teatime/src/main.rs:88-95`, `client.rs:17-21` | Only `--socket PATH` and `TEATIME_SOCKET` exist for local paths. Missing `-S`/`--server` flag, resolution against `config.remote_hosts` labels, `unix://`/`ssh://` address parsing, and CLI remote support (`Target::Ssh` is gated behind `#[cfg(feature = "gui")]`). |
| Global `-C/--client` selects client by label or ID | **Requires architectural changes** | — | GUI clients have no client ID/label registry and no client-control IPC endpoint. Needs a UID-verified client-control socket or daemon-brokered client registry so CLI/agents can dispatch `client.*` actions to a live client. |
| `--autostart` starts missing local server | **Partially implemented** | `config.rs:173, 180`, `client.rs:123-180`, `main.rs:184, 188` | `config.server.auto_start` defaults to `true` and works in GUI and `teatime proxy`. Missing `--autostart` / `--no-autostart` CLI flag, and regular CLI commands (`new`, `list`, `attach`, `kill`) do not auto-start the daemon. |
| `--timeout` limits connections and non-streaming requests | **Partially implemented** | `client.rs:14` (`IO_TIMEOUT = 8s`), `teatimed/src/server.rs:36` (`5s`) | Timeouts exist but are hardcoded; no `--timeout` CLI flag or config override. |
| `--color` supports auto, always, never | **Not implemented** | `main.rs:178`, `teatimed/src/main.rs:19` | ANSI output is hardcoded off in tracing and unstyled in CLI; no `--color` flag or TTY detection. |
| `-v/--verbose` repeatable diagnostic verbosity | **Not implemented** | `main.rs`, `teatimed/src/main.rs` | No verbosity flag or `tracing` level filtering on CLI or daemon. |
| `-h/--help` command help | **Partially implemented** | `main.rs:31-47, 128`, `teatimed/src/main.rs:5, 41` | Top-level `-h`/`--help` works on both binaries; per-subcommand help (e.g., `teatime config --help`) is not supported by the handwritten parser. |

### 2.5 Remote Hosts

| Feature (`FEATURES.md`) | Status | Evidence in Codebase | Gap & Engineering Notes |
|---|---|---|---|
| Register and label remote hosts | **Fully implemented** | `config.rs:188-191, 313-322`, `gui/settings.rs:378-421` | Validated `Remote { label, host }` entries (up to 16) manageable via Settings UI and `teatime config set`. Dedicated `teatime remote` CLI subcommands will improve scriptability. |
| Install and run server on a remote Linux host | **Partially implemented** | `client.rs:50-56`, `main.rs:183-186` | `ssh -T -o BatchMode=yes -- <host> teatime proxy` auto-starts a remote daemon **if `teatime` is already installed on remote `PATH`**. **Missing:** remote binary bootstrap/install and remote service setup. |
| Connect to remote server and use remote shell from GUI | **Partially implemented** | `client.rs:50-66`, `gui/mod.rs:1292-1303` | Works end-to-end in GUI over OpenSSH `teatime proxy`. **Missing:** automatic reconnection after network drops, SSH stderr/auth diagnostic surfacing in UI, and CLI remote commands (`teatime connect`, `teatime attach host/session`). |
| Tailscale integration and node management | **Requires architectural changes** | — | Not implemented. Requires pluggable transport layer, Tailscale daemon/node management interface, security threat-model ADR, and parser fuzzing gate. |
| Display local and remote terminal entries in one client | **Partially implemented** | `gui/layout.rs:15-19`, `gui/mod.rs:1287-1359` | Local and remote sessions coexist in the same desktop windows/tabs and persist in `desktop.json`. **Missing:** unified sidebar showing all local and remote hosts/sessions with live status. |
| Mixed-host pane layouts | **Partially implemented** | `gui/layout.rs:281-289`, `gui/mod.rs:970, 1180, 1340` | `Pane::Split` structurally allows mixing hosts per leaf and has a unit test for it. However, GUI `Split` always inherits `current.host`, `Pick` always opens a new tab, and tab headers only inspect `tab.first().host`. Moving to server-owned layouts requires deciding how client-side mixed-host composition relates to single-server pane trees. |

### 2.6 Agent Integration

| Feature (`FEATURES.md`) | Status | Evidence in Codebase | Gap & Engineering Notes |
|---|---|---|---|
| Skill setup and installation status | **Implemented** | [Agent guide](docs/agents.md), `crates/teatime/src/skill.rs` | The installer embeds skills, compares SHA-256 hashes, and reports `unchanged` on idempotent runs. Check mode reports the on-disk status. |
| Provider-specific paths and command hooks | **Implemented** | [ADR 0012](docs/adr/0012-agent-skill-and-hook-registry.md) | Adapters for `codex` (default), `claude`, `copilot`, `gemini`, `antigravity`, and `cursor` install skills and startup hooks; `opencode` and generic `agents` (`~/.agents/skills`) install skills and report `skipped` for hooks. |
| Scriptable terminal and configuration management | **Implemented** | `crates/teatime/src/main.rs`, `crates/teatime/tests/commands.rs` | JSON management results, GUI actions, bounded capture, and one-shot pane input use local or remote targets as appropriate. |
| Agent-assisted migration and remote setup | **Implemented** | `packaging/skills/` | The bundled workflows use migration preview, validated import, remote deployment and connectivity checks. |

### 2.7 Proposed Teatime Architecture

| Requirement (`FEATURES.md`) | Status | Evidence in Codebase | Gap & Engineering Notes |
|---|---|---|---|
| Separate GUI, CLI, protocol, server, PTY, VT parser and config concerns; server owns sessions; shared action dispatcher & protocol | **Requires architectural changes** | `Cargo.toml` (4 crates) | `teatimed` is cleanly headless and `teatime-protocol` is Unix-free. However, `teatime` bundles CLI+GUI+config+storage+renderer, multiplexing layout is GUI-owned instead of server-owned, and there is no shared action dispatcher. |
| Headless server owns PTYs and process lifecycles | **Fully implemented** | `crates/teatimed/src/{pty,session,server}.rs`, `tests/headless.rs` | Real PTYs, controlling TTY, signal reset, foreground job termination, leader reaping, and bounded cleanup verified by integration tests. |
| Attach/detach and session survival across client exits | **Fully implemented** | `crates/teatimed/src/session.rs`, `crates/teatime/src/{main,tty}.rs`, `tests/restore.rs` | Both TTY (`Ctrl-]`, termios restore on signal/error) and GUI preserve shells across detach/close/crash. *(Single exclusive attachment per session; concurrent multi-client attach is a planned architectural upgrade.)* |
| Reconnection and terminal state synchronization | **Partially implemented** | `teatimed/src/terminal.rs`, `gui/terminal.rs` | Snapshot + incremental diff + monotonic sequence checks + lag eviction work on manual attach/reconnect. **Missing:** automatic reconnect with backoff/resync after transport failure, multi-client state sync, and lower-overhead delta transport (avoiding double `vt100` parsing + per-chunk screen clones). |
| Terminal resize, scrollback, ANSI/VT handling, Unicode, clipboard and search | **Partially implemented** | `teatimed/src/terminal.rs`, `gui/terminal.rs` | Resize (up to 120×300), basic Unicode/wide/combining chars, bracketed paste, mouse reporting, and GUI clipboard work. **Gaps:** scrollback hardcoded to `128` lines and popup-only plain text (no inline viewport scrolling); no search; no OSC 8 hyperlinks or title reporting; per-cell `egui` text layout bottleneck; full app compatibility (Neovim, Vim, htop, less, Zsh, SSH) unverified. |
| Authenticated remote transport, permission boundaries and secure socket permissions | **Partially implemented** | `teatimed/src/socket.rs`, `teatime-unix/src/lib.rs`, `client.rs`, `docs/security.md` | Strong local Unix socket permissions, `flock` lease, peer UID verification, and OpenSSH `BatchMode=yes` relay exist. **Gaps:** CLI SSH transport, parser fuzzing (`cargo-fuzz`), hostile-output auditing, and any future non-SSH transport. |
| Automated unit, integration and PTY compatibility tests | **Partially implemented** | `crates/teatimed/tests/headless.rs`, `crates/teatime/tests/{commands,restore}.rs`, unit tests, `benches/terminal.rs` | Solid unit + headless PTY + TTY restore tests exist. **Gaps:** interactive app compatibility suite (Neovim, htop, less, Bash, Zsh, SSH), property tests, fuzz targets for protocol & VT parser, SSH proxy integration tests, and FreeBSD/macOS/aarch64 validation. |

---

## 3. Architectural Prerequisites & ADR Candidates

Before implementing major roadmap items, the following structural decisions should be documented in `docs/adr/` to preserve Teatime's engineering invariants:

1. **ADR 0006 — Server-Owned Multiplexing Topology & Concurrent Attachment Policy**
   - **Problem:** Windows, tabs, and split panes currently live in client-side `desktop.json`, and `teatimed` rejects a second client attaching to an active session (`ErrorCode::Attached`).
   - **Design direction:** Extend the protocol (negotiated capability or `v2`) so `teatimed` owns canonical `Session → Window → Pane` trees with stable IDs, while allowing multiple concurrent attachments per session/pane under an explicit resize policy (e.g., active-client-wins or minimum-attached-viewport, configurable). Keep OS window geometry, theme, sidebar state, and optional mixed-host client composition as client presentation state referencing server-owned pane/session IDs.
2. **ADR 0007 — Unified Action Dispatcher & Client-Control IPC (`-C/--client`)**
   - **Problem:** GUI actions are hardcoded in a private enum; CLI and agents cannot invoke `pane.*` or `client.*` actions or target a running GUI client.
   - **Design direction:** Introduce a typed, serializable action catalog (`pane.*`, `client.*`, `session.*`) with validated structured arguments. Server-targeted actions (`pane.*`, `session.*`) travel over the daemon protocol (`-S/--server`); presentation-targeted actions (`client.*`) route to a live client via a UID-verified per-client control socket under `$XDG_RUNTIME_DIR/teatime/clients/<id>.sock` (or daemon-brokered client registry), keeping `teatimed` presentation-free.
3. **[ADR 0010](docs/adr/0010-layered-configuration-and-lua.md) — Layered Configuration (`config.json` + `init.lua`) & Keybinding Engine**
   - **Problem:** Settings UI edits validated JSON atomically with optimistic locking, while `FEATURES.md` requires programmable Lua configuration (`init.lua`), dynamic action-mapped keybindings, prefix chords, and `file:line` binding introspection.
   - **Design direction:** Extract `crates/teatime-config`. Preserve `config.json` as the atomic GUI-writable preference store, and evaluate optional `init.lua` via `mlua` (with bounded instruction/memory hooks and no blocking I/O during reload) as a layered declarative/binding override. Record source provenance (`Builtin`, `ConfigJson`, `Lua { file, line }`) on every effective binding so `list-bindings` is exact and deterministic.
4. **ADR 0009 — Configurable Deep Scrollback, Search & Terminal Delta Transport**
   - **Problem:** `MAX_HISTORY = 128` is too small for production terminal workloads; `History` returns plain text only in a modal; `teatimed` clones `vt100::Screen` per chunk and `gui/terminal.rs` lays out text cell-by-cell.
   - **Design direction:** Introduce configurable bounded scrollback (e.g., default `10_000` lines, hard memory cap per session), server-side viewport offset / range-fetch & search queries (keeping scrollback server-owned so search works across detached output without streaming megabytes upfront), row-run rendering batching in GUI, and evaluate structured cell-damage deltas vs ANSI projection (and `vt100` vs `alacritty_terminal` / custom VT grid) backed by `cargo bench` measurements.
5. **ADR 0011 — Pluggable Remote Transport, Auto-Reconnect & Tailscale Boundary**
   - **Problem:** `Target::Ssh` is GUI-only, lacks auto-reconnect, and Tailscale requires a security boundary beyond OpenSSH.
   - **Design direction:** Unify `Target` (`Local`, `Ssh`, future `Tailscale`) across CLI and GUI; add bounded exponential backoff + snapshot resync for streaming attachments; require `cargo-fuzz` coverage of `teatime-protocol` and the VT parser before enabling any non-SSH network transport (per `docs/security.md`).
6. **ADR 0012 — Provider-Neutral Agent Skill & Hook Registry**
   - **Problem:** Agents need safe, idempotent skill installation and machine-readable terminal control without coupling Teatime to one AI vendor.
   - **Design direction:** Define a declarative provider descriptor (name, skill directory, optional hook config format) with Codex as the first target, strict file permission checks, idempotent diff detection, and `--json` output on control commands.

---

## 4. Prioritized Implementation Roadmap

After the desktop regression fixes, phases are ordered by architectural dependency, operational leverage, and risk reduction. Every phase must keep `teatimed` graphics-free, maintain `docs/protocol.md` and `docs/adr/` in sync, and pass `cargo fmt`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`, headless builds (`--no-default-features`), and `cargo build --workspace --release`.

### Desktop Input Regressions (Highest Priority)

| Reported bug | Acceptance criterion |
|---|---|
| `Ctrl+Tab` switches panes only on the first press. | With three or more split panes open, successive `Ctrl+Tab` presses advance one pane at a time and wrap from the last pane to the first. Verify reverse cycling with `Ctrl+Shift+Tab` as well. |
| `Ctrl+Tab` selects a new pane without moving keyboard focus to its terminal view. | After every switch, the newly selected pane shows focus and immediately receives typed input without a mouse click. |
| A keyboard split can leave focus in the previous pane. | The split shortcut selects and focuses the new terminal view immediately for both split directions, including while its shell connects. |
| Scrolling can jump unexpectedly to the top or bottom. | Mouse wheel and touchpad scrolling move through scrollback in the intended direction in proportion to the input. Reading older output keeps the viewport anchored as new output arrives, and the viewport follows live output at the bottom. |

Regression tests cover repeated cycling, keyboard input routing, touchpad deltas, and scrollback anchoring. Native X11 verification covered both keyboard splits, repeated pane switches, and mouse-wheel scrolling during new output. The client owns focus and viewport behavior, and the server owns terminal history. [ADR 0014](docs/adr/0014-anchored-scrollback.md) describes the negotiated scrollback pages and older-daemon fallback.

### Priority 0 (P0) — CLI Completeness, Server Lifecycle & Transport Parity *(Completed — ADR 0006)*

**Why first:** Establishes the complete operational spine for both human users and automated callers (including later agent skills and remote setup) without breaking existing v1 protocol compatibility.

**Scope & Deliverables:**
- **Server lifecycle subcommands (`teatime server <subcmd>`):**
  - `run` (foreground daemon, preserving `teatimed --foreground` compatibility)
  - `start` (detached persistent daemon via `start_local`, returning structured status)
  - `stop` (graceful shutdown via negotiated `Shutdown` capability/message in protocol v1, confirming leader reaping and socket release)
  - `status` (negotiated `Status` query reporting PID, socket, protocol version, uptime, active session count)
  - `logs` (read/follow `$XDG_STATE_HOME/teatime/logs/server.log` with bounded log rotation)
  - `install` / `uninstall` (Linux `systemd --user` service unit first; platform-isolated interface for `launchd`/FreeBSD)
- **Global CLI flags & ergonomics:**
  - `-S`/`--server <LABEL|ADDRESS>` supporting local socket paths, `unix://` URIs, and configured `remote_hosts` labels / `ssh://` targets
  - `--autostart` / `--no-autostart` (honored by CLI session commands, not just GUI and `proxy`)
  - `--timeout <DURATION>` propagating to client connect and non-streaming requests
  - `--color <auto|always|never>`, repeatable `-v`/`--verbose`, per-subcommand `-h`/`--help`, and `--json` machine-readable output on query/lifecycle commands
  - Evaluate adopting `clap` (per ADR 0001 / `PROJECT.md`) once the handwritten parser becomes a maintenance liability; keep dependency feature flags minimal
- **Transport parity:**
  - Remove `#[cfg(feature = "gui")]` gate from `Target::Ssh` in `crates/teatime/src/client.rs` so CLI commands (`teatime -S <host> list|new|attach|kill`, `teatime connect user@host`, `teatime attach user@host/dev`) share the exact OpenSSH `teatime proxy` path as the GUI.
  - Capture and surface bounded SSH stderr diagnostics on connection failure.

**Protocol / Doc Impact:** Add negotiated v1 capability bits for `Status` and `Shutdown` in `crates/teatime-protocol` and `docs/protocol.md`.

**Acceptance Criteria:**
- Integration tests cover `server start|status|logs|stop`, stale-socket/lease handling, `--timeout`, `--autostart=false`, invalid flags, and SSH proxy loopback tests.
- Headless build (`cargo build -p teatime --no-default-features`) supports full CLI including `-S` remote SSH targeting.

---

### Priority 1 (P1) — Unified Action Dispatcher, Keybinding Engine & Multiplexer UX *(Completed — ADR 0007)*

**Why second:** Unblocks all 19 `FEATURES.md` multiplexer actions, sidebar/context-menu ergonomics, and keyboard-first workflows cleanly, before expanding protocol/scripting complexity.

**Scope & Deliverables:**
- **Typed Action Dispatcher:**
  - Replace private GUI `enum Action` with a shared, strongly typed `Action` model covering all `pane.*` and `client.*` actions with structured parameters (`Direction`, `Axis`, `TabIndex`, `KeySpec`, etc.).
- **Complete Pane & Tab Operations:**
  - Implement `pane.focus` (geometric directional lookup), `pane.focus_next`, `pane.balance`, `pane.move`, `pane.move_to_new_tab`, `pane.zoom`, `pane.close` (clear detach vs. kill semantics), `pane.go_to` (numeric pane overlay/index), `pane.split` (right/down + optional target host), `pane.send_key`.
  - Implement `client.tab.goto`, `client.tab.close`, `client.tab.rename` (persist optional tab title in `layout::Window`), `client.tab.previous`, `client.tab.next`, `client.tab.new`, `client.config.reload`, `client.sidebar.toggle`.
- **Dynamic Keybinding Table & Prefix State Machine:**
  - Replace the fixed 7-field `Shortcuts` struct with a validated dynamic binding list (`key`/`chord` → `Action` + structured args), migrating existing `Shortcuts` JSON cleanly.
  - Support prefix sequences (configurable leader key + chord timeout) and prefix pass-through via `pane.send_key` in both GUI and TTY attach mode.
  - Track binding provenance (`source`, `line`) and add `teatime config bindings` (and Settings view) to list active bindings with arguments, source file, and line number.
- **Desktop Sidebar & Context Menus:**
  - Add collapsible sidebar (`client.sidebar.toggle`) grouping local and remote hosts, open tabs/panes, and live/detached sessions with status indicators.
  - Add right-click context menus on terminal panes (Copy, Paste, Split Right/Down, Zoom, History, Search, Detach, End Session) and tabs (Rename, Move, Close).
  - Support UI construction of mixed-host split panes and accurate multi-host tab badges.

**Protocol / Doc Impact:** Write ADR 0007 (Action Dispatcher). Update `config.json` schema version with lossless v1 → v2 migration for `shortcuts` → `keybindings`.

**Acceptance Criteria:**
- Unit tests verify every `Pane` tree transformation (`focus`, `balance`, `move`, `move_to_new_tab`, `zoom`, `remove`), prefix chord dispatch + pass-through, and binding conflict/provenance reporting.
- GUI state persistence tests verify tab renaming, sidebar toggle, and zoom/split invariants across reloads.

---

### Priority 2 (P2) — Server-Owned Multiplexing, Concurrent Clients & Client-Control IPC *(Completed — ADR 0008)*

**Why third:** Aligns the runtime architecture completely with `PROJECT.md` ("The server owns: Session, window, and pane management... Multiple clients attached to the same session") and enables `-C/--client` control for CLI and agents.

**Scope & Deliverables:**
- **Server-Owned Multiplexer Topology (Protocol v2 / Negotiated Extension):**
  - Introduce server-owned `Session → Window → Pane` hierarchy in `teatimed` (while retaining backward-compatible v1 single-pane named session requests for simple CLI callers).
  - Allow configurable session/pane creation parameters within safe bounds (optional initial working directory / login shell validation, per `docs/security.md`).
  - Raise operational limits safely (e.g., configurable bounded `MAX_SESSIONS` / `MAX_PANES` within explicit memory ceilings).
- **Concurrent Multi-Client Attachments:**
  - Replace single `Option<Attachment>` in `teatimed/src/session.rs` with a bounded subscriber set per pane/session.
  - Define and test deterministic multi-client resize policy (e.g., active-client or smallest-client viewport) and independent per-client lag eviction (one slow client is evicted without stalling other clients or the PTY).
- **Client-Control IPC (`-C/--client`):**
  - Assign each running GUI client a unique ID and optional label, exposing a UID-verified control socket under `$XDG_RUNTIME_DIR/teatime/clients/`.
  - Route `client.*` actions from `teatime -C <id|label> action ...` to the targeted GUI client using the shared Action Dispatcher.
  - Define mixed-host composition cleanly: each server owns its own sessions/windows/panes, while a GUI client can optionally compose panes from multiple servers in local tabs/splits.

**Protocol / Doc Impact:** Write ADR 0006 (Server-Owned Multiplexing & Multi-Client Policy); update `docs/protocol.md` and `docs/architecture.md`.

**Acceptance Criteria:**
- Integration tests verify two concurrent clients attached to the same session receive synchronized updates, survive one client stalling/disconnecting, handle resize contention cleanly, and reap all panes on window/session kill or daemon shutdown.
- Integration tests verify `-C/--client` UID isolation, malformed command rejection, and live dispatch of `client.*` actions.

---

### Priority 3 (P3) — Terminal Fidelity, Deep Scrollback, Search & Rendering Performance *(Completed — ADR 0009)*

**Why fourth:** Makes Teatime production-ready for demanding daily workloads (Neovim, Vim, htop, less, Bash, Zsh, interactive SSH) and unlocks `client.find.open`.

**Scope & Deliverables:**
- **Configurable Deep Scrollback & Inline Scrolling:**
  - Replace hardcoded `MAX_HISTORY = 128` with configurable bounded scrollback (e.g., default `10_000` lines with hard memory cap per pane in `teatimed`).
  - Add viewport scroll-offset / styled-scrollback retrieval over the protocol so users can scroll smoothly with mouse wheel and keyboard directly inside the terminal pane (not just a plain-text popup).
- **Interactive Search (`client.find.open`):**
  - Server-side search over bounded scrollback + live screen (plain text and case-insensitive/regex modes with bounded match limits) plus GUI find bar with next/previous jump and match highlighting.
- **VT/ANSI Emulation & App Compatibility:**
  - Audit and expand terminal queries/modes (OSC 2 window/pane title, OSC 8 hyperlinks with safe client-side click handling, kitty keyboard protocol / `modifyOtherKeys`, SGR underline styles/strikethrough, dim/italic).
  - Raise safe `Size` bounds (e.g., up to `500 × 1000` within checked response-frame limits) for HiDPI / ultrawide monitors.
  - Build an automated PTY compatibility test suite driving real interactive applications (`bash`, `zsh`, `less`, `htop`, `vim`/`nvim` when installed) against `teatimed`.
- **Rendering & Synchronization Performance:**
  - Benchmark `teatimed` parsing/diffing and GUI frame time before optimizing (per `PROJECT.md`).
  - Eliminate per-cell `painter.layout_no_wrap` overhead in `crates/teatime/src/gui/terminal.rs` by batching same-style contiguous cell runs per row (and evaluate glyph-atlas / `cosmic-text` shaping for complex Unicode/emoji/ZWJ/fallback fonts).
  - Evaluate structured cell-damage deltas vs. ANSI string re-parsing (ADR 0009) to eliminate double `vt100` parsing and full screen clones on every PTY chunk.

**Protocol / Doc Impact:** Write ADR 0009; update `docs/protocol.md` for scrollback range/search frames and any structured delta capability.

**Acceptance Criteria:**
- Benchmarks (`cargo bench`) document before/after throughput and frame latency on busy output and large grids.
- Automated compatibility tests validate alternate screen, mouse reporting, bracketed paste, wide Unicode, deep scrollback, and search accuracy.

---

### Priority 4 (P4) — Layered Lua Configuration, External Migration & Desktop Polish

**Why fifth:** Builds on the finalized Action Dispatcher and keybinding schema so the Lua API (`init.lua`) is stable from day one and avoids churning user configs.

**Scope & Deliverables:**
- **Extract `crates/teatime-config`:**
  - Isolate config schema, validation, XDG storage, migration, and binding provenance into a dedicated crate shared by CLI, GUI, and (where needed) daemon.
- **Lua Configuration (`~/.config/teatime/init.lua`):**
  - Integrate `mlua` (evaluating Lua 5.4 / Luau vendored feature flags, license compatibility, and build size) with strict execution limits (instruction/memory bounds, no unintended global mutation).
  - Expose declarative config API (`teatime.config`, `teatime.bind`, `teatime.theme`, `teatime.remote`) layered predictably with GUI-persisted `config.json`.
  - Capture Lua `debug.getinfo` file/line metadata for every binding so `list-bindings` displays exact `init.lua:<line>` locations.
  - Validate and hot-reload `init.lua` cleanly (`client.config.reload` + file watching), surfacing line-accurate syntax/validation errors without dropping open terminals.
- **External Config Migration (`teatime config migrate <tmux|ghostty|herd>`):**
  - Implement deterministic, dry-run-capable converters for tmux (prefix, split/pane/tab bindings, scrollback, mouse), Ghostty (font, theme/palette, opacity, keybindings), and Herd configurations, producing a clear report of migrated vs. unsupported directives.
- **Onboarding & Appearance Polish:**
  - Extend first-run onboarding with optional steps for desktop/CLI integration setup, existing configuration import detection, and application icon variant selection.

**Protocol / Doc Impact:** [ADR 0010](docs/adr/0010-layered-configuration-and-lua.md) documents configuration layering and the Lua runtime. [Configuration guide](docs/configuration.md).

**Acceptance Criteria:**
- Unit/integration tests verify JSON+Lua precedence, malformed/infinite-loop Lua rejection without crashing open sessions, `file:line` binding introspection, and fixture-based migration tests for tmux, Ghostty, and Herd configs.

---

### Priority 5 (P5) — Remote Operations Hardening, Auto-Reconnect & Tailscale

**Why sixth:** Hardens remote connectivity to Mosh-like resilience over SSH first, completes the security audit/fuzzing gate, and only then introduces Tailscale transport/node management.

**Scope & Deliverables:**
- **Seamless Automatic Reconnection & Resynchronization:**
  - Upgrade GUI attachment workers (`gui/terminal.rs`) and CLI `attach` to detect transient transport drops, display non-destructive reconnecting status over the last known screen, retry with bounded exponential backoff + jitter, and resync from a fresh `Snapshot` automatically.
- **Remote Server Bootstrap & Management (`teatime remote ...`):**
  - Add `teatime remote add|list|remove|test|install` CLI commands.
  - `remote install` deploys/verifies a compatible `teatime` binary on a remote Linux host over SSH (explicit user confirmation, checksum verification, no unverified `curl | sh`) and optionally enables the remote user service (`server install`).
- **Security Audit & Fuzzing Gate (Prerequisite for Non-SSH Transports):**
  - Add `cargo-fuzz` targets for `teatime-protocol` framing/decoding and the server VT parser (`teatimed::terminal`), plus `proptest` property tests for protocol and layout invariants.
  - Audit hostile remote terminal output, escape sequence filtering, and resource exhaustion paths; update `docs/security.md`.
- **Tailscale Integration (`teatime server tailscale`):**
  - Implement Tailscale node status/enable/disable/auth management and authenticated Tailscale transport behind the pluggable transport trait, reusing peer-identity verification and the existing versioned Teatime protocol without custom cryptography.

**Protocol / Doc Impact:** [ADR 0011](docs/adr/0011-remote-transport-and-tailscale.md) and the [remote guide](docs/remote.md) describe transport, deployment and the tailnet boundary. Response validation is documented in [the protocol](docs/protocol.md) and [the threat model](docs/security.md).

**Acceptance Criteria:**
- Reconnection integration tests kill/sever the proxy mid-stream and verify automatic snapshot resynchronization with intact shell state.
- Fuzz targets run cleanly in CI smoke mode; Tailscale transport verifies node identity and refuses unauthorized peers.

---

### Priority 6 (P6) — Desktop UI/UX Redesign, Modern Neutral Styling & Maximum Terminal Space *(Completed)*

**Motivation:** The original GUI chrome, windows, and dialogs (`crates/teatime/src/gui/mod.rs`, `settings.rs`, `terminal.rs`) used a green/yellow-beige palette, a multi-row toolbar, large outer margins, unstyled `egui::Window` modals, and flat settings. The redesign prioritized terminal space before wider distribution and agent workflows.

**Scope & Deliverables:**
- **Clean, Modern Neutral Visual System (Zero "AI Tint"):**
  - Replace the muddy green/cream/mint `Chrome` palette (`crates/teatime/src/gui/mod.rs`) with crisp, true-neutral dark and light surface ramps (clean graphite/charcoal in dark mode, clean crisp neutral off-white/gray in light mode) with subtle hairline dividers, restrained accent colors, and high legibility.
  - Refresh built-in default terminal themes (`crates/teatime-config/src/config.rs`) or add clean neutral modern defaults (while preserving backward compatibility for existing saved user theme names).
  - Establish consistent client-side UI design tokens (spacing grid, typography hierarchy, subtle corner radii, hover/active/focus states, and quiet borderless/low-chrome controls instead of loud `1px` strokes around every widget).
- **Maximum Terminal Viewport Space (Terminal-First Layout):**
  - Collapse the stacked multi-row toolbar + separate tab strip + status line into a sleek, ultra-compact **single-row** tab/chrome bar (tabs first, minimal compact icon/menu triggers for sidebar, new tab, sessions, view, and settings) across all four placements (`Above`, `Below`, `Left`, `Right`) without breaking active pane layouts.
  - Eliminate wasted outer padding around the terminal canvas (`CentralPanel` `Margin::same(9)` and heavy chrome borders) so the terminal grid runs edge-to-edge (or with minimal configurable inner padding) to maximize usable rows and columns.
  - Replace layout-shifting banners (such as the inline Find bar that reflows the terminal) with compact floating overlays (`Find`, prefix chord indicator, connection/reconnect pill, pane jump badges, and subtle toasts) that never steal space or resize the PTY grid.
  - Use crisp hairline split-pane dividers with a subtle active-pane focus indicator so multi-pane workspaces dedicate nearly 100% of pixels to terminal content.
  - Consider an optional minimal/auto-hide tab bar mode when only one tab is open (configurable in settings).
- **Intuitive, Minimalist Windows, Sidebar & Dialogs:**
  - Redesign all modal dialogs (`Attach to a session`, `Rename tab`, `End terminal session?`, `Paste multiple lines?`, `Terminal history`) with a consistent modern modal shell: subtle backdrop scrim, centered layout, clear visual hierarchy, aligned primary/secondary/destructive actions (always including explicit Cancel and full `Enter`/`Esc` keyboard navigation), and clean list rows instead of raw button strings.
  - Reorganize the Settings window (`crates/teatime/src/gui/settings.rs`) into intuitive grouped sections (instead of 14 flat ungrouped entries) with clean aligned setting rows, secondary descriptions, consistent spacing, and an uncluttered live preview.
  - Redesign the first-run onboarding flow and collapsible host/session sidebar (`crates/teatime/src/gui/mod.rs`) for clear visual hierarchy, clean local/remote grouping, compact status dots, and immediate visual polish.
  - Refine right-click context menus with clean grouping, separators, and right-aligned shortcut hints.

**Protocol / Doc Impact:** Client-only presentation redesign; `teatimed` and `teatime-protocol` remain unchanged and presentation-free. Update `docs/desktop.md` and `docs/configuration.md` if any new appearance/padding/chrome-visibility options are added (with backward-compatible config defaults).

**Acceptance Criteria:**
- Visual chrome uses clean neutral dark/light palettes with zero warm/yellowish/mint tint, and maintains readable contrast in both Classic and Glass modes.
- Terminal viewport area is measurably maximized: single-row compact chrome, no wasted outer canvas margin, and floating overlays (`Find`, prefix, toasts) do not trigger PTY resizes.
- All four toolbar placements (`Above`, `Below`, `Left`, `Right`), split panes, sidebar toggle, context menus, modals, onboarding, and settings preserve existing layout/attachment invariants and pass all existing and new GUI/layout/config tests.
- All workspace checks (`cargo fmt`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`, headless `--no-default-features`, and release build) pass cleanly.

---

### Priority 7 (P7) — Provider-Neutral Agent Integration & Cross-Platform Validation

The [agent guide](docs/agents.md) documents the CLI contracts and provider
paths. The [packaging guide](docs/packaging.md) documents release artifacts
and links to the platform matrix.

**Why next after P6:** Once the desktop UI/UX, CLI, action dispatcher, `-S`/`-C` targeting, remote setup, and migration commands are mature, agent skills become thin, reliable wrappers over well-tested Teatime primitives rather than fragile workarounds.

**Scope & Deliverables:**
- **Agent Control Primitives:**
  - Ensure all session, pane, tab, config, migration, and remote commands support deterministic `--json` output, bounded screen/scrollback capture (`teatime capture`), and safe input injection (`teatime pane send-key` / `send-text`).
- **Skill Setup & Provider Registry (`teatime skill setup`):**
  - Build a provider-neutral agent adapter registry with **Codex** as the first target (extensible to Claude Code, Gemini CLI, etc.).
  - `teatime skill setup [--agent <name>] [--check]` installs Teatime skill files into agent-specific locations and configures command hooks where the agent supports them, cleanly skipping hooks for agents that lack hook support.
  - Detect existing up-to-date installations via content hash and report explicit `unchanged` status (idempotent re-runs).
  - Package guided agent workflows for config migration (`tmux`/`Ghostty`/`Herd` → Teatime) and remote host onboarding.
- **Cross-Platform Validation & Distribution:**
  - Validate and test on **Linux** (`x86_64`, `aarch64`), **FreeBSD**, and **macOS** (isolating PTY, `peer_cred`, XDG/platform paths, service install, and compositor transparency behind clean platform modules).
  - Finalize release packaging (Linux desktop/tarball/packages, macOS bundle, FreeBSD port metadata).

**Protocol / Doc Impact:** Write ADR 0012 (Agent Skill & Hook Registry).

**Acceptance Criteria:**
- Integration tests run `teatime skill setup` in isolated temporary `$HOME` fixtures verifying fresh install, idempotent `unchanged` detection, agent-specific paths, and skipped hooks for hookless agents.
- CI matrix validates formatting, Clippy, headless + GUI builds, unit/integration tests, and release builds across target OS/architectures.

---

### Priority 8 (P8) — Terminator-Compatible Default Keybindings & Split-Pane Ergonomics *(Completed — ADR 0013)*

**Motivation:** Teatime previously exposed split-screen, pane navigation, zooming, and tab navigation almost exclusively through two-chord tmux-style `Prefix` (`Ctrl+B …`) sequences, with no keyboard pane resizing or direct single-chord split shortcuts. GNOME Terminator's direct keybindings make split-pane workflows accessible through a single chord and preserve `Prefix` sequences for tmux-style users.

**Scope & Deliverables:**
- **Terminator-Compatible Built-In Default Keybindings (`crates/teatime-config/src/keybind.rs`):**
  - **Splits:** `Ctrl+Shift+O` (`pane.split` `down` / Terminator `split_horiz`), `Ctrl+Shift+E` (`pane.split` `right` / Terminator `split_vert`), `Ctrl+Shift+A` (`pane.split` `auto` along the longer side / Terminator `split_auto`).
  - **Pane navigation:** `Alt+Up` / `Alt+Down` / `Alt+Left` / `Alt+Right` (`pane.focus`), `Ctrl+Tab` and `Ctrl+Shift+N` (`pane.focus_next`), `Ctrl+Shift+Tab` and `Ctrl+Shift+P` (`pane.focus_previous`).
  - **Pane resize & zoom:** `Ctrl+Shift+Up` / `Ctrl+Shift+Down` / `Ctrl+Shift+Left` / `Ctrl+Shift+Right` (`pane.resize`), `Ctrl+Shift+X` (`pane.zoom`).
  - **Pane & window lifecycle:** `Ctrl+Shift+W` (`pane.close`, replacing prior `client.window.close` default), `Ctrl+Shift+Q` (`client.window.close`), `Ctrl+Shift+I` (`client.window.new`, freeing `Ctrl+Shift+N` for `pane.focus_next`).
  - **Tabs:** `Ctrl+Shift+T` (`client.tab.new`), `Ctrl+PageDown` (`client.tab.next`), `Ctrl+PageUp` (`client.tab.previous`), `Ctrl+Shift+PageDown` / `Ctrl+Shift+PageUp` (`client.tab.move` right/left), `Ctrl+Alt+A` (`client.tab.rename`).
  - **Preserved standard & Teatime defaults:** `Ctrl+Shift+C` (`clipboard.copy`), `Ctrl+Shift+V` (`clipboard.paste`), `Ctrl+Shift+F` (`client.find.open`), `F11` (`client.window.fullscreen`), `Ctrl+,` (`client.settings.open`), `Ctrl+Shift+B` (`client.sidebar.toggle`), `Ctrl+Shift+R` (`client.config.reload`), and all existing two-chord `Prefix` (`Ctrl+B …`) bindings. Font/UI scaling continues to use `egui`'s built-in `Ctrl++`/`Ctrl+-`/`Ctrl+0` keyboard zoom alongside `terminal.font_size`.
- **Missing Multiplexer Actions & Layout Operations (`crates/teatime-config/src/action.rs`, `crates/teatime/src/gui/layout.rs`, `crates/teatime/src/gui/mod.rs`):**
  - Add `pane.resize { direction }` to adjust the nearest enclosing split divider in `Pane::Split` (respecting existing `0.15..=0.85` bounds) from keyboard and CLI/IPC.
  - Add `pane.focus_previous` for reverse cyclic pane focus (`Ctrl+Shift+Tab` / `Ctrl+Shift+P`).
  - Extend `SplitDirection` with `auto` (splitting right when pane width ≥ height, down otherwise) for `Ctrl+Shift+A`.
  - Add `client.tab.move { direction }` to reorder tabs left/right (`Ctrl+Shift+PageUp` / `Ctrl+Shift+PageDown`).
- **GUI Input Handling, Hints & Config Compatibility:**
  - Verify `crates/teatime/src/gui/mod.rs` intercepts `Ctrl+Tab`, `Ctrl+Shift+Tab`, `Alt+Arrow`, `Ctrl+Shift+Arrow`, `Ctrl+PageUp/PageDown`, `Ctrl+Shift+PageUp/PageDown`, and `Ctrl+Alt+A` before `egui` focus traversal or PTY forwarding when bound.
  - Prefer direct single-chord shortcuts over `Prefix` chords when displaying shortcut hints in menus and context menus, and ensure `teatime config bindings` and Settings → Keyboard shortcuts display the updated defaults clearly.
  - Preserve user overrides in `config.json` and `init.lua`, and keep `v1 → v2` migration and external importers (`tmux`/`ghostty`/`herd`) consistent.

**Protocol / Doc Impact:** Client/config-only change; `teatimed` and `teatime-protocol` remain unchanged and presentation-free. Documented in [ADR 0013](docs/adr/0013-terminator-default-keybindings.md) and [configuration guide](docs/configuration.md).

**Acceptance Criteria:**
- Unit tests cover all new actions (`pane.resize`, `pane.focus_previous`, `pane.split` `auto`, `client.tab.move`), Terminator built-in binding resolution, no duplicate/conflicting built-in sequences, and preservation of user overrides and `Prefix` sequences.
- GUI tests verify keyboard dispatch for split, focus, resize, zoom, close pane/window, and tab navigation without leaking bound strokes to the PTY.
- All workspace checks (`cargo fmt`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`, headless `--no-default-features`, and release build) pass cleanly.

---

## 5. Engineering Standards & Verification Checklist

All roadmap implementations must adhere to [AGENTS.md](AGENTS.md) and [PROJECT.md](PROJECT.md):

- **Architectural boundaries:** Never introduce graphics dependencies into `teatimed`; never introduce Unix/OS APIs into `teatime-protocol` or pure terminal-model logic; keep terminal processes, PTYs, screen state, and session lifetimes server-owned.
- **Rust quality:** Stable Rust, checked wire sizes before allocation, bounded channels/queues/scrollback/buffers, cancellation-safe async I/O, explicit structured errors (no `unwrap()`/`expect()` in production paths), minimal justified `unsafe` with documented safety invariants and behavioral tests.
- **Minimal dependencies:** Justify every new crate (license, maintenance, platform support, feature flags); prefer `std` when safe and clean; never duplicate existing protocol/config/client code.
- **Documentation sync:** Update `docs/protocol.md` for every wire change, `docs/security.md` for trust-boundary changes, and `docs/adr/` for significant technical decisions.
- **Mandatory verification before completing any implementation milestone:**
  ```bash
  cargo fmt --all -- --check
  cargo clippy --workspace --all-targets -- -D warnings
  cargo test --workspace
  cargo build --workspace --release
  cargo build --release -p teatime --no-default-features
  ```
