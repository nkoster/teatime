# Teatime — Rex-inspired feature inventory

Source: `basement.mp4` (21:57, 1920×1080). Visual sampling across the recording, with selected frames inspected at higher resolution. Audio was not transcribed. This is a partial evidence-based inventory, not a complete Rex specification. Items marked Proposed are Teatime design requirements, not verified Rex behavior.

## Desktop client and onboarding (visual evidence: ~01:30–02:00, 04:50–06:50, 11:10–12:10)

- [ ] Standalone graphical terminal application.
- [ ] Native desktop window, tab bar, terminal panes and sidebar.
- [ ] Multiple terminals and tabs.
- [ ] Toggle sidebar visibility.
- [ ] Context menus and graphical settings.
- [ ] Appearance settings and application icon selection.
- [ ] First-run onboarding.
- [ ] Integration and permission setup.
- [ ] Existing configuration migration.
- [ ] Group terminal entries by local and remote host.

## Multiplexer and action dispatcher (~07:00–08:40)

The following Rex action names are visible in configuration or the keybinding listing. Implement equivalent semantics with independent Teatime code.

| Action | Behavior |
|---|---|
| `pane.focus` | Focus left/right/up/down |
| `pane.balance` | Balance pane sizes |
| `pane.move` | Move pane directionally |
| `pane.move_to_new_tab` | Move pane into a new tab |
| `pane.focus_next` | Focus next pane |
| `pane.zoom` | Zoom pane |
| `pane.close` | Close pane |
| `pane.go_to` | Navigate to pane |
| `pane.split` | Split pane right/down |
| `pane.send_key` | Send a key to terminal |
| `client.tab.goto` | Select tab by index |
| `client.tab.close` | Close tab |
| `client.tab.rename` | Rename tab |
| `client.tab.previous` | Previous tab |
| `client.tab.next` | Next tab |
| `client.tab.new` | Create tab |
| `client.find.open` | Open search interface |
| `client.config.reload` | Reload configuration |
| `client.sidebar.toggle` | Toggle sidebar |

## Configuration (~05:20–05:50, 07:00–08:40)

- [ ] Lua configuration (`~/.config/rex/init.lua` in Rex).
- [ ] User-defined keybindings mapped to named actions with structured parameters.
- [ ] Prefix sequences and prefix pass-through.
- [ ] Configuration validation and reload.
- [ ] List active bindings with arguments, source file and line number.
- [ ] Migration from tmux, Herd and Ghostty configurations (migration references visible; completeness not verified).

## Server lifecycle and IPC (11:00)

Exact Rex server subcommands visible in CLI help:

| Subcommand | Behavior |
|---|---|
| `run` | Foreground server |
| `start` | Persistent server |
| `status` | Server status |
| `logs` | Detached server logs |
| `tailscale` | Manage server Tailscale node |
| `stop` | Stop server |
| `install` | Start at boot and keep running |
| `uninstall` | Disable automatic startup |

- [ ] Local Unix domain socket; observed address `unix:///run/user/1000/rex/server.sock`.
- [ ] Global `-S/--server` selects server by label or address.
- [ ] Global `-C/--client` selects client by label or ID.
- [ ] `--autostart` starts missing local server (default true in Rex).
- [ ] `--timeout` limits connections and non-streaming requests.
- [ ] `--color` supports auto, always, never.
- [ ] `-v/--verbose` repeatable diagnostic verbosity.
- [ ] `-h/--help` command help.

## Remote hosts (~13:30–16:00)

- [ ] Register and label remote hosts.
- [ ] Install and run server on a remote Linux host.
- [ ] Connect to remote server and use remote shell from GUI.
- [ ] Tailscale integration and node management.
- [ ] Display local and remote terminal entries in one client.
- [ ] Verify mixed-host pane layouts separately; not conclusively established by sampled frames.

## Agent integration (12:40, ~13:30–14:30)

- [ ] Skill setup command (`rex skill setup` in source).
- [ ] Detect existing skill installation and report unchanged status.
- [ ] Agent-specific skill locations and command hooks.
- [ ] Skip hooks for agents that lack them.
- [ ] Allow agents to invoke terminal management and configuration commands.
- [ ] Agent-assisted configuration migration and remote server setup.
- [ ] Proposed: provider-neutral integration with Codex as first target.

## Proposed Teatime architecture (not verified Rex internals)

Separate GUI, CLI, protocol, server, PTY, VT parser and configuration concerns in Rust workspace crates. Keep session ownership in server rather than GUI. GUI and CLI use the same action dispatcher and versioned protocol.

- [ ] Proposed: headless server owns PTYs and process lifecycles.
- [ ] Proposed: attach/detach and session survival across client exits.
- [ ] Proposed: reconnection and terminal state synchronization.
- [ ] Proposed: terminal resize, scrollback, ANSI/VT handling, Unicode, clipboard and search.
- [ ] Proposed: authenticated remote transport, permission boundaries and secure socket permissions.
- [ ] Proposed: automated unit, integration and PTY compatibility tests.

## Evidence limitations

No audio transcript was available. Frames were sampled approximately every ten seconds; short-lived UI actions may have been missed. Exact rendering backend, protocol, security model, session persistence semantics, platform support, all settings and all CLI commands are not established. Do not treat this inventory as exhaustive or assume existing Teatime implementation status. All checkboxes indicate inventory items to evaluate, not confirmed missing features.
