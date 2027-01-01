# Native desktop milestone

The desktop saves window geometry and layout. The daemon owns the PTY, shell,
screen and scrollback of each server pane. Closing a desktop window releases
its attachments. You can return to a shell while it and its daemon are still
running. A saved layout cannot restore a stopped process.

## Splits and attachments

Suppose your desktop shows shell A, the only pane in session `dev`.

1. Choose **Split right**. The desktop opens shell B in a separate named
   session next to A. Each session has one server pane.
2. From another client, split A with `teatime pane split dev ID right`,
   using A's pane ID from `teatime session layout dev`. The daemon starts
   shell C in `dev` and makes C active. Your desktop still shows A and B.
3. Choose **Reconnect** in A's view. The desktop attaches by name to
   `dev` and now shows C, unless someone changed the active pane again.
   B is unaffected. A keeps running without a view. To check all three
   shells, compare the pane IDs, PIDs and attachment counts in
   `teatime session layout NAME` for both sessions.

If the SSH connection drops after step 2, [automatic recovery](remote.md#test-and-attach)
returns to A. If Teatime cannot verify A, the view stays disconnected
until you explicitly choose a new attachment.

Up to eight attachments can share one server pane when all negotiate
`MULTI_ATTACH`. The PTY uses the fewest rows and fewest columns requested
by any attached client. For example, 30 × 100 and 40 × 80 share a 30 × 80
terminal. A CLI attachment with `--exclusive` requires an unattached pane
and blocks other attachments to that pane until it disconnects.

## Rearranging panes

When a tab shows two or more panes, hover over any pane to reveal a six-dot
grip in its upper-right corner. Drag the grip with the left mouse button.
The highlight shows where the dragged terminal will end up.

- Drop in the center of another pane to swap the two terminals.
- Drop in the outer quarter along an edge to place the terminal left,
  right, above or below the target. The two panes share the target's space
  equally after the old gap closes. In a corner, the nearest edge relative
  to the pane's width and height wins. A tie favors left or right.

Release to focus the moved terminal. To cancel, press Escape or release
over the source, a divider or outside the pane area. Clicking the grip alone
leaves focus unchanged. Hold Shift to select text beneath the grip.

Dragging stays within the current tab and keeps local and SSH attachments
open. In a split layout, each pane divides the space left over after fitting
whole terminal rows between the top and bottom margins.

Zooming a pane hides the grips. In scrollback, the scroll button takes
priority if both controls cannot fit. See [ADR 0035](adr/0035-desktop-pane-drag.md).

## History and scrolling

History, Find and scrolling follow the shell shown in the view, even when
another client splits the session or selects a different server pane. Closing
the attached server pane ends that attachment. On reconnect the desktop
returns to live output, closes stale History and repeats an open search
on the new attachment.

The desktop requires `RESUME_PANE` for local and remote attachments.
History, Find and scrolling use the pane ID from `AttachedIdentity`.
See [ADR 0017](adr/0017-attachment-scoped-reads.md).

**History** shows recent rows above the live screen. The desktop limits the
dialog to the configured row count and the negotiated
[history limits](architecture.md#operational-limits). Setting the count to
zero disables the dialog. The daemon reads its retention setting at startup.
Use the mouse wheel or **Shift+PageUp** to browse earlier retained rows.

While scrolling back, the upper-right button shows how many rows you are
above the bottom and how many rows are available. Click the counter or the
down arrow to follow new output again. The button then disappears. The
“Scroll to bottom” tooltip appears on hover only once per pane.

With **Mouse reporting** enabled, scroll over a document in `less` or
`glow -p` to navigate it without changing pane focus. Press **q** to return
to the shell and scroll through its history again. Applications that request
mouse tracking continue to receive wheel reports.

For any alternate-screen application without mouse tracking, Teatime sends
Up or Down arrows for unmodified vertical scrolling. An editor can move its
cursor as a result. Each wheel line sends three arrows, with a limit of one
screenful per event. Trackpad motion accumulates separately in each pane.
Hold Shift to suppress the arrows or turn off **Mouse reporting**
(`terminal.mouse_reporting`) to disable wheel forwarding. Primary-screen
pagers such as `less -X` retain the usual scrollback behavior. This feature
requires a daemon that supports [`ALTERNATE_SCREEN`](protocol.md#active-screen-buffer).

With `HISTORY_STREAM`, the dialog and `teatime history` keep the same pane
and rows while output continues. If the pane closes or an unread row
expires, reopen History to request a fresh range. Older daemons can skip
or repeat rows when output changes between replies.

**Find** matches both spellings of accented text such as `café` during
case-insensitive literal search. Highlights and excerpts use the original
text. Case-sensitive search and regular expressions distinguish the two
spellings.

## Launch and layout

When the desktop confirms that every saved session is missing on startup,
it opens one fresh local shell in the main window. Connection failures keep
the saved layout available for reconnecting.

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

## Selection, paste and links

Double-click any part of a word to select it across visible rows where the
terminal wrapped the text automatically. Copying keeps the word together.
Spaces and explicit line breaks still separate words. In scrollback this
requires a daemon with `SCROLLBACK_WRAPS` and the original wrap width.
Drag with the left mouse button to select a range of terminal text.
Selected cells swap their foreground and background colors, including ANSI
colors. Turn off **Reverse selection colors** in **Settings → Themes** to use
the theme's selection color.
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

## Desktop acceptance criteria

| Increment | Changes | Acceptance criteria |
| --- | --- | --- |
| Configuration and entry points | Extend `teatime` with typed XDG storage, configuration commands and server dispatch. | CLI and settings read the same schema. Validation, migration, concurrent writes and atomic replacement have tests. |
| Native window and terminal | Add optional eframe, a bounded attachment worker and a terminal renderer. | No-argument launch or `gui` opens a native window and can start the daemon. A real shell renders and accepts input. Closing the window leaves the shell running. Reattaching by name shows the active pane. Headless Cargo builds omit the GUI stack. |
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
