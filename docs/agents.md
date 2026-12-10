# Using Teatime with agents

```sh
teatime skill setup --check --json
teatime skill setup --agent codex --json
teatime skill setup --agent opencode --json
```

The Codex adapter is the default. It installs `teatime`, `teatime-migrate`,
and `teatime-remote` under `$HOME/.agents/skills` and merges its startup
hook into `$CODEX_HOME/hooks.json` (default `$HOME/.codex/hooks.json`).
The hook reports Teatime CLI availability when `teatime` is on PATH.
Review it in Codex with `/hooks`. OpenCode installs into
`${XDG_CONFIG_HOME:-$HOME/.config}/opencode/skills` and reports hooks
as `skipped`. Its compatibility discovery can also see skills in
`$HOME/.agents/skills`. [Codex skills](https://learn.chatgpt.com/docs/build-skills),
[Codex hooks](https://learn.chatgpt.com/docs/hooks), [OpenCode skills](https://opencode.ai/docs/skills/).

Setup reports a top-level status and a status and expected SHA-256 for each
managed artifact. Installation prints `installed`, `updated`, or
`unchanged`. Check mode writes nothing and exits 0 for `unchanged` or 3 for
`missing` or `outdated`. Each managed skill file is replaced atomically when
its hash changes. Unrelated hooks and files are preserved.

## Scriptable controls

Management commands return one JSON document on success when invoked with
`--json`. Session and pane mutations such as `new`, `kill`, `window rename`,
`pane select`, and `pane resize` acknowledge with an `ok` field and relevant
identifiers. List, topology, history, search, config, migration, remote and
GUI control commands return structured values. Operational errors use a
nonzero exit code and stderr. TTY attachments, `connect`, and Tailscale
authentication are interactive. Use `remote test`, `-S HOST list`, and
`-S HOST new NAME` for scripted remote checks and session creation.

```sh
teatime --json session layout work
teatime --json capture --pane 42 --history --lines 40 --offset 10
teatime --json pane send-text 42 -- 'printf "%s\n" hello'
teatime --json pane send-key 42 Enter
teatime --json -C desk action client.tab.rename '{"title":"Work"}'
```

`capture` defaults to the bottom 100 rows of the live screen. Use
`--history` for the combined retained history and live screen, `--lines` for
a limit between 1 and 512, and `--offset` to skip rows from the bottom. The
response reports the actual offset, available row count, oldest-to-newest
rows, and whether the 1 MiB wire limit reduced the requested slice. Capture
works on attached and detached panes at their current size.

`send-text` queues one literal UTF-8 line of up to 4084 bytes. Use `--` before
the value to preserve leading dashes. Pressing Enter is a separate
`send-key` request. Input follows the terminal's current modes and fails
if the pane has an exclusive attachment or its input queue is full. An
acknowledgment confirms queueing, and a lost acknowledgment leaves delivery
unknown. Use capture to check the pane before repeating an input.

Refer to [configuration migration](configuration.md) and
[remote host setup](remote.md) for the workflows embedded in the skills.
