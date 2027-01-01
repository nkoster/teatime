# ADR 0015 — Inherit the source shell's working directory

## Context

Desktop splits, tabs, and windows open separate named sessions. A new shell
should start in the directory the user is working in when the source and
destination share a daemon. A session's active pane can change independently
of a desktop view already attached to one of its panes.

## Decision

Negotiate `WORKING_DIRECTORY` to create a named session by referencing a
source pane. [ADR 0038](0038-verified-pane-resume.md) supersedes the
original use of this capability to identify the attached pane. The daemon resolves the
directory at creation time. Its server-owned splits use their target pane,
and server-owned windows use the session's active pane.

On Linux the source pane actor opens the shell leader's procfs working
directory while it still owns the child. The new child enters the directory
through that descriptor before exec. The descriptor preserves directory
identity through renames and supports arbitrary Unix filenames. The daemon
continues to use its own working directory.

## Trade-offs

The shell leader's working directory is available without shell integration.
Foreground applications and interactive SSH can have their own working
directories. OSC 7 reporting would depend on cooperating applications and
would expose paths supplied by terminal output. Passing a client-side path
would require interpreting it in the daemon's filesystem namespace.

Older daemons, hosts without Linux procfs, cross-host actions and unavailable
source panes use the destination's default directory. The working directory
is a snapshot taken during creation, and the source can change directory
again immediately afterward.
