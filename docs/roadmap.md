# Development phases

See the [project roadmap](../ROADMAP.md) for milestone status and open work.
The next release milestone is [Linux candidate validation](../ROADMAP.md#p10-linux-release-validation)
on x86_64 and aarch64.

The phases below describe the original development sequence.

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

Regression checks cover the [headless foundation](../PROJECT.md#initial-milestone-acceptance-criteria),
[keyboard focus and scrolling](../ROADMAP.md#desktop-input-regressions-highest-priority)
and [selection and reflow on resize](../ROADMAP.md#p3-terminal-and-scrollback).
