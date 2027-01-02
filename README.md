<h1>
  <img alt="" src="docs/assets/teatime-logo.webp" height="34" align="absmiddle">
  Teatime
</h1>

[![Platform validation](https://github.com/nkoster/teatime/actions/workflows/platforms.yml/badge.svg)](https://github.com/nkoster/teatime/actions/workflows/platforms.yml)
[![Fuzz smoke](https://github.com/nkoster/teatime/actions/workflows/fuzz-smoke.yml/badge.svg)](https://github.com/nkoster/teatime/actions/workflows/fuzz-smoke.yml)
[![Dependency audit](https://github.com/nkoster/teatime/actions/workflows/dependency-audit.yml/badge.svg)](https://github.com/nkoster/teatime/actions/workflows/dependency-audit.yml)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)
[![Rust Edition 2024](https://img.shields.io/badge/Rust-edition%202024-orange?logo=rust)](Cargo.toml)
[![Platform: Linux](https://img.shields.io/badge/platform-Linux%20%28x86__64%20%7C%20aarch64%29-lightgrey?logo=linux&logoColor=white)](.github/workflows/platforms.yml)
[![GitHub Release](https://img.shields.io/github/v/release/nkoster/teatime?include_prereleases&logo=github)](https://github.com/nkoster/teatime/releases)

**It's terminal o'clock!**

Close the window. Drop the connection. Your shells keep running.

Teatime is an open-source terminal emulator and multiplexer for Linux, built
natively in Rust. A persistent, headless daemon owns your sessions, windows,
panes, and scrollback across local shells, remote SSH hosts, and AI coding agents.

No Electron. No tmux wrapper. Just one persistent workspace.

![Teatime desktop running Antigravity CLI, a local shell, and Git log in split panes](docs/assets/teatime-desktop.png)

*Antigravity CLI, a local shell, and Git history side by side in a single persistent Teatime workspace.*

- **Persistent by design:** Named sessions, windows, and split panes live in `teatimed` with their own PTYs and scrollback. Your shells keep running when you detach or close the window.
- **Native desktop + headless CLI:** Native Wayland/X11 GUI with tabs, split panes, and a collapsible host sidebar, paired with a zero-graphics static musl binary for servers.
- **Built for agents & automation:** Machine-readable JSON CLI, bounded pane capture and input, and built-in skill installers for Codex, Claude Code, Copilot, Gemini CLI, Antigravity, Cursor, and OpenCode.
- **Your setup, your rules:** Hot-reloaded Lua config (`init.lua`), themes, and dry-run migration from tmux, Ghostty, or Herd.

**Pre-release.** Linux x86_64 and aarch64 are the CI and packaging targets.
Local verification is on Linux x86_64. macOS and FreeBSD are unverified.
Tailscale SSH is experimental pending a live tailnet test. Terminal rendering
implements a subset of xterm behavior. See the [support matrix](docs/packaging.md#support-matrix).

For v0.1.5 and earlier, use the [direct Linux downloads](https://github.com/nkoster/teatime/releases).
The [installer](docs/packaging.md#linux-installer) requires newer release assets.
Before updating, review [how to preserve running sessions and roll back](docs/packaging.md#upgrade-and-rollback).

## Security

**Your Unix account is the trust boundary.** Any process running as you
with access to the private daemon socket can read scrollback, send input and end
sessions across that daemon. Use a separate Unix account for
[agents](docs/agents.md#session-access) that should have limited access.
An optional [capture socket](docs/agents.md#share-captures-with-a-separate-account)
lets one other UID read selected sessions without sending input. For live
viewing, grant a separate account a [viewer socket](#live-read-only-viewing).
After a manual attachment, check which shell is active before entering
sensitive data. See the
[known risks and precautions](docs/security.md#known-risks-and-limitations).

**Upgrade both sides before attaching.** Local and remote attachments
require `RESUME_PANE` on the client and running daemon. See the
[upgrade guide](docs/packaging.md#upgrade-and-rollback) before stopping
a daemon with live sessions.

## Run locally

Use stable Rust. On Linux the GUI build needs a C compiler, `pkg-config`,
FreeType, Fontconfig and HarfBuzz. On Ubuntu install `libfreetype-dev`,
`libfontconfig1-dev` and `libharfbuzz-dev`. See
[Linux build dependencies](.github/workflows/platforms.yml) for the full list.

```sh
cargo build --workspace
target/debug/teatime
```

Teatime opens a terminal with built-in defaults when no preferences are saved.
It discovers or starts the local server, restores the saved layout and reconnects
to sessions that are still running. Launch Teatime again while the app is running
to open a new window with a fresh shell. A different local server socket has its
own graphical client and saved layout.

Open Settings from the toolbar, with **Ctrl+,**, or with `teatime config`. Use the collapsible
**Sidebar** (`Ctrl+Shift+B` or `Prefix S`) to browse local and remote hosts,
right-click panes or tabs for context actions, or run `teatime config bindings`
to inspect all active keybindings and prefix sequences (default prefix `Ctrl+B`).

### Try a persistent shell

From a terminal in the project directory, run the whole line below. By default,
the CLI starts the local daemon if needed. The `&&` runs `attach` only if `new`
succeeds. If the name is taken, choose a fresh name, replace both occurrences
of `first-visit` and retry. Use that same name throughout the exercise.

```sh
target/debug/teatime new first-visit && target/debug/teatime attach first-visit
```

1. In the new shell, run `echo $$` to see its process ID (PID) in sh, Bash or Zsh.
2. Press **Ctrl-]** to detach. Your shell keeps running.
3. Back in the original terminal, run `target/debug/teatime list`. Find
   `first-visit` and check that its PID matches.
4. Run `target/debug/teatime attach first-visit` to return to the same shell.
   Once you're back in the exercise shell, type `exit` to end it.

### Which shell am I using?

- **Desktop split** opens a new named session with its own shell alongside
  the original view. The two sessions can run on different hosts.
- **Server split** (`teatime pane split`) starts another shell in the same
  session and makes the new pane active. Existing attachments stay with
  their original shells.
- **[Automatic SSH recovery](docs/remote.md#test-and-attach)** resumes
  the original pane. If its identity cannot be verified, select a target
  again.
- **Attaching by name** opens the session's active pane at that moment.
  To return to a specific shell, find its pane ID and PID with
  `teatime session layout NAME` and use `teatime pane attach ID`.
  Pane IDs are local to the running daemon. See the
  [desktop example](docs/desktop.md#splits-and-attachments).

### Manage sessions and the daemon

Closing a desktop window or detaching a terminal leaves the shells running.
Typing `exit` ends the current shell and closes its pane. The session ends
when its last pane closes. To end an entire session, use `teatime kill NAME`.
This terminates the shells in every pane of every window in that session.

**Stopping the daemon ends all sessions on that server.** Save your work in
every session before running `teatime server stop`. A saved desktop layout
cannot bring back processes after a daemon restart or reboot.

Use `teatime server status` to check the daemon and `teatime server logs -n 50`
to read recent logs. Use `teatime server start` to start it in the background
or `teatime server run` (or bare `teatime server`) to run it in the foreground.
Use `teatime server install` / `uninstall` for login/boot user service management.

### CLI options and connections

CLI session commands auto-start a missing local daemon by default (override with
`--autostart` / `--no-autostart`) and support `-S`/`--server` (local path,
`unix://`, `ssh://`, `tailscale://`, or a configured remote host label), `--timeout`, `--color`,
`-v`/`--verbose`, `--json`, `teatime connect user@host`, and
`teatime attach user@host/dev`.

The daemon uses an absolute `$SHELL` or defaults to `/bin/sh`. A TTY attachment
needs a controlling terminal with 1–500 rows and 1–1000 columns. A shared
pane uses the smallest row count and smallest column count independently.
The `list` command prints each session name and its active shell's PID,
separated by a tab (or JSON with `--json`).
An attachment returns the shell's exit status when it receives a normal exit
notification.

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

### Live read-only viewing

Use `teatime attach --read-only dev` to watch an existing session, or
`teatime pane attach 7 --read-only` for one pane. Both commands run in
the current terminal. `teatime attach --read-only lab/dev` also works over
SSH. The viewer stays on the original pane, even if the owner switches panes.
It sends no input and never changes the shell's terminal size.

Use **Page Up** and **Page Down** for history, **Home** for the oldest
available page, the **arrow keys** to move around and **End** to return to
live output. Select and copy text using your terminal's controls. Press
**Ctrl-]** to detach. An exclusive owner attachment ends existing views and
prevents new ones. Both peers must support live viewing.

**To limit another user's permissions**, give them a dedicated Unix account
and a viewer socket. The flag alone protects one attachment. Anyone with
access as the daemon owner can still open a writable connection.

For example, use owner UID 10001 and viewer UID 10002, substituting your
actual IDs. Prepare a [shared socket directory](docs/agents.md#share-captures-with-a-separate-account)
owned by the daemon user with mode `2710` and a group shared by both users.
Start a fresh foreground daemon as the owner.

```sh
teatime server run --socket "$XDG_RUNTIME_DIR/teatime-demo/control.sock" \
  --viewer 10002:dev,logs:/run/teatime-share/view.sock
```

In another owner terminal create the session.

```sh
teatime --socket "$XDG_RUNTIME_DIR/teatime-demo/control.sock" --no-autostart new dev
```

Run the following command as the viewer.

```sh
teatime --socket /run/teatime-share/view.sock attach --read-only --owner-uid 10001 dev
```

The grant covers all panes and retained history in the first session created
under each listed name. Recreating the session leaves it private. See the
[access rules](docs/security.md#restricted-agent-access).

### History and search

The daemon retains up to 10,000 rows per pane by default. The desktop
**History** dialog shows up to 512 recent rows with `SCROLLBACK` or 128
with the legacy session-only `HISTORY` request. Your scrollback setting and
the available rows can lower those counts. Scroll up in the terminal to
browse older pages. See the [operational limits](docs/architecture.md#operational-limits).

Manage remote destinations with `teatime remote add|list|remove|test|install`. Remote
TTY and GUI clients retry a dropped attachment and receive a fresh screen
snapshot on success. Follow the [remote guide](docs/remote.md) to set up
`teatime proxy` on the destination before testing the connection.

Run `teatime skill setup` to install the Codex workflows for session control,
migration and remote setup, or pass `--agent` for `claude`, `copilot`, `gemini`,
`antigravity`, `cursor`, `opencode`, or `agents`. See the
[agent guide](docs/agents.md) for JSON commands, capture and pane input.

### Installation and configuration

On Linux, `make release` builds the workspace in release mode, installs
`teatime` and `teatimed` under `~/.local/bin`, and builds and installs the
native static musl remote payload under
`~/.local/libexec/teatime/teatime-linux-$(uname -m)` (plus the other
architecture when already built or supplied via `TEATIME_MUSL_*`). Static musl
builds require `musl-tools` and `rustup target add "$(uname -m)-unknown-linux-musl"`.
`make static-release` builds statically linked headless binaries for
`$(uname -m)-unknown-linux-musl` (overridable via `STATIC_TARGET`) under
`target/<target>/release/`. `make install-desktop` installs the launcher and
icon under the XDG data directory. Linux release packages bundle both `x86_64`
and `aarch64` static payloads under `libexec/teatime/` so
`teatime remote install HOST --yes` selects the destination's binary
automatically over SSH; headless servers can also be installed directly with
`install.sh --headless` or the standalone `-musl.tar.gz` archives. A glibc
headless build is available with
`cargo build --release -p teatime --no-default-features`. The independent
`teatimed --foreground` entry point is also available.
Run `make package` for host-specific distribution artifacts. See the
[packaging guide](docs/packaging.md) and [remote guide](docs/remote.md) for
build, deployment and runtime requirements.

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

## Development

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo build --workspace --release
python3 .github/workflows/test_docs.py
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

## Inspiration

Teatime was originally inspired by [the story of Rex](https://www.youtube.com/watch?v=-lD7PGHfwZ0),
a terminal for macOS. Its design also draws inspiration from Terminator and tmux.

Teatime is an independent implementation written from scratch in Rust.

## License

Licensed under the [MIT License](LICENSE).
