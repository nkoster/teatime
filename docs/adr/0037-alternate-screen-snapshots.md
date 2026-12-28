# ADR 0037 — Preserve the active buffer in negotiated snapshots

## Context

The desktop rebuilds its parser from each daemon snapshot. Visible cells
and cursor key mode alone cannot distinguish a pager on the alternate
screen from a shell on the primary screen. The desktop needs this distinction
to route the wheel to the application or to retained history.

## Decision

Negotiate `ALTERNATE_SCREEN` on desktop attachments. The daemon derives one
leading `CSI ? 1049 h` from the displayed alternate buffer, including when
synchronized output holds a previous frame. It budgets the prefix before
formatting the response and removes it for peers that omit the capability.
The decoder accepts the sequence only at the start of a negotiated snapshot.
Each snapshot starts from a fresh parser, so the buffer and its contents
always arrive together.

The desktop gives application mouse reports priority. When forwarding is
enabled and an alternate-screen application requests no tracking, the
desktop encodes vertical wheel motion as unmodified cursor keys. It queues
at most one screenful per event through the existing attachment input path.
The daemon retains ownership of the PTY, both buffers and shell history.

## Alternatives and trade-offs

A separate metadata frame would require synchronizing buffer identity
with the display sequence. An unconditional escape would break older
decoders and could switch the physical terminal used by `teatime attach`.
Process names cannot reliably identify nested or remote pagers. Buffer
state works across those boundaries, though other alternate-screen
applications can also receive arrows. Older daemons and primary-screen
pagers retain the existing scrollback behavior.
