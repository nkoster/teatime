# 0008. Server-owned multiplexing, multi-client sync and client-control IPC

## Context

Through P1, `teatimed` managed flat single-PTY sessions with exclusive single-client
attachments (`ErrorCode::Attached`), while window/tab/pane layouts lived only in
client-side `desktop.json`. Furthermore, CLI callers and automation had no way
to inspect or mutate server-owned window/pane trees, attach multiple clients to
the same running shell, or dispatch `client.*` actions to a live GUI instance
(`-C/--client`).

## Decision

1. **Negotiated `MULTI_ATTACH` capability (bit 3) with minimum-viewport policy.**
   Extend the per-pane `Session` actor in `teatimed` from `Option<Attachment>`
   to a bounded subscriber list (max 8 attachments per pane). Clients that omit
   `MULTI_ATTACH` preserve legacy exclusive semantics (`ErrorCode::Attached`).
   When all attached clients negotiate `MULTI_ATTACH`, the daemon computes the
   effective PTY size as the minimum rows and columns across active subscribers,
   broadcasting a replacement `Snapshot` whenever attach, resize, detach, or
   disconnect changes the effective dimensions. Display backpressure evicts only
   the lagging subscriber (`try_send` full), keeping the PTY and healthy peers
   unaffected.

2. **Negotiated `MULTIPLEX` capability (bit 4) for server-owned `Session → Window → Pane`.**
   Preserve the ADR 0001/0004 single-task PTY owner per pane and layer a bounded
   in-memory topology (`ServerSession` → `ServerWindow` → `PaneNode`) inside
   `teatimed`'s registry (max 16 sessions, 16 windows/session, 16 panes/window,
   64 total panes). Add checked binary wire messages (tags 21–30) for
   `LayoutQuery`/`Layout`, `SplitPane`, `NewWindow`, `ClosePane`, `AttachPane`,
   `SelectPane`, `RenameWindow`, and `ResizeSplit`. `Kill(session)` signals and
   reaps every pane across all windows before returning `Ok`. Mixed-host views
   remain a client-side composition over independent server-owned sessions.

3. **Presentation-free client-control IPC (`-C/--client`).**
   Rather than routing GUI-only `client.*` presentation commands through
   `teatimed` (which must remain graphics- and presentation-free), each running
   GUI client binds a private `0o600` Unix socket under
   `$XDG_RUNTIME_DIR/teatime/clients/<id>.sock` with peer-UID verification,
   checked 64 KiB length-prefixed JSON frames, and a bounded 16-item dispatch
   queue feeding the P1 `Action` dispatcher. `teatime clients` discovers live
   instances and prunes stale sockets safely; `teatime -C <id|label> action ...`
   dispatches validated typed actions directly to the targeted GUI window.

## Alternatives and trade-offs

- **Daemon-brokered client registry:** Routing `client.*` actions through
  `teatimed` would require keeping persistent control connections open on the
  server and mixing presentation concerns into the headless daemon. Separate
  UID-verified per-client sockets keep `teatimed` strictly presentation-free
  while reusing the exact same Unix trust boundary.
- **Active-client-wins resize policy:** Allowing the most recent typer to resize
  a shared PTY can clip smaller attached terminals. Minimum-viewport sizing
  guarantees every attached client renders cleanly without truncation; a
  configurable policy can be added later without changing wire framing.

## Known limitations

- GUI layouts still persist local desktop composition in `desktop.json` alongside
  the new server-side `MULTIPLEX` commands; full live layout synchronization
  subscriptions (pushing server layout change events to attached GUIs) can build
  directly on `SessionLayout` in a follow-up increment.
- Deep configurable scrollback (>128 lines) and server-side search remain
  scheduled for P3.
