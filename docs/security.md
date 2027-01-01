# Threat model

The daemon runs as the invoking user. That Unix account is the trust boundary.
A same-UID peer can create, attach to, and end any of its sessions and can type
arbitrary shell commands as that user. A different UID must be denied by the
private socket directory and peer credentials. Root can bypass the boundary.
The daemon exposes no network listener. Remote sessions relay frames through
`teatime proxy` under the authenticated remote Unix account. OpenSSH uses
strict host-key verification and batch authentication. Teatime disables
[SSH agent forwarding](remote.md#ssh-agent-forwarding) on its connections.
A `tailscale://` destination uses Tailscale SSH with tailnet-advertised host
keys and tailnet SSH policy. The proxy connects through the same UID-checked
socket.
See [ADR 0011](adr/0011-remote-transport-and-tailscale.md).

## Known risks and limitations

These limits apply to protocol v1. [P15](../ROADMAP.md#p15-protocol-security)
tracks proposed changes and additional tests.

- **Access to all sessions.** Any admitted client can request
  [`AGENT_IO` and `SERVER_CONTROL`](protocol.md#capability-negotiation),
  read history, send input and stop the daemon. A capture is a read-only
  operation, but the client can also issue other requests. `--exclusive`
  blocks concurrent attachments and one-shot input while attached. It
  still allows capture and session termination. Use separate Unix accounts
  for [agents](agents.md#session-access) or users who should be isolated.
- **Attachment identity has a limited scope.** Every attachment requires
  `RESUME_PANE` on both peers. Automatic recovery checks the original
  daemon, session and pane. Manual attachments and saved desktop layouts can
  select a different shell. [Check the target](remote.md#test-and-attach)
  before sending sensitive input. A command sent before the disconnect
  may already have run. The identity cannot authenticate the server or
  detect a program change inside a running shell.
- **Network protection depends on SSH.** Protocol frames have no built-in
  authentication, encryption or integrity protection. Never expose the
  raw stream over TCP.
- **Unix account isolation needs further testing.** The daemon and GUI
  enforce socket permissions and check peer UIDs. The automated suite
  does not yet test both sides of these connections under two distinct
  Unix accounts.

## Local sockets and child processes

The socket parent must be owned by the daemon UID, private, and a real directory.
A per-socket advisory lease prevents concurrent daemons from replacing each
other's endpoints. A stale socket can be reclaimed after the lease is acquired
and a connect probe confirms there is no listener. The client also checks the
server UID. Do not locate a socket under a path whose ancestors another user
can replace.

Each GUI exposes a separate control socket under
`$XDG_RUNTIME_DIR/teatime/clients/` (directory mode `0700`, socket mode
`0600`). Any same-UID process with access to that socket can dispatch GUI
actions through `-C/--client`. The control channel checks peer UIDs, caps
frames at 64 KiB and applies a five-second I/O deadline.

Shells inherit the daemon's environment with `TERM` and `COLORTERM`
overridden. Start the daemon without secrets that its shells should not
receive. Shells start in the daemon's working directory by default. On Linux
the daemon can [inherit a source pane's directory](protocol.md#sessions-and-server-control).
Clients cannot supply an executable, environment or directory path on the wire.

## Protocol and terminal data

Frame sizes are checked before allocation. Connection count, session count,
pane count, attachment count, parser scrollback, terminal size, PTY input and
subscriber queues are bounded.

The model synthesizes display output from parsed state. Clipboard escape requests are
discarded. Titles and validated hyperlinks travel as structured metadata and
opening a link requires user interaction. The wire decoder checks display
sequences before forwarding a frame to a TTY, allowing only the projection's
cursor, styling and input-mode operations. The client intersects advertised
and returned capability bits. Only the GUI requests private keyboard
settings. TTY attachments and scrollback rows reject those sequences.
The decoder limits extended SGR to the [negotiated underline forms](protocol.md#keyboard-modes-and-text-decoration).
Scrollback styling accepts SGR.
Plain history, search previews and tool diagnostics reject or remove terminal
controls. The layout parser verifies active IDs and rejects duplicates and
oversized trees.

A [streamed History read](protocol.md#scrollback-and-search) retains a
pane command sender and a fixed range. The daemon writes one bounded
slice at a time and keeps normal eviction active. The client accepts up
to 512 rows of at most 16 KiB each, checks progress and discards incomplete
results. A failed read cannot switch to another pane by retrying the name.

Capture and one-shot pane input use the existing UID and SSH trust boundary.
Capture returns plain terminal rows. Treat the captured text as content
from the application running in the pane. One-shot text input rejects
control characters, and the pane actor honors exclusive attachments and the
same bounded input queue as attached clients. A named key can send an
explicit Enter or control key. An input acknowledgment confirms queueing and
may be lost during disconnect.

SSH diagnostics and management tool output are bounded. Remote deployment
requires explicit confirmation and a verified executable before replacement
under the remote user's home directory.

The frame reader and VT parser run in seeded AddressSanitizer fuzz smokes.
Property tests cover message round trips, limits and layout invariants.
These checks cover the project's frame and projection paths. The operating
system, OpenSSH and Tailscale retain their own trust and update boundaries.

## Local configuration and agent setup

Local `init.lua` runs in a fresh bounded Lua VM. It receives a read-only
declarative API and no standard-library access. The daemon does not execute Lua.
External imports read their input as configuration data and only apply compatible
values and actions. See [ADR 0010](adr/0010-layered-configuration-and-lua.md).

Agent setup embeds its skills and optional provider startup hooks (`codex`,
`claude`, `copilot`, `gemini`, `antigravity`, and `cursor`) in the local client.
Installation uses the invoking user's provider directories. Each startup hook
only checks CLI availability on `PATH` and emits fixed output without executing
`teatime`. Each provider retains its own hook trust boundary (for example,
Codex requires its own hook trust review). See
[ADR 0012](adr/0012-agent-skill-and-hook-registry.md).

## Dependency audits

The [dependency audit workflow](../.github/workflows/dependency-audit.yml)
checks the main workspace and the separate fuzz workspace on changes to Cargo
manifests, lockfiles, or the audit configuration, and runs weekly. It uses
`cargo-deny` with [RustSec](https://rustsec.org/) and the repository's
[dependency policy](../deny.toml). Known vulnerabilities, unsound crates,
unapproved licenses, and unexpected crate sources fail the check. Unmaintained
and yanked crates are reported as warnings.

Run the same checks from the repository root:

```sh
cargo install --locked cargo-deny@0.22.3
cargo deny --locked --all-features --config deny.toml check -W unmaintained advisories licenses sources
cargo deny --locked --all-features --manifest-path fuzz/Cargo.toml --config deny.toml check -W unmaintained advisories licenses sources
```

Check installed system libraries listed in [Linux packaging](../packaging/package.sh)
and the [FreeBSD port](../packaging/freebsd/Makefile) against the OS vendor's
security advisories. Include OpenSSH and Tailscale where they are used.
The [Linux installer](../www/install.sh) downloads a tarball and its SHA-256
file from the same GitHub release over HTTPS. It checks the digest before
extraction. Anyone who can replace both assets can supply a matching digest.
Use only a trusted release repository, including when setting `TEATIME_REPO`.
The installer runs both downloaded programs to check their versions.

The workflows pin external actions to full commit SHAs. Check workflow changes
locally with `zizmor --offline .github/workflows/`.
