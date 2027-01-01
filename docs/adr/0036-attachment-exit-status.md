# ADR 0036 — Preserve shell exit status at the display queue limit

## Context

The final snapshot or metadata can occupy the last of sixteen display slots.
In that case a nonblocking send of `Exit` failed and the client saw EOF after
the queued output.

## Decision

Reserve one extra slot in each attachment's channel before sending the
initial snapshot. The session consumes the reservation on shell exit,
placing the status behind all pending display messages. Detaching or
evicting the client releases the reservation.

## Alternatives and trade-offs

Waiting for space could delay session cleanup and other clients. A separate
channel would require the writer to coordinate the order of output and exit.
The reserved slot keeps the existing display limit and wire format. A peer
evicted on display overflow or disconnected during a write can still miss
the status.
