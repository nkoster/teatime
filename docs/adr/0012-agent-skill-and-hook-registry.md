# ADR 0012 — Agent skill and hook registry

## Context

P7 gives agents a stable CLI for Teatime session operations, migration, and
remote host onboarding. Terminal state and input ordering already belong to
the pane actor. The same operations should work over the Unix socket and SSH.

## Decision

Use an in-process registry of provider adapters. Each adapter declares a
skill destination and an optional hook configuration. The client embeds the
same three Agent Skills documents for all adapters and installs them through
`teatime skill setup`. Grouped `SessionStart` adapters (`codex`, `claude`, and
`gemini`) share one merge planner that updates only Teatime's managed handler
inside `hooks.SessionStart` while preserving unrelated settings, events, and
handlers: Codex writes `${CODEX_HOME:-$HOME/.codex}/hooks.json`, Claude Code
writes `${CLAUDE_CONFIG_DIR:-$HOME/.claude}/settings.json`, and Gemini CLI
writes `$HOME/.gemini/settings.json` with a 3000 ms timeout and strict
`hookSpecificOutput.additionalContext` JSON output. GitHub Copilot CLI writes a
dedicated `${COPILOT_HOME:-$HOME/.copilot}/hooks/teatime.json` file with
`sessionStart` `additionalContext` JSON output. Antigravity merges a dedicated
named `teatime` `SessionStart` entry into `$HOME/.gemini/config/hooks.json`
emitting Antigravity's strict `injectSteps` protojson contract. Cursor merges a
`sessionStart` command entry into `$HOME/.cursor/hooks.json` (`version: 1`)
emitting `additional_context` JSON. OpenCode (`${XDG_CONFIG_HOME:-$HOME/.config}/opencode/skills`)
and the generic `agents` target (`$HOME/.agents/skills`, covering Open Agent
Skills harnesses such as Windsurf, Cline, Goose, Pi, and Amp) report `skipped`
for hooks. See [Codex skill discovery](https://learn.chatgpt.com/docs/build-skills),
[Codex hooks](https://learn.chatgpt.com/docs/hooks),
[Claude Code hooks](https://code.claude.com/docs/en/hooks),
[GitHub Copilot hooks](https://docs.github.com/en/copilot/reference/hooks-configuration),
[Gemini CLI hooks](https://geminicli.com/docs/hooks/reference/),
[Antigravity skills](https://antigravity.google/docs/skills) and [hooks](https://antigravity.google/docs/hooks),
[Cursor hooks](https://cursor.com/docs/agent/hooks), and
[OpenCode skills](https://opencode.ai/docs/skills/) and [plugins](https://opencode.ai/docs/plugins/).

Compute SHA-256 from the installed and bundled skill bytes and from the
canonical JSON representation of the managed hook definition. A provider lock
serializes installers, and each modified file is replaced atomically. Each hook
adapter preserves unrelated settings, events, and handlers, rejects incompatible
schema structures without overwriting, relies on the target agent's own trust
model, and keeps configuration writes local to the selected adapter.

Negotiate the optional v1 `AGENT_IO` capability to expose capture and
one-shot input over the existing authenticated transports. The server
captures from the pane actor and queues input with the terminal's current
input modes and attachment policy. JSON acknowledgments for management
commands keep the existing command and transport boundaries.

## Alternatives considered

Temporary attachment could reuse the display stream and raw input protocol.
It would compete for attachment slots, participate in size negotiation, and
give scripting clients responsibility for display parsing and input modes.
A separate API or provider-specific executable would duplicate authentication
and command dispatch. Embedded skills keep the provider configuration and
the Teatime CLI at the same release version.

## Trade-offs

The managed file set is updated one file at a time. Setup can resume after
an interrupted run. Hand edits to managed skill content or the managed
handler are replaced by setup. User hook definitions outside the managed
handler retain their data. Check mode reports configuration on disk. Check
trust and CLI availability in the agent. Capture is a point-in-time
view. A successful input acknowledgment means the actor queued input, and
a lost acknowledgment leaves execution status unknown.
