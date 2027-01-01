#![forbid(unsafe_code)]

//! Teatime v1 message schema and framing for reliable byte streams.

use std::{collections::BTreeSet, fmt, io, num::NonZeroU16, str::FromStr};

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

pub const RESET_ANSI_MODES: &str = "\x1b[0m\x1b>\x1b[?1l\x1b[?9l\x1b[?1000l\x1b[?1002l\x1b[?1003l\x1b[?1005l\x1b[?1006l\x1b[?2004l\x1b[0 q\x1b[?25h";
pub const VERSION: u16 = 1;
pub const ANSI_DISPLAY: u32 = 1;
pub const HISTORY: u32 = 2;
pub const SERVER_CONTROL: u32 = 4;
pub const MULTI_ATTACH: u32 = 8;
pub const MULTIPLEX: u32 = 16;
pub const SCROLLBACK: u32 = 32;
pub const TERMINAL_META: u32 = 64;
pub const AGENT_IO: u32 = 128;
pub const SCROLLBACK_PAGE: u32 = 256;
pub const WORKING_DIRECTORY: u32 = 512;
/// With SCROLLBACK, one query delivers the complete anchored range on one connection.
pub const HISTORY_STREAM: u32 = 1024;
/// With SCROLLBACK_PAGE, return the original soft wrap width of each row.
pub const SCROLLBACK_WRAPS: u32 = 2048;
/// Allow canonical underline style and color subparameters.
pub const EXTENDED_SGR: u32 = 4096;
/// Project keyboard settings to clients that encode their own key events.
pub const KEYBOARD_MODES: u32 = 8192;
/// Preserve the displayed buffer on clients that rebuild their parser for each snapshot.
pub const ALTERNATE_SCREEN: u32 = 1 << 14;
/// Bind an attachment to a daemon instance, session generation and pane.
pub const RESUME_PANE: u32 = 1 << 15;
/// View and ResumeView subscribe without contributing a PTY size or accepting input.
pub const READ_ONLY: u32 = 1 << 16;
/// ListDetails returns bounded session metadata alongside legacy List.
pub const SESSION_INFO: u32 = 1 << 17;
/// RenameSession atomically renames an existing session on the owner socket.
pub const SESSION_RENAME: u32 = 1 << 18;
/// NewAuto creates a session with a server-assigned short name (shell-1, shell-2, ...).
pub const AUTO_SESSION_NAME: u32 = 1 << 19;
/// Required for every attachment, including the first one.
pub const ATTACH_CAPABILITIES: u32 = ANSI_DISPLAY | RESUME_PANE;
pub const ALTERNATE_SCREEN_PREFIX: &str = "\x1b[?1049h";
pub const SCROLLBACK_PAGE_HEADER_BYTES: usize = 1 + 3 * size_of::<u64>() + size_of::<u16>();
pub const MAX_ROWS: u16 = 500;
pub const MAX_COLS: u16 = 1000;
pub const MAX_HISTORY: u16 = 128;
pub const DEFAULT_SCROLLBACK_LINES: u32 = 10_000;
pub const MAX_SCROLLBACK_LINES: u32 = 50_000;
pub const MAX_SCROLLBACK_SLICE: u16 = 512;
/// Stored history row, including SGR formatting. Live screen rows have separate limits.
pub const MAX_HISTORY_ROW_BYTES: usize = 16 * 1024;
/// Tag, total lines, offset and row count, excluding the frame length prefix.
pub const SCROLLBACK_SLICE_HEADER_BYTES: usize = 1 + 2 * size_of::<u32>() + size_of::<u16>();
pub const SCROLLBACK_ROW_PREFIX_BYTES: usize = size_of::<u16>();
pub const MAX_SEARCH_QUERY: usize = 256;
pub const MAX_SEARCH_MATCHES: u16 = 1_000;
pub const MAX_SEARCH_PREVIEW: usize = 160;
pub const SEARCH_CASE_SENSITIVE: u8 = 1;
pub const SEARCH_REGEX: u8 = 2;
pub const MAX_HYPERLINKS: usize = 64;
pub const MAX_HYPERLINK_URI: usize = 512;
pub const MAX_INPUT: usize = 4096;
pub const MAX_PANE_TEXT: usize = MAX_INPUT - 12; // Space for bracketed paste markers.
pub const MAX_CAPTURE_BYTES: usize = 1024 * 1024;
pub const MAX_REQUEST: usize = MAX_INPUT + 1;
pub const MAX_RESPONSE: usize = 4 * 1024 * 1024;
pub const MAX_SESSIONS: usize = 16;
pub const MAX_WINDOWS_PER_SESSION: usize = 16;
pub const MAX_PANES_PER_WINDOW: usize = 16;
pub const MAX_PANES: usize = 64;
pub const MAX_TITLE: usize = 64;
pub const MAX_CWD: usize = 256;
const MAX_NAME: usize = 64;

/// Accept only the complete sequences used by the ANSI screen projection.
/// Validate an entire frame before forwarding it to a physical terminal.
pub fn validate_display_ansi(input: &str) -> io::Result<()> {
    validate_display_with_capabilities(input, 0)
}

/// Validate display ANSI after any snapshot-only prefix has been handled.
/// Physical TTY clients must leave KEYBOARD_MODES and ALTERNATE_SCREEN disabled.
pub fn validate_display_with_capabilities(input: &str, capabilities: u32) -> io::Result<()> {
    validate_ansi(input, false, capabilities)
}

fn decoration(params: &str) -> bool {
    if matches!(params, "4:2" | "4:3" | "4:4" | "4:5") {
        return true;
    }
    let byte =
        |s: &str| s.len() <= 3 && s.bytes().all(|b| b.is_ascii_digit()) && s.parse::<u8>().is_ok();
    if let Some(index) = params.strip_prefix("58:5:") {
        return byte(index);
    }
    if let Some(rgb) = params.strip_prefix("58:2::") {
        let mut values = rgb.split(':');
        return (0..3).all(|_| values.next().is_some_and(byte)) && values.next().is_none();
    }
    false
}

fn validate_ansi(mut input: &str, sgr_only: bool, capabilities: u32) -> io::Result<()> {
    const BAD: &str = "unexpected control sequence in terminal projection";
    loop {
        let (plain, rest) = input.split_once('\x1b').unwrap_or((input, ""));
        if plain
            .chars()
            .any(|ch| ch.is_control() && !matches!(ch, '\r' | '\n' | '\t' | '\x08'))
        {
            return Err(invalid(BAD));
        }
        if plain.len() == input.len() {
            return Ok(());
        }
        if let Some(csi) = rest.strip_prefix('[') {
            let index = csi
                .bytes()
                .take(64)
                .position(|b| (0x40..=0x7e).contains(&b))
                .ok_or_else(|| invalid(BAD))?;
            let (params, command) = csi.split_at(index);
            let final_byte = command.as_bytes()[0];
            let numeric = || params.bytes().all(|b| b.is_ascii_digit() || b == b';');
            let valid = match final_byte {
                b'u' if capabilities & KEYBOARD_MODES != 0 => matches!(params, "=0" | "=1"),
                b'm' => {
                    numeric()
                        || (capabilities & EXTENDED_SGR != 0 && decoration(params))
                        || (capabilities & KEYBOARD_MODES != 0
                            && matches!(params, ">4;0" | ">4;1" | ">4;2"))
                }
                b'H' | b'C' | b'X' if !sgr_only => numeric(),
                b'J' if !sgr_only => matches!(params, "" | "0" | "2"),
                b'K' if !sgr_only => matches!(params, "" | "0"),
                b'q' if !sgr_only => {
                    matches!(params, "0 " | "1 " | "2 " | "3 " | "4 " | "5 " | "6 ")
                }
                b'h' | b'l' if !sgr_only => matches!(
                    params,
                    "?1" | "?9" | "?25" | "?1000" | "?1002" | "?1003" | "?1005" | "?1006" | "?2004"
                ),
                _ => false,
            };
            if !valid {
                return Err(invalid(BAD));
            }
            input = &command[1..];
        } else if !sgr_only && matches!(rest.as_bytes().first(), Some(b'7' | b'8' | b'=' | b'>')) {
            input = &rest[1..];
        } else {
            return Err(invalid(BAD));
        }
    }
}

