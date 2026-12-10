# Remote sessions

Register an SSH destination, verify the Teatime connection and attach to a
persistent session.

```sh
teatime remote add lab alice@lab.example
teatime remote test lab
teatime connect lab dev
teatime attach lab/dev
teatime remote list --json
teatime remote remove lab
```

OpenSSH uses the destination's configured authentication and requires a
trusted host key before forwarding Teatime frames. Establish trust and
configure noninteractive authentication using your normal SSH setup. The
first connection runs a Teatime proxy as the remote Unix account. The same
account owns the daemon and terminal sessions.

After an established remote attachment drops, the TTY and desktop clients
keep the last screen visible and show a reconnecting indicator. They retry
with exponential backoff and jitter for up to 60 seconds. A new snapshot
restores the screen, with input resuming on the new attachment. Input entered
while reconnecting is discarded. Ctrl-] still detaches a TTY, and closing a
desktop view cancels its reconnect. A shell exit or an explicit protocol
refusal ends the attachment.

## Install on a Linux host

Pass `--yes` to confirm replacement of `~/.local/bin/teatime` on the remote
host.

```sh
teatime remote install lab --yes --binary target/release/teatime --timeout 60s
teatime remote test lab
```

The installer defaults to the current Teatime binary and accepts a Linux
x86-64 or AArch64 artifact built for the target. It streams the file over
SSH, verifies SHA-256 on the destination, checks execution and protocol
version, then atomically replaces the installed file. The proxy uses the
managed installation when present. `--enable-service` also enables the
remote systemd user service. Transfer verification checks correspondence to
the selected local artifact, whose provenance is controlled by the operator.

## Tailscale SSH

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
teatime attach tail-lab/dev
```

Use the destination node's full MagicDNS name and the target Unix username.
`tailscale ssh` verifies the host key advertised by the tailnet and checks
access through its SSH policy. `teatime server tailscale disable` disables
Tailscale SSH on the local node. The same Teatime daemon and Unix socket
serve local and remote users of that account. [Tailscale SSH documentation](https://tailscale.com/docs/features/tailscale-ssh)
