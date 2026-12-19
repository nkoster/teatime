# Native desktop milestone

The daemon owns shell processes, terminal state and attachments. A desktop
split arranges views of separate named sessions. A server split creates
another shell within a session. The desktop stores window geometry and layout
and renders the ANSI projection of each attached server pane.

History, Find and scrolling follow the shell shown in the view, even when
another client splits the session or selects a different server pane. Closing
the attached pane ends that attachment. Reconnecting by session name opens
the server pane active at that time, which may be a different shell. The
desktop returns to live output, closes stale History and repeats an open
search on the new attachment.

Older daemons that omit `AttachedPane` can only be queried by session name
from this view. If another client changes the active pane, reads can then
show that pane's output. Use a daemon with `WORKING_DIRECTORY` support for
pane-specific reads. See [ADR 0017](adr/0017-attachment-scoped-reads.md).

When every saved session is confirmed missing on startup, open one fresh local
shell in the main window. Connection failures keep the saved layout available
for reconnecting.

The first `teatime` or `teatime gui` launch for a local server socket owns and
restores its saved desktop. Later launches for the same socket open one native
window with a fresh shell in that client. A different socket has a separate
desktop. Changing the local socket in Settings applies to future app launches.
On X11, Teatime requests keyboard focus once the launch window is mapped.
On Wayland, the compositor controls activation through the native launch path.
On the first launch with layout restoration on the configured default server,
Teatime moves a legacy `desktop.json` to that server's layout file if that layout
does not exist yet.

On Linux, splitting a pane or opening a new tab or window on the same host
starts the shell in the focused pane's current working directory when the
daemon can resolve it. Cross-host actions use the destination's default
working directory.

Visible terminal panes without keyboard focus use a subtle gray tint, including
panes in inactive native windows.

Settings opens as a separate window in windowed mode and inside the active
terminal window in fullscreen. Changing **Start in fullscreen** applies
immediately to open terminal windows. Once Settings is open inside a terminal
window, it stays there when fullscreen ends. Select **Close settings** or
press Escape to return to the terminal.

Double-click a word or drag with the left mouse button to select terminal text.
Drag selection skips trailing whitespace on each line and preserves indentation
and spaces within the text. Dragging past the top or bottom edge of a pane
auto-scrolls through scrollback, and scrolling with the mouse wheel or keyboard
while holding the left mouse button keeps extending the selection until you
release it. Settled selections remain anchored to their scrollback lines.
Clicking the terminal, typing into it, or pasting clears the highlight.
On X11 and Wayland desktops with primary selection support, middle-click a pane
to paste the primary selection. Other applications can share this selection with
Teatime. Use Shift with these gestures when a terminal application has enabled
mouse reporting. **Copy on select** also copies the text to the regular clipboard.

Drag files from a file manager onto a Teatime window to paste their shell-quoted
local paths into the active pane (respecting bracketed paste and multiline paste
confirmation). File drag-and-drop works on platforms where `winit` emits file
drop events (such as X11 and macOS); Wayland file drag-and-drop depends on
upstream `winit` support.

Hover over an HTTP or HTTPS link on a terminal row to underline it and show
a pointing-hand cursor.
Right-click opens the Teatime menu, including when a terminal application
requests mouse input. Enable **Report right-clicks** under **Settings →
Terminal & Scrollback** to send the button to those applications. In that case,
use Shift-right-click for the Teatime menu.
The menu offers **Open link** and **Copy link address**. Ctrl-click opens a link
directly (Command-click also works on macOS). Plain-text recognition works
on individual visible rows, including scrollback. For OSC 8 links, the
context menu uses the configured destination even when the displayed text
differs. Opening is available for HTTP and HTTPS destinations.
On Linux, opening a link asks the desktop to bring the default browser to
the foreground. On X11, if Teatime keeps focus and only one window matches
the default handler's desktop entry, Teatime also asks the window manager
to activate that window. Window managers and compositors decide whether to
grant the activation request.

| Increment | Changes | Acceptance criteria |
| --- | --- | --- |
| Configuration and entry points | Extend `teatime` with typed XDG storage, configuration commands and server dispatch. | CLI and settings read the same schema. Validation, migration, concurrent writes and atomic replacement have tests. |
| Native window and terminal | Add optional eframe, a bounded attachment worker and a terminal renderer. | No-argument launch or `gui` opens a native window and can start the daemon. A real shell renders and accepts input. Closing and reattaching preserves the shell. Headless Cargo builds omit the GUI stack. |
| Appearance and layouts | Open directly to a terminal with defaults on first launch. Provide grouped settings, neutral chrome and themes, clipboard, native viewports, floating overlays and persisted tab/split layouts. | All four chrome bar positions preserve the active layout. Auto-hide single-tab mode and configurable canvas padding maximize terminal viewport space. Floating overlays (`Find`, prefix chord, status pills) never resize the PTY. Live appearance changes keep attachments open. Fixture themes round-trip and invalid themes fail validation. |
| Desktop integration and verification | Package the launcher and original icon and verify X11 and Wayland separately. | The desktop entry launches `teatime`, headless tests still pass, and the GUI is exercised on each available compositor. |

Use eframe and winit for native windows, input and clipboard with the Glow
renderer. GTK with the VTE widget was considered. It requires GTK/VTE system
development libraries and introduces a second full terminal widget around the
server's ANSI projection. Keep eframe behind the client's `gui` feature and
use a bounded vt100 presentation model. The daemon has no graphics edge in the
dependency graph. The client uses raw keyboard events so shell control keys
and configurable clipboard shortcuts can share the same focus model.
[eframe native options](https://docs.rs/eframe/0.38.0/eframe/struct.NativeOptions.html)

Follow the [XDG Base Directory Specification](https://specifications.freedesktop.org/basedir/)
for storage. Configuration and state have independent versions. Paths passed
via `--socket` or `TEATIME_SOCKET` take precedence over a configured socket.