fn display_text(fields: &[u8], capabilities: u32) -> io::Result<String> {
    let ansi = text(fields)?;
    let body = if capabilities & ALTERNATE_SCREEN != 0 {
        ansi.strip_prefix(ALTERNATE_SCREEN_PREFIX).unwrap_or(ansi)
    } else {
        ansi
    };
    validate_display_with_capabilities(body, capabilities)?;
    Ok(ansi.to_owned())
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct Name(String);

impl FromStr for Name {
    type Err = io::Error;

    fn from_str(value: &str) -> io::Result<Self> {
        if !(1..=MAX_NAME).contains(&value.len())
            || !value
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
        {
            return Err(invalid(
                "session name must contain 1–64 ASCII letters, digits, dots, underscores or hyphens",
            ));
        }
        Ok(Self(value.to_owned()))
    }
}

impl fmt::Display for Name {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(out)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Size {
    rows: NonZeroU16,
    cols: NonZeroU16,
}

impl Size {
    pub const DEFAULT: Self = Self {
        rows: NonZeroU16::new(24).unwrap(),
        cols: NonZeroU16::new(80).unwrap(),
    };

    pub fn new(rows: u16, cols: u16) -> io::Result<Self> {
        let rows = NonZeroU16::new(rows).filter(|n| n.get() <= MAX_ROWS);
        let cols = NonZeroU16::new(cols).filter(|n| n.get() <= MAX_COLS);
        match (rows, cols) {
            (Some(rows), Some(cols)) => Ok(Self { rows, cols }),
            _ => Err(invalid(format!(
                "terminal size must be within 1–{MAX_ROWS} rows and 1–{MAX_COLS} columns"
            ))),
        }
    }

    pub fn rows(self) -> NonZeroU16 {
        self.rows
    }

    pub fn cols(self) -> NonZeroU16 {
        self.cols
    }

    fn encode(self, out: &mut Vec<u8>) {
        out.extend(self.rows.get().to_be_bytes());
        out.extend(self.cols.get().to_be_bytes());
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum ErrorCode {
    Invalid = 1,
    Incompatible,
    Missing,
    Exists,
    Attached,
    Capacity,
    System,
}

impl TryFrom<u8> for ErrorCode {
    type Error = io::Error;

    fn try_from(value: u8) -> io::Result<Self> {
        match value {
            1 => Ok(Self::Invalid),
            2 => Ok(Self::Incompatible),
            3 => Ok(Self::Missing),
            4 => Ok(Self::Exists),
            5 => Ok(Self::Attached),
            6 => Ok(Self::Capacity),
            7 => Ok(Self::System),
            _ => Err(invalid("unknown error code")),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SessionInfo {
    pub name: Name,
    pub pid: u32,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SessionDetail {
    pub name: Name,
    pub pid: u32,
    pub windows: u8,
    pub panes: u8,
    pub attachments: u16,
    pub age_secs: u64,
    pub title: String,
    pub cwd: String,
}

impl SessionDetail {
    const MAX_ENCODED_BYTES: usize = 1 + MAX_NAME + 4 + 1 + 1 + 2 + 8 + 1 + MAX_TITLE + 2 + MAX_CWD;

    fn validate(&self) -> io::Result<()> {
        if self.windows == 0
            || usize::from(self.windows) > MAX_WINDOWS_PER_SESSION
            || self.panes < self.windows
            || usize::from(self.panes) > MAX_PANES
        {
            return Err(invalid("invalid window or pane count in session detail"));
        }
        validate_title(&self.title)?;
        validate_cwd(&self.cwd)?;
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ServerStatus {
    pub pid: u32,
    pub uptime_secs: u64,
    pub session_count: u16,
    pub max_sessions: u16,
    pub connection_count: u16,
    pub max_connections: u16,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum SplitAxis {
    Horizontal = 1,
    Vertical = 2,
}

impl TryFrom<u8> for SplitAxis {
    type Error = io::Error;

    fn try_from(value: u8) -> io::Result<Self> {
        match value {
            1 => Ok(Self::Horizontal),
            2 => Ok(Self::Vertical),
            _ => Err(invalid("unknown split axis")),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum LayoutNode {
    Leaf {
        pane_id: u32,
        pid: u32,
        attachments: u16,
    },
    Split {
        axis: SplitAxis,
        share_milli: u16,
        first: Box<LayoutNode>,
        second: Box<LayoutNode>,
    },
}

impl LayoutNode {
    fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        self.encode_depth(out, 0)
    }

    fn encode_depth(&self, out: &mut Vec<u8>, depth: usize) -> io::Result<()> {
        if depth > MAX_PANES_PER_WINDOW {
            return Err(invalid("layout tree exceeds depth limit"));
        }
        match self {
            Self::Leaf {
                pane_id,
                pid,
                attachments,
            } => {
                if *pane_id == 0 {
                    return Err(invalid("pane_id must be non-zero"));
                }
                out.push(0);
                out.extend(pane_id.to_be_bytes());
                out.extend(pid.to_be_bytes());
                out.extend(attachments.to_be_bytes());
            }
            Self::Split {
                axis,
                share_milli,
                first,
                second,
            } => {
                if !(150..=850).contains(share_milli) {
                    return Err(invalid("split share must be within 150..=850 permille"));
                }
                out.push(1);
                out.push(*axis as u8);
                out.extend(share_milli.to_be_bytes());
                first.encode_depth(out, depth + 1)?;
                second.encode_depth(out, depth + 1)?;
            }
        }
        Ok(())
    }

    fn decode(fields: &mut &[u8], depth: usize, leaves: &mut usize) -> io::Result<Self> {
        if depth > MAX_PANES_PER_WINDOW {
            return Err(invalid("layout tree exceeds depth limit"));
        }
        match take::<1>(fields)?[0] {
            0 => {
                *leaves += 1;
                if *leaves > MAX_PANES_PER_WINDOW {
                    return Err(invalid("window exceeds pane limit"));
                }
                let pane_id = u32::from_be_bytes(take(fields)?);
                if pane_id == 0 {
                    return Err(invalid("pane_id must be non-zero"));
                }
                let pid = u32::from_be_bytes(take(fields)?);
                let attachments = u16::from_be_bytes(take(fields)?);
                Ok(Self::Leaf {
                    pane_id,
                    pid,
                    attachments,
                })
            }
            1 => {
                let axis = SplitAxis::try_from(take::<1>(fields)?[0])?;
                let share_milli = u16::from_be_bytes(take(fields)?);
                if !(150..=850).contains(&share_milli) {
                    return Err(invalid("split share must be within 150..=850 permille"));
                }
                let first = Box::new(Self::decode(fields, depth + 1, leaves)?);
                let second = Box::new(Self::decode(fields, depth + 1, leaves)?);
                Ok(Self::Split {
                    axis,
                    share_milli,
                    first,
                    second,
                })
            }
            _ => Err(invalid("unknown layout node tag")),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WindowLayout {
    pub id: u32,
    pub title: String,
    pub active_pane: u32,
    pub root: LayoutNode,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SessionLayout {
    pub session: Name,
    pub active_window: u32,
    pub windows: Vec<WindowLayout>,
}

impl SessionLayout {
    fn validate(&self) -> io::Result<()> {
        if self.windows.is_empty() || self.windows.len() > MAX_WINDOWS_PER_SESSION {
            return Err(invalid("invalid window count in session layout"));
        }
        let mut windows = BTreeSet::new();
        let mut panes = BTreeSet::new();
        for window in &self.windows {
            if window.id == 0 || !windows.insert(window.id) {
                return Err(invalid("invalid or duplicate window ID"));
            }
            let mut ids = BTreeSet::new();
            window.root.collect_panes(&mut ids, 0)?;
            if !ids.contains(&window.active_pane) {
                return Err(invalid("active pane is not in its window"));
            }
            for pane in ids {
                if !panes.insert(pane) || panes.len() > MAX_PANES {
                    return Err(invalid("duplicate pane ID or too many panes in session"));
                }
            }
        }
        if !windows.contains(&self.active_window) {
            return Err(invalid("active window is not in its session"));
        }
        Ok(())
    }
}

impl LayoutNode {
    fn collect_panes(&self, ids: &mut BTreeSet<u32>, depth: usize) -> io::Result<()> {
        if depth > MAX_PANES_PER_WINDOW {
            return Err(invalid("layout tree exceeds depth limit"));
        }
        match self {
            Self::Leaf { pane_id, .. } => {
                if *pane_id == 0 || !ids.insert(*pane_id) || ids.len() > MAX_PANES_PER_WINDOW {
                    return Err(invalid("invalid pane ID or too many panes in window"));
                }
            }
            Self::Split { first, second, .. } => {
                first.collect_panes(ids, depth + 1)?;
                second.collect_panes(ids, depth + 1)?;
            }
        }
        Ok(())
    }
}

fn validate_title(title: &str) -> io::Result<()> {
    if title.len() > MAX_TITLE || title.chars().any(char::is_control) {
        return Err(invalid(
            "window title must be at most 64 UTF-8 bytes without control characters",
        ));
    }
    Ok(())
}

fn validate_cwd(cwd: &str) -> io::Result<()> {
    if cwd.len() > MAX_CWD || cwd.chars().any(char::is_control) {
        return Err(invalid(
            "working directory must be at most 256 UTF-8 bytes without control characters",
        ));
    }
    Ok(())
}

pub fn validate_hyperlink_uri(uri: &str) -> bool {
    if uri.is_empty() || uri.len() > MAX_HYPERLINK_URI || uri.chars().any(char::is_control) {
        return false;
    }
    uri.starts_with("https://")
        || uri.starts_with("http://")
        || uri.starts_with("mailto:")
        || uri.starts_with("file://")
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PaneTarget {
    Session(Name),
    Pane(u32),
}

impl PaneTarget {
    fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        match self {
            Self::Session(name) => {
                out.push(0);
                out.push(name.0.len() as u8);
                out.extend(name.0.as_bytes());
                Ok(())
            }
            Self::Pane(pane_id) => {
                if *pane_id == 0 {
                    return Err(invalid("pane_id must be non-zero"));
                }
                out.push(1);
                out.extend(pane_id.to_be_bytes());
                Ok(())
            }
        }
    }

    fn encoded_len(&self) -> usize {
        match self {
            Self::Session(name) => 2 + name.0.len(),
            Self::Pane(_) => 5,
        }
    }

    fn decode(fields: &mut &[u8]) -> io::Result<Self> {
        match take::<1>(fields)?[0] {
            0 => {
                let len = usize::from(take::<1>(fields)?[0]);
                let name = text(take_slice(fields, len)?)?.parse()?;
                Ok(Self::Session(name))
            }
            1 => {
                let pane_id = u32::from_be_bytes(take(fields)?);
                if pane_id == 0 {
                    return Err(invalid("pane_id must be non-zero"));
                }
                Ok(Self::Pane(pane_id))
            }
            _ => Err(invalid("unknown pane target tag")),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PaneInput {
    Key(String),
    Text(String),
}

impl PaneInput {
    pub fn validate(&self) -> io::Result<()> {
        match self {
            Self::Key(key) if pane_key_bytes(key, false).is_some() => Ok(()),
            Self::Key(_) => Err(invalid("unknown pane key")),
            Self::Text(text)
                if (1..=MAX_PANE_TEXT).contains(&text.len())
                    && !text
                        .chars()
                        .any(|ch| ch.is_control() || matches!(ch, '\u{2028}' | '\u{2029}')) =>
            {
                Ok(())
            }
            Self::Text(_) => Err(invalid(
                "pane text must be 1–4084 UTF-8 bytes on one line without control characters",
            )),
        }
    }
}

pub fn pane_key_bytes(key: &str, application_cursor: bool) -> Option<&'static [u8]> {
    Some(match key {
        "enter" => b"\r",
        "tab" => b"\t",
        "escape" => b"\x1b",
        "backspace" => b"\x7f",
        "delete" => b"\x1b[3~",
        "page-up" => b"\x1b[5~",
        "page-down" => b"\x1b[6~",
        "up" if application_cursor => b"\x1bOA",
        "down" if application_cursor => b"\x1bOB",
        "right" if application_cursor => b"\x1bOC",
        "left" if application_cursor => b"\x1bOD",
        "home" if application_cursor => b"\x1bOH",
        "end" if application_cursor => b"\x1bOF",
        "up" => b"\x1b[A",
        "down" => b"\x1b[B",
        "right" => b"\x1b[C",
        "left" => b"\x1b[D",
        "home" => b"\x1b[H",
        "end" => b"\x1b[F",
        _ => {
            const CTRL: &[u8] = b"\x01\x02\x03\x04\x05\x06\x07\x08\x09\x0a\x0b\x0c\x0d\x0e\x0f\x10\x11\x12\x13\x14\x15\x16\x17\x18\x19\x1a";
            let [letter @ b'a'..=b'z'] = key.strip_prefix("ctrl-")?.as_bytes() else {
                return None;
            };
            let index = usize::from(letter - b'a');
            &CTRL[index..index + 1]
        }
    })
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SearchHit {
    pub line: u32,
    pub col: u16,
    pub len: u16,
    pub preview: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HyperlinkSpan {
    pub row: u16,
    pub start_col: u16,
    pub end_col: u16,
    pub uri: String,
}

fn validate_preview(preview: &str) -> io::Result<()> {
    if preview.len() > MAX_SEARCH_PREVIEW || preview.chars().any(char::is_control) {
        return Err(invalid(
            "search preview must be at most 160 UTF-8 bytes without control characters",
        ));
    }
    Ok(())
}

fn validate_hyperlink(link: &HyperlinkSpan) -> io::Result<()> {
    if link.row >= MAX_ROWS
        || link.start_col >= link.end_col
        || link.end_col > MAX_COLS
        || !validate_hyperlink_uri(&link.uri)
    {
        return Err(invalid("invalid hyperlink span"));
    }
    Ok(())
}

/// Public lifetime identifiers, never credentials.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PaneIdentity {
    pub daemon: [u8; 16],
    pub session: u32,
    pub pane_id: u32,
}

impl PaneIdentity {
    const BYTES: usize = 16 + 4 + 4;

    fn validate(self) -> io::Result<()> {
        if self.daemon == [0; 16] || self.session == 0 || self.pane_id == 0 {
            return Err(invalid("invalid pane identity"));
        }
        Ok(())
    }

    fn encode(self, out: &mut Vec<u8>) -> io::Result<()> {
        self.validate()?;
        out.extend(self.daemon);
        out.extend(self.session.to_be_bytes());
        out.extend(self.pane_id.to_be_bytes());
        Ok(())
    }

    fn decode(fields: &mut &[u8]) -> io::Result<Self> {
        let identity = Self {
            daemon: take(fields)?,
            session: u32::from_be_bytes(take(fields)?),
            pane_id: u32::from_be_bytes(take(fields)?),
        };
        identity.validate()?;
        Ok(identity)
    }
}

#[derive(Debug, Eq, PartialEq)]
pub enum Message {
    Hello {
        min: u16,
        max: u16,
        capabilities: u32,
    },
    Welcome {
        version: u16,
        capabilities: u32,
    },
    New(Name),
    List,
    Attach {
        name: Name,
        size: Size,
    },
    Kill(Name),
    Input(Vec<u8>),
    Resize(Size),
    Detach,
    Ok,
    Error {
        code: ErrorCode,
        detail: String,
    },
    Sessions(Vec<SessionInfo>),
    Snapshot {
        seq: u64,
        size: Size,
        ansi: String,
    },
    Update {
        seq: u64,
        ansi: String,
    },
    Exit(i32),
    History {
        name: Name,
        lines: u16,
    },
    HistoryText(String),
    Status,
    ServerStatus(ServerStatus),
    Shutdown,
    LayoutQuery(Name),
    Layout(SessionLayout),
    SplitPane {
        session: Name,
        pane_id: u32,
        axis: SplitAxis,
    },
    PaneCreated {
        window_id: u32,
        pane_id: u32,
        pid: u32,
    },
    NewWindow {
        session: Name,
        title: String,
    },
    ClosePane {
        session: Name,
        pane_id: u32,
    },
    AttachPane {
        pane_id: u32,
        size: Size,
    },
    SelectPane {
        session: Name,
        window_id: u32,
        pane_id: u32,
    },
    RenameWindow {
        session: Name,
        window_id: u32,
        title: String,
    },
    ResizeSplit {
        session: Name,
        pane_id: u32,
        share_milli: u16,
    },
    ScrollbackQuery {
        target: PaneTarget,
        offset: u32,
        limit: u16,
    },
    ScrollbackSlice {
        total_lines: u32,
        offset: u32,
        rows: Vec<String>,
    },
    SearchQuery {
        target: PaneTarget,
        query: String,
        flags: u8,
        max_matches: u16,
    },
    SearchResults {
        total_scrollback: u32,
        screen_rows: u16,
        truncated: bool,
        hits: Vec<SearchHit>,
    },
    TerminalMeta {
        title: String,
        hyperlinks: Vec<HyperlinkSpan>,
    },
    Capture {
        target: PaneTarget,
        offset: u32,
        limit: u16,
        history: bool,
    },
    SendPaneInput {
        pane_id: u32,
        input: PaneInput,
    },
    ScrollbackPageQuery {
        target: PaneTarget,
        position: ScrollbackPosition,
        before: u16,
        limit: u16,
    },
    ScrollbackPage(ScrollbackPage),
    NewFrom {
        name: Name,
        source: PaneTarget,
    },
    View(PaneTarget),
    ResumeView(PaneIdentity),
    AttachedIdentity(PaneIdentity),
    ResumePane {
        identity: PaneIdentity,
        size: Size,
    },
    ListDetails,
    SessionDetails(Vec<SessionDetail>),
    RenameSession {
        old: Name,
        new: Name,
    },
    NewAuto {
        source: Option<PaneTarget>,
    },
    SessionCreated(Name),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScrollbackPosition {
    BeforeLive(u32),
    Line(u64),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScrollbackPage {
    pub first: u64,
    pub live: u64,
    pub start: u64,
    pub rows: Vec<String>,
    /// One width per row, zero for a hard break. Absent on legacy pages.
    pub wrap_cols: Option<Vec<u16>>,
}

impl ScrollbackPage {
    fn validate(&self) -> io::Result<()> {
        if self.first > self.start
            || self.start > self.live
            || self.live - self.first > u64::from(MAX_SCROLLBACK_LINES)
            || self.rows.len() > usize::from(MAX_SCROLLBACK_SLICE)
            || self
                .start
                .checked_add(self.rows.len() as u64)
                .is_none_or(|end| end > self.live.saturating_add(u64::from(MAX_ROWS)))
        {
            return Err(invalid("invalid scrollback page range"));
        }
        if let Some(widths) = &self.wrap_cols
            && (widths.len() != self.rows.len() || widths.iter().any(|&width| width > MAX_COLS))
        {
            return Err(invalid("invalid scrollback wrap widths"));
        }
        Ok(())
    }
}

impl Message {
    pub fn hello() -> Self {
        Self::Hello {
            min: VERSION,
            max: VERSION,
            capabilities: ANSI_DISPLAY,
        }
    }

    pub fn encode(&self) -> io::Result<Vec<u8>> {
        let (tag, tail) = match self {
            Self::Hello { .. } => (1, 8),
            Self::Welcome { .. } => (2, 6),
            Self::New(name) => (3, name.0.len()),
            Self::NewFrom { name, source } => {
                if matches!(source, PaneTarget::Pane(0)) {
                    return Err(invalid("pane_id must be non-zero"));
                }
                (40, 1 + name.0.len() + source.encoded_len())
            }
            Self::AttachedIdentity(_) => (43, PaneIdentity::BYTES),
            Self::ResumePane { .. } => (44, PaneIdentity::BYTES + 4),
            Self::View(target) => (45, target.encoded_len()),
            Self::ResumeView(_) => (46, PaneIdentity::BYTES),
            Self::ListDetails => (47, 0),
            Self::RenameSession { old, new } => (49, 2 + old.0.len() + new.0.len()),
            Self::NewAuto { source } => {
                if let Some(target) = source {
                    if matches!(target, PaneTarget::Pane(0)) {
                        return Err(invalid("pane_id must be non-zero"));
                    }
                    (50, 1 + target.encoded_len())
                } else {
                    (50, 1)
                }
            }
            Self::SessionCreated(name) => (51, name.0.len()),
            Self::SessionDetails(entries) => {
                if entries.len() > MAX_SESSIONS {
                    return Err(invalid("too many listed sessions"));
                }
                let mut payload = Vec::new();
                payload.push(entries.len() as u8);
                for entry in entries {
                    entry.validate()?;
                    payload.push(entry.name.0.len() as u8);
                    payload.extend(entry.name.0.as_bytes());
                    payload.extend(entry.pid.to_be_bytes());
                    payload.push(entry.windows);
                    payload.push(entry.panes);
                    payload.extend(entry.attachments.to_be_bytes());
                    payload.extend(entry.age_secs.to_be_bytes());
                    payload.push(entry.title.len() as u8);
                    payload.extend(entry.title.as_bytes());
                    payload.extend((entry.cwd.len() as u16).to_be_bytes());
                    payload.extend(entry.cwd.as_bytes());
                }
                return frame_from_payload(48, payload, MAX_RESPONSE);
            }
            Self::List => (4, 0),
            Self::Attach { name, .. } => (5, 4 + name.0.len()),
            Self::Kill(name) => (6, name.0.len()),
            Self::Input(bytes) if (1..=MAX_INPUT).contains(&bytes.len()) => (7, bytes.len()),
            Self::Input(_) => return Err(invalid("invalid input length")),
            Self::Resize(_) => (8, 4),
            Self::Detach => (9, 0),
            Self::Ok => (10, 0),
            Self::Error { detail, .. } => (11, 1 + detail.len()),
            Self::Sessions(sessions) if sessions.len() <= MAX_SESSIONS => (
                12,
                sessions
                    .iter()
                    .map(|session| 5 + session.name.0.len())
                    .sum(),
            ),
            Self::Sessions(_) => return Err(invalid("too many listed sessions")),
            Self::Snapshot { ansi, .. } => (13, 12 + ansi.len()),
            Self::Update { ansi, .. } => (14, 8 + ansi.len()),
            Self::Exit(_) => (15, 4),
            Self::History { name, lines } if (1..=MAX_HISTORY).contains(lines) => {
                (16, 2 + name.0.len())
            }
            Self::History { .. } => return Err(invalid("invalid history line count")),
            Self::HistoryText(text) => (17, text.len()),
            Self::Status => (18, 0),
            Self::ServerStatus(_) => (19, 20),
            Self::Shutdown => (20, 0),
            Self::LayoutQuery(name) => (21, name.0.len()),
            Self::Layout(layout) => {
                layout.validate()?;
                let mut payload = Vec::new();
                payload.push(layout.session.0.len() as u8);
                payload.extend(layout.session.0.as_bytes());
                payload.extend(layout.active_window.to_be_bytes());
                payload.push(layout.windows.len() as u8);
                for window in &layout.windows {
                    if window.id == 0 || window.active_pane == 0 {
                        return Err(invalid("window and pane IDs must be non-zero"));
                    }
                    validate_title(&window.title)?;
                    payload.extend(window.id.to_be_bytes());
                    payload.push(window.title.len() as u8);
                    payload.extend(window.title.as_bytes());
                    payload.extend(window.active_pane.to_be_bytes());
                    window.root.encode(&mut payload)?;
                }
                if payload.len() >= MAX_RESPONSE {
                    return Err(invalid("frame exceeds size limit"));
                }
                let length = u32::try_from(payload.len() + 1)
                    .map_err(|_| invalid("frame exceeds size limit"))?;
                let mut out = Vec::with_capacity(payload.len() + 5);
                out.extend(length.to_be_bytes());
                out.push(22);
                out.extend(payload);
                return Ok(out);
            }
            Self::SplitPane {
                session, pane_id, ..
            } => {
                if *pane_id == 0 {
                    return Err(invalid("pane_id must be non-zero"));
                }
                (23, 5 + session.0.len())
            }
            Self::PaneCreated {
                window_id, pane_id, ..
            } => {
                if *window_id == 0 || *pane_id == 0 {
                    return Err(invalid("window_id and pane_id must be non-zero"));
                }
                (24, 12)
            }
            Self::NewWindow { session, title } => {
                validate_title(title)?;
                (25, 2 + session.0.len() + title.len())
            }
            Self::ClosePane { session, pane_id } => {
                if *pane_id == 0 {
                    return Err(invalid("pane_id must be non-zero"));
                }
                (26, 4 + session.0.len())
            }
            Self::AttachPane { pane_id, .. } => {
                if *pane_id == 0 {
                    return Err(invalid("pane_id must be non-zero"));
                }
                (27, 8)
            }
            Self::SelectPane {
                session,
                window_id,
                pane_id,
            } => {
                if *window_id == 0 || *pane_id == 0 {
                    return Err(invalid("window_id and pane_id must be non-zero"));
                }
                (28, 8 + session.0.len())
            }
            Self::RenameWindow {
                session,
                window_id,
                title,
            } => {
                if *window_id == 0 {
                    return Err(invalid("window_id must be non-zero"));
                }
                validate_title(title)?;
                (29, 6 + session.0.len() + title.len())
            }
            Self::ResizeSplit {
                session,
                pane_id,
                share_milli,
            } => {
                if *pane_id == 0 || !(150..=850).contains(share_milli) {
                    return Err(invalid("invalid pane_id or split share"));
                }
                (30, 6 + session.0.len())
            }
            Self::ScrollbackQuery { target, limit, .. } => {
                if !(1..=MAX_SCROLLBACK_SLICE).contains(limit) {
                    return Err(invalid("invalid scrollback slice limit"));
                }
                if matches!(target, PaneTarget::Pane(0)) {
                    return Err(invalid("pane_id must be non-zero"));
                }
                (31, 6 + target.encoded_len())
            }
            Self::ScrollbackPageQuery {
                target,
                before,
                limit,
                ..
            } => {
                if *before >= *limit
                    || *limit > MAX_SCROLLBACK_SLICE
                    || matches!(target, PaneTarget::Pane(0))
                {
                    return Err(invalid("invalid scrollback page query"));
                }
                (38, 13 + target.encoded_len())
            }
            Self::Capture { target, limit, .. } => {
                if !(1..=MAX_SCROLLBACK_SLICE).contains(limit)
                    || matches!(target, PaneTarget::Pane(0))
                {
                    return Err(invalid("invalid capture target or row limit"));
                }
                (36, 7 + target.encoded_len())
            }
            Self::SendPaneInput { pane_id, input } => {
                if *pane_id == 0 {
                    return Err(invalid("pane_id must be non-zero"));
                }
                input.validate()?;
                let len = match input {
                    PaneInput::Key(value) | PaneInput::Text(value) => value.len(),
                };
                (37, 5 + len)
            }
            Self::ScrollbackSlice {
                total_lines,
                offset,
                rows,
            } => {
                if rows.len() > usize::from(MAX_SCROLLBACK_SLICE) {
                    return Err(invalid("scrollback slice exceeds row limit"));
                }
                let mut payload = Vec::new();
                payload.extend(total_lines.to_be_bytes());
                payload.extend(offset.to_be_bytes());
                encode_scrollback_rows(&mut payload, rows)?;
                return frame_from_payload(32, payload, MAX_RESPONSE);
            }
            Self::ScrollbackPage(page) => {
                page.validate()?;
                let mut payload = Vec::new();
                payload.extend(page.first.to_be_bytes());
                payload.extend(page.live.to_be_bytes());
                payload.extend(page.start.to_be_bytes());
                encode_scrollback_rows(&mut payload, &page.rows)?;
                if let Some(widths) = &page.wrap_cols {
                    for width in widths {
                        payload.extend(width.to_be_bytes());
                    }
                    return frame_from_payload(42, payload, MAX_RESPONSE);
                }
                return frame_from_payload(39, payload, MAX_RESPONSE);
            }
            Self::SearchQuery {
                target,
                query,
                flags,
                max_matches,
            } => {
                if flags & !(SEARCH_CASE_SENSITIVE | SEARCH_REGEX) != 0 {
                    return Err(invalid("unknown search flags"));
                }
                if !(1..=MAX_SEARCH_MATCHES).contains(max_matches) {
                    return Err(invalid("invalid max_matches"));
                }
                if !(1..=MAX_SEARCH_QUERY).contains(&query.len()) {
                    return Err(invalid("invalid search query length"));
                }
                if matches!(target, PaneTarget::Pane(0)) {
                    return Err(invalid("pane_id must be non-zero"));
                }
                (33, 5 + target.encoded_len() + query.len())
            }
            Self::SearchResults {
                total_scrollback,
                screen_rows,
                truncated,
                hits,
            } => {
                if *screen_rows == 0 || *screen_rows > MAX_ROWS {
                    return Err(invalid("invalid screen_rows in search results"));
                }
                if hits.len() > usize::from(MAX_SEARCH_MATCHES) {
                    return Err(invalid("search results exceed match limit"));
                }
                let mut payload = Vec::new();
                payload.extend(total_scrollback.to_be_bytes());
                payload.extend(screen_rows.to_be_bytes());
                payload.push(u8::from(*truncated));
                payload.extend((hits.len() as u16).to_be_bytes());
                for hit in hits {
                    if hit.len == 0 {
                        return Err(invalid("search hit length must be non-zero"));
                    }
                    validate_preview(&hit.preview)?;
                    payload.extend(hit.line.to_be_bytes());
                    payload.extend(hit.col.to_be_bytes());
                    payload.extend(hit.len.to_be_bytes());
                    payload.push(hit.preview.len() as u8);
                    payload.extend(hit.preview.as_bytes());
                    if payload.len() >= MAX_RESPONSE {
                        return Err(invalid("frame exceeds size limit"));
                    }
                }
                return frame_from_payload(34, payload, MAX_RESPONSE);
            }
            Self::TerminalMeta { title, hyperlinks } => {
                validate_title(title)?;
                if hyperlinks.len() > MAX_HYPERLINKS {
                    return Err(invalid("too many hyperlinks in terminal metadata"));
                }
                let mut payload = Vec::new();
                payload.push(title.len() as u8);
                payload.extend(title.as_bytes());
                payload.push(hyperlinks.len() as u8);
                for link in hyperlinks {
                    validate_hyperlink(link)?;
                    payload.extend(link.row.to_be_bytes());
                    payload.extend(link.start_col.to_be_bytes());
                    payload.extend(link.end_col.to_be_bytes());
                    payload.extend((link.uri.len() as u16).to_be_bytes());
                    payload.extend(link.uri.as_bytes());
                    if payload.len() >= MAX_RESPONSE {
                        return Err(invalid("frame exceeds size limit"));
                    }
                }
                return frame_from_payload(35, payload, MAX_RESPONSE);
            }
        };
        let limit = if matches!(
            tag,
            1 | 3..=9 | 16 | 18 | 20 | 21 | 23 | 25..=31 | 33 | 40 | 44..=47 | 49 | 50
        ) {
            MAX_REQUEST
        } else {
            MAX_RESPONSE
        };
        if tail >= limit {
            return Err(invalid("frame exceeds size limit"));
        }
        let length = u32::try_from(tail + 1).map_err(|_| invalid("frame exceeds size limit"))?;
        let mut out = Vec::with_capacity(tail + 5);
        out.extend(length.to_be_bytes());
        out.push(tag);
        match self {
            Self::Hello {
                min,
                max,
                capabilities,
            } => {
                out.extend(min.to_be_bytes());
                out.extend(max.to_be_bytes());
                out.extend(capabilities.to_be_bytes());
            }
            Self::Welcome {
                version,
                capabilities,
            } => {
                out.extend(version.to_be_bytes());
                out.extend(capabilities.to_be_bytes());
            }
            Self::New(name)
            | Self::Kill(name)
            | Self::LayoutQuery(name)
            | Self::SessionCreated(name) => out.extend(name.0.as_bytes()),
            Self::RenameSession { old, new } => {
                out.push(old.0.len() as u8);
                out.extend(old.0.as_bytes());
                out.push(new.0.len() as u8);
                out.extend(new.0.as_bytes());
            }
            Self::NewAuto { source } => match source {
                Some(target) => {
                    out.push(1);
                    target.encode(&mut out)?;
                }
                None => out.push(0),
            },
            Self::NewFrom { name, source } => {
                out.push(name.0.len() as u8);
                out.extend(name.0.as_bytes());
                source.encode(&mut out)?;
            }
            Self::View(target) => target.encode(&mut out)?,
            Self::AttachedIdentity(identity) | Self::ResumeView(identity) => {
                identity.encode(&mut out)?
            }
            Self::ResumePane { identity, size } => {
                identity.encode(&mut out)?;
                size.encode(&mut out);
            }
            Self::List
            | Self::ListDetails
            | Self::Detach
            | Self::Ok
            | Self::Status
            | Self::Shutdown => {}
            Self::Attach { name, size } => {
                size.encode(&mut out);
                out.extend(name.0.as_bytes());
            }
            Self::Input(bytes) => out.extend(bytes),
            Self::Resize(size) => size.encode(&mut out),
            Self::Error { code, detail } => {
                out.push(*code as u8);
                out.extend(detail.as_bytes());
            }
            Self::Sessions(sessions) => {
                for session in sessions {
                    out.push(session.name.0.len() as u8);
                    out.extend(session.name.0.as_bytes());
                    out.extend(session.pid.to_be_bytes());
                }
            }
            Self::Snapshot { seq, size, ansi } => {
                out.extend(seq.to_be_bytes());
                size.encode(&mut out);
                out.extend(ansi.as_bytes());
            }
            Self::Update { seq, ansi } => {
                out.extend(seq.to_be_bytes());
                out.extend(ansi.as_bytes());
            }
            Self::Exit(status) => out.extend(status.to_be_bytes()),
            Self::History { name, lines } => {
                out.extend(lines.to_be_bytes());
                out.extend(name.0.as_bytes());
            }
            Self::HistoryText(text) => out.extend(text.as_bytes()),
            Self::ServerStatus(status) => {
                out.extend(status.pid.to_be_bytes());
                out.extend(status.uptime_secs.to_be_bytes());
                out.extend(status.session_count.to_be_bytes());
                out.extend(status.max_sessions.to_be_bytes());
                out.extend(status.connection_count.to_be_bytes());
                out.extend(status.max_connections.to_be_bytes());
            }
            Self::Layout(_) => unreachable!("Layout returns early"),
            Self::SplitPane {
                session,
                pane_id,
                axis,
            } => {
                out.extend(pane_id.to_be_bytes());
                out.push(*axis as u8);
                out.extend(session.0.as_bytes());
            }
            Self::PaneCreated {
                window_id,
                pane_id,
                pid,
            } => {
                out.extend(window_id.to_be_bytes());
                out.extend(pane_id.to_be_bytes());
                out.extend(pid.to_be_bytes());
            }
            Self::NewWindow { session, title } => {
                out.push(session.0.len() as u8);
                out.extend(session.0.as_bytes());
                out.push(title.len() as u8);
                out.extend(title.as_bytes());
            }
            Self::ClosePane { session, pane_id } => {
                out.extend(pane_id.to_be_bytes());
                out.extend(session.0.as_bytes());
            }
            Self::AttachPane { pane_id, size } => {
                out.extend(pane_id.to_be_bytes());
                size.encode(&mut out);
            }
            Self::SelectPane {
                session,
                window_id,
                pane_id,
            } => {
                out.extend(window_id.to_be_bytes());
                out.extend(pane_id.to_be_bytes());
                out.extend(session.0.as_bytes());
            }
            Self::RenameWindow {
                session,
                window_id,
                title,
            } => {
                out.extend(window_id.to_be_bytes());
                out.push(session.0.len() as u8);
                out.extend(session.0.as_bytes());
                out.push(title.len() as u8);
                out.extend(title.as_bytes());
            }
            Self::ResizeSplit {
                session,
                pane_id,
                share_milli,
            } => {
                out.extend(pane_id.to_be_bytes());
                out.extend(share_milli.to_be_bytes());
                out.extend(session.0.as_bytes());
            }
            Self::ScrollbackQuery {
                target,
                offset,
                limit,
            } => {
                out.extend(offset.to_be_bytes());
                out.extend(limit.to_be_bytes());
                target.encode(&mut out)?;
            }
            Self::ScrollbackPageQuery {
                target,
                position,
                before,
                limit,
            } => {
                let (kind, position) = match *position {
                    ScrollbackPosition::BeforeLive(offset) => (0, u64::from(offset)),
                    ScrollbackPosition::Line(line) => (1, line),
                };
                out.push(kind);
                out.extend(position.to_be_bytes());
                out.extend(before.to_be_bytes());
                out.extend(limit.to_be_bytes());
                target.encode(&mut out)?;
            }
            Self::Capture {
                target,
                offset,
                limit,
                history,
            } => {
                out.push(u8::from(*history));
                out.extend(offset.to_be_bytes());
                out.extend(limit.to_be_bytes());
                target.encode(&mut out)?;
            }
            Self::SendPaneInput { pane_id, input } => {
                out.extend(pane_id.to_be_bytes());
                let (kind, value) = match input {
                    PaneInput::Key(value) => (0, value),
                    PaneInput::Text(value) => (1, value),
                };
                out.push(kind);
                out.extend(value.as_bytes());
            }
            Self::SearchQuery {
                target,
                query,
                flags,
                max_matches,
            } => {
                out.push(*flags);
                out.extend(max_matches.to_be_bytes());
                target.encode(&mut out)?;
                out.extend((query.len() as u16).to_be_bytes());
                out.extend(query.as_bytes());
            }
            Self::ScrollbackSlice { .. }
            | Self::ScrollbackPage(_)
            | Self::SearchResults { .. }
            | Self::TerminalMeta { .. }
            | Self::SessionDetails(_) => unreachable!("early-returned frame"),
        }
        Ok(out)
    }

    pub fn decode(body: &[u8], incoming: Incoming) -> io::Result<Self> {
        Self::decode_with_capabilities(body, incoming, 0)
    }

    /// Decode a payload using only the optional extensions negotiated by both peers.
    pub fn decode_with_capabilities(
        body: &[u8],
        incoming: Incoming,
        capabilities: u32,
    ) -> io::Result<Self> {
        let (tag, mut fields) = body.split_first().ok_or_else(|| invalid("empty frame"))?;
        if !incoming.valid_size(*tag, body.len()) {
            return Err(invalid("invalid frame size or message direction"));
        }

        let message = match tag {
            1 => Self::Hello {
                min: u16::from_be_bytes(take(&mut fields)?),
                max: u16::from_be_bytes(take(&mut fields)?),
                capabilities: u32::from_be_bytes(take(&mut fields)?),
            },
            2 => Self::Welcome {
                version: u16::from_be_bytes(take(&mut fields)?),
                capabilities: u32::from_be_bytes(take(&mut fields)?),
            },
            3 => Self::New(text(std::mem::take(&mut fields))?.parse()?),
            4 => Self::List,
            5 => Self::Attach {
                size: size(&mut fields)?,
                name: text(std::mem::take(&mut fields))?.parse()?,
            },
            6 => Self::Kill(text(std::mem::take(&mut fields))?.parse()?),
            7 if (1..=MAX_INPUT).contains(&fields.len()) => {
                Self::Input(std::mem::take(&mut fields).to_vec())
            }
            8 => Self::Resize(size(&mut fields)?),
            9 => Self::Detach,
            10 => Self::Ok,
            11 => Self::Error {
                code: take::<1>(&mut fields)?[0].try_into()?,
                detail: text(std::mem::take(&mut fields))?.to_owned(),
            },
            12 => {
                let mut sessions = Vec::new();
                while !fields.is_empty() {
                    if sessions.len() == MAX_SESSIONS {
                        return Err(invalid("too many listed sessions"));
                    }
                    let length = usize::from(take::<1>(&mut fields)?[0]);
                    let (name, rest) = fields
                        .split_at_checked(length)
                        .ok_or_else(|| invalid("truncated name"))?;
                    fields = rest;
                    sessions.push(SessionInfo {
                        name: text(name)?.parse()?,
                        pid: u32::from_be_bytes(take(&mut fields)?),
                    });
                }
                Self::Sessions(sessions)
            }
            13 => Self::Snapshot {
                seq: u64::from_be_bytes(take(&mut fields)?),
                size: size(&mut fields)?,
                ansi: display_text(std::mem::take(&mut fields), capabilities)?,
            },
            14 => Self::Update {
                seq: u64::from_be_bytes(take(&mut fields)?),
                ansi: display_text(
                    std::mem::take(&mut fields),
                    capabilities & !ALTERNATE_SCREEN,
                )?,
            },
            15 => Self::Exit(i32::from_be_bytes(take(&mut fields)?)),
            16 => {
                let lines = u16::from_be_bytes(take(&mut fields)?);
                if !(1..=MAX_HISTORY).contains(&lines) {
                    return Err(invalid("invalid history line count"));
                }
                Self::History {
                    lines,
                    name: text(std::mem::take(&mut fields))?.parse()?,
                }
            }
            17 => {
                let plain = text(std::mem::take(&mut fields))?;
                if plain
                    .chars()
                    .any(|ch| ch.is_control() && !matches!(ch, '\r' | '\n' | '\t'))
                {
                    return Err(invalid("history text contains terminal controls"));
                }
                Self::HistoryText(plain.to_owned())
            }
            18 => Self::Status,
            19 => Self::ServerStatus(ServerStatus {
                pid: u32::from_be_bytes(take(&mut fields)?),
                uptime_secs: u64::from_be_bytes(take(&mut fields)?),
                session_count: u16::from_be_bytes(take(&mut fields)?),
                max_sessions: u16::from_be_bytes(take(&mut fields)?),
                connection_count: u16::from_be_bytes(take(&mut fields)?),
                max_connections: u16::from_be_bytes(take(&mut fields)?),
            }),
            20 => Self::Shutdown,
            21 => Self::LayoutQuery(text(std::mem::take(&mut fields))?.parse()?),
            22 => {
                let name_len = usize::from(take::<1>(&mut fields)?[0]);
                let name_bytes = take_slice(&mut fields, name_len)?;
                let session: Name = text(name_bytes)?.parse()?;
                let active_window = u32::from_be_bytes(take(&mut fields)?);
                let window_count = usize::from(take::<1>(&mut fields)?[0]);
                if window_count == 0 || window_count > MAX_WINDOWS_PER_SESSION {
                    return Err(invalid("invalid window count in session layout"));
                }
                let mut windows = Vec::with_capacity(window_count);
                for _ in 0..window_count {
                    let id = u32::from_be_bytes(take(&mut fields)?);
                    if id == 0 {
                        return Err(invalid("window_id must be non-zero"));
                    }
                    let title_len = usize::from(take::<1>(&mut fields)?[0]);
                    let title = text(take_slice(&mut fields, title_len)?)?.to_owned();
                    validate_title(&title)?;
                    let active_pane = u32::from_be_bytes(take(&mut fields)?);
                    if active_pane == 0 {
                        return Err(invalid("active_pane must be non-zero"));
                    }
                    let mut leaves = 0usize;
                    let root = LayoutNode::decode(&mut fields, 0, &mut leaves)?;
                    windows.push(WindowLayout {
                        id,
                        title,
                        active_pane,
                        root,
                    });
                }
                let layout = SessionLayout {
                    session,
                    active_window,
                    windows,
                };
                layout.validate()?;
                Self::Layout(layout)
            }
            23 => {
                let pane_id = u32::from_be_bytes(take(&mut fields)?);
                if pane_id == 0 {
                    return Err(invalid("pane_id must be non-zero"));
                }
                let axis = SplitAxis::try_from(take::<1>(&mut fields)?[0])?;
                let session = text(std::mem::take(&mut fields))?.parse()?;
                Self::SplitPane {
                    session,
                    pane_id,
                    axis,
                }
            }
            24 => {
                let window_id = u32::from_be_bytes(take(&mut fields)?);
                let pane_id = u32::from_be_bytes(take(&mut fields)?);
                let pid = u32::from_be_bytes(take(&mut fields)?);
                if window_id == 0 || pane_id == 0 {
                    return Err(invalid("window_id and pane_id must be non-zero"));
                }
                Self::PaneCreated {
                    window_id,
                    pane_id,
                    pid,
                }
            }
            25 => {
                let name_len = usize::from(take::<1>(&mut fields)?[0]);
                let session: Name = text(take_slice(&mut fields, name_len)?)?.parse()?;
                let title_len = usize::from(take::<1>(&mut fields)?[0]);
                let title = text(take_slice(&mut fields, title_len)?)?.to_owned();
                validate_title(&title)?;
                Self::NewWindow { session, title }
            }
            26 => {
                let pane_id = u32::from_be_bytes(take(&mut fields)?);
                if pane_id == 0 {
                    return Err(invalid("pane_id must be non-zero"));
                }
                let session = text(std::mem::take(&mut fields))?.parse()?;
                Self::ClosePane { session, pane_id }
            }
            27 => {
                let pane_id = u32::from_be_bytes(take(&mut fields)?);
                if pane_id == 0 {
                    return Err(invalid("pane_id must be non-zero"));
                }
                Self::AttachPane {
                    pane_id,
                    size: size(&mut fields)?,
                }
            }
            28 => {
                let window_id = u32::from_be_bytes(take(&mut fields)?);
                let pane_id = u32::from_be_bytes(take(&mut fields)?);
                if window_id == 0 || pane_id == 0 {
                    return Err(invalid("window_id and pane_id must be non-zero"));
                }
                let session = text(std::mem::take(&mut fields))?.parse()?;
                Self::SelectPane {
                    session,
                    window_id,
                    pane_id,
                }
            }
            29 => {
                let window_id = u32::from_be_bytes(take(&mut fields)?);
                if window_id == 0 {
                    return Err(invalid("window_id must be non-zero"));
                }
                let name_len = usize::from(take::<1>(&mut fields)?[0]);
                let session: Name = text(take_slice(&mut fields, name_len)?)?.parse()?;
                let title_len = usize::from(take::<1>(&mut fields)?[0]);
                let title = text(take_slice(&mut fields, title_len)?)?.to_owned();
                validate_title(&title)?;
                Self::RenameWindow {
                    session,
                    window_id,
                    title,
                }
            }
            30 => {
                let pane_id = u32::from_be_bytes(take(&mut fields)?);
                let share_milli = u16::from_be_bytes(take(&mut fields)?);
                if pane_id == 0 || !(150..=850).contains(&share_milli) {
                    return Err(invalid("invalid pane_id or split share"));
                }
                let session = text(std::mem::take(&mut fields))?.parse()?;
                Self::ResizeSplit {
                    session,
                    pane_id,
                    share_milli,
                }
            }
            31 => {
                let offset = u32::from_be_bytes(take(&mut fields)?);
                let limit = u16::from_be_bytes(take(&mut fields)?);
                if !(1..=MAX_SCROLLBACK_SLICE).contains(&limit) {
                    return Err(invalid("invalid scrollback slice limit"));
                }
                let target = PaneTarget::decode(&mut fields)?;
                Self::ScrollbackQuery {
                    target,
                    offset,
                    limit,
                }
            }
            32 => {
                let total_lines = u32::from_be_bytes(take(&mut fields)?);
                let offset = u32::from_be_bytes(take(&mut fields)?);
                Self::ScrollbackSlice {
                    total_lines,
                    offset,
                    rows: decode_scrollback_rows(&mut fields, true, capabilities)?,
                }
            }
            33 => {
                let flags = take::<1>(&mut fields)?[0];
                if flags & !(SEARCH_CASE_SENSITIVE | SEARCH_REGEX) != 0 {
                    return Err(invalid("unknown search flags"));
                }
                let max_matches = u16::from_be_bytes(take(&mut fields)?);
                if !(1..=MAX_SEARCH_MATCHES).contains(&max_matches) {
                    return Err(invalid("invalid max_matches"));
                }
                let target = PaneTarget::decode(&mut fields)?;
                let query_len = usize::from(u16::from_be_bytes(take(&mut fields)?));
                if !(1..=MAX_SEARCH_QUERY).contains(&query_len) {
                    return Err(invalid("invalid search query length"));
                }
                let query = text(take_slice(&mut fields, query_len)?)?.to_owned();
                Self::SearchQuery {
                    target,
                    query,
                    flags,
                    max_matches,
                }
            }
            34 => {
                let total_scrollback = u32::from_be_bytes(take(&mut fields)?);
                let screen_rows = u16::from_be_bytes(take(&mut fields)?);
                if screen_rows == 0 || screen_rows > MAX_ROWS {
                    return Err(invalid("invalid screen_rows in search results"));
                }
                let truncated = match take::<1>(&mut fields)?[0] {
                    0 => false,
                    1 => true,
                    _ => return Err(invalid("invalid truncated flag")),
                };
                let hit_count = usize::from(u16::from_be_bytes(take(&mut fields)?));
                if hit_count > usize::from(MAX_SEARCH_MATCHES) {
                    return Err(invalid("search results exceed match limit"));
                }
                let mut hits = Vec::with_capacity(hit_count);
                for _ in 0..hit_count {
                    let line = u32::from_be_bytes(take(&mut fields)?);
                    let col = u16::from_be_bytes(take(&mut fields)?);
                    let len = u16::from_be_bytes(take(&mut fields)?);
                    if len == 0 {
                        return Err(invalid("search hit length must be non-zero"));
                    }
                    let preview_len = usize::from(take::<1>(&mut fields)?[0]);
                    let preview = text(take_slice(&mut fields, preview_len)?)?.to_owned();
                    validate_preview(&preview)?;
                    hits.push(SearchHit {
                        line,
                        col,
                        len,
                        preview,
                    });
                }
                Self::SearchResults {
                    total_scrollback,
                    screen_rows,
                    truncated,
                    hits,
                }
            }
            35 => {
                let title_len = usize::from(take::<1>(&mut fields)?[0]);
                let title = text(take_slice(&mut fields, title_len)?)?.to_owned();
                validate_title(&title)?;
                let link_count = usize::from(take::<1>(&mut fields)?[0]);
                if link_count > MAX_HYPERLINKS {
                    return Err(invalid("too many hyperlinks in terminal metadata"));
                }
                let mut hyperlinks = Vec::with_capacity(link_count);
                for _ in 0..link_count {
                    let row = u16::from_be_bytes(take(&mut fields)?);
                    let start_col = u16::from_be_bytes(take(&mut fields)?);
                    let end_col = u16::from_be_bytes(take(&mut fields)?);
                    let uri_len = usize::from(u16::from_be_bytes(take(&mut fields)?));
                    let uri = text(take_slice(&mut fields, uri_len)?)?.to_owned();
                    let link = HyperlinkSpan {
                        row,
                        start_col,
                        end_col,
                        uri,
                    };
                    validate_hyperlink(&link)?;
                    hyperlinks.push(link);
                }
                Self::TerminalMeta { title, hyperlinks }
            }
            36 => {
                let history = match take::<1>(&mut fields)?[0] {
                    0 => false,
                    1 => true,
                    _ => return Err(invalid("invalid capture history flag")),
                };
                let offset = u32::from_be_bytes(take(&mut fields)?);
                let limit = u16::from_be_bytes(take(&mut fields)?);
                if !(1..=MAX_SCROLLBACK_SLICE).contains(&limit) {
                    return Err(invalid("invalid capture row limit"));
                }
                let target = PaneTarget::decode(&mut fields)?;
                Self::Capture {
                    target,
                    offset,
                    limit,
                    history,
                }
            }
            37 => {
                let pane_id = u32::from_be_bytes(take(&mut fields)?);
                if pane_id == 0 {
                    return Err(invalid("pane_id must be non-zero"));
                }
                let kind = take::<1>(&mut fields)?[0];
                let value = text(std::mem::take(&mut fields))?;
                let input = match kind {
                    0 => PaneInput::Key(value.to_owned()),
                    1 => PaneInput::Text(value.to_owned()),
                    _ => return Err(invalid("invalid pane input kind")),
                };
                input.validate()?;
                Self::SendPaneInput { pane_id, input }
            }
            38 => {
                let kind = take::<1>(&mut fields)?[0];
                let value = u64::from_be_bytes(take(&mut fields)?);
                let position = match kind {
                    0 => ScrollbackPosition::BeforeLive(
                        u32::try_from(value)
                            .map_err(|_| invalid("invalid scrollback page offset"))?,
                    ),
                    1 => ScrollbackPosition::Line(value),
                    _ => return Err(invalid("invalid scrollback page position")),
                };
                let before = u16::from_be_bytes(take(&mut fields)?);
                let limit = u16::from_be_bytes(take(&mut fields)?);
                if before >= limit || limit > MAX_SCROLLBACK_SLICE {
                    return Err(invalid("invalid scrollback page query"));
                }
                let target = PaneTarget::decode(&mut fields)?;
                Self::ScrollbackPageQuery {
                    target,
                    position,
                    before,
                    limit,
                }
            }
            39 | 42 => {
                let mut page = ScrollbackPage {
                    first: u64::from_be_bytes(take(&mut fields)?),
                    live: u64::from_be_bytes(take(&mut fields)?),
                    start: u64::from_be_bytes(take(&mut fields)?),
                    rows: decode_scrollback_rows(&mut fields, false, capabilities)?,
                    wrap_cols: None,
                };
                if *tag == 42 {
                    let mut widths = Vec::with_capacity(page.rows.len());
                    for _ in &page.rows {
                        widths.push(u16::from_be_bytes(take(&mut fields)?));
                    }
                    page.wrap_cols = Some(widths);
                }
                page.validate()?;
                Self::ScrollbackPage(page)
            }
            40 => {
                let len = usize::from(take::<1>(&mut fields)?[0]);
                let name = text(take_slice(&mut fields, len)?)?.parse()?;
                let source = PaneTarget::decode(&mut fields)?;
                Self::NewFrom { name, source }
            }
            45 => Self::View(PaneTarget::decode(&mut fields)?),
            46 => Self::ResumeView(PaneIdentity::decode(&mut fields)?),
            43 => Self::AttachedIdentity(PaneIdentity::decode(&mut fields)?),
            44 => Self::ResumePane {
                identity: PaneIdentity::decode(&mut fields)?,
                size: size(&mut fields)?,
            },
            47 => Self::ListDetails,
            48 => {
                let count = usize::from(take::<1>(&mut fields)?[0]);
                if count > MAX_SESSIONS {
                    return Err(invalid("too many listed sessions"));
                }
                let mut entries = Vec::with_capacity(count);
                for _ in 0..count {
                    let name_len = usize::from(take::<1>(&mut fields)?[0]);
                    let name: Name = text(take_slice(&mut fields, name_len)?)?.parse()?;
                    let pid = u32::from_be_bytes(take(&mut fields)?);
                    let windows = take::<1>(&mut fields)?[0];
                    let panes = take::<1>(&mut fields)?[0];
                    let attachments = u16::from_be_bytes(take(&mut fields)?);
                    let age_secs = u64::from_be_bytes(take(&mut fields)?);
                    let title_len = usize::from(take::<1>(&mut fields)?[0]);
                    let title = text(take_slice(&mut fields, title_len)?)?.to_owned();
                    let cwd_len = usize::from(u16::from_be_bytes(take(&mut fields)?));
                    let cwd = text(take_slice(&mut fields, cwd_len)?)?.to_owned();
                    let detail = SessionDetail {
                        name,
                        pid,
                        windows,
                        panes,
                        attachments,
                        age_secs,
                        title,
                        cwd,
                    };
                    detail.validate()?;
                    entries.push(detail);
                }
                Self::SessionDetails(entries)
            }
            49 => {
                let old_len = usize::from(take::<1>(&mut fields)?[0]);
                let old: Name = text(take_slice(&mut fields, old_len)?)?.parse()?;
                let new_len = usize::from(take::<1>(&mut fields)?[0]);
                let new: Name = text(take_slice(&mut fields, new_len)?)?.parse()?;
                Self::RenameSession { old, new }
            }
            50 => {
                let source = match take::<1>(&mut fields)?[0] {
                    0 => None,
                    1 => Some(PaneTarget::decode(&mut fields)?),
                    _ => return Err(invalid("invalid auto-session source flag")),
                };
                Self::NewAuto { source }
            }
            51 => Self::SessionCreated(text(std::mem::take(&mut fields))?.parse()?),
            _ => return Err(invalid("unknown message tag or invalid payload")),
        };
        if !fields.is_empty() {
            return Err(invalid("trailing bytes in fixed-size message"));
        }
        Ok(message)
    }
}

fn encode_scrollback_rows(payload: &mut Vec<u8>, rows: &[String]) -> io::Result<()> {
    payload.extend((rows.len() as u16).to_be_bytes());
    for row in rows {
        let len = u16::try_from(row.len())
            .map_err(|_| invalid("scrollback row exceeds u16 length limit"))?;
        if payload.len() + SCROLLBACK_ROW_PREFIX_BYTES + usize::from(len) >= MAX_RESPONSE {
            return Err(invalid("frame exceeds size limit"));
        }
        payload.extend(len.to_be_bytes());
        payload.extend(row.as_bytes());
    }
    Ok(())
}

fn decode_scrollback_rows(
    fields: &mut &[u8],
    sgr_only: bool,
    capabilities: u32,
) -> io::Result<Vec<String>> {
    let count = usize::from(u16::from_be_bytes(take(fields)?));
    if count > usize::from(MAX_SCROLLBACK_SLICE) {
        return Err(invalid("scrollback slice exceeds row limit"));
    }
    let mut rows = Vec::with_capacity(count);
    for _ in 0..count {
        let len = usize::from(u16::from_be_bytes(take(fields)?));
        let row = text(take_slice(fields, len)?)?;
        validate_ansi(row, sgr_only, capabilities & EXTENDED_SGR)?;
        rows.push(row.to_owned());
    }
    Ok(rows)
}

fn frame_from_payload(tag: u8, payload: Vec<u8>, limit: usize) -> io::Result<Vec<u8>> {
    if payload.len() >= limit {
        return Err(invalid("frame exceeds size limit"));
    }
    let length =
        u32::try_from(payload.len() + 1).map_err(|_| invalid("frame exceeds size limit"))?;
    let mut out = Vec::with_capacity(payload.len() + 5);
    out.extend(length.to_be_bytes());
    out.push(tag);
    out.extend(payload);
    Ok(out)
}

fn take<const N: usize>(fields: &mut &[u8]) -> io::Result<[u8; N]> {
    let (value, rest) = fields
        .split_first_chunk()
        .ok_or_else(|| invalid("truncated field"))?;
    *fields = rest;
    Ok(*value)
}

fn take_slice<'a>(fields: &mut &'a [u8], len: usize) -> io::Result<&'a [u8]> {
    let (value, rest) = fields
        .split_at_checked(len)
        .ok_or_else(|| invalid("truncated variable field"))?;
    *fields = rest;
    Ok(value)
}

fn size(fields: &mut &[u8]) -> io::Result<Size> {
    Size::new(
        u16::from_be_bytes(take(fields)?),
        u16::from_be_bytes(take(fields)?),
    )
}

fn text(bytes: &[u8]) -> io::Result<&str> {
    std::str::from_utf8(bytes).map_err(|_| invalid("invalid UTF-8"))
}

pub fn invalid(detail: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, detail.into())
}

#[derive(Clone, Copy)]
pub enum Incoming {
    Requests,
    Responses,
}

impl Incoming {
    fn limit(self) -> usize {
        match self {
            Self::Requests => MAX_REQUEST,
            Self::Responses => MAX_RESPONSE,
        }
    }

    fn valid_size(self, tag: u8, size: usize) -> bool {
        let sizes = match (self, tag) {
            (Self::Requests, 1) => 9..=9,
            (Self::Requests, 3 | 6 | 21) => 2..=1 + MAX_NAME,
            (Self::Requests, 4 | 9 | 18 | 20 | 47) | (Self::Responses, 10) => 1..=1,
            (Self::Requests, 5 | 26) => 6..=5 + MAX_NAME,
            (Self::Requests, 7) => 2..=MAX_REQUEST,
            (Self::Requests, 8) | (Self::Responses, 15) => 5..=5,
            (Self::Responses, 2) => 7..=7,
            (Self::Responses, 11) => 2..=MAX_RESPONSE,
            (Self::Responses, 12) => 1..=1 + MAX_SESSIONS * (1 + MAX_NAME + 4),
            (Self::Responses, 13) => 13..=MAX_RESPONSE,
            (Self::Responses, 14) => 9..=MAX_RESPONSE,
            (Self::Requests, 16) => 4..=3 + MAX_NAME,
            (Self::Responses, 17) => 1..=MAX_RESPONSE,
            (Self::Responses, 19) => 21..=21,
            (Self::Responses, 22) => 28..=MAX_RESPONSE,
            (Self::Requests, 23) => 7..=6 + MAX_NAME,
            (Self::Responses, 24) => 13..=13,
            (Self::Requests, 25) => 4..=3 + MAX_NAME + MAX_TITLE,
            (Self::Requests, 27) => 9..=9,
            (Self::Requests, 28) => 10..=9 + MAX_NAME,
            (Self::Requests, 29) => 8..=7 + MAX_NAME + MAX_TITLE,
            (Self::Requests, 30) => 8..=7 + MAX_NAME,
            (Self::Requests, 31) => 10..=9 + MAX_NAME,
            (Self::Responses, 32) => SCROLLBACK_SLICE_HEADER_BYTES..=MAX_RESPONSE,
            (Self::Requests, 33) => 10..=8 + MAX_NAME + MAX_SEARCH_QUERY,
            (Self::Responses, 34) => 10..=MAX_RESPONSE,
            (Self::Responses, 35) => 3..=MAX_RESPONSE,
            (Self::Requests, 36) => 11..=10 + MAX_NAME,
            (Self::Requests, 37) => 7..=6 + MAX_PANE_TEXT,
            (Self::Requests, 38) => 17..=16 + MAX_NAME,
            (Self::Responses, 39 | 42) => SCROLLBACK_PAGE_HEADER_BYTES..=MAX_RESPONSE,
            (Self::Requests, 40) => 6..=4 + 2 * MAX_NAME,
            // Tag 41 (numeric pane ID only) is retired.
            (Self::Requests, 45) => 4..=3 + MAX_NAME,
            (Self::Responses, 43) | (Self::Requests, 46) => return size == 1 + PaneIdentity::BYTES,
            (Self::Requests, 44) => return size == 5 + PaneIdentity::BYTES,
            (Self::Responses, 48) => 2..=2 + MAX_SESSIONS * SessionDetail::MAX_ENCODED_BYTES,
            (Self::Requests, 49) => 5..=3 + 2 * MAX_NAME,
            (Self::Requests, 50) => 2..=4 + MAX_NAME,
            (Self::Responses, 51) => 2..=1 + MAX_NAME,
            _ => return false,
        };
        sizes.contains(&size)
    }
}

/// Read progress is stored across await points, allowing cancellation by select.
pub struct FrameReader<R> {
    inner: R,
    incoming: Incoming,
    capabilities: u32,
    prefix: [u8; 5],
    header_read: usize,
    body: Vec<u8>,
    body_read: usize,
}

impl<R: AsyncRead + Unpin> FrameReader<R> {
    pub fn new(inner: R, incoming: Incoming) -> Self {
        Self {
            inner,
            incoming,
            capabilities: 0,
            prefix: [0; 5],
            header_read: 0,
            body: Vec::new(),
            body_read: 0,
        }
    }

    /// Enable only display extensions both peers agreed to during the handshake.
    pub fn set_capabilities(&mut self, capabilities: u32) {
        self.capabilities = capabilities;
    }

    /// Wait for the first byte without imposing a timeout on idle streams.
    pub async fn start(&mut self) -> io::Result<bool> {
        if self.header_read == 0 {
            self.header_read = self.inner.read(&mut self.prefix).await?;
        }
        Ok(self.header_read != 0)
    }

    /// On error abandon the stream. A later frame may start at an unknown offset.
    pub async fn read(&mut self) -> io::Result<Option<Message>> {
        if !self.start().await? {
            return Ok(None);
        }
        while self.header_read < 4 {
            let count = self
                .inner
                .read(&mut self.prefix[self.header_read..])
                .await?;
            self.header_read += require_bytes(count)?;
        }
        if self.body.is_empty() {
            let [a, b, c, d, _] = self.prefix;
            let length = usize::try_from(u32::from_be_bytes([a, b, c, d]))
                .map_err(|_| invalid("frame exceeds size limit"))?;
            if !(1..=self.incoming.limit()).contains(&length) {
                return Err(invalid("frame exceeds size limit or is empty"));
            }
            if self.header_read == 4 {
                self.header_read += require_bytes(self.inner.read(&mut self.prefix[4..]).await?)?;
            }
            let tag = self.prefix[4];
            if !self.incoming.valid_size(tag, length) {
                return Err(invalid("invalid frame size or message direction"));
            }
            self.body.resize(length, 0);
            self.body[0] = tag;
            self.body_read = 1;
        }
        while self.body_read < self.body.len() {
            let count = self.inner.read(&mut self.body[self.body_read..]).await?;
            self.body_read += require_bytes(count)?;
        }
        let result =
            Message::decode_with_capabilities(&self.body, self.incoming, self.capabilities);
        self.header_read = 0;
        self.body_read = 0;
        self.body.clear();
        result.map(Some)
    }
}

fn require_bytes(count: usize) -> io::Result<usize> {
    if count == 0 {
        return Err(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "incomplete frame",
        ));
    }
    Ok(count)
}

/// On cancellation or error abandon the stream, as a prefix may have been sent.
pub async fn write_frame<W: AsyncWrite + Unpin>(
    writer: &mut W,
    message: &Message,
) -> io::Result<()> {
    writer.write_all(&message.encode()?).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::AsyncWriteExt;

    #[test]
    fn only_negotiated_snapshots_accept_one_leading_buffer_switch() {
        let decode = |message: &Message, capabilities| {
            let frame = message.encode().unwrap();
            Message::decode_with_capabilities(&frame[4..], Incoming::Responses, capabilities)
        };
        let snapshot = |ansi: &str| Message::Snapshot {
            seq: 0,
            size: Size::DEFAULT,
            ansi: ansi.into(),
        };
        let valid = snapshot("\x1b[?1049h\x1b[0mpage");
        assert_eq!(decode(&valid, ALTERNATE_SCREEN).unwrap(), valid);
        assert!(decode(&valid, KEYBOARD_MODES | EXTENDED_SGR).is_err());
        for ansi in [
            "\x1b[?1049h\x1b[?1049h",
            "x\x1b[?1049h",
            "\x1b[?1049l",
            "\x1b[?1049",
            "\x1b[?1049;1h",
            "\x1b[?47h",
            "\x1b[?1047h",
            "\x1b[?1049h\x1b]52;bad\x07",
        ] {
            assert!(decode(&snapshot(ansi), u32::MAX).is_err(), "{ansi:?}");
        }
        for message in [
            Message::Update {
                seq: 1,
                ansi: ALTERNATE_SCREEN_PREFIX.into(),
            },
            Message::ScrollbackSlice {
                total_lines: 1,
                offset: 0,
                rows: vec![ALTERNATE_SCREEN_PREFIX.into()],
            },
            Message::ScrollbackPage(ScrollbackPage {
                first: 0,
                live: 0,
                start: 0,
                rows: vec![ALTERNATE_SCREEN_PREFIX.into()],
                wrap_cols: None,
            }),
            Message::HistoryText(ALTERNATE_SCREEN_PREFIX.into()),
        ] {
            assert!(decode(&message, u32::MAX).is_err());
        }
    }

    #[test]
    fn private_keyboard_settings_and_extended_styles_require_negotiation() {
        let decode = |ansi: &str, capabilities| {
            let frame = Message::Update {
                seq: 1,
                ansi: ansi.into(),
            }
            .encode()
            .unwrap();
            Message::decode_with_capabilities(&frame[4..], Incoming::Responses, capabilities)
        };
        for ansi in ["\x1b[=1u", "\x1b[>4;2m"] {
            assert!(decode(ansi, KEYBOARD_MODES).is_ok());
            assert!(decode(ansi, EXTENDED_SGR).is_err());
            assert!(validate_display_ansi(ansi).is_err());
            let frame = Message::ScrollbackSlice {
                total_lines: 1,
                offset: 0,
                rows: vec![ansi.into()],
            }
            .encode()
            .unwrap();
            assert!(
                Message::decode_with_capabilities(&frame[4..], Incoming::Responses, u32::MAX)
                    .is_err()
            );
        }
        for ansi in ["\x1b[4:3m", "\x1b[58:5:255m", "\x1b[58:2::3:70:0m"] {
            assert!(decode(ansi, EXTENDED_SGR).is_ok());
            assert!(decode(ansi, KEYBOARD_MODES).is_err());
        }
        for ansi in [
            "\x1b[=2u",
            "\x1b[>1u",
            "\x1b[?u",
            "\x1b[>4;3m",
            "\x1b[4:6m",
            "\x1b[58:5:256m",
            "\x1b[58:2::0:1m",
            "\x1b[58:2::1:2:3:4m",
            "\x1b[4:3H",
            "\x1b[4:2m\x1b]52;x\x07",
        ] {
            assert!(decode(ansi, u32::MAX).is_err(), "{ansi:?}");
        }
    }

    #[test]
    fn view_targets_have_no_size_or_trailing_fields() {
        for target in [
            PaneTarget::Pane(7),
            PaneTarget::Session("dev".parse().unwrap()),
        ] {
            let request = Message::View(target);
            let frame = request.encode().unwrap();
            assert_eq!(frame[4], 45);
            assert_eq!(
                Message::decode(&frame[4..], Incoming::Requests).unwrap(),
                request
            );
            assert!(Message::decode(&frame[4..], Incoming::Responses).is_err());
            assert!(Message::decode(&frame[4..frame.len() - 1], Incoming::Requests).is_err());
            assert!(Message::decode(&[&frame[4..], &[0]].concat(), Incoming::Requests).is_err());
        }
        assert!(Message::View(PaneTarget::Pane(0)).encode().is_err());
        assert!(Message::decode(&[45, 1, 0, 0, 0, 0], Incoming::Requests).is_err());
    }

    #[test]
    fn resume_frames_have_fixed_direction_sizes_and_nonzero_identities() {
        let identity = PaneIdentity {
            daemon: [7; 16],
            session: 8,
            pane_id: 9,
        };
        for (message, direction, wrong, length) in [
            (
                Message::ResumeView(identity),
                Incoming::Requests,
                Incoming::Responses,
                25,
            ),
            (
                Message::AttachedIdentity(identity),
                Incoming::Responses,
                Incoming::Requests,
                25,
            ),
            (
                Message::ResumePane {
                    identity,
                    size: Size::DEFAULT,
                },
                Incoming::Requests,
                Incoming::Responses,
                29,
            ),
        ] {
            let frame = message.encode().unwrap();
            let body = &frame[4..];
            assert_eq!(body.len(), length);
            assert_eq!(Message::decode(body, direction).unwrap(), message);
            assert!(Message::decode(body, wrong).is_err());
            assert!(Message::decode(&body[..length - 1], direction).is_err());
            assert!(Message::decode(&[body, &[0]].concat(), direction).is_err());
            for range in [1..17, 17..21, 21..25] {
                let mut invalid = body.to_vec();
                invalid[range].fill(0);
                assert!(Message::decode(&invalid, direction).is_err());
            }
        }
        let zero = PaneIdentity {
            session: 0,
            ..identity
        };
        assert!(Message::AttachedIdentity(zero).encode().is_err());
        assert!(
            Message::ResumePane {
                identity: zero,
                size: Size::DEFAULT
            }
            .encode()
            .is_err()
        );
    }

    #[test]
    fn wire_vectors_and_round_trips() {
        let name: Name = "dev".parse().unwrap();
        let size = Size::new(31, 94).unwrap();
        let requests = [
            Message::hello(),
            Message::New(name.clone()),
            Message::List,
            Message::Attach {
                name: name.clone(),
                size,
            },
            Message::Kill(name.clone()),
            Message::Input(vec![0, 0xff, 1]),
            Message::Resize(size),
            Message::Detach,
            Message::History {
                name: name.clone(),
                lines: 12,
            },
            Message::Status,
            Message::Shutdown,
            Message::LayoutQuery(name.clone()),
            Message::SplitPane {
                session: name.clone(),
                pane_id: 2,
                axis: SplitAxis::Horizontal,
            },
            Message::NewWindow {
                session: name.clone(),
                title: "logs".into(),
            },
            Message::ClosePane {
                session: name.clone(),
                pane_id: 2,
            },
            Message::AttachPane { pane_id: 2, size },
            Message::SelectPane {
                session: name.clone(),
                window_id: 1,
                pane_id: 2,
            },
            Message::RenameWindow {
                session: name.clone(),
                window_id: 1,
                title: "editor".into(),
            },
            Message::ResizeSplit {
                session: name.clone(),
                pane_id: 2,
                share_milli: 600,
            },
            Message::ScrollbackQuery {
                target: PaneTarget::Session(name.clone()),
                offset: 120,
                limit: 64,
            },
            Message::ScrollbackQuery {
                target: PaneTarget::Pane(3),
                offset: 0,
                limit: 32,
            },
            Message::SearchQuery {
                target: PaneTarget::Session(name.clone()),
                query: "error.*timeout".into(),
                flags: SEARCH_CASE_SENSITIVE | SEARCH_REGEX,
                max_matches: 200,
            },
            Message::Capture {
                target: PaneTarget::Session(name.clone()),
                offset: 40,
                limit: 10,
                history: true,
            },
            Message::Capture {
                target: PaneTarget::Pane(3),
                offset: 0,
                limit: MAX_SCROLLBACK_SLICE,
                history: false,
            },
            Message::SendPaneInput {
                pane_id: 3,
                input: PaneInput::Key("ctrl-c".into()),
            },
            Message::SendPaneInput {
                pane_id: 3,
                input: PaneInput::Text("é".repeat(MAX_PANE_TEXT / 2)),
            },
            Message::ScrollbackPageQuery {
                target: PaneTarget::Pane(3),
                position: ScrollbackPosition::Line(u64::from(u32::MAX) + 10),
                before: 12,
                limit: 32,
            },
            Message::NewFrom {
                name: name.clone(),
                source: PaneTarget::Pane(3),
            },
            Message::NewFrom {
                name: "x".repeat(MAX_NAME).parse().unwrap(),
                source: PaneTarget::Session("y".repeat(MAX_NAME).parse().unwrap()),
            },
        ];
        let responses = [
            Message::Welcome {
                version: 1,
                capabilities: ANSI_DISPLAY
                    | HISTORY
                    | SERVER_CONTROL
                    | MULTI_ATTACH
                    | MULTIPLEX
                    | SCROLLBACK
                    | TERMINAL_META
                    | AGENT_IO
                    | SCROLLBACK_PAGE,
            },
            Message::Ok,
            Message::Error {
                code: ErrorCode::Missing,
                detail: "gone".into(),
            },
            Message::Sessions(vec![SessionInfo {
                name: name.clone(),
                pid: 321,
            }]),
            Message::Snapshot {
                seq: 0,
                size,
                ansi: "界".into(),
            },
            Message::Update {
                seq: 1,
                ansi: "\x1b[2J".into(),
            },
            Message::Exit(137),
            Message::HistoryText("line1\nline2\n".into()),
            Message::ServerStatus(ServerStatus {
                pid: 4242,
                uptime_secs: 987_654,
                session_count: 3,
                max_sessions: 16,
                connection_count: 2,
                max_connections: 32,
            }),
            Message::PaneCreated {
                window_id: 1,
                pane_id: 2,
                pid: 999,
            },
            Message::Layout(SessionLayout {
                session: name,
                active_window: 1,
                windows: vec![WindowLayout {
                    id: 1,
                    title: "main".into(),
                    active_pane: 2,
                    root: LayoutNode::Split {
                        axis: SplitAxis::Horizontal,
                        share_milli: 500,
                        first: Box::new(LayoutNode::Leaf {
                            pane_id: 1,
                            pid: 321,
                            attachments: 2,
                        }),
                        second: Box::new(LayoutNode::Leaf {
                            pane_id: 2,
                            pid: 322,
                            attachments: 0,
                        }),
                    },
                }],
            }),
            Message::ScrollbackSlice {
                total_lines: 1024,
                offset: 64,
                rows: vec!["\x1b[32mok\x1b[0m".into(), "plain line".into()],
            },
            Message::ScrollbackPage(ScrollbackPage {
                first: 20,
                live: 22,
                start: 21,
                wrap_cols: None,
                rows: vec!["history".into(), "\x1b[2Clive".into()],
            }),
            Message::SearchResults {
                total_scrollback: 1024,
                screen_rows: 24,
                truncated: true,
                hits: vec![SearchHit {
                    line: 42,
                    col: 7,
                    len: 5,
                    preview: "found error here".into(),
                }],
            },
            Message::TerminalMeta {
                title: "nvim src/main.rs".into(),
                hyperlinks: vec![HyperlinkSpan {
                    row: 2,
                    start_col: 4,
                    end_col: 18,
                    uri: "https://example.com/docs".into(),
                }],
            },
        ];
        assert_eq!(
            Message::hello().encode().unwrap(),
            [0, 0, 0, 9, 1, 0, 1, 0, 1, 0, 0, 0, 1]
        );
        assert_eq!(
            requests[3].encode().unwrap(),
            b"\0\0\0\x08\x05\0\x1f\0\x5edev"
        );
        for (incoming, messages) in [
            (Incoming::Requests, &requests[..]),
            (Incoming::Responses, &responses[..]),
        ] {
            for message in messages {
                let wire = message.encode().unwrap();
                assert_eq!(&Message::decode(&wire[4..], incoming).unwrap(), message);
            }
        }
        let limit = Message::Input(vec![0; MAX_INPUT]).encode().unwrap();
        assert_eq!(limit.len(), MAX_REQUEST + 4);
        assert!(Message::Input(vec![0; MAX_INPUT + 1]).encode().is_err());
    }

    #[test]
    fn scrollback_slice_encoder_rejects_one_byte_over_the_response_limit() {
        let encode = |extra: usize| {
            let mut rows = vec!["x".repeat(8192 - 2); 512];
            rows[0].truncate(8192 - 2 - 11 + extra);
            Message::ScrollbackSlice {
                total_lines: 512,
                offset: 0,
                rows,
            }
            .encode()
        };
        assert_eq!(encode(0).unwrap().len(), MAX_RESPONSE + 4);
        assert_eq!(encode(1).unwrap_err().kind(), io::ErrorKind::InvalidData);
    }

    #[test]
    fn scrollback_pages_reject_invalid_wire_ranges_and_controls() {
        let query = Message::ScrollbackPageQuery {
            target: PaneTarget::Pane(3),
            position: ScrollbackPosition::BeforeLive(10),
            before: 2,
            limit: 8,
        };
        let wire = query.encode().unwrap();
        assert_eq!(
            Message::decode(&wire[4..], Incoming::Requests).unwrap(),
            query
        );
        let mut bad = wire.clone();
        bad[6] = 1; // Offset must fit in u32.
        assert!(Message::decode(&bad[4..], Incoming::Requests).is_err());
        let mut bad = wire;
        bad[14..16].copy_from_slice(&8u16.to_be_bytes());
        assert!(Message::decode(&bad[4..], Incoming::Requests).is_err());
        let page = Message::ScrollbackPage(ScrollbackPage {
            first: 0,
            live: 1,
            start: 0,
            wrap_cols: None,
            rows: vec!["\x1b]52;abc\x07".into()],
        });
        let mut wire = page.encode().unwrap();
        assert!(Message::decode(&wire[4..], Incoming::Responses).is_err());
        wire[12] = 2; // The retained range cannot start after live output.
        assert!(Message::decode(&wire[4..], Incoming::Responses).is_err());
    }

    #[test]
    fn scrollback_wraps_require_one_valid_width_per_row() {
        let mut page = ScrollbackPage {
            first: 0,
            live: 1,
            start: 0,
            rows: vec!["per".into(), "for".into(), "m".into()],
            wrap_cols: Some(vec![3, 3, 0]),
        };
        let message = Message::ScrollbackPage(page.clone());
        let mut wire = message.encode().unwrap();
        assert_eq!(wire[4], 42);
        assert_eq!(
            Message::decode(&wire[4..], Incoming::Responses).unwrap(),
            message
        );
        let last = wire.len() - 2;
        assert!(Message::decode(&wire[4..last], Incoming::Responses).is_err());
        wire[last..].copy_from_slice(&(MAX_COLS + 1).to_be_bytes());
        assert!(Message::decode(&wire[4..], Incoming::Responses).is_err());
        page.wrap_cols = Some(vec![3, 0]);
        assert!(Message::ScrollbackPage(page).encode().is_err());
    }

    #[test]
    fn new_from_rejects_malformed_sources() {
        for body in [
            &[40, 1, b'n', 1, 0, 0, 0, 0][..],
            &[40, 1, b'n', 0, 2, b's'],
            &[40, 1, b'n', 0, 1, b's', 0],
        ] {
            assert!(Message::decode(body, Incoming::Requests).is_err());
        }
        assert!(Message::decode(&[41, 0, 0, 0, 1], Incoming::Responses).is_err());
    }

    #[test]
    fn pane_input_and_capture_reject_invalid_wire_fields() {
        for body in [
            &[36, 2, 0, 0, 0, 0, 0, 1, 0, 1, b'a'][..],
            &[36, 0, 0, 0, 0, 0, 0, 0, 0, 1, b'a'],
            &[36, 0, 0, 0, 0, 0, 0, 1, 0, 1, b'a', 0],
            &[37, 0, 0, 0, 0, 1, b'a'],
            &[37, 0, 0, 0, 1, 2, b'a'],
            &[37, 0, 0, 0, 1, 0, b'a'],
            &[37, 0, 0, 0, 1, 1, b'\n'],
            &[37, 0, 0, 0, 1, 1, 0xff],
        ] {
            assert!(
                Message::decode(body, Incoming::Requests).is_err(),
                "{body:?}"
            );
        }
        assert!(
            Message::SendPaneInput {
                pane_id: 1,
                input: PaneInput::Text("a".repeat(MAX_PANE_TEXT + 1)),
            }
            .encode()
            .is_err()
        );
        assert_eq!(pane_key_bytes("up", true), Some(&b"\x1bOA"[..]));
        assert_eq!(pane_key_bytes("up", false), Some(&b"\x1b[A"[..]));
        assert_eq!(pane_key_bytes("ctrl-z", false), Some(&b"\x1a"[..]));
    }

    #[tokio::test]
    async fn cancellation_preserves_partial_frame() {
        let (mut output, input) = tokio::io::duplex(64);
        let mut reader = FrameReader::new(input, Incoming::Requests);
        let bytes = Message::hello().encode().unwrap();
        for byte in &bytes[..bytes.len() - 1] {
            output.write_all(&[*byte]).await.unwrap();
            // The read branch must consume the available byte then suspend.
            tokio::select! {
                biased;
                result = reader.read() => panic!("read completed on a partial frame: {result:?}"),
                _ = std::future::ready(()) => {}
            }
        }
        output.write_all(&bytes[bytes.len() - 1..]).await.unwrap();
        assert_eq!(reader.read().await.unwrap(), Some(Message::hello()));
        drop(output);
        assert_eq!(reader.read().await.unwrap(), None);
    }

    #[tokio::test]
    async fn refuses_oversized_and_truncated_frames() {
        let reader = (MAX_REQUEST as u32 + 1).to_be_bytes();
        let mut input = FrameReader::new(reader.as_slice(), Incoming::Requests);
        assert_eq!(
            input.read().await.unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
        let mut input = FrameReader::new(&b"\0\0\0\x04\x03a"[..], Incoming::Requests);
        assert_eq!(
            input.read().await.unwrap_err().kind(),
            io::ErrorKind::UnexpectedEof
        );
        assert!(Message::decode(b"\x04\0", Incoming::Requests).is_err());
        assert!(Message::decode(b"\x03\xff", Incoming::Requests).is_err());
        assert!(Message::decode(b"\x08\0\0\0\x50", Incoming::Requests).is_err());
        assert!(Message::decode(b"\x04", Incoming::Responses).is_err());
    }

    #[tokio::test]
    async fn rejects_invalid_prefix_without_waiting_for_or_allocating_body() {
        for (incoming, prefix) in [
            (Incoming::Requests, [0, 0, 16, 1, 4]),
            (Incoming::Requests, [0, 0, 0, 1, 10]),
            (Incoming::Responses, [0, 64, 0, 0, 15]),
            (Incoming::Responses, [0, 0, 4, 82, 12]),
            (Incoming::Responses, [0, 0, 0, 8, 14]),
            (Incoming::Requests, [0, 0, 0, 2, 18]),
            (Incoming::Requests, [0, 0, 0, 2, 20]),
            (Incoming::Requests, [0, 0, 0, 21, 19]),
            (Incoming::Responses, [0, 0, 0, 20, 19]),
            (Incoming::Responses, [0, 0, 0, 1, 18]),
            (Incoming::Requests, [0, 0, 0, 9, 31]),
            (Incoming::Responses, [0, 0, 0, 10, 32]),
            (Incoming::Requests, [0, 0, 0, 9, 33]),
            (Incoming::Responses, [0, 0, 0, 9, 34]),
            (Incoming::Responses, [0, 0, 0, 2, 35]),
            (Incoming::Requests, [0, 0, 0, 3, 35]),
            (Incoming::Requests, [0, 0, 0, 2, 47]),
            (Incoming::Responses, [0, 0, 0, 1, 47]),
            (Incoming::Requests, [0, 0, 0, 2, 48]),
            (Incoming::Responses, [0, 0, 0, 1, 48]),
            (Incoming::Requests, [0, 0, 0, 4, 49]),
            (Incoming::Responses, [0, 0, 0, 5, 49]),
            (Incoming::Requests, [0, 0, 0, 1, 50]),
            (Incoming::Responses, [0, 0, 0, 2, 50]),
            (Incoming::Requests, [0, 0, 0, 2, 51]),
            (Incoming::Responses, [0, 0, 0, 1, 51]),
        ] {
            let (mut output, input) = tokio::io::duplex(16);
            output.write_all(&prefix).await.unwrap();
            let mut reader = FrameReader::new(input, incoming);
            tokio::select! {
                biased;
                result = reader.read() => {
                    assert_eq!(result.unwrap_err().kind(), io::ErrorKind::InvalidData);
                    assert_eq!(reader.body.capacity(), 0);
                }
                _ = std::future::ready(()) => panic!("reader waited for an invalid body"),
            }
        }
    }

    #[test]
    fn generated_frames_that_decode_encode_canonically() {
        let mut state = 0xa2e034fd_u32;
        let mut next = || {
            state = state.wrapping_mul(1664525).wrapping_add(1013904223);
            (state >> 24) as u8
        };
        for iteration in 0..50_000 {
            let length = usize::from(next()) % 80;
            let mut input = Vec::with_capacity(length + 1);
            input.push(if iteration % 3 == 0 {
                next()
            } else {
                next() % 54
            });
            input.extend((0..length).map(|_| next()));
            for incoming in [Incoming::Requests, Incoming::Responses] {
                if let Ok(message) = Message::decode(&input, incoming) {
                    assert_eq!(&message.encode().unwrap()[4..], input);
                }
            }
        }
    }

    #[test]
    fn session_details_roundtrip_and_validate_bounds() {
        let req = Message::ListDetails.encode().unwrap();
        assert_eq!(
            Message::decode(&req[4..], Incoming::Requests).unwrap(),
            Message::ListDetails
        );
        assert!(Message::decode(&req[4..], Incoming::Responses).is_err());

        let empty = Message::SessionDetails(Vec::new()).encode().unwrap();
        assert_eq!(
            Message::decode(&empty[4..], Incoming::Responses).unwrap(),
            Message::SessionDetails(Vec::new())
        );
        assert!(Message::decode(&empty[4..], Incoming::Requests).is_err());

        let valid = SessionDetail {
            name: "work".parse().unwrap(),
            pid: 4242,
            windows: 2,
            panes: 3,
            attachments: 2,
            age_secs: 6_660,
            title: "nvim — main.rs".into(),
            cwd: "/home/niels/src/rust/teatime".into(),
        };
        let frame = Message::SessionDetails(vec![valid.clone()])
            .encode()
            .unwrap();
        assert_eq!(
            Message::decode(&frame[4..], Incoming::Responses).unwrap(),
            Message::SessionDetails(vec![valid.clone()])
        );

        // Trailing bytes are rejected.
        let mut trailing = frame[4..].to_vec();
        trailing.push(0);
        assert!(Message::decode(&trailing, Incoming::Responses).is_err());

        // Invalid counts, control chars, and oversized fields are rejected.
        for bad in [
            SessionDetail {
                windows: 0,
                ..valid.clone()
            },
            SessionDetail {
                windows: 2,
                panes: 1,
                ..valid.clone()
            },
            SessionDetail {
                panes: (MAX_PANES + 1) as u8,
                ..valid.clone()
            },
            SessionDetail {
                title: "bad\x1btitle".into(),
                ..valid.clone()
            },
            SessionDetail {
                title: "a".repeat(MAX_TITLE + 1),
                ..valid.clone()
            },
            SessionDetail {
                cwd: "/tmp/bad\npath".into(),
                ..valid.clone()
            },
            SessionDetail {
                cwd: "/".repeat(MAX_CWD + 1),
                ..valid.clone()
            },
        ] {
            assert!(Message::SessionDetails(vec![bad]).encode().is_err());
        }

        let too_many = (0..=MAX_SESSIONS)
            .map(|i| SessionDetail {
                name: format!("s{i}").parse().unwrap(),
                ..valid.clone()
            })
            .collect();
        assert!(Message::SessionDetails(too_many).encode().is_err());
    }

    #[test]
    fn rename_and_auto_session_messages_roundtrip_and_reject_bad_payloads() {
        let rename = Message::RenameSession {
            old: "shell-1".parse().unwrap(),
            new: "backend".parse().unwrap(),
        };
        let frame = rename.encode().unwrap();
        assert_eq!(
            Message::decode(&frame[4..], Incoming::Requests).unwrap(),
            rename
        );
        assert!(Message::decode(&frame[4..], Incoming::Responses).is_err());
        let mut trailing = frame[4..].to_vec();
        trailing.push(0);
        assert!(Message::decode(&trailing, Incoming::Requests).is_err());

        for msg in [
            Message::NewAuto { source: None },
            Message::NewAuto {
                source: Some(PaneTarget::Session("shell-1".parse().unwrap())),
            },
            Message::NewAuto {
                source: Some(PaneTarget::Pane(7)),
            },
        ] {
            let encoded = msg.encode().unwrap();
            assert_eq!(
                Message::decode(&encoded[4..], Incoming::Requests).unwrap(),
                msg
            );
            assert!(Message::decode(&encoded[4..], Incoming::Responses).is_err());
        }
        assert!(
            Message::NewAuto {
                source: Some(PaneTarget::Pane(0)),
            }
            .encode()
            .is_err()
        );
        assert!(Message::decode(&[50, 2], Incoming::Requests).is_err());

        let created = Message::SessionCreated("shell-2".parse().unwrap());
        let frame = created.encode().unwrap();
        assert_eq!(
            Message::decode(&frame[4..], Incoming::Responses).unwrap(),
            created
        );
        assert!(Message::decode(&frame[4..], Incoming::Requests).is_err());
    }
}
