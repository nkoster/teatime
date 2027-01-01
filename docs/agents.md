# Using Teatime with agents

## Session access

**Any process running as you with access to the private daemon socket
can control all sessions on that daemon.** Installing skills or restricting
which CLI options an agent sees does not change those permissions. For
untrusted agents, use a dedicated Unix account. Keep your SSH credentials,
private sockets and control of your shells out of that account.

### Share captures with a separate account

An optional local socket lets one agent UID read plain screen and history
rows from selected sessions. The agent cannot attach, send input, resize,
list sessions, change layouts or stop the daemon. A capture can include
secrets, untrusted instructions and output from an exclusively attached pane.
Every process under the selected UID with access to the socket has this grant.

For example, assume the owner has UID 10001 and the agent UID 10002.
Use the actual numeric IDs from `id -u` in each account. Provision a separate
directory such as `/run/teatime-share` owned by the daemon user with a group
shared by both accounts and mode `2710`. The setgid bit makes the socket
inherit that group. Mode `0710` also works if the socket inherits the correct
group. Keep all ancestors traversable and protected from replacement.
Leave the private daemon and GUI directories at `0700`.

As the owner, start a dedicated foreground daemon with a fresh private path.

```sh
teatime server run --socket "$XDG_RUNTIME_DIR/teatime-demo/control.sock" \
  --agent-capture 10002:build,logs:/run/teatime-share/capture.sock
```

In another owner terminal, create a shared session and a private one.

```sh
teatime --socket "$XDG_RUNTIME_DIR/teatime-demo/control.sock" --no-autostart new build
teatime --socket "$XDG_RUNTIME_DIR/teatime-demo/control.sock" --no-autostart new private
```

From the agent account, specify the absolute socket path and expected
owner UID. This command never starts a daemon or falls back to another socket.

```sh
teatime --socket /run/teatime-share/capture.sock --json capture build --owner-uid 10001 --history
```

The same command for `private` fails. Using `--pane ID` checks the session
that owns the pane. All panes of a shared session, including new ones, are
readable. A session name selects the active pane.

Both `teatimed` and `teatime server run` accept one `--agent-capture`
grant with up to 16 distinct names. Each name applies to the **first**
session created under it in this daemon. Ending that session ends its grant.
Recreating the name leaves the new session private. An unused name stays
reserved until creation or shutdown. Supplying the option on a new daemon
creates fresh grants. There is no live grant editor. Stopping a daemon
also ends its sessions. See the [threat model](security.md#restricted-agent-access).

For live updates, use a separate [viewer grant](../README.md#live-read-only-viewing).
The capture socket does not accept live attachments.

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

The commands below assume full owner access unless stated otherwise.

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
