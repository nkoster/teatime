# Teatime

**Your terminal. Anywhere.**

Teatime is a native Rust terminal emulator and multiplexer built around
persistent sessions. The local headless foundation consists of `teatimed`, a
foreground session daemon, and `teatime`, a command-line client. Each named
session owns a PTY and interactive shell. An attached client can leave and
reconnect while the daemon and shell continue running.

## Run locally

Build with stable Rust. In one terminal:

```sh
cargo build --workspace
target/debug/teatimed --foreground
```

In another terminal:

```sh
target/debug/teatime new dev
target/debug/teatime list
target/debug/teatime attach dev
```

Press **Ctrl-]** to detach. Run `teatime attach dev` again to see the current
screen. Use `teatime kill dev` to end the shell. The daemon uses an absolute
`$SHELL` or defaults to `/bin/sh`. The client needs a controlling terminal
within 120 rows by 300 columns. The `list` command prints tab-separated names
and PIDs. An attachment returns the shell's exit status when it receives a
normal exit notification.

Both binaries accept `--socket PATH` or the `TEATIME_SOCKET` environment
variable. Pass the flag before the command when using `teatime`. The default socket is
`$XDG_RUNTIME_DIR/teatime/control.sock` or
`/tmp/teatime-<effective-uid>/control.sock`. A custom socket needs an absolute
path and a private parent directory owned by the account. The daemon creates
the immediate parent if necessary.

This milestone uses local Unix sockets, one attachment per session and a bounded
server scrollback. Reattachment redraws the visible screen. Scrollback navigation,
pane splitting, a graphical client, SSH transport and automatic reconnect are
future milestones. Sessions live in memory until the shell exits or the daemon
stops. Linux x86_64 is the current validation baseline. FreeBSD, macOS and
aarch64 need platform validation. The ANSI projection implements a subset of
xterm behavior and complex application compatibility needs separate testing.

## Development

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo build --workspace --release
cargo bench -p teatimed --bench terminal
```

See the [architecture](docs/architecture.md), [wire protocol](docs/protocol.md),
[threat model](docs/security.md), and [roadmap](docs/roadmap.md).

Licensed under the [MIT License](LICENSE).
