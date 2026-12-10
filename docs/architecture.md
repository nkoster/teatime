# Architecture

The headless milestone is a daemon with a resident, named single-pane shell and
a native TTY client. Session persistence is the lifetime of the daemon. A
disconnect releases the attachment, leaving the PTY, shell and terminal emulator
running. The Linux milestone requires real PTY I/O, kernel resize, independent
session and client lifetimes, a fresh screen snapshot on attach, deterministic
leader reaping, resource cleanup, integration coverage and clean Cargo checks.

The workspace has five crates. The dependency direction is:

- `teatime-protocol` defines bounded messages and framing over an asynchronous
  byte stream. It has no Unix or terminal dependency.
- `teatime-unix` depends on the protocol's validated size type and contains
  runtime path discovery, peer identity checks and descriptor helpers.
- `teatimed` uses both libraries and owns the Unix listener, session registry,
  PTY and terminal state. The PTY module is the Unix process boundary.
- `teatime-config` handles user preferences, XDG storage, bounded Lua evaluation,
  keybindings and config migration for the CLI and GUI.
- `teatime` owns the native GUI, local TTY and shared session client. The
  optional `gui` feature enables graphics. Both `teatime server` and the
  independent `teatimed` binary use the same headless daemon library. The
  client's adapter registry installs user-level skills and hooks.

A single asynchronous task owns each PTY, child handle, terminal parser and
attachment. PTY allocation and shell spawn run on a blocking worker under
a separate spawn lock. Serialization protects the interval between PTY
allocation and close-on-exec without blocking lookups, listing or reaping.
The daemon collects completed session tasks and removes their registry entries.
Session tasks update state with or without an attachment. The task sends an
initial snapshot and subsequent terminal-model updates in order over one
bounded channel. Resize changes the kernel PTY and the model in the same task
and emits a replacement snapshot. Child exit drains up to 128 KiB of immediately
available data. If the slave closes first, the daemon waits briefly for the
leader's exit status before terminating a leader that's still running. Explicit
kill and daemon shutdown bypass the command queue, signal the shell group and
any confirmed foreground group, reap the leader and close the master.
The portable cleanup limits are described in [ADR 0004](adr/0004-bounded-lifecycle.md).

The daemon owns named sessions organized into windows and split pane trees,
with one async task per PTY pane. Clients negotiating `MULTI_ATTACH` can attach
concurrently to the same pane (up to 8 subscribers) under a deterministic
minimum-viewport resize policy and independent per-client lag eviction.
The GUI arranges local and remote views into desktop windows, tabs and splits,
exposes a UID-verified client-control socket (`-C/--client`) for live `Action`
dispatch while keeping `teatimed` presentation-free, and consumes the same ANSI
projection as the TTY. Scrollback requests retrieve history from the session
owner independently of attach. The OpenSSH adapter relays the existing protocol
through a remote Unix socket. See [ADR 0005](adr/0005-native-desktop.md),
[ADR 0008](adr/0008-server-multiplexing-and-client-ipc.md), and
[ADR 0009](adr/0009-deep-scrollback-search-and-terminal-fidelity.md).

The negotiated `AGENT_IO` requests use the same pane actor. Capture reads
plain terminal rows within a response budget, and one-shot input uses the
bounded queue and current terminal modes. See
[ADR 0012](adr/0012-agent-skill-and-hook-registry.md).

## Operational limits

The daemon admits up to 64 simultaneous connections, 16 sessions, 64 total
panes (up to 16 windows per session and 16 panes per window), and 8 concurrent
shared attachments per pane. Each pane retains configurable bounded scrollback
(default 10,000 lines, configurable 0–50,000 lines, capped at 16 MiB per pane),
a 16-command mailbox, up to 32 KiB of pending PTY input and sixteen queued display
messages per attachment, plus a possible message in flight. Grids are bounded to
500 rows by 1000 columns with checked frame-size fallback. If an attachment's
display queue fills, the daemon evicts only that lagging connection and keeps
processing the PTY and healthy peers. Handshake, writes and completion of started
frames have deadlines. The benchmark measures terminal parsing, deep scrollback
retention, ANSI projection and server-side search and excludes socket and UI costs.
