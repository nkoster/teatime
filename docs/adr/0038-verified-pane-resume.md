# ADR 0038 — Verify the pane before automatic reattachment

## Context

[ADR 0011](0011-remote-transport-and-tailscale.md) allowed retries by
session name or pane ID. Another client can change the active pane while
the transport is down. Session names can be reused and pane numbering
restarts with the daemon. Even an attachment that sends no input can
resize another shell.

## Decision

Require `RESUME_PANE` for every local and remote attachment in protocol
v1. Retire the numeric-only `AttachedPane` response. A client checks
support before sending an attachment request. The daemon rejects clients
that omit the capability before looking up the target.

The daemon reads 16 random bytes
from the OS at startup and combines them with the session generation
(its first window ID) and pane ID. Both counters are checked and never
reused within the daemon. The initial attachment reports this identity
before the snapshot. A retry supplies it in a single `ResumePane` request.
Under the registry lock the daemon checks the live session and pane and
retains the original pane's command sender. Only then can attachment
affect the PTY. No lookup by name follows the check.

The client requires the same identity in the reply and a fresh snapshot
before accepting input. A missing pane requires explicit selection.
A missing capability requires upgrading the client or daemon.

## Alternatives and trade-offs

A layout query followed by a normal attach races with session changes.
Checking only the response comes too late to prevent a resize. Retained
reconnect tickets would require expiration and per-client storage. This
identity costs one fixed-size field per daemon and no retry records.
It is public and grants no permissions. The Unix account and SSH remain
the trust boundary.

Older clients send identical requests for manual attachments and retries.
Allowing either would permit an automatic retry to select a replacement
shell. Both peers must therefore support this change even for manual
attachments. Keeping the protocol version lets users list sessions and
check daemon status during upgrades. Independent history, search and
management requests are outside the attachment contract.
