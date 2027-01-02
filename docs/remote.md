# Remote sessions

## Prepare the destination

Set up noninteractive OpenSSH authentication and verify the host key using
your usual SSH setup. Register the destination locally.

```sh
teatime remote add lab alice@lab.example
```

Even `remote test` runs `teatime proxy` on the destination. The SSH command
uses the remote account's executable `~/.local/bin/teatime` first, then
looks for `teatime` on its noninteractive `PATH`. If a compatible client
is already there, [test the connection](#test-and-attach). The proxy
can start the account's daemon on demand. If autostart is disabled,
start the daemon on the host first.

Everyone connecting as the same remote Unix user shares access to that
account's sessions. Use separate accounts when users or agents need
isolation. Keep the daemon socket private and use SSH for network access.

### SSH agent forwarding

You can use your local SSH agent to log in. Teatime passes
[`-a` to OpenSSH](https://man.openbsd.org/ssh#a) to disable agent
forwarding even if `~/.ssh/config` sets `ForwardAgent yes`. This applies
to remote tests, installation, session connections and reconnects.
Commands you run on the remote host cannot use your local agent through
that connection. Teatime leaves your SSH configuration unchanged.

## Install on a Linux host

Pass `--yes` to confirm replacement of `~/.local/bin/teatime` on the remote
host.

```sh
teatime remote install lab --yes --timeout 60s
```

When `--binary` is omitted, Teatime checks `uname -s` and `uname -m` on the
destination over SSH (accepting Linux `x86_64` or `aarch64`) and selects the
matching statically linked headless binary in this order:

1. `../libexec/teatime/teatime-linux-<arch>` relative to the running `teatime`
   executable (bundled for both `x86_64` and `aarch64` in Linux release
   packages).
2. `target/<arch>-unknown-linux-musl/release/teatime` in a local checkout
   (built with `make static-release`).
3. The running `teatime` executable itself, only if it is statically linked
   and matches the destination architecture.

Passing `--binary PATH` skips the pre-upload probe and uploads that explicit
Linux `x86_64` or `aarch64` ELF executable in a single SSH round-trip:

```sh
teatime remote install lab --yes --binary target/x86_64-unknown-linux-musl/release/teatime --timeout 60s
```

Teatime checks the selected ELF architecture before uploading, enforces
`--timeout` across the probe and upload steps, streams the binary over SSH,
verifies SHA-256 on the destination, runs `--version` to confirm execution and
protocol version, refuses a directory at `~/.local/bin/teatime` and replaces
the executable atomically with POSIX/BusyBox-compatible commands (supporting
both GNU/Debian hosts and Alpine Linux). If a dynamically linked binary fails
to run on an older glibc or musl server, the error notes the bundled static
payload, `make static-release` and `--binary PATH`.

The proxy uses `~/.local/bin/teatime` when present. `--enable-service` also
enables the remote systemd user service. On hosts without systemd, the proxy
starts the daemon on demand without `--enable-service`. You can also install
the standalone static headless archive directly on a server with
`install.sh --headless` (see the [packaging guide](packaging.md#linux-installer)).
Transfer verification checks correspondence to the selected local artifact,
whose provenance is controlled by the operator. See
[ADR 0043](adr/0043-portable-remote-deployment.md).

## Test and attach

Run `teatime remote test lab` to check the proxy, attachment support and
session list. If the running remote daemon lacks `RESUME_PANE`, follow
the [upgrade guide](packaging.md#upgrade-and-rollback). Installing a new
binary leaves an existing daemon running its previous code.

Once the test succeeds, run `teatime connect lab dev` to create or join
the `dev` session. Press
**Ctrl-]** to detach and use `teatime attach lab/dev` to return.
List destinations with `teatime remote list --json`. To forget the local
label, use `teatime remote remove lab`.

To watch an existing session, run `teatime attach --read-only lab/dev`.
SSH authenticates the remote account as usual. This option limits one
attachment. A [viewer socket](../README.md#live-read-only-viewing) enforces
permissions for a different local UID. Viewers reconnect with `ResumeView`
and a fresh live screen, with input disabled throughout.

After a connection drops, the TTY and desktop clients automatically resume
only the original pane, even if another client activated a different pane.
This requires [verified recovery](protocol.md#remote-attachment-recovery-and-response-validation)
on both the client and daemon. During recovery the clients keep the last
screen visible and show a reconnecting indicator. They retry
with exponential backoff and jitter for up to 60 seconds. A new snapshot
restores the screen, with input resuming on the new attachment. Input entered
while reconnecting is discarded. Ctrl-] still detaches a TTY, and closing a
desktop view cancels its reconnect. A shell exit ends the attachment.
During recovery, clients retry attachment conflicts and capacity errors.
Other protocol refusals end recovery.

**If Teatime cannot verify the pane**, automatic recovery stops. This
happens after a daemon restart or when the original pane is gone.
Inspect the current panes and shell PIDs with
`teatime -S lab session layout dev`. Use `teatime -S lab pane attach ID`
to select a particular pane. Attaching by name or clicking **Reconnect**
in the desktop opens the session's current active pane. Check whether a
command sent just before the drop already ran before repeating it.

## Tailscale SSH

**Experimental.** The [transport tests](../crates/teatime/tests/commands.rs)
use a simulated Tailscale CLI. A [live tailnet test](../ROADMAP.md) is
pending. The same remote proxy prerequisite applies.

Use Tailscale SSH on a node under your tailnet's network and SSH access
policy. The Tailscale CLI requires the node's normal operator permissions.

```sh
# On the destination node
teatime server tailscale status
teatime server tailscale auth
teatime server tailscale enable

# On the client
teatime remote add tail-lab tailscale://alice@lab.example.ts.net
teatime remote test tail-lab
teatime connect tail-lab dev
```

Use the destination node's full MagicDNS name and the target Unix username.
`tailscale ssh` verifies the host key advertised by the tailnet and checks
access through its SSH policy. `teatime server tailscale disable` disables
Tailscale SSH on the local node. The same Teatime daemon and Unix socket
serve local and remote users of that account. [Tailscale SSH documentation](https://tailscale.com/docs/features/tailscale-ssh)
