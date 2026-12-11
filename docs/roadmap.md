# Roadmap

**Completed desktop fixes.** `Ctrl+Tab` cycles through panes, the selected
terminal gets keyboard focus on every switch or keyboard split, and scrollback
keeps its position during new output. See the [desktop regression acceptance criteria](../ROADMAP.md#desktop-input-regressions-highest-priority).

1. Headless foundation. Validate a persistent named shell, attach and detach,
   screen reconnect, resize and cleanup on Linux.
2. Reliability and robustness. Exercise lifecycle races, bounded I/O, malformed
   traffic, reconnect and terminal recovery. See [ADR 0004](adr/0004-bounded-lifecycle.md).
3. Native desktop. Deliver windows, tabs, splits, appearance settings,
   terminal themes and a desktop launcher. Use the existing independent
   sessions behind the graphical layout. See [desktop milestone](desktop.md).
4. Multiplexing protocol. Extend synchronization, terminal compatibility,
   scrollback presentation and concurrent attachment policy.
5. Remote operation. Extend the OpenSSH bridge with discovery and reconnect policy.
6. Extensibility. Add scripting, profiling, platform validation and packaging.

Use the acceptance criteria in PROJECT.md to close the headless milestone.
