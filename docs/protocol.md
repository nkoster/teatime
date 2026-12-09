# Teatime protocol v1

The transport is an ordered, reliable byte stream. A frame starts with a
four-byte unsigned big-endian size, including a one-byte tag followed by the
payload. A size of zero, unknown tag, unexpected direction, invalid field or
trailing bytes in a fixed-size message is a protocol error. Integers below are
unsigned and big-endian unless marked signed. A name is 1–64 ASCII bytes
consisting of letters, digits, dot, underscore or hyphen. Sizes are two u16
values, rows then columns, with limits of 120 rows and 300 columns.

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

Hello and Welcome are required on every connection. The client must advertise
bit 0, the ANSI display format. A client can additionally advertise bit 1 for
scrollback retrieval and bit 2 for server lifecycle control (`Status` and
`Shutdown`). Welcome advertises supported requested bits. Unknown bits are
ignored. Error codes are 1 invalid request, 2 incompatible version or
capability, 3 missing session, 4 existing session, 5 attached, 6 capacity,
7 operating-system or internal failure. An Error ends the connection.

After negotiation, New, List and Kill are single-request connections. Attach
starts with a Snapshot. Its sequence is local to the attachment and starts at
zero. Updates and replacement snapshots advance it by one. On a gap or
disconnect, open a fresh connection and Attach for an independent snapshot.
The client continues with Input, Resize or Detach. Detach receives Ok and ends
the connection when it completes before the session exits. A shell exit may
send Exit after any final display frames. A successful Kill acknowledges that
the corresponding shell leader has been reaped and the session name released.
A New operation already spawning a shell can complete after its requester
disconnects.

History also uses a single-request connection and requires the scrollback
capability. It returns up to the requested number of rows above the live
viewport, oldest first. History does not acquire an attachment, change the
live viewport or transfer terminal input.

Status and Shutdown also use single-request connections and require bit 2
(`SERVER_CONTROL`). Status returns the daemon PID, monotonic uptime in seconds,
and current/maximum session and connection counts without affecting any session
or attachment. Shutdown responds with Ok and initiates the same graceful daemon
shutdown path as `SIGTERM`, joining connections, terminating and reaping all
shell leaders, and removing the listening socket before exit.

Requests are capped at 4097 bytes and responses at 4 MiB including the tag.
The receiver checks the length and tag before allocating the body. The daemon
gives Hello and the first request up to five seconds each. It allows idle
attachments and applies a five-second completion deadline once it starts reading
a frame. It closes a stalled writer or an attachment whose output queue fills.
Such a close can interrupt a frame in flight. Each replacement frame resets
display attributes, cursor and supported input modes before redrawing. Display
streams are generated from the server-owned terminal state.
