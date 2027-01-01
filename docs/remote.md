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

### Check SSH agent forwarding

For regular OpenSSH destinations, Teatime respects your
[`ForwardAgent` setting](https://man.openbsd.org/ssh_config#ForwardAgent).
OpenSSH defaults to `no`. If forwarding is enabled, processes with access
to the forwarded socket on the remote host can ask your local agent to
authenticate using loaded keys.

Check the [effective configuration](https://man.openbsd.org/ssh#G) before
running even `remote test`. Use the SSH destination behind the Teatime
label (`alice@lab.example` for `lab` above).

```sh
ssh -G -T alice@lab.example | grep '^forwardagent '
```

Unless you need forwarding, set `ForwardAgent no` in the matching `Host`
block in `~/.ssh/config` before broader defaults. Repeat the check and
look for `forwardagent no`. You can still use your local agent to log in.

## Install on a Linux host

Pass `--yes` to confirm replacement of `~/.local/bin/teatime` on the remote
host.

```sh
teatime remote install lab --yes --binary target/release/teatime --timeout 60s
```

The installer defaults to the current Teatime binary and accepts a Linux
x86-64 or AArch64 artifact built for the target. It streams the file over
SSH, verifies SHA-256 on the destination, checks execution and protocol
version, then atomically replaces the installed file. The proxy uses the
managed installation when present. `--enable-service` also enables the
remote systemd user service. Transfer verification checks correspondence to
the selected local artifact, whose provenance is controlled by the operator.

## Test and attach

Run `teatime remote test lab` to check the proxy and session list. Then
run `teatime connect lab dev` to create or join the `dev` session. Press
**Ctrl-]** to detach and use `teatime attach lab/dev` to return.
List destinations with `teatime remote list --json`. To forget the local
label, use `teatime remote remove lab`.

After an established remote attachment drops, the TTY and desktop clients
keep the last screen visible and show a reconnecting indicator. They retry
with exponential backoff and jitter for up to 60 seconds. A new snapshot
restores the screen, with input resuming on the new attachment. Input entered
while reconnecting is discarded. Ctrl-] still detaches a TTY, and closing a
desktop view cancels its reconnect. A shell exit ends the attachment.
During recovery, clients retry attachment conflicts and capacity errors.
Other protocol refusals end recovery.

**Check the active shell before typing sensitive input.** Reconnecting
by name selects the current active pane. The session may have been
recreated, and a restarted daemon can reuse pane IDs. In another terminal,
run `teatime -S lab session layout dev` to inspect the panes and shell PIDs.
If the target is unclear, detach and select it again. Input sent just
before the drop may already have reached the shell. Check the result
before repeating a command.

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
