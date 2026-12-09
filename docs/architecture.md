# Architecture

The headless milestone is a daemon with a resident, named single-pane shell and
a native TTY client. Session persistence is the lifetime of the daemon. A
disconnect releases the attachment, leaving the PTY, shell and terminal emulator
running. The Linux milestone requires real PTY I/O, kernel resize, independent
session and client lifetimes, a fresh screen snapshot on attach, deterministic
leader reaping, resource cleanup, integration coverage and clean Cargo checks.

The workspace has four crates. The dependency direction is:

- `teatime-protocol` defines bounded messages and framing over an asynchronous
  byte stream. It has no Unix or terminal dependency.
- `teatime-unix` depends on the protocol's validated size type and contains
  shared local transport identity and descriptor helpers.
- `teatimed` uses both libraries and owns the Unix listener, session registry,
  PTY and terminal state. The PTY module is the Unix process boundary.
- `teatime` uses both libraries and owns the local TTY and connection.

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

Phase 1 permits multiple named shells, with one active attachment per shell.
Future multiplexing will make pane ownership explicit and introduce structured
screen deltas suitable for graphical clients. A transport adapter can relay the
same protocol over an SSH authenticated channel without changing the model or
the PTY owner. The first implementation is limited to local Unix sockets.

## Operational limits

The daemon admits up to 32 simultaneous connections and 16 sessions. Each
session has 128 scrollback lines, a 16-command mailbox, up to 32 KiB of pending
PTY input and four queued display messages per attachment, plus a possible
message in flight. If a display queue fills, the daemon drops the connection
and keeps processing the PTY. Handshake, writes and completion of started
frames have deadlines. The benchmark measures terminal parsing and ANSI
projection and excludes socket and UI costs.
