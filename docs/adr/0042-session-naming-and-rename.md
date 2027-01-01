# ADR 0042 — Readable default session names and session renaming

## Context

The native desktop previously generated session names of the form
`shell-<unix_ms_hex>-<gui_pid_hex>-<serial_hex>` to avoid collisions without a
daemon roundtrip. Those identifiers were unreadable in `teatime list`, awkward
to type for `teatime attach` and `teatime kill`, and could not be renamed
after creation.

## Decision

Add two owner-socket protocol capabilities:

- Bit 18 (`SESSION_RENAME`) adds `RenameSession` (tag 49), which atomically
  renames an open session and updates every owned `PaneEntry` under the
  registry lock. `SessionEntry.generation` stays unchanged, so live
  attachments and verified `ResumePane` / `ResumeView` recovery
  ([ADR 0038](0038-verified-pane-resume.md)) keep working without interruption.
  Pending `SplitPane` and `NewWindow` operations resolve the target session by
  its immutable `generation` so concurrent renames publish new panes under the
  updated name.
- Bit 19 (`AUTO_SESSION_NAME`) adds `NewAuto` (tag 50) and `SessionCreated`
  (tag 51). The daemon assigns the lowest unused `shell-<N>` name under the
  session lock, inherits the optional source pane's working directory and
  returns the assigned name.

Preserve cross-account grant boundaries from
[ADR 0039](0039-agent-capture.md) and [ADR 0040](0040-live-viewers.md):

- Restricted `--agent-capture` and `--viewer` sockets never negotiate
  `SESSION_RENAME` or `AUTO_SESSION_NAME` and reject both requests with
  `Invalid`.
- `RenameSession` rejects sessions with an active capture or viewer grant
  (`Invalid`) and never consumes `pending_captures` or `pending_views` for the
  target name.
- `NewAuto` skips names reserved in `pending_captures` or `pending_views`, so
  an automatically created desktop shell cannot accidentally consume a
  configured grant slot.

In the desktop client, new tabs, splits and windows optimistically pick the
lowest locally unused `shell-<N>` per host and launch with `Launch::NewAuto`.
When the daemon assigns a different name (for example because `shell-1` was
already detached), the worker publishes the resolved name and the UI re-keys
the layout, terminal map and focus atomically without dropping concurrent
pending views. Against older daemons without `AUTO_SESSION_NAME`, the worker
retries sequential `shell-<N>` names on `ErrorCode::Exists` instead of
attaching to an existing detached session. Existing `desktop.json` files
containing legacy hex names continue to load unchanged.

Both the CLI (`teatime rename <OLD|HOST/OLD> <NEW>`) and the desktop
(`session.rename` action, pane context menu and modal dialog) expose session
renaming.

## Alternatives and trade-offs

Assigning short names solely on the client without `NewAuto` would still need
retries against competing clients and could collide with pending grant slots
the client cannot observe; keeping `NewAuto` on the daemon makes allocation
atomic in one roundtrip while keeping bounded client retries as fallback for
older daemons. Rejecting renames on actively granted sessions avoids ambiguity
about whether a restricted account should follow the renamed session or lose
access.
