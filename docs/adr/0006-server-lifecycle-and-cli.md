# 0006. Server lifecycle protocol, unified CLI and transport parity

## Context

Phase 1 and the initial desktop milestone provided a headless daemon (`teatimed`
and `teatime server`), local Unix socket IPC, and an OpenSSH `teatime proxy`
bridge gated behind the `gui` feature. Operating Teatime from scripts, shells,
and remote hosts exposed several operational gaps:

- Starting, checking, stopping, viewing logs for, and installing a persistent
  daemon required manual process management or `SIGTERM`.
- CLI session commands (`new`, `list`, `attach`, `kill`) did not auto-start a
  missing local daemon, had no configurable `--timeout`, `--color`, `-v`, or
  `--json` flags, and could not address remote OpenSSH hosts (`Target::Ssh` was
  gated behind `#[cfg(feature = "gui")]`).
- OpenSSH failures surfaced generic EOF errors without bounded SSH diagnostics.

## Decision

1. **Negotiated v1 `SERVER_CONTROL` capability (bit 2).**
   Extend protocol v1 with three fixed-size single-request messages: `Status`
   (tag 18), `ServerStatus` (tag 19, 20-byte big-endian payload), and
   `Shutdown` (tag 20). Both require capability bit 2, keeping full backward
   compatibility with v1 clients and preserving checked frame sizes before
   allocation. `Shutdown` replies `Ok` before triggering the same graceful
   shutdown loop as `SIGTERM`, ensuring deterministic shell reaping and socket
   cleanup. After `Ok`, local `server stop` waits for the daemon to remove its
   socket within the configured timeout. A connection probe can be reset as the
   listener closes.

2. **Connect-first auto-start without probe connections.**
   CLI commands that honor `--autostart` attempt a normal connection first and
   spawn a detached local daemon only on `NotFound` or `ConnectionRefused`.
   This eliminates double-connect latency on the hot path and avoids spurious
   probe accepts on mock/test listeners. Detached server logs rotate once at
   4 MiB (`server.log` → `server.log.1`) to keep disk usage bounded.

3. **Transport parity across CLI and GUI.**
   Remove the `#[cfg(feature = "gui")]` gate on `Target::Ssh` so `-S/--server`
   (accepting local paths, `unix://`, `ssh://`, configured remote labels, and
   `user@host`), `teatime connect HOST`, and `teatime attach HOST/NAME` work
   identically in headless and desktop builds. Pipe and drain SSH `stderr` in a
   bounded background task (retaining up to 4 KiB) to attach actionable error
   context on handshake failures without blocking the child process.

4. **Platform-isolated user service management.**
   Isolate `server install` and `server uninstall` in `crates/teatime/src/service.rs`
   with Linux `systemd --user` unit generation (atomic replacement, systemd
   `ExecStart` quoting, idempotent state reporting, `--no-enable` for offline
   or container testing), macOS LaunchAgent plist generation, and explicit
   `Unsupported` diagnostics on other Unix platforms.

5. **Zero new external dependencies.**
   Implement the expanded CLI parser (`crates/teatime/src/cli.rs`) with
   per-subcommand help, repeatable `-v`, `--color`, `--timeout`, `--json`, and
   flexible global options using only `std` and existing workspace crates.
   Re-evaluate `clap` only if later multiplexer/scripting subcommands exceed
   what a small typed parser handles cleanly.

## Alternatives and trade-offs

- **PID-file signaling for `server stop`:** Rejected because PID files are prone
  to PID reuse races and do not work over remote SSH targets. An authenticated
  `Shutdown` wire message reuses peer-UID and SSH trust boundaries and works
  uniformly for local and remote servers.
- **Adopting `clap` immediately:** Deferred to keep dependency count and
  headless compile times minimal while the subcommand surface remains compact.
  Handwritten argument parsing requires explicit unit and integration tests for
  flag combinations and error paths.

## Known limitations

- `server logs`, `server start`, `server install`, and `server uninstall`
  operate only on the local host; remote binary bootstrapping belongs to P5.
- Automatic reconnection on transient SSH interruptions is deferred to P5.
