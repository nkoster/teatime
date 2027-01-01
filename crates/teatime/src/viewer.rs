//! A read-only TTY projects the owner's grid into its own viewport. Never
//! forward application mouse/keyboard modes to the viewer's terminal.
use std::{fmt::Write, io};

use teatime_protocol::{
    MAX_COLS, MAX_INPUT, Message, PaneTarget, ScrollbackPage, ScrollbackPosition, Size, invalid,
};
use tokio::{
    signal::unix::Signal,
    time::{Instant, timeout_at},
};

use crate::{Client, DETACH_KEY, Reconnect, Snapshot, Tty, require_response, write_display};

struct View {
    live: vt100::Parser,
    viewport: Size,
    top: Option<u16>,
    left: u16,
    history: Option<(u64, vt100::Parser)>,
    previous: Vec<String>,
    cursor: Option<(u16, u16)>,
    escape: Vec<u8>,
}

fn projection(size: Size, ansi: &str) -> vt100::Parser {
    let mut parser = vt100::Parser::new(size.rows(), size.cols(), 0);
    parser.process(ansi.as_bytes());
    parser
}

impl View {
    fn new(snapshot: &Snapshot, viewport: Size) -> Self {
        Self {
            live: projection(snapshot.size, &snapshot.ansi),
            viewport,
            top: None,
            left: 0,
            history: None,
            previous: Vec::new(),
            cursor: None,
            escape: Vec::new(),
        }
    }

    fn live_top(&self) -> u16 {
        let height = self.viewport.rows().get();
        let screen = self.live.screen();
        self.top
            .unwrap_or_else(|| (screen.cursor_position().0 + 1).saturating_sub(height))
            .min(screen.size().0.get().saturating_sub(height))
    }

    fn draw(&mut self) -> String {
        let (screen, top) = match &self.history {
            Some((_, page)) => (page.screen(), 0),
            None => (self.live.screen(), self.live_top()),
        };
        let cols = screen.size().1.get();
        let width = self.viewport.cols().get();
        self.left = self.left.min(cols.saturating_sub(width));
        // Position each physical row explicitly. Asking for an extra column
        // on a full row suppresses the formatter's cross-row wrap handling.
        let span = if width >= cols { cols + 1 } else { width };
        let mut rows = screen
            .rows_formatted(self.left, span)
            .skip(usize::from(top));
        let height = usize::from(self.viewport.rows().get());
        let mut output = String::new();
        if self.previous.is_empty() {
            output.push_str("\x1b[0m\x1b[?25l\x1b[2J");
        }
        for i in 0..height {
            let row = rows.next().unwrap_or_default();
            if self.previous.get(i) != Some(&row) {
                let _ = write!(output, "\x1b[{};1H\x1b[0m\x1b[2K{row}", i + 1);
                if let Some(old) = self.previous.get_mut(i) {
                    *old = row;
                } else {
                    self.previous.push(row);
                }
            }
        }
        let (row, col) = screen.cursor_position();
        let cursor = if self.history.is_none()
            && !screen.hide_cursor()
            && (top..top + self.viewport.rows().get()).contains(&row)
            && (self.left..self.left + width).contains(&col)
        {
            Some((row - top + 1, col - self.left + 1))
        } else {
            None
        };
        if !output.is_empty() || cursor != self.cursor {
            match cursor {
                Some((row, col)) => {
                    let _ = write!(output, "\x1b[0m\x1b[{row};{col}H\x1b[?25h");
                }
                None => output.push_str("\x1b[0m\x1b[?25l"),
            }
            self.cursor = cursor;
        }
        output
    }

    fn page(&mut self, page: ScrollbackPage) -> io::Result<()> {
        self.top = None;
        self.history = None;
        if page.start == page.live {
            self.top = Some(0);
            return Ok(());
        }
        if page.rows.is_empty() || page.rows.len() > usize::from(teatime_protocol::MAX_ROWS) {
            return Err(invalid("invalid viewer history page length"));
        }
        let size = Size::new(page.rows.len() as u16, MAX_COLS)?;
        let mut parser = projection(size, "");
        for (i, row) in page.rows.iter().enumerate() {
            parser.process(format!("\x1b[{};1H\x1b[0m", i + 1).as_bytes());
            parser.process(row.as_bytes());
        }
        self.history = Some((page.start, parser));
        Ok(())
    }

    fn scroll(&mut self, up: bool, step: u16) -> Option<ScrollbackPosition> {
        if let Some((line, _)) = &self.history {
            return Some(ScrollbackPosition::Line(if up {
                line.saturating_sub(u64::from(step))
            } else {
                line.saturating_add(u64::from(step))
            }));
        }
        let top = self.live_top();
        if up && top < step {
            return Some(ScrollbackPosition::BeforeLive(u32::from(step - top)));
        }
        let bottom = self
            .live
            .screen()
            .size()
            .0
            .get()
            .saturating_sub(self.viewport.rows().get());
        self.top = if up {
            Some(top - step)
        } else {
            let next = top.saturating_add(step);
            (next < bottom).then_some(next)
        };
        None
    }

