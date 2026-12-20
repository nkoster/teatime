# ADR 0022 — Coordinate session termination with pane publication

## Context

[ADR 0008](0008-server-multiplexing-and-client-ipc.md) requires `Kill` to
reap every pane in the session. A split or new window can start its shell
while the registry is unlocked. Previously, it could publish after `Kill`
collected the pane IDs and before the last original pane left the registry.
A queued `NewWindow` could also find a different session under the same name.

## Decision

Identify a session by its first window ID for its entire lifetime, including
after that window closes. The daemon allocates these IDs monotonically and
rejects overflow. Bind additions to this generation before waiting for the
spawn lock. Check the generation and closing flag again at admission and
publication.

Under the registry lock, admission records a completion receiver for the
pending spawn. The existing spawn lock permits only one at a time. Publication
replaces that receiver with the pane task's normal completion path in the
same critical section as the layout change.

Under the same registry lock, `Kill` marks the session closing and takes the
pending receiver and the published pane handles. It signals the panes outside
the lock and waits for all completions. A rejected addition terminates and
waits for its own unpublished shell and closes the PTY before reporting the
cleanup result. If the last visible pane exits first, the waiting request
still holds its original handles. It never looks up the name again.

## Trade-offs and limits

Serializing every kill behind the daemon's spawn lock would delay unrelated
sessions. A closing flag alone would allow an acknowledgement while an
unpublished shell was still running. Tracking one extra completion keeps
the registry sections short and preserves the deadlines and process-group
limits of [ADR 0004](0004-bounded-lifecycle.md).

The generation stays internal. A fresh name-only request first resolved
after reuse addresses the new session. This includes retries after a lost
response. The protocol cannot infer which incarnation the caller intended.
