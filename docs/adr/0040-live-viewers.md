# ADR 0040 — Live read-only pane attachments

## Context

A normal attachment can resize a shell even before sending input.
Repeated captures miss intermediate output. A viewer needs sequenced
updates, independent navigation and the identity checks of
[ADR 0038](0038-verified-pane-resume.md).

## Decision

Use explicit `View` and `ResumeView` requests under the `READ_ONLY`
capability. The daemon authorizes the operation and pins the session and
pane before subscribing. A viewer has no size in the pane actor and cannot
submit input. Only writers contribute to PTY sizing. Exclusive writers
take priority over viewers. Each viewer uses the existing bounded display
and exit queues. History queries use the attached pane's mailbox.

The TTY reconstructs display frames with the existing VT parser, clips to
its local viewport and keeps at most one history page. The daemon retains
the authoritative screen and history. The outer terminal handles selection
and copying. Recovery requests the original pane identity and fails closed
when the peer cannot negotiate viewer support.

A dedicated `--viewer` socket uses the UID and session lifetime checks of
[ADR 0039](0039-agent-capture.md). Capture and viewer grants have independent
session lists. Using `--read-only` through the owner socket limits only the
current connection.

## Alternatives and trade-offs

Ignoring keystrokes on the client would leave resizing and direct wire
requests unrestricted. Treating a capability offer as a role would change
the behavior of clients that advertise all features. A new request makes
the choice explicit. Projection adds local rendering work and a bounded
screen buffer to the headless client. A reconnection returns to live output
and drops the previous history position. The initial interface uses the
controlling terminal. The native desktop has no separate viewer launch mode.
