# 0004. Session completion and connection backpressure

## Context

Shell startup previously held the session registry through fork and exec.
Kill competed with input and resize in the session command queue, and only
a later New request collected finished tasks. A partially sent attached-mode
frame occupied the attachment indefinitely. Closing the PTY slave disabled
reads while the registry could still advertise a usable terminal.

## Decision

Keep the single-task PTY and terminal owner and the independent connection
task from ADR 0001. Serialize PTY allocation and spawn with their own lock
to protect the openpty-to-CLOEXEC interval. Hold the registry lock only for
short in-memory operations. An admitted spawn stays owned through publication
and cleanup even if its client disconnects. Shutdown cancels queued spawn
waiters and waits for an in-flight spawn and its session task.

The daemon collects completed tasks continuously. Task identity ties a
completion and its waiters to a specific generation of a name. Kill signals the
session outside the input queue. It acknowledges successful cleanup after the
leader has been waited on, the PTY has been closed and the old registry entry
has been removed. A failed task releases its registry entry and reports failure
to any waiting Kill requests.

The PTY boundary maps slave-close indications to one outcome. After terminal
I/O closes, the session gives the leader 250 ms to report normal exit. A leader
still alive after that period is terminated and reaped. On natural exit the
session drains up to sixteen 8 KiB reads and projects any drained data in one
final snapshot. Explicit stop signals the shell group while the leader's PID
is still held and signals a distinct foreground group when its leader can be
confirmed in the shell's session. Dropping the master applies the platform's
terminal hangup semantics.

Idle attachments can remain open indefinitely. Started frames, command
submission and socket writes have deadlines. Check the advertised frame
length against the message tag before allocating its body. A full display
queue cancels the lagging connection, including any pending socket write.
The session continues updating its terminal. The client can reconnect for
a fresh snapshot. The CLI restores termios before attempting bounded visual
cleanup. Catchable termination signals can interrupt a blocked draw.

## Alternatives and trade-offs

A daemon-wide lock around spawn and cleanup gives simple serialization at
the cost of blocking unrelated sessions on OS operations. Routing all
lifecycle requests through an actor would also work, with additional request
and response queues. Short registry sections and session-local stop signals
retain the existing ownership boundaries.

Blocking a PTY reader on a slow client would make shell progress depend on
the client. An unbounded replay queue would preserve traffic at the cost of
unbounded memory. Disconnecting at the queue limit can discard intermediate
frames and can interrupt a frame already being written. The next attachment
starts a new sequence from a snapshot.

The portable process-group operations have OS-dependent hangup behavior.
Processes outside the shell group or a confirmed foreground group can outlive
the session. The daemon waits for the shell leader. An uninterruptible kernel
operation can delay spawn or reaping. TTY visual cleanup requires a writable
host terminal, and a client cannot restore terminal state after SIGKILL.
