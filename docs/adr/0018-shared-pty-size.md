# ADR 0018 — Reconcile shared PTY size after delivery

## Context

Under [ADR 0008](0008-server-multiplexing-and-client-ipc.md), different
clients can set the minimum rows and columns of a pane. A full or closed
display queue can remove a client during a screen or metadata broadcast.
By the time a disconnect command arrives, that client may already be gone.
The command queue can also be full.

## Decision

The pane task checks for closed receivers and recomputes the viewport after
each turn, before acknowledging attach or detach. The connection task drops
the receiver before trying to wake the pane. If the command queue is full,
pending work already guarantees another turn.

Finish the current broadcast before resizing the PTY and terminal. Send a
replacement snapshot to each remaining client and check the minimum again.
Each additional resize requires another removal, so the loop is bounded by
the eight attachments. Publish the resulting count to the registry. An empty
pane keeps its last dimensions.

## Trade-offs

Checking up to eight receivers per turn keeps disconnect handling independent
of command queue capacity. Resizing recursively inside delivery could send
frames out of order or compute a minimum from a partially processed list.
If another client falls behind during recovery, a healthy peer can receive
successive snapshots. Each advances its existing display sequence.
