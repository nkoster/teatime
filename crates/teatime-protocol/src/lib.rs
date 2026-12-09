#![forbid(unsafe_code)]

//! Teatime v1 message schema and framing for reliable byte streams.

use std::{fmt, io, num::NonZeroU16, str::FromStr};

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

pub const RESET_ANSI_MODES: &str = "\x1b[0m\x1b>\x1b[?1l\x1b[?9l\x1b[?1000l\x1b[?1002l\x1b[?1003l\x1b[?1005l\x1b[?1006l\x1b[?2004l\x1b[0 q\x1b[?25h";
pub const VERSION: u16 = 1;
pub const ANSI_DISPLAY: u32 = 1;
pub const HISTORY: u32 = 2;
pub const SERVER_CONTROL: u32 = 4;
pub const MAX_HISTORY: u16 = 128;
pub const MAX_INPUT: usize = 4096;
pub const MAX_REQUEST: usize = MAX_INPUT + 1;
pub const MAX_RESPONSE: usize = 4 * 1024 * 1024;
pub const MAX_SESSIONS: usize = 16;
const MAX_NAME: usize = 64;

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
        let rows = NonZeroU16::new(rows).filter(|n| n.get() <= 120);
        let cols = NonZeroU16::new(cols).filter(|n| n.get() <= 300);
        match (rows, cols) {
            (Some(rows), Some(cols)) => Ok(Self { rows, cols }),
            _ => Err(invalid(
                "terminal size must be within 1–120 rows and 1–300 columns",
            )),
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

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ServerStatus {
    pub pid: u32,
    pub uptime_secs: u64,
    pub session_count: u16,
    pub max_sessions: u16,
    pub connection_count: u16,
    pub max_connections: u16,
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
        };
        let limit = if matches!(tag, 1 | 3..=9 | 16 | 18 | 20) {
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
            Self::New(name) | Self::Kill(name) => out.extend(name.0.as_bytes()),
            Self::List | Self::Detach | Self::Ok | Self::Status | Self::Shutdown => {}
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
        }
        Ok(out)
    }

    pub fn decode(body: &[u8], incoming: Incoming) -> io::Result<Self> {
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
                ansi: text(std::mem::take(&mut fields))?.to_owned(),
            },
            14 => Self::Update {
                seq: u64::from_be_bytes(take(&mut fields)?),
                ansi: text(std::mem::take(&mut fields))?.to_owned(),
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
            17 => Self::HistoryText(text(std::mem::take(&mut fields))?.to_owned()),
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
            _ => return Err(invalid("unknown message tag or invalid payload")),
        };
        if !fields.is_empty() {
            return Err(invalid("trailing bytes in fixed-size message"));
        }
        Ok(message)
    }
}

fn take<const N: usize>(fields: &mut &[u8]) -> io::Result<[u8; N]> {
    let (value, rest) = fields
        .split_first_chunk()
        .ok_or_else(|| invalid("truncated field"))?;
    *fields = rest;
    Ok(*value)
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
            (Self::Requests, 3 | 6) => 2..=1 + MAX_NAME,
            (Self::Requests, 4 | 9 | 18 | 20) | (Self::Responses, 10) => 1..=1,
            (Self::Requests, 5) => 6..=5 + MAX_NAME,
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
            _ => return false,
        };
        sizes.contains(&size)
    }
}

/// Read progress is stored across await points, allowing cancellation by select.
pub struct FrameReader<R> {
    inner: R,
    incoming: Incoming,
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
            prefix: [0; 5],
            header_read: 0,
            body: Vec::new(),
            body_read: 0,
        }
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
        let result = Message::decode(&self.body, self.incoming);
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
        ];
        let responses = [
            Message::Welcome {
                version: 1,
                capabilities: ANSI_DISPLAY | HISTORY | SERVER_CONTROL,
            },
            Message::Ok,
            Message::Error {
                code: ErrorCode::Missing,
                detail: "gone".into(),
            },
            Message::Sessions(vec![SessionInfo { name, pid: 321 }]),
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
                next() % 22
            });
            input.extend((0..length).map(|_| next()));
            for incoming in [Incoming::Requests, Incoming::Responses] {
                if let Ok(message) = Message::decode(&input, incoming) {
                    assert_eq!(&message.encode().unwrap()[4..], input);
                }
            }
        }
    }
}
