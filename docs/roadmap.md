# Roadmap

1. Headless foundation. Validate a persistent named shell, attach and detach,
   screen reconnect, resize and cleanup on Linux.
2. Reliability and robustness. Exercise lifecycle races, bounded I/O, malformed
   traffic, reconnect and terminal recovery. See [ADR 0004](adr/0004-bounded-lifecycle.md).
3. Multiplexing. Add windows and panes, layout, concurrent attachment policy,
   structured synchronization and scrollback presentation.
4. Native graphics. Add a native window, GPU rendering, shaping, input,
   clipboard policy and configuration.
5. Remote operation. Add SSH transport, discovery and reconnect policy.
6. Extensibility. Add scripting, profiling, platform validation and packaging.

Use the acceptance criteria in PROJECT.md to close the headless milestone.
