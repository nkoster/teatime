# 0005. Native desktop presentation and appearance storage

Use the optional eframe feature in the existing application crate. The GUI and
TTY applications share a negotiated client, and both server entry points use the
headless library. Application startup starts a new server in a separate Unix
session when necessary. The socket lease elects one daemon across concurrent
launches. GUI attachment workers drop their connections when views close.

The GUI decodes the ANSI projection into a bounded read-only presentation
screen. A worker consumes the ordered stream and publishes the latest screen.
This keeps per-window repaint cadence independent of socket I/O. GUI layouts
refer to named server sessions. Moving a tab strip or selecting a theme changes
presentation state without replacing the worker or the server session.

Persist typed preferences and window/layout state as independent JSON
documents under their XDG roots. Settings and configuration commands share
validation and use optimistic conflict detection under a file lease. File
replacement is atomic. The desktop opens a terminal with built-in defaults
when no preferences exist and saves preferences when edited. Terminal
palettes are separate from application visuals.
Open desktops reload changes made by another settings window or by the CLI.
Unsaved edits stay local until the user resolves a write conflict.

Add a negotiated scrollback request to the version 1 protocol. Capturing the
client's ANSI stream cannot reconstruct history while detached. The session
owner instead reads bounded, plain-text history from its emulator, independently
of attachments. Structured graphical deltas remain a possible protocol
evolution.

Relay remote protocol bytes with OpenSSH and a remote `teatime proxy` process.
OpenSSH supplies host verification and authentication. The proxy uses a
same-user local socket on the remote host. The remote connection reuses normal
request and attachment semantics.

Glow and winit provide native windows and platform clipboard integration. The
Glass style uses alpha where the window system supports it and requests blur
from winit for the root viewport. The compositor controls the final effect.
Wayland controls top-level placement, so restore size and maximization while
leaving position to the compositor.

On Linux, explicit clicks to open terminal links request a launch activation
token through eframe. Teatime passes the token to the desktop URL launcher in
the child process environment so the window manager can focus the browser.
If the token does not arrive before the deadline, the client opens the URL
with the default launcher. The desktop and the browser handle the focus
transfer.
