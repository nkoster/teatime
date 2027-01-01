# Architecture

The daemon owns named sessions, each organized into windows and split pane
trees. Each pane has its own PTY, shell and terminal state. A disconnect
releases the attachment and leaves the pane running. A shell exit closes its
pane. The last pane to close ends the session. Stopping the daemon ends all
its sessions. The Linux milestone requires real PTY I/O, kernel resize,
independent session and client lifetimes, a fresh screen snapshot on attach,
deterministic leader reaping, resource cleanup, integration coverage and
clean Cargo checks.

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

A single asynchronous task owns each pane's PTY, child handle, terminal parser
and set of attachments. PTY allocation and shell spawn run on a blocking
worker under a separate spawn lock. Serialization protects the interval
between PTY allocation and close-on-exec without blocking lookups, listing
or reaping.
The daemon collects completed pane tasks and removes their registry entries.
Pane tasks update state with or without an attachment. Each attachment has
its own bounded channel for the initial snapshot and subsequent updates.
Resize changes the kernel PTY and the model in the same task
and emits a replacement snapshot. Child exit drains up to 128 KiB of immediately
available data. If the slave closes first, the daemon waits briefly for the
leader's exit status before terminating a leader that's still running. Explicit
kill and daemon shutdown bypass the command queue, signal the shell group and
any confirmed foreground group, reap the leader and close the master.
The portable cleanup limits are described in [ADR 0004](adr/0004-bounded-lifecycle.md).

The GUI arranges views of local and remote sessions into desktop windows, tabs
and [splits](desktop.md#splits-and-attachments). It exposes a UID-verified
client-control socket (`-C/--client`) for live `Action` dispatch and consumes
the same ANSI projection as the TTY. Scrollback requests retrieve history
from the pane without taking an attachment. The OpenSSH adapter relays the
existing protocol through a remote Unix socket. See [ADR 0005](adr/0005-native-desktop.md),
[ADR 0008](adr/0008-server-multiplexing-and-client-ipc.md), and
[ADR 0009](adr/0009-deep-scrollback-search-and-terminal-fidelity.md).

The negotiated `AGENT_IO` requests use the same pane actor. Capture reads
plain terminal rows within a response budget, and one-shot input uses the
bounded queue and current terminal modes. See
[ADR 0012](adr/0012-agent-skill-and-hook-registry.md).

## Operational limits

| Resource | Limits |
| --- | --- |
| Server layout | 16 sessions per daemon, 16 windows per session, 16 panes per window, 64 panes total per daemon |
| Connections | 64 simultaneous connections per daemon including at most 8 restricted connections across both sockets. Per pane, up to 8 shared writers and 8 [viewers](adr/0040-live-viewers.md), or one exclusive writer |
| Terminal size | 1–500 rows × 1–1000 columns. Shared panes take the minimum of each dimension independently. |
| Retained scrollback | 10,000 rows per pane by default, configurable from 0 to 50,000 at daemon startup. Up to 16 MiB of stored row data per pane. |
| History dialog | Up to 512 rows with `SCROLLBACK` or 128 with legacy `HISTORY`, subject to the desktop setting and available rows |
| Frame size | 4097 bytes per request, 4 MiB per response, 1 MiB per `Capture` response. Counts include the tag and exclude the four-byte length prefix. |

The daemon evicts the oldest rows to stay within both retention limits.
It counts the UTF-8 bytes in stored rows, including formatting. Spare
allocation capacity, metadata, screen buffers and queues use additional
memory. A [scrollback response](protocol.md#scrollback-and-search) can
reach its byte limit before its row limit. With `HISTORY_STREAM`, the daemon
sends the remaining slices on the same connection. It keeps the original
pane and absolute line range across writes while the pane processes new
output. See [ADR 0027](adr/0027-stable-history-and-unicode-search.md).

Each pane has a 16-command mailbox and up to 32 KiB of pending PTY input.
Each attachment can queue sixteen display messages plus one in flight.
The daemon reserves one additional slot for the shell's
[exit status](adr/0036-attachment-exit-status.md).
If another display message would exceed the limit, the daemon evicts only
that lagging connection and keeps processing the PTY and healthy peers.
Handshake, writes and completion of started frames have deadlines.
The benchmark measures terminal parsing, deep scrollback
retention, ANSI projection and server-side search and excludes socket and UI costs.
