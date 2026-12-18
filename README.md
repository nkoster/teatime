# Teatime

[![Platform validation](https://github.com/nkoster/teatime/actions/workflows/platforms.yml/badge.svg)](https://github.com/nkoster/teatime/actions/workflows/platforms.yml)
[![Fuzz smoke](https://github.com/nkoster/teatime/actions/workflows/fuzz-smoke.yml/badge.svg)](https://github.com/nkoster/teatime/actions/workflows/fuzz-smoke.yml)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)
[![Rust Edition 2024](https://img.shields.io/badge/Rust-edition%202024-orange?logo=rust)](Cargo.toml)
[![Platform: Linux](https://img.shields.io/badge/platform-Linux%20%28x86__64%20%7C%20aarch64%29-lightgrey?logo=linux&logoColor=white)](.github/workflows/platforms.yml)

**It's terminal o'clock!**

Teatime is a native Rust terminal emulator and multiplexer built around
persistent sessions. The desktop app arranges named shells into windows,
tabs and split panes. Each named session has an independent pseudo
teletypewriter (TTY), aka PTY, and shell managed by the headless daemon.

## Run locally

Build with stable Rust and launch the desktop app:

```sh
cargo build --workspace
target/debug/teatime
```

Teatime opens a terminal with built-in defaults when no preferences are saved.
It discovers or starts the local server and restores any saved layout and shell
sessions. Launch Teatime again while the app is running to open a new window with
a fresh shell. A different local server socket has its own graphical client and
saved layout.

Open Settings from the toolbar, with **Ctrl+,**, or with `teatime config`. Use the collapsible
**Sidebar** (`Ctrl+Shift+B` or `Prefix S`) to browse local and remote hosts,
right-click panes or tabs for context actions, or run `teatime config bindings`
to inspect all active keybindings and prefix sequences (default prefix `Ctrl+B`).

The CLI can also run and manage the same daemon:

```sh
target/debug/teatime server start
target/debug/teatime server status
target/debug/teatime new dev
target/debug/teatime list --json
target/debug/teatime attach dev
target/debug/teatime server logs -n 50
target/debug/teatime server stop
```

Use `teatime server run` (or bare `teatime server`) for a foreground daemon, and
`teatime server install` / `uninstall` for login/boot user service management.
CLI session commands auto-start a missing local daemon by default (override with
`--autostart` / `--no-autostart`) and support `-S`/`--server` (local path,
`unix://`, `ssh://`, `tailscale://`, or a configured remote host label), `--timeout`, `--color`,
`-v`/`--verbose`, `--json`, `teatime connect user@host`, and
`teatime attach user@host/dev`.

Press **Ctrl-]** to detach. Run `teatime attach dev` again to see the current
screen. Use `teatime kill dev` to end the shell. The daemon uses an absolute
`$SHELL` or defaults to `/bin/sh`. The client needs a controlling terminal
within 120 rows by 300 columns. The `list` command prints tab-separated names
and PIDs (or JSON with `--json`). An attachment returns the shell's exit status
when it receives a normal exit notification.

Both binaries accept `--socket PATH` or the `TEATIME_SOCKET` environment
variable (`teatime` also accepts `-S`/`--server`). Global options can appear
before or after the command. The default socket is
`$XDG_RUNTIME_DIR/teatime/control.sock` or
`/tmp/teatime-<effective-uid>/control.sock`. A custom socket needs an absolute
path and a private parent directory owned by the account. The daemon creates
the immediate parent if necessary.

The CLI can also inspect and manage server-owned windows and split panes,
attach multiple clients concurrently (`--exclusive` for single-client mode),
and control running graphical windows over UID-verified client IPC:

```sh
target/debug/teatime session layout dev --json
target/debug/teatime pane split dev 1 right
target/debug/teatime window new dev logs
target/debug/teatime clients --json
target/debug/teatime -C gui-1234 action client.sidebar.toggle
```

The GUI's **View → History** reads up to 128 retained rows from the server.
Sessions live until the shell exits or the daemon stops. Manage remote
destinations with `teatime remote add|list|remove|test|install`. Remote
TTY and GUI attachments recover from connection loss using a fresh
snapshot. Use a `tailscale://USER@HOST` destination for Tailscale SSH.
See the [remote guide](docs/remote.md) for deployment and tailnet setup.

Run `teatime skill setup` to install the Codex workflows for session control,
migration and remote setup, or pass `--agent` for `claude`, `copilot`, `gemini`,
`antigravity`, `cursor`, `opencode`, or `agents`. See the
[agent guide](docs/agents.md) for JSON commands, capture and pane input.

On Linux, `make release` builds the workspace in release mode and installs both
binaries under `~/.local/bin`. `make static-release` builds statically linked
headless binaries for `$(uname -m)-unknown-linux-musl` (overridable via
`STATIC_TARGET`) under `target/<target>/release/`.
`make install-desktop` installs the launcher and icon under the XDG data
directory. A headless build is available with
`cargo build --release -p teatime --no-default-features`. The independent
`teatimed --foreground` entry point is also available.
Run `make package` for host-specific distribution artifacts. See the
[packaging guide](docs/packaging.md) for Linux, macOS and FreeBSD.

`teatime config paths` shows the XDG storage locations. Preferences live in
`config.json` and each server socket has a `desktop-*.json` layout under the
state directory. Settings → Advanced shows the current layout file.
Automatically started servers log under the state directory's
`logs` subdirectory. For scripted changes use `teatime config set KEY JSON`.
Themes are versioned JSON documents supported by the settings window and
`teatime config import-theme` and `export-theme`. Add an optional `init.lua`
for overrides with binding source locations and live reload. Use
`teatime config migrate <tmux|ghostty|herd> --dry-run` to preview an import.
See the [configuration guide](docs/configuration.md) for the Lua API and import coverage.

Linux x86_64 is the local verification baseline. The platform workflow
builds and tests Linux on x86_64 and aarch64 (macOS and FreeBSD are not
currently validated in CI). The ANSI projection implements a subset of xterm
behavior.

## Development

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo build --workspace --release
cargo check --workspace --all-targets --no-default-features --target x86_64-unknown-linux-musl
cargo bench -p teatimed --bench terminal
```

See the [architecture](docs/architecture.md), [wire protocol](docs/protocol.md),
[threat model](docs/security.md), and [roadmap](docs/roadmap.md).

### Dependency security

CI checks the main and fuzz Rust workspaces on dependency changes and weekly.
It uses `cargo-deny` to check RustSec advisories, licenses, and crate sources.
GitHub Actions are pinned to full commit SHAs. See the
[audit commands and coverage](docs/security.md#dependency-audits).

Licensed under the [MIT License](LICENSE).
