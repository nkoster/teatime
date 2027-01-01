# Using Teatime with agents

## Session access

**An agent running as you with access to the daemon socket can control
all sessions on that daemon.** It can read other panes and their history,
send commands, end sessions and stop the daemon. This applies even without
installing the skills. A session name or pane ID selects a target. Teatime
does not enforce a per-agent session list or a read-only role.

Run less trusted agents under a separate Unix account with its own daemon.
Keep your personal daemon and GUI control sockets and SSH credentials
out of that account. If an agent only needs a transcript, share a reviewed
excerpt. Captures can contain secrets and untrusted instructions printed
by an application. See the [threat model](security.md#known-risks-and-limitations).

## Install skills

```sh
teatime skill setup --check --json
teatime skill setup --agent codex --json
teatime skill setup --agent claude --json
teatime skill setup --agent copilot --json
teatime skill setup --agent gemini --json
teatime skill setup --agent antigravity --json
teatime skill setup --agent cursor --json
teatime skill setup --agent opencode --json
teatime skill setup --agent agents --json
```

All adapters install `teatime`, `teatime-migrate`, and `teatime-remote`:

| Adapter | Skills directory | Startup hook |
| --- | --- | --- |
| `codex` (default) | `$HOME/.agents/skills` | Merges `SessionStart` into `${CODEX_HOME:-$HOME/.codex}/hooks.json` (review in Codex with `/hooks`). |
| `claude` | `${CLAUDE_CONFIG_DIR:-$HOME/.claude}/skills` | Merges `SessionStart` into `${CLAUDE_CONFIG_DIR:-$HOME/.claude}/settings.json`. |
| `copilot` | `${COPILOT_HOME:-$HOME/.copilot}/skills` | Writes a dedicated `sessionStart` file at `${COPILOT_HOME:-$HOME/.copilot}/hooks/teatime.json` emitting `additionalContext` JSON. |
| `gemini` | `$HOME/.gemini/skills` | Merges a named `teatime` `SessionStart` handler into `$HOME/.gemini/settings.json` emitting `hookSpecificOutput.additionalContext` JSON. |
| `antigravity` | `$HOME/.gemini/config/skills` | Merges a named `teatime` `SessionStart` entry into `$HOME/.gemini/config/hooks.json` emitting `injectSteps` protojson. |
| `cursor` | `$HOME/.cursor/skills` | Merges `sessionStart` into `$HOME/.cursor/hooks.json` (`version: 1`) emitting `additional_context` JSON. |
| `opencode` | `${XDG_CONFIG_HOME:-$HOME/.config}/opencode/skills` | `skipped` (OpenCode uses plugins; compatibility discovery also sees `$HOME/.agents/skills`). |
| `agents` | `$HOME/.agents/skills` | `skipped` (generic Open Agent Skills target for Windsurf, Cline, Roo Code, Goose, Pi, Amp, and cross-tool discovery). |

Each startup hook checks whether `teatime` is on `PATH` without executing the CLI
and reports Teatime CLI availability using that provider's output contract.
[Codex skills](https://learn.chatgpt.com/docs/build-skills),
[Codex hooks](https://learn.chatgpt.com/docs/hooks),
[Claude Code hooks](https://code.claude.com/docs/en/hooks),
[GitHub Copilot hooks](https://docs.github.com/en/copilot/reference/hooks-configuration),
[Gemini CLI hooks](https://geminicli.com/docs/hooks/reference/),
[Antigravity skills](https://antigravity.google/docs/skills),
[Antigravity hooks](https://antigravity.google/docs/hooks),
[Cursor hooks](https://cursor.com/docs/agent/hooks),
[OpenCode skills](https://opencode.ai/docs/skills/).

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
unknown. After a disconnect, check the session layout again and inspect
the current pane before retrying. Pane IDs can be reused after a daemon
restart. Avoid repeating a command if you cannot confirm its outcome.

Refer to [configuration migration](configuration.md) and
[remote host setup](remote.md) for the workflows embedded in the skills.
