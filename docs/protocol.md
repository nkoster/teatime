# Teatime protocol v1

The transport is an ordered, reliable byte stream. A frame starts with a
four-byte unsigned big-endian size, including a one-byte tag followed by the
payload. A size of zero, unknown tag, unexpected direction, invalid field or
trailing bytes in a fixed-size message is a protocol error. Integers below are
unsigned and big-endian unless marked signed. A name is 1–64 ASCII bytes
consisting of letters, digits, dot, underscore or hyphen. Sizes are two u16
values, rows then columns, in the range 1–500 rows and 1–1000 columns.
See the [operational limits](architecture.md#operational-limits) for daemon
capacity, retention and frame sizes.

| Tag | Direction | Payload |
| --- | --- | --- |
| 1 | C → S | Hello: minimum version u16, maximum version u16, capabilities u32 |
| 2 | S → C | Welcome: selected version u16, selected capabilities u32 |
| 3 | C → S | New: name |
| 4 | C → S | List: empty |
| 5 | C → S | Attach: size, name |
| 6 | C → S | Kill: name |
| 7 | C → S | Input: 1–4096 bytes |
| 8 | C → S | Resize: size |
| 9 | C → S | Detach: empty |
| 10 | S → C | Ok: empty |
| 11 | S → C | Error: error code u8, UTF-8 diagnostic |
| 12 | S → C | Sessions: zero or more entries (name length u8, name, PID u32) |
| 13 | S → C | Snapshot: sequence u64, size, UTF-8 ANSI display stream |
| 14 | S → C | Update: sequence u64, UTF-8 ANSI display stream |
| 15 | S → C | Exit: shell status i32 (normal code or 128 + signal) |
| 16 | C → S | History: requested line count u16 (1–128), then name |
| 17 | S → C | HistoryText: UTF-8 scrollback with LF between rows |
| 18 | C → S | Status: empty |
| 19 | S → C | ServerStatus: PID u32, uptime seconds u64, session count u16, max sessions u16, connection count u16, max connections u16 |
| 20 | C → S | Shutdown: empty |
| 21 | C → S | LayoutQuery: session name |
| 22 | S → C | Layout: name length u8, session name, active window u32, window count u8, then windows (id u32, title len u8, title, active pane u32, recursive pane tree: leaf tag 0 + pane_id u32 + pid u32 + attachments u16, or split tag 1 + axis u8 (1 horizontal, 2 vertical) + share permille u16 (150–850) + first + second) |
| 23 | C → S | SplitPane: pane_id u32, axis u8 (1 horizontal, 2 vertical), session name |
| 24 | S → C | PaneCreated: window_id u32, pane_id u32, pid u32 |
| 25 | C → S | NewWindow: session name length u8, session name, title length u8, title (0–64 UTF-8 bytes) |
| 26 | C → S | ClosePane: pane_id u32, session name |
| 27 | C → S | AttachPane: pane_id u32, size |
| 28 | C → S | SelectPane: window_id u32, pane_id u32, session name |
| 29 | C → S | RenameWindow: window_id u32, session name length u8, session name, title length u8, title |
| 30 | C → S | ResizeSplit: pane_id u32, share permille u16 (150–850), session name |
| 31 | C → S | ScrollbackQuery: offset u32 (lines above live viewport), limit u16 (1–512), PaneTarget (0 + name_len u8 + session name, or 1 + pane_id u32) |
| 32 | S → C | ScrollbackSlice: total_lines u32, actual offset u32, row_count u16 (0–512), then rows (len u16, UTF-8 SGR-formatted text; oldest-to-newest within slice) |
| 33 | C → S | SearchQuery: flags u8 (bit 0 case-sensitive, bit 1 regex), max_matches u16 (1–1000), PaneTarget, query_len u16 (1–256), UTF-8 query |
| 34 | S → C | SearchResults: total_scrollback u32, screen_rows u16, truncated u8 (0 or 1), hit_count u16 (0–1000), then hits (global line u32, col u16, len u16 >= 1, preview_len u8 <= 160, sanitized UTF-8 preview) |
| 35 | S → C | TerminalMeta: title_len u8 (0–64), sanitized UTF-8 OSC 2 title, link_count u8 (0–64), then OSC 8 hyperlinks (row u16, start_col u16, end_col u16, uri_len u16 <= 512, validated URI) |
| 36 | C → S | Capture: history u8 (0 viewport only, 1 history then viewport), offset u32 from the bottom, limit u16 (1–512), PaneTarget |
| 37 | C → S | SendPaneInput: nonzero pane_id u32, kind u8 (0 named key, 1 literal text), then the UTF-8 key name or text |
| 38 | C → S | ScrollbackPageQuery: position kind u8 (0 lines above live, 1 absolute line), position u64 (fits u32 for kind 0), prefetch rows before the requested line u16, limit u16 (1–512, greater than prefetch), PaneTarget |
| 39 | S → C | ScrollbackPage: oldest retained line u64, first live line u64, first returned line u64, row_count u16 (0–512), then rows (len u16, UTF-8 ANSI display stream to render on an independent single-row grid) |
| 40 | C → S | NewFrom: name_len u8, name, source PaneTarget |
| 41 | — | Retired. Receivers reject the former numeric-only AttachedPane frame. |
| 42 | S → C | ScrollbackPage with wrap widths. Same fields as tag 39 followed by row_count u16 values in row order (0 for no continuation, 1–1000 for the original wrap width in cells) |
| 43 | S → C | AttachedIdentity: daemon instance (16 opaque bytes), session generation u32, pane_id u32 |
| 44 | C → S | ResumePane: the 24 bytes of AttachedIdentity followed by size |
| 45 | C → S | View: PaneTarget, no size |
| 46 | C → S | ResumeView: the 24 bytes of AttachedIdentity, no size |
| 47 | C → S | ListDetails: empty |
| 48 | S → C | SessionDetails: session count u8 (0–16), then entries (name length u8, name, active PID u32, windows u8, panes u8, attachments u16, monotonic age_secs u64, title length u8 (0–64), sanitized UTF-8 OSC 2 title, cwd length u16 (0–256), sanitized UTF-8 working directory) |
| 49 | C → S | RenameSession: old name length u8, old name, new name length u8, new name |
| 50 | C → S | NewAuto: has_source u8 (0 none, 1 followed by PaneTarget) |
| 51 | S → C | SessionCreated: assigned session name (1–64 ASCII bytes) |

## Capability negotiation

Protocol v1 relies on the [transport](security.md#known-risks-and-limitations)
for peer authentication and on SSH for encryption and integrity over the
network. The frames themselves provide none of these protections.

Capabilities select features for one connection. Any client admitted to
the private owner socket can request any supported bit, including `AGENT_IO`
and `SERVER_CONTROL`. Omitting bits from Hello cannot restrict future connections.

The optional [agent socket](security.md#restricted-agent-access) authenticates
a separate UID before Hello. Welcome intersects the offer with `ANSI_DISPLAY`
and `AGENT_IO` only. The daemon accepts only one `Capture` with negotiated
`AGENT_IO`. Other valid requests, including `SendPaneInput`, return `Invalid`.
A foreign or missing target returns the same `Missing` response by session
name or pane ID. The grant belongs to the first live session created for each
configured name. The client cannot change its role on the wire.

Hello and Welcome are required on every connection. The client must advertise
bit 0, the ANSI display format. Additional bits select features. **Bit 15
is mandatory for all attachments**, including the initial attachment.

- bit 1 (`HISTORY`) for legacy plain scrollback retrieval (tags 16–17, 1–128 lines),
- bit 2 (`SERVER_CONTROL`) for `Status` and `Shutdown`,
- bit 3 (`MULTI_ATTACH`) for concurrent shared attachments to the same pane,
- bit 4 (`MULTIPLEX`) for server-owned window and pane management (tags 21–30),
- bit 5 (`SCROLLBACK`) for deep paginated styled scrollback and server-side search (tags 31–34),
- bit 6 (`TERMINAL_META`) for out-of-band sanitized OSC 2 titles and OSC 8 hyperlinks (tag 35),
- bit 7 (`AGENT_IO`) for attached or detached pane capture and one-shot input (tags 36–37),
- bit 8 (`SCROLLBACK_PAGE`) for anchored scrollback pages (tags 38–39),
- bit 9 (`WORKING_DIRECTORY`) for session creation from a source pane (tag 40),
- bit 10 (`HISTORY_STREAM`) with bit 5 for one anchored history range across multiple responses (tags 31–32),
- bit 11 (`SCROLLBACK_WRAPS`) with bit 8 for scrollback pages with wrap widths (tags 38 and 42),
- bit 12 (`EXTENDED_SGR`) for underline styles and colors (tags 13, 14, 32, 39 and 42),
- bit 13 (`KEYBOARD_MODES`) for clients encoding key events (tags 13 and 14),
- bit 14 (`ALTERNATE_SCREEN`) for clients that rebuild a fresh display on every snapshot (tag 13),
- bit 15 (`RESUME_PANE`) for attachment identity and verified recovery (tags 5, 27, 43–44),
- bit 16 (`READ_ONLY`) for live viewing and verified viewer recovery (tags 45–46),
- bit 17 (`SESSION_INFO`) for bounded session metadata listing (tags 47–48),
- bit 18 (`SESSION_RENAME`) for atomic session renaming on the owner socket (tag 49),
- bit 19 (`AUTO_SESSION_NAME`) for server-assigned short shell names (tags 50–51).

Welcome advertises supported requested bits. Unknown bits are
ignored. Error codes are 1 invalid request, 2 incompatible version or
capability, 3 missing session, 4 existing session, 5 attached, 6 capacity,
7 operating-system or internal failure. An Error ends the connection.

## Sessions and server control

After negotiation, `New`, `List` and `Kill` use single-request connections.
A `New` operation already spawning a shell can complete after its requester
disconnects. `List` reports the PID of each session's active pane.

`ListDetails` (tag 47) uses a single-request connection and requires bit 17
(`SESSION_INFO`). It returns `SessionDetails` (tag 48) with each session's
active-pane PID, window count, pane count, total attachment count across its
panes, monotonic age in seconds, sanitized active-pane OSC 2 title (0–64
UTF-8 bytes) and sanitized working directory (0–256 UTF-8 bytes). Working
directory paths currently come from Linux procfs and are empty when
unavailable. Restricted agent-capture and viewer sockets do not negotiate
`SESSION_INFO` and reject `ListDetails` with `Invalid`. Clients fall back to
`List` with older daemons. See [ADR 0041](adr/0041-session-metadata-listing.md).

`NewFrom` uses a single-request connection and requires bit 9. It creates a
named session and returns `Ok` like `New`. The source identifies a pane on the
same daemon by ID or by the active pane of a named session. The daemon tries
to start the new shell in the source shell's current working directory. It
uses the default directory if the source is missing or the directory is
unavailable. Working-directory lookup currently uses Linux procfs. On other
platforms the daemon uses its default directory. Clients can use `New` with
older daemons.

`NewAuto` (tag 50) uses a single-request connection and requires bit 19
(`AUTO_SESSION_NAME`). It creates a new session with the lowest unused short
name (`shell-1`, `shell-2`, …), skipping names reserved by pending
`--agent-capture` or `--viewer` grants, inherits the optional source pane's
working directory like `NewFrom` and returns `SessionCreated` (tag 51) with
the assigned name.

`RenameSession` (tag 49) uses a single-request connection and requires bit 18
(`SESSION_RENAME`). It validates both names, atomically renames the session
and its panes under the registry lock and returns `Ok` (including when
`old == new`), `Missing`, `Exists` or `Invalid`. The session keeps its
`generation` so active attachments and verified `ResumePane` / `ResumeView`
recovery continue uninterrupted, and concurrent pane additions publish under
the updated name. Sessions bound to an active `--agent-capture` or `--viewer`
grant reject renaming with `Invalid`, and renaming never consumes pending
grants for the target name. Restricted sockets never negotiate `SESSION_RENAME`
or `AUTO_SESSION_NAME` and reject both requests with `Invalid`. See
[ADR 0042](adr/0042-session-naming-and-rename.md).

Status and Shutdown use single-request connections and require bit 2
(`SERVER_CONTROL`). Status returns the daemon PID, monotonic uptime in seconds,
and current/maximum session and connection counts without affecting any session
or attachment. Shutdown responds with Ok and initiates the same graceful daemon
shutdown path as `SIGTERM`, joining connections, terminating and reaping all
shell leaders, and removing the listening socket before exit.

## Attachments and shared sizing

`Attach` selects the named session's currently active pane. `AttachPane`
selects a specific pane ID and also requires `MULTIPLEX`. `ResumePane`
selects a previously attached pane by its full identity. All three stay
on that pane even if a different pane becomes active. For read-only viewing,
see [read-only attachments](#read-only-attachments).

Local and remote clients must negotiate `RESUME_PANE` before sending any
of these requests. A daemon rejects an attachment lacking this capability
with `Incompatible` before resolving the target or resizing the PTY.
Every successful attachment begins with `AttachedIdentity` (tag 43)
followed by a sequence-zero `Snapshot` (tag 13). Clients reject a missing
identity. Other requests retain their own capability requirements.

Updates and replacement snapshots advance the attachment's sequence by one.
Sequence gaps end the attachment. See [remote recovery](#remote-attachment-recovery-and-response-validation)
for transport loss.

A writable client continues with `Input`, `Resize` or `Detach`. A successful `Detach`
receives `Ok` and ends the connection. Neither detach nor connection loss
terminates the shell. On shell exit, the daemon queues `Exit` after the final
display frames for each remaining attachment. A reserved slot keeps the status
in order even when the last frame fills the display queue. Closing the last
pane ends the session.

Up to 8 writable clients may share a pane when every writer negotiates bit 3
(`MULTI_ATTACH`). The daemon takes the minimum row count and minimum column
count independently across active writers. It recomputes these dimensions on
attach, resize, detach, disconnect and eviction of a client with a full display
queue. When the dimensions change, the daemon resizes the PTY and terminal
and sends each remaining client a replacement `Snapshot` at its next display
sequence number. The snapshot includes reflowed output above the active line
on the primary screen. See [ADR 0029](adr/0029-primary-screen-reflow.md).
With no writers the pane retains its last size until
the next writable attach. Writers that do not advertise
`MULTI_ATTACH` keep exclusive single-attachment semantics (`ErrorCode::Attached`).

### Read-only attachments

`View` and `ResumeView` require `READ_ONLY` and `RESUME_PANE` alongside
`ANSI_DISPLAY`. The requests select a session's active pane, a specific
pane or the original verified identity. They have no size field. As with
writable attachments, expect `AttachedIdentity`, `Snapshot` and sequenced
updates. Each snapshot gives the pane's actual size, which may exceed the
viewer's viewport. The viewer clips locally. Up to eight viewers per pane
have independent display queues. The layout attachment count includes them.
An exclusive writer prevents viewing and ends existing views with `Attached`.

While viewing, send only `Detach` or, with `SCROLLBACK_PAGE`, a
`ScrollbackPageQuery` specifying the attached **pane ID**. The daemon
uses the pinned pane mailbox to return one page (tag 39) on this stream.
Pages do not consume display sequence numbers. The TTY requires page
support and keeps at most one query outstanding. A session target, another
pane ID, input, resize or any other operation ends the view with `Invalid`.

The owner socket supports both writable and viewer requests. The optional
viewer socket checks its configured UID and negotiates only `ANSI_DISPLAY`,
`RESUME_PANE`, `READ_ONLY`, `SCROLLBACK_PAGE` and `EXTENDED_SGR`. Only
`View` or `ResumeView` can start a request there. The daemon checks the
session grant before subscribing. Missing, closed and unauthorized targets
return `Missing`. Negotiating `READ_ONLY` alone grants no permissions.
See [ADR 0040](adr/0040-live-viewers.md).

## Server windows and panes

Multiplexing requests (tags 21, 23, 25–30) require bit 4 (`MULTIPLEX`). Each
named session owns up to 16 windows and each window owns a binary split tree of
up to 16 panes (capped globally at 64 panes per daemon). `SplitPane` and
`NewWindow` each start a new shell in the same session, make its pane
active and return `PaneCreated`. Their source directories are the target
pane's and the active pane's, respectively, with the same fallback as
`NewFrom`.

`ClosePane` reaps the targeted pane leader and prunes empty windows or
sessions. `Kill(name)` targets every pane across all windows of that session.
A concurrent `SplitPane` or `NewWindow` either publishes before the session
starts closing and is included in the kill, or loses that race and receives
`Missing`. Before acknowledging `Ok`, the daemon waits for every targeted
shell leader, including any started for an addition it could no longer
publish. Failed or unconfirmed cleanup returns `System`.

The name can be reused immediately. A queued addition stays bound to the
session the daemon first resolved. A new request by name, including a retry
of `Kill`, can target the replacement. See
[ADR 0022](adr/0022-session-kill-and-pane-publication.md).

Processes outside the shell group and any confirmed foreground group can
survive cleanup. See [ADR 0004](adr/0004-bounded-lifecycle.md).

## Scrollback and search

For `ScrollbackQuery`, `ScrollbackPageQuery` and `SearchQuery`, a session
target resolves to the currently active pane at request time. A client reading
on behalf of an attachment should use the pane ID from `AttachedIdentity`
as the pane target. A closed pane returns `Missing`. Retrying by name could
read another shell. Pane IDs are local to the running daemon. After
reattaching, use the newly negotiated identity and discard outstanding
replies from the old view.

Legacy `History` (tag 16) uses a single-request connection, requires bit 1
(`HISTORY`) and targets the active pane by session name only. It returns up
to the requested number of rows above the live viewport, oldest first.
History does not acquire an attachment, change the live viewport or
transfer terminal input.

Deep scrollback and search requests (tags 31 and 33) use single-request
connections and require bit 5 (`SCROLLBACK`). `ScrollbackQuery` fetches up to
512 retained rows above the live viewport without taking an attachment or
altering the live screen. The daemon skips the newest `offset` rows, clamping
the offset to `total_lines`. Both counts exclude the live viewport.

A `ScrollbackSlice` answering tag 31 has a 4 MiB body limit (4,194,304 bytes).
The tag, total, actual offset and row count occupy 11 bytes. Each row costs
two bytes for its length plus its UTF-8 bytes, including SGR sequences. The
four-byte frame length prefix is outside the budget. At capture into history,
the daemon falls back to plain text for formatted rows over 16 KiB, cutting
the plain text at a UTF-8 boundary if it still exceeds 16 KiB. Pagination
preserves each stored row, including its formatting and any empty rows.

Each slice contains the newest contiguous rows that fit, oldest first.
A count below `min(limit, total_lines - actual_offset)` means the byte budget
was reached. An empty slice is valid only at the end of history.

With `HISTORY_STREAM` and `SCROLLBACK`, the daemon resolves the pane once
and fixes the absolute interval on the first read. It sends the remaining
slices on the same connection without further requests. Every slice uses
the initial `total_lines` and the initial live edge. Each subsequent offset
equals the previous actual offset plus its row count. The client prepends
each older slice until it has `min(limit, total_lines - initial_actual_offset)`
rows. There is no separate end marker. The daemon returns `Missing` if
the pane closes, an unread row has been evicted or a resize restores history
to the live grid during the stream. Discard all slices on
error, early disconnect, changed total, unexpected offset, stalled progress
or a row or count over its limit. The extension leaves `Capture` unchanged.
See [ADR 0027](adr/0027-stable-history-and-unicode-search.md).

With `SCROLLBACK` alone, the daemon sends one slice. To continue, open a
new connection and request the same target at `actual_offset + row_count`
with the remaining limit. Offsets are relative to each read. A changed
total invalidates the result. A constant total cannot rule out eviction
or a different active pane. See [ADR 0019](adr/0019-scrollback-slice-budget.md).

`SearchQuery` searches retained scrollback rows first, then the live viewport.
Case-sensitive substrings match literal text. Case-insensitive substring
searches lowercase each Unicode character in the query and row, treating
`Σ`, `σ` and `ς` as equivalent, then compare NFC text. Both `é` and
`e` followed by U+0301 match either spelling. Queries consisting entirely
of non-starters (nonzero canonical combining class) compare in NFD so an
accent can still be found on its own. Regex searches use the bounded
linear-time regex engine's own case rules. Invalid or overly complex
patterns return `ErrorCode::Invalid`.

Each `SearchHit` reports a global 0-based line coordinate (`0..total_scrollback`
for scrollback, `total_scrollback..total_scrollback + screen_rows` for the live
screen), a 0-based column, a width in terminal cells and a control-free excerpt.
The range covers whole cells in the original row. For example, matching just
the combining accent in `é` highlights the cell containing the `e`.

`ScrollbackPageQuery` (tag 38) uses a single-request connection and requires
bit 8 (`SCROLLBACK_PAGE`). Line numbers are pane-local and start at zero.
Each row appended to the primary screen's history advances the first live
line by one, including when the oldest history row is evicted. A resize can
move the live edge back by restoring recent rows to the screen. Earlier
history keeps its line numbers. Clients should refresh cached pages spanning
the live edge after a resize. The server
clamps the requested position between the oldest retained line and the first
live line, then includes up to the requested number of preceding rows.
It returns up to `limit` consecutive rows, with
formatted history and live rows in a single snapshot.
Oversized formatted rows can fall back to bounded plain text. The alternate
screen returns an empty page with all three line numbers set to the first live
line. Clients can fall back to `ScrollbackQuery` on older servers.

When both bits 8 and 11 are negotiated, tag 38 receives tag 42. With bit 8
alone it receives tag 39. In tag 42 each nonzero width marks an automatic
wrap **after** that row, including a wrap from history into the live screen.
The width must match the client's rendering width for the rows to join.
A truncated row has width zero. The width list counts towards the 4 MiB
response limit. Legacy pages carry no wrap information.

## Active screen buffer

With `ALTERNATE_SCREEN`, an alternate-screen `Snapshot` begins with exactly
one `CSI ? 1049 h` (bytes `1b 5b 3f 31 30 34 39 68`) before the usual mode
reset. A primary snapshot starts directly with the reset. The receiver
creates a fresh primary screen for every snapshot and feeds the entire
validated stream to its parser, including any prefix. Switching back to
primary therefore needs no exit sequence.

The daemon sends a replacement snapshot when the displayed buffer changes.
The same rule applies to initial attachment, resize, synchronized redraws
and plain-text fallback. The prefix counts toward the response limit.
Reject all other buffer switches, including repeated or misplaced prefixes,
prefixes in updates or history, and any prefix without negotiation.

The desktop requests this capability on attach and reconnect. Physical TTY
attachments manage their outer terminal independently and omit the bit.
Without negotiation the daemon omits the prefix for both screens.
See [ADR 0037](adr/0037-alternate-screen-snapshots.md).

## Keyboard modes and text decoration

The daemon interprets application requests and projects the resulting state
to each attachment. Enable only the intersection of Hello and Welcome bits
on the frame reader. Capabilities are independent on history connections.

With `KEYBOARD_MODES`, a Snapshot or Update may include these absolute
settings at the end of the display stream, in the order shown.

| Sequence | Meaning |
| --- | --- |
| `CSI = 0 u` or `CSI = 1 u` | Disable or enable Kitty escape-code disambiguation |
| `CSI > 4 ; N m` | Set xterm `modifyOtherKeys` to 0, 1 or 2 |

Each snapshot starts with both settings off. A diff includes changes only.
Kitty takes precedence while enabled. The daemon keeps up to 32 saved
Kitty settings per screen, discards the oldest on overflow and resets on
underflow. It handles queries and stack operations locally. Other Kitty
flags remain zero. Neither history rows nor TTY attachments accept private
keyboard settings. A mode-only update can have an empty ANSI body for a
legacy client and still advances the sequence number.

With `EXTENDED_SGR`, the projection may contain standalone SGR parameters
`4:2` (double), `4:3` (curly), `4:4` (dotted), `4:5` (dashed),
`58:5:I` (palette) or `58:2::R:G:B` (RGB). Each color component or index
is a decimal byte. Without this bit the daemon substitutes single underlines
and omits the explicit color. Numeric SGR 4/24, 9/29 and 59 select or clear
underlining, select or clear strikethrough and reset underline color.
The existing byte limits and plain-text fallbacks apply.

## Terminal metadata and synchronized output

Clients negotiating bit 6 (`TERMINAL_META`) during an attachment may receive
out-of-band `TerminalMeta` frames (tag 35) after the initial `Snapshot` and
whenever the pane's OSC 2 title or active OSC 8 hyperlink spans change.
The daemon removes a span when the terminal cells it covers no longer match
the linked text and styling. An empty span list clears any prior hyperlinks.
`TerminalMeta` does not advance the display sequence counter. Raw OSC payloads
(including OSC 2, OSC 8, and OSC 52) are never injected into `Snapshot` or
`Update` display streams, and OSC 8 URIs are restricted to `https://`,
`http://`, `mailto:`, and `file://` without control characters.

The daemon handles synchronized PTY output (`CSI ? 2026 h` / `CSI ? 2026 l`).
While a redraw is in progress, attachments and scrollback pages use the
screen from the start of the redraw, and terminal metadata follows that
screen. The daemon publishes the new screen on completion or at the 250 ms
deadline, whichever comes first. A resize or shell exit also releases pending output.
Clients receive the usual ANSI projection and metadata frames.

## Capture and pane input

Capture and SendPaneInput require `AGENT_IO` and use single-request connections.
Capture returns `ScrollbackSlice` with plain rows from the active screen
buffer, including columns and lower rows retained outside the viewport after
a resize. Retained scrollback can optionally precede these rows. `total_lines`
counts blank rows and offset is clamped to that total. The
body is capped at 1 MiB including the tag and row lengths. When the selected
rows exceed that budget, the response keeps the newest complete rows within
the requested range. Receiving fewer than `min(limit, total_lines - offset)`
rows signals truncation. Capture is read-only and uses the existing PTY
geometry.

SendPaneInput returns `Ok` when the pane actor accepts the whole event into
its bounded input queue. A full queue returns `Capacity` and an exclusive
attachment returns `Attached`. A successful acknowledgment confirms queueing.
Clients must account for ambiguous delivery if the acknowledgment is lost.
The key names are lowercase ASCII `enter`, `tab`, `escape`, `backspace`,
`delete`, `page-up`, `page-down`, `up`, `down`, `left`, `right`,
`home`, `end`, and `ctrl-a` through `ctrl-z`. The daemon encodes named keys
using the pane's cursor and [keyboard modes](#keyboard-modes-and-text-decoration).
A text event contains 1–4084 UTF-8
bytes and excludes control characters and Unicode line and paragraph
separators. The actor adds bracketed paste markers when that mode is active.

## Frame limits and deadlines

Requests are capped at 4097 bytes and responses at 4 MiB. Both limits
include the tag and exclude the four-byte length prefix.
The receiver checks the length and tag before allocating the body. The daemon
gives Hello and the first request up to five seconds each. It allows idle
attachments and applies a five-second completion deadline once it starts reading
a frame. It closes a stalled writer or an attachment whose next display
message would exceed the queue limit.
Such a close can interrupt a frame in flight. Each replacement frame resets
display attributes, cursor and supported input modes before redrawing. Display
streams are generated from the server-owned terminal state.

## Remote attachment recovery and response validation

OpenSSH and Tailscale SSH carry the same framed stream through the remote
account's Unix socket. The daemon generates a random 16-byte instance ID
at startup. The session generation is its first window ID, retained even
after that window closes. Window and pane IDs never repeat in one daemon.
Each of the three identity fields must be nonzero. The identity is public
and grants no permissions.

After transport loss, discard pending input and negotiate a new connection.
Automatic recovery requires `RESUME_PANE` on both connections. Writers send
`ResumePane` with the original identity and current size. Viewers renegotiate
`READ_ONLY` and send `ResumeView` with the original identity only. A viewer
must never retry with a writable request. The daemon
checks the instance, live session generation and pane membership in one
registry lookup before attaching or resizing. A mismatch or missing pane
returns `Missing`. Shared sizing and exclusive attachment rules still
apply. Recovery leaves the session's
active pane unchanged.

Verify the returned identity against the original and wait for a fresh
sequence-zero snapshot before resuming input. If the pane is gone, stop
and require explicit selection. If negotiation fails, upgrade the
incompatible peer. Never retry by name or numeric ID alone.
See [ADR 0038](adr/0038-verified-pane-resume.md).

Snapshot and Update contain complete ANSI projection operations. Valid
sequences cover cursor position, cursor visibility and shape, erase display or
line, SGR, keypad and cursor mode, bracketed paste and negotiated mouse modes.
Receivers reject incomplete sequences, raw OSC/DCS and device queries.
ScrollbackSlice rows accept SGR styling. HistoryText accepts plain text and
line separators. Layout responses require unique window and pane IDs, with
active IDs belonging to their corresponding layout.
