# Development phases

## Current priority

Build the [headless soak test for `teatimed`](../ROADMAP.md#headless-soak-test).
Run eight sessions for one hour with continuous output, scrollback
searches, resizes, reconnects and session turnover. Automatically report
resource use, input latency and any failures in session recovery or cleanup.

Repeat the test with the same candidate packages used for
[Linux release validation](../ROADMAP.md#p10-linux-release-validation) on
x86_64 and aarch64. Keep live OpenSSH recovery in the release checklist.
Use the headless baseline to guide [performance work](../ROADMAP.md#p12-maintenance-and-performance)
and measure latency to visible desktop output separately.

The built-in `Teatime` ANSI palette now matches the
[Midnight Commander colors in Terminator](../ROADMAP.md#midnight-commander-colors).

## Original development phases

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
