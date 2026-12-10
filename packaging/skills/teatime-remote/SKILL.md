---
name: teatime-remote
description: Set up a user-selected Teatime host over OpenSSH or Tailscale SSH and verify remote session discovery.
---

1. Identify the SSH destination or `tailscale://[USER@]HOST` and the label the user wants to use. Host identity and authentication use OpenSSH or Tailscale SSH. Keep existing host verification enabled.
2. Run `teatime --json remote test HOST` to check the protocol endpoint. If Teatime is missing on a Linux host and the user wants deployment, run `teatime --json remote install HOST --yes --binary PATH` with a trusted architecture-matched Linux release binary. Add `--enable-service` only when the user requests a login service.
3. Register the destination using `teatime --json remote add LABEL HOST`. Verify with `teatime --json remote test LABEL` and `teatime --json -S LABEL list`. Report any SSH authentication or protocol failure using the diagnostics on stderr.
