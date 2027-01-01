# ADR 0010: Layered configuration and bounded Lua

## Context

The action catalog and keybinding schema are shared by terminal views, the CLI
and configuration inspection. P4 adds a programmable layer, imports and
startup integration while preserving settings written by earlier releases.

## Decision

`teatime-config` owns the schema, action and binding types, validation, XDG
storage and migration. The GUI and CLI use the same crate. The `teatime server`
wrapper translates effective scrollback and socket settings into startup options.
The independent `teatimed` daemon has no dependency on the config crate, Lua or
graphics.

Defaults, JSON and then Lua determine the effective configuration. The GUI keeps
a JSON draft and applies accepted Lua declarations to it for live presentation.
JSON edits use the existing optimistic check under a file lock with atomic
replacement. Schema v3 introduced icon, font family and mouse reporting
options. Windows and desktop launchers now share the Classic icon. Both JSON
and Lua loaders discard the retired `appearance.icon` key before validation
so existing configurations still load without a schema change. Standalone
theme files retain their version.

Each evaluation uses a fresh `mlua` VM with vendored Lua 5.4. The text chunk runs
in an isolated environment with a read-only API and no standard-library access,
including package loading, I/O, OS calls, debug operations or coroutines.
Rust reads the calling Lua frame through `mlua`'s debug metadata to preserve
binding file and line information. Load accepts a regular file up to 512 KiB.
The VM has an 8 MiB allocator limit and an instruction hook that aborts at
approximately 200,000 instructions. Rust conversion separately caps declaration
count (256), copied data (512 KiB) and nesting (12 levels). The normal schema
limits still apply to merged bindings, remote hosts and themes.

The [desktop watcher](0031-idle-repaints.md) checks both JSON and Lua
in the background every 500 ms. A reload
validates a complete candidate before replacing active preferences. Views and
attachments retain their identities. The same reload path serves the action
dispatcher and settings window.

External imports parse input as data and emit a validated candidate and
line-based report. Both CLI dry runs and interactive previews use the same
converters. Herdr's TOML uses the workspace's TOML parser. Standalone tmux
arguments use the existing shlex dependency for quoting. Imported fonts go
through the GUI-only font database and existing bounded font reader.

## Alternatives and trade-offs

An external Lua interpreter would add a runtime dependency and a second process
boundary for declarations and source metadata. System Lua would reduce bundled
code but make installation sensitive to the host's available Lua ABI. Vendored
stock Lua is available through `mlua`'s `lua54` and `vendored` features and
builds with the C toolchain already used for Unix targets. Its instruction hook
and allocator provide the bounds needed by this API. Luau also offers execution
interruption and sandboxing features but uses a C++ build and a dialect with
different Lua semantics. The Lua and mlua MIT licenses are compatible with
Teatime. Font discovery stays behind the GUI feature.

The release GUI binary on Linux x86_64 grew by about 1.68 MB with the complete
P4 change, from 21.16 MB to 22.84 MB. The independent daemon remained at 3.74 MB.
This compares local release binaries with the same toolchain and includes Lua,
the importers and desktop additions.

The migration surface is limited to explicit, equivalent preferences and
actions. Unhandled instructions appear in the report. Platform-specific
integration and compositor icons need validation beyond Linux X11.
There are no wire changes.