    // Escape sequences may span reads. Ignore all other keystrokes, including
    // pasted text. The caller handles Ctrl-] separately.
    fn key(&mut self, byte: u8) -> Option<ScrollbackPosition> {
        if byte == 27 {
            self.escape.clear();
        } else if self.escape.is_empty() {
            return None;
        }
        self.escape.push(byte);
        let height = self.viewport.rows().get();
        let half = (self.viewport.cols().get() / 2).max(1);
        let query = match self.escape.as_slice() {
            b"\x1b" | b"\x1b[" | b"\x1bO" | b"\x1b[5" | b"\x1b[6" | b"\x1b[1" | b"\x1b[4" => {
                return None;
            }
            b"\x1b[5~" => self.scroll(true, height),
            b"\x1b[6~" => self.scroll(false, height),
            b"\x1b[A" | b"\x1bOA" => self.scroll(true, 1),
            b"\x1b[B" | b"\x1bOB" => self.scroll(false, 1),
            b"\x1b[D" | b"\x1bOD" => {
                self.left = self.left.saturating_sub(half);
                None
            }
            b"\x1b[C" | b"\x1bOC" => {
                self.left = self.left.saturating_add(half);
                None
            }
            b"\x1b[H" | b"\x1bOH" | b"\x1b[1~" => Some(ScrollbackPosition::Line(0)),
            b"\x1b[F" | b"\x1bOF" | b"\x1b[4~" => {
                self.history = None;
                self.left = 0;
                self.top = None;
                None
            }
            _ => None,
        };
        self.escape.clear();
        query
    }
}

pub(super) async fn present(
    client: &mut Client,
    tty: &Tty,
    initial: Snapshot,
    resize: &mut Signal,
) -> io::Result<u8> {
    let mut view = View::new(&initial, tty.size()?);
    let mut sequence = 0u64;
    let mut buffer = [0; MAX_INPUT];
    let mut deadline = None;
    let mut page_deadline = None;
    let mut detach = None;
    let wait = client.timeout();
    write_display(tty, &view.draw(), wait).await?;
    loop {
        tokio::select! {
            _ = resize.recv(), if detach.is_none() => {
                view.viewport = tty.size()?;
                view.previous.clear();
            }
            count = tty.file.read(&mut buffer), if detach.is_none() => {
                let count = count?;
                if count == 0 || buffer[..count].contains(&DETACH_KEY) {
                    if let Err(e) = client.send(Message::Detach).await {
                        return if Reconnect::transport_lost(&e) { Ok(0) } else { Err(e) };
                    }
                    detach = Some(Instant::now() + wait);
                    continue;
                }
                for &byte in &buffer[..count] {
                    if page_deadline.is_none() && let Some(position) = view.key(byte) {
                        client.send(Message::ScrollbackPageQuery {
                            target: PaneTarget::Pane(initial.identity.pane_id),
                            position,
                            before: 0,
                            limit: view.viewport.rows().get(),
                        }).await?;
                        page_deadline = Some(Instant::now() + wait);
                    }
                }
            }
            result = async {
                if deadline.is_none() && page_deadline.is_none() && detach.is_none() && !client.reader.start().await? {
                    return require_response(None);
                }
                let end = detach.or(page_deadline).unwrap_or_else(|| *deadline.get_or_insert_with(|| Instant::now()+wait));
                timeout_at(end, client.reader.read()).await?.and_then(require_response)
            } => {
                deadline = None;
                match result {
                    Ok(Message::Ok) if detach.is_some() => return Ok(0),
                    Err(e) if detach.is_some() && Reconnect::transport_lost(&e) => return Ok(0),
                    Err(e) => return Err(e),
                    Ok(Message::Exit(status)) => return Ok(u8::try_from(status).unwrap_or(1)),
                    Ok(Message::ScrollbackPage(page)) if page_deadline.take().is_some() => view.page(page)?,
                    Ok(Message::Snapshot { seq, size, ansi }) if sequence.checked_add(1) == Some(seq) => {
                        sequence = seq;
                        view.live = projection(size, &ansi);
                        if view.history.is_some() { continue; }
                    }
                    Ok(Message::Update { seq, ansi }) if sequence.checked_add(1) == Some(seq) => {
                        sequence = seq;
                        view.live.process(ansi.as_bytes());
                        if view.history.is_some() { continue; }
                    }
                    _ => return Err(invalid("unexpected viewer response")),
                }
            }
        }
        if detach.is_none() {
            let output = view.draw();
            if !output.is_empty() {
                write_display(tty, &output, wait).await?;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use teatime_protocol::PaneIdentity;

    #[test]
    fn projection_pans_in_cells_and_keeps_mouse_and_paste_controls_local() {
        let size = Size::new(3, 10).unwrap();
        let initial = Snapshot {
            size,
            identity: PaneIdentity {
                daemon: [7; 16],
                session: 8,
                pane_id: 9,
            },
            requested: size,
            ansi: "\x1b[?1000h\x1b[?2004h\x1b[32m0123456789\r\nabcdefghij".into(),
        };
        let mut view = View::new(&initial, Size::new(2, 6).unwrap());
        let first = view.draw();
        assert!(first.contains("012345") && first.contains("abcdef"));
        assert!(!first.contains("1000") && !first.contains("2004"));
        assert!(view.draw().is_empty());
        for byte in b"\x1b[C" {
            assert!(view.key(*byte).is_none());
        }
        let next = view.draw();
        assert!(next.contains("345678") && next.contains("defghi"));
        assert_eq!(view.key(27), None);
        assert_eq!(view.key(b'['), None);
        assert_eq!(view.key(b'5'), None);
        assert_eq!(view.key(b'~'), Some(ScrollbackPosition::BeforeLive(2)));
    }
}
