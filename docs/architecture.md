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
attachment. A registry serializes named creation. PTY allocation and process
spawn run on a blocking worker, with only one spawn in flight so no Teatime
child can inherit a PTY between its allocation and application of close-on-exec.
Session tasks update state with or without an attachment. The task sends an
initial snapshot and subsequent terminal-model updates in order over one
bounded channel. Resize changes the kernel PTY and the model in the same task
and emits a replacement snapshot. Child exit drains immediately available
output within a fixed budget. Explicit kill and daemon shutdown signal the
terminal foreground and shell process groups before reaping the leader.
Closing the last master also invokes the platform's controlling-terminal hangup
semantics. Jobs which leave those groups and keep running are outside this
lifecycle guarantee.

Phase 1 permits multiple named shells, with one active attachment per shell.
Future multiplexing will make pane ownership explicit and introduce structured
screen deltas suitable for graphical clients. A transport adapter can relay the
same protocol over an SSH authenticated channel without changing the model or
the PTY owner. The first implementation is limited to local Unix sockets.

## Operational limits

The daemon admits up to 32 simultaneous connections and 16 sessions. Each
session retains 128 scrollback lines, 32 KiB of pending input and four display
messages per attachment. A client whose display queue fills reconnects to a
fresh snapshot. Connection handshake and writes have deadlines. An
uninterruptible OS operation can postpone shell reaping. The benchmark measures
terminal parsing and ANSI projection in isolation and excludes socket and UI costs.
