# Threat model

The daemon runs as the invoking user. That Unix account is the trust boundary.
A same-UID peer can create, attach to, and end any of its sessions and can type
arbitrary shell commands as that user. A different UID must be denied by the
private socket directory and peer credentials. Root can bypass the boundary.
The daemon exposes no network listener. Remote desktop sessions use the local
OpenSSH client and a `teatime proxy` under the authenticated remote account.
The client uses OpenSSH host verification and batch authentication.

The socket parent must be owned by the daemon UID, private, and a real directory.
A per-socket advisory lease prevents concurrent daemons from replacing each
other's endpoints. A stale socket can be reclaimed after the lease is acquired
and a connect probe confirms there is no listener. The client also checks the
server UID. Do not locate a socket under a path whose ancestors another user
can replace.

The child inherits the daemon environment and working directory, with terminal
identity overridden. There is no client-supplied executable, environment or
directory on the wire. The daemon should therefore start without unnecessary
secrets in its environment. A child is an ordinary same-user program.

Frame sizes are checked before allocation. Connection count, session count,
pane count, attachment count, parser scrollback, terminal size, PTY input and
subscriber queues are bounded. Graphical clients expose a per-client control
socket under `$XDG_RUNTIME_DIR/teatime/clients/` (`0o700` directory, `0o600`
socket) with the same peer-UID verification (`verify_peer`), 64 KiB frame size
cap, and 5-second I/O deadline so `-C/--client` action dispatch cannot cross
Unix user boundaries or depend on `teatimed` graphics state. The model
synthesizes display output from parsed state. Clipboard, title and hyperlink
escape requests are discarded. Graphical clipboard access is driven by user
interaction. Further terminal escape and parser auditing, fuzzing and operation
under hostile terminal output are required before offering a network listener
outside SSH.

Local `init.lua` runs in a fresh bounded Lua VM. It receives a read-only
declarative API and no standard-library access. The daemon does not execute Lua.
External imports read their input as configuration data and only apply compatible
values and actions. See [ADR 0010](adr/0010-layered-configuration-and-lua.md).
