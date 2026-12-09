# 0001. Session ownership and Unix runtime

Use one async Tokio task per terminal and an independent connection task per
peer. Tokio supplies Unix sockets, pollable PTY descriptors, deadlines and
child reaping without a thread for every terminal. A synchronous poll loop would
reduce dependencies but would require manual per-operation state and timers.
A thread per PTY and socket would simplify blocking I/O at the expense of
cancellation and cleanup. Tokio is MIT licensed and supports Unix on the target
families. Linux is the initial runtime validation platform.

Use the small Unix libc boundary for PTY allocation, controlling-terminal
setup and process-group operations. The libc crate is MIT or Apache-2.0 licensed.
The WezTerm portable-pty Unix API was considered, including its non-atomic
openpty/CLOEXEC sequence, abstraction around child waiting and writer-drop EOT.
Direct Tokio child integration keeps a single reaper and a single master
descriptor. Rustix and Nix provide wrappers for portions of the Unix boundary.
A dependency that still requires the pre-exec controlling-terminal operations
would leave the critical invariants at the same boundary. Keep libc calls
small and test them with real PTYs.

Use tracing with its formatting subscriber for structured daemon events. Both
crates are MIT licensed. Handwritten parsing is sufficient for the two small
CLIs. Clap, thiserror, graphical, config and scripting crates can be evaluated
when their features justify an additional dependency.

References: [Tokio](https://docs.rs/tokio/latest/tokio/), [portable-pty Unix implementation](https://docs.rs/crate/portable-pty/0.9.0/source/src/unix.rs),
[libc](https://github.com/rust-lang/libc), [tracing](https://github.com/tokio-rs/tracing).
