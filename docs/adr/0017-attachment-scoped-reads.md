# ADR 0017 — Bind desktop reads to the attached pane

## Context

The desktop sends input and receives display updates on one attachment. It reads
history, search results and scrollback pages over separate connections. A
server split or selection changes the session's active pane while existing
attachments keep their original shells. Looking up the current layout before
each read would still race a selection change.

## Decision

Use the pane ID negotiated at attach time under [ADR 0015](0015-inherit-shell-working-directory.md)
for all three reads, including relative scrollback requests. Keep the existing
session-name fallback for attachments without an ID. A failed pane read never
falls back to a name or starts a daemon.

Each initial snapshot gets a fresh client-local generation, including when a
view is replaced. Match replies to the attachment and request that initiated
them. Invalidate the history dialog, search results, selection and scrollback
page when the attachment changes. Redispatch an open search after reconnect.

## Trade-offs

Reconnecting by name preserves existing session semantics and can select a
different shell. Reusing an old numeric ID could select an unrelated pane
after a daemon restart. Protocol v1 has no persistent daemon identity.
Without `AttachedPane`, an older daemon can still resolve a name to a
different pane after a split. The desktop keeps those legacy reads available
with this documented limitation. No wire format changes are needed.
