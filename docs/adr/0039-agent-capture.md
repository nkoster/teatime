# ADR 0039 — Allow selected captures from a separate Unix account

## Context

The owner can control every session through the private daemon socket.
An owner shell can also reach the GUI control socket. Protocol capabilities
are chosen by clients and describe supported features. In particular,
`AGENT_IO` covers both captures and input.

## Decision

Allow the foreground daemon owner to grant one other local UID capture
access through a separate socket. Keep the existing private endpoints
unchanged. Check the kernel peer UID on both sides before exchanging frames.
Require an explicit path and daemon owner UID for the agent client. Limit
the extra endpoint to eight simultaneous connections within the existing
daemon limit of 64.

Bind each configured name once when the daemon publishes the session.
The session retains its permission until it closes. Under the registry lock,
resolve the target, check the owning session and retain that pane's mailbox.
Use the same missing-target error for unauthorized and unknown targets.
Reject all operations except capture before dispatch, regardless of offered
features. No wire fields change.

## Alternatives and trade-offs

A role supplied by the client or an environment variable cannot constrain
a process that can open the private socket. A separate account keeps those
sockets private. Allowing input into an owner shell would restore owner
access. A name-only lookup on each capture would expose a replacement
session. Per-pane grants and live editing would require additional lifetime
and revocation rules.

This initial grant requires a shared group, one dedicated account and
explicit foreground startup. Every pane of an allowed session is readable,
including retained history. Grants are local and last at most one daemon
lifetime. Interactive viewers and writable isolated shells are outside
this decision. See the [setup guide](../agents.md#share-captures-with-a-separate-account)
and [Linux verification](../security.md#testing-account-isolation).
