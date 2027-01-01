# ADR 0017 — Bind desktop reads to the attached pane

## Context

The desktop sends input and receives display updates on one attachment. It reads
history, search results and scrollback pages over separate connections. A
server split or selection changes the session's active pane while existing
attachments keep their original shells. Looking up the current layout before
each read would still race a selection change.

## Decision

Use the pane ID from [`AttachedIdentity`](0038-verified-pane-resume.md)
for all three reads, including relative scrollback requests. A failed pane read never
falls back to a name or starts a daemon.

Each initial snapshot gets a fresh client-local generation, including when a
view is replaced. Match replies to the attachment and request that initiated
them. Invalidate the history dialog, search results, selection and scrollback
page when the attachment changes. Redispatch an open search after reconnect.

## Trade-offs

Independent read requests still use IDs scoped to the current daemon.
Requiring an identity at attachment time removes the session-name fallback
that could redirect a read after a split. Older daemons cannot attach.
