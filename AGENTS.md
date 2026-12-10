# Teatime engineering instructions

Read PROJECT.md for the project brief. Keep terminal processes, PTYs, screen state
and session lifetimes server-owned. The client owns presentation and user
interaction. Keep Unix APIs out of protocol and terminal-model code and never
make the daemon depend on graphics. Prefer stable Rust, checked wire sizes,
bounded queues and explicit ownership. Document unsafe Unix calls at their
boundary and test their observable behavior. Keep wire changes synchronized
with docs/protocol.md and record significant changes in docs/adr/.

Use foreground daemons and private temporary directories for integration tests.
Test malformed frames, disconnects, resize, child exit, and shutdown alongside
success paths. Before reporting completion, run formatting, Clippy, workspace
tests and a workspace release build as listed in PROJECT.md. Never push commits
or tags to any Git remote; keep all Git operations local.
