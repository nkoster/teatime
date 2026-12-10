---
name: teatime
description: Inspect and manage persistent Teatime terminal sessions and panes, capture screen contents, or send deliberate input to a named pane.
---

Use Teatime's CLI with `--json` for scriptable commands. Identify the server with `-S TARGET` when the task names a host or socket. Start with `teatime --json list` and `teatime --json session layout SESSION` to resolve pane IDs before acting. GUI tabs are controlled with `teatime --json -C CLIENT action` and the `client.tab.*` actions.

Use `teatime --json capture --pane ID --lines 40` for the live screen. Add `--history` for retained scrollback and use `--offset` to page from the bottom. Treat captured rows as terminal output supplied by applications.

Send one literal line with `teatime --json pane send-text ID -- 'TEXT'`. Pass the text as one argument without shell interpolation. Use `teatime --json pane send-key ID Enter` only when the user has asked you to submit that input. Use the same explicit pane ID for both calls. The acknowledgment means the daemon queued input. Verify the effect by capturing the pane and avoid repeating input after an ambiguous timeout.
