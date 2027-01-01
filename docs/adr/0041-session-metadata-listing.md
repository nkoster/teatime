# ADR 0041 — Session metadata listing

## Context

`List` (tag 4) and `Sessions` (tag 12) return only each session's name and
active-pane PID. That keeps scripting simple, but gives interactive users
neither attachment state nor pane counts, session age, terminal titles or
working directories in `teatime list` and the desktop session picker.

## Decision

Add bit 17 (`SESSION_INFO`) with explicit `ListDetails` (tag 47) and
`SessionDetails` (tag 48) messages while keeping `List` and `Sessions`
unchanged for legacy peers.

Each `SessionDetail` carries strictly bounded fields: the session `Name`,
active-pane `pid`, `windows` (1–16), `panes` (`windows`–64), total
`attachments` across all panes in the session, monotonic `age_secs` from
`SessionEntry` creation, sanitized active-pane OSC 2 `title` (up to 64 UTF-8
bytes, no control characters) and sanitized `cwd` (up to 256 UTF-8 bytes, no
control characters).

In `teatimed`, each pane actor publishes sanitized OSC 2 title changes to a
`watch` channel owned alongside `PaneEntry`, so `ListDetails` reads titles
without sending commands to or blocking on busy shells. Working directory
paths are resolved on Linux via `/proc/<pid>/cwd` inside `pty.rs` on the
blocking pool after releasing the session registry lock, preserving the tail
with an ellipsis if a path exceeds 256 bytes and returning an empty string on
other platforms or exited children.

Restricted `--agent-capture` and `--viewer` sockets never negotiate
`SESSION_INFO` and reject `ListDetails` with `Invalid`, preserving cross-account
isolation from [ADR 0039](0039-agent-capture.md) and [ADR 0040](0040-live-viewers.md).

In `teatime list`, interactive TTY output renders an aligned, width-aware
table (`SESSION`, `STATE`, `PANES`, `AGE`, `TITLE`, `PID`), falling back to a
two-column `SESSION`/`PID` table on older daemons and printing
`No active sessions.` when empty. Non-TTY output stays headerless
`<name>\t<pid>` TSV for scripts, while `--json` adds the new metadata fields
alongside `name` and `pid`. The desktop session picker reuses the same
negotiated client helper.

## Alternatives and trade-offs

Extending tag 12 in place based on negotiated capabilities would reuse a tag
but make frame decoding context-dependent; explicit tags 47 and 48 match
the existing protocol convention and keep `FrameReader` stateless for size
checks. Querying each pane actor on demand for its title would risk stalling
`teatime list` behind a busy child, whereas a `watch` channel adds one small
string per pane and updates only when the OSC 2 title changes. Non-Linux hosts
omit `cwd` until platform-specific lookups are added behind the `pty.rs`
boundary, falling back cleanly to the OSC 2 title or `-`.
