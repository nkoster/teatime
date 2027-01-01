# ADR 0011: Remote transport, reconnect and Tailscale SSH

## Context

An established OpenSSH attachment can lose its transport while the remote
daemon continues to run the PTY. P5 adds automatic recovery, remote bootstrap
and access over a tailnet with explicit node and Unix account authorization.

## Decision

A client transport opens a bounded-channel byte stream with the same
protocol negotiation for Unix sockets, OpenSSH and Tailscale SSH. Unix
connections verify the peer UID. OpenSSH requires host-key verification and
uses protocol-level keepalives. Tailscale destinations invoke the official
`tailscale ssh` adapter, which supplies the keys advertised by the tailnet.
The adapter forces strict host-key checking, ignores user SSH configuration
and disables alternate key stores and authentication methods. The destination's
Tailscale SSH policy authorizes the incoming tailnet identity and Unix
account. Under that account, `teatime proxy` connects to the private daemon
socket and the same peer-UID check applies. [Tailscale SSH documentation](https://tailscale.com/docs/features/tailscale-ssh)

Both transports pass [`-a`](https://man.openbsd.org/ssh#a) to OpenSSH
for proxy and management commands. Honoring `ForwardAgent yes` would let
remote processes request signatures from the local agent. Keeping
`SSH_AUTH_SOCK` available to the local client preserves agent-based login
without forwarding the socket.

The TTY and GUI share a reconnect policy for established remote attachments.
After transport loss, the client retires the stream, keeps the displayed
state and retries with a 250 ms initial delay, doubling to a 3 s cap with up
to 124 ms of jitter. The total retry window is 60 s per outage. A retry
renegotiates capabilities and requests the same attachment target at the
current dimensions. The fresh sequence-zero snapshot resets the projection.
Input is connection-scoped and the UI discards queued or deferred input
from an earlier connection. A failing write may have reached the peer before
the connection broke, so retries do not replay writes. The daemon still
owns session state, and the reconnect worker never creates a replacement
session.

The installer streams a user-selected executable with a SHA-256 check from
RustCrypto and a destination-side architecture and protocol check. It uses
a temporary file beside the final path and atomic replacement after
verification. Service installation is a separate, optional user action
composed through the existing service command.

Before remote display data reaches a physical terminal the frame reader
validates complete ANSI projection sequences. Scrollback carries SGR and
plain text. Typed terminal metadata keeps title and link handling separate
from display bytes. Layout decoding checks uniqueness and active IDs within
the same bounds enforced by the server.

## Alternatives and trade-offs

Protocol-level replay would need input acknowledgements and retained command
history. A fresh snapshot keeps recovery bounded and allows the terminal's
owner to keep running without an attached client.

A direct listener on a Tailscale address would require node-to-account
authorization and an additional daemon listener lifecycle. Tailscale SSH
uses the installed Tailscale and SSH clients and delegates identity and
account selection to tailnet policy. The daemon continues to accept Unix
socket connections only.

Reattach addresses the configured session name or pane ID. Protocol v1
does not include a daemon-incarnation token, so a target deliberately
recreated under the same name or ID can refer to a replacement. Recovery is
limited to the active server lifetime and any retained sessions.

The frame encoding and version stay at v1. Receivers now reject display
bytes outside the projected ANSI subset and inconsistent layout trees.
Seeded libFuzzer targets cover production frame reading and the server VT
projection, with property checks for canonical frames and layout invariants.
The local test suite exercises the SSH proxy lifecycle and uses a mock
Tailscale CLI for routing and policy refusal. Live tailnet interoperability
requires an authorized node pair.
