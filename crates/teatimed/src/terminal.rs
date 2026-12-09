use std::fmt::Write as _;

use teatime_protocol::{MAX_HISTORY, RESET_ANSI_MODES, Size};

const SCROLLBACK: usize = MAX_HISTORY as usize;
const MAX_REPLY_BYTES: usize = 4096;

pub struct Terminal(vt100::Parser<Replies>);

impl Terminal {
    pub fn new(size: Size) -> Self {
        Self(vt100::Parser::new_with_callbacks(
            size.rows(),
            size.cols(),
            SCROLLBACK,
            Replies::default(),
        ))
    }

    pub fn resize(&mut self, size: Size) {
        self.0.set_size(size.rows(), size.cols());
    }

    pub fn snapshot(&self) -> String {
        let formatted = self.0.screen().state_formatted();
        let mut ansi = String::with_capacity(RESET_ANSI_MODES.len() + formatted.len());
        ansi.push_str(RESET_ANSI_MODES);
        ansi.push_str(&formatted);
        ansi
    }

    /// The boolean indicates a full redraw after a buffer switch.
    pub fn advance(&mut self, bytes: &[u8], attached: bool) -> Option<(bool, String)> {
        let previous = attached.then(|| self.0.screen().clone());
        self.0.process(bytes);
        let previous = previous?;
        let current = self.0.screen();
        if previous.alternate_screen() != current.alternate_screen() {
            return Some((true, self.snapshot()));
        }
        let diff = current.state_diff(&previous);
        (!diff.is_empty()).then_some((false, diff))
    }

    pub fn replies(&mut self) -> String {
        std::mem::take(&mut self.0.callbacks_mut().0)
    }

    pub fn history(&mut self, lines: u16) -> String {
        let screen = self.0.screen_mut();
        let (rows, cols) = screen.size();
        let mut remaining = usize::from(lines).min(screen.scrollback_len());
        let mut text = String::new();
        while remaining != 0 {
            screen.set_scrollback(remaining);
            let count = remaining.min(usize::from(rows.get()));
            for line in screen.rows(0, cols.get()).take(count) {
                text.push_str(&line);
                text.push('\n');
            }
            remaining -= count;
        }
        screen.set_scrollback(0);
        text
    }
}

#[derive(Default)]
struct Replies(String);

impl vt100::Callbacks for Replies {
    fn unhandled_csi(
        &mut self,
        screen: &mut vt100::Screen,
        first: Option<u8>,
        second: Option<u8>,
        params: &[&[u16]],
        command: char,
    ) {
        // Each reply below fits within 32 bytes, even at u16-sized dimensions.
        if self.0.len() > MAX_REPLY_BYTES - 32 {
            return;
        }
        match (first, second, params, command) {
            (None, None, [[5]], 'n') => self.0.push_str("\x1b[0n"),
            (None, None, [[6]], 'n') => {
                let (row, col) = screen.cursor_position();
                let _ = write!(
                    self.0,
                    "\x1b[{};{}R",
                    row.saturating_add(1),
                    col.saturating_add(1)
                );
            }
            (None, None, [] | [[0]], 'c') => self.0.push_str("\x1b[?1;2c"),
            (Some(b'>'), None, [] | [[0]], 'c') => self.0.push_str("\x1b[>0;0;0c"),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use teatime_protocol::Message;

    #[test]
    fn projection_restores_unicode_cursor_and_modes_without_forwarding_osc() {
        let size = Size::DEFAULT;
        let mut terminal = Terminal::new(size);
        terminal.advance(
            "\x1b[38;2;1;2;3m界e\u{301}\x1b[?25l\x1b[?2004h".as_bytes(),
            false,
        );
        terminal.advance(b"\x1b]52;c;dG9rZW4=", false);
        terminal.advance(b"\x07\x1b]2;not-on-the-wire\x1b\\", false);
        let ansi = terminal.snapshot();
        assert!(!ansi.contains("dG9rZW4=") && !ansi.contains("not-on-the-wire"));
        let mut projection = vt100::Parser::new(size.rows(), size.cols(), 0);
        projection.process(ansi.as_bytes());
        let screen = projection.screen();
        assert_eq!(screen.contents(), "界e\u{301}");
        assert_eq!(screen.cursor_position(), (0, 3));
        assert!(screen.hide_cursor());
        assert!(screen.bracketed_paste());
        assert_eq!(
            screen.cell(0, 0).unwrap().fgcolor(),
            vt100::Color::Rgb(1, 2, 3)
        );

        let (full, diff) = terminal.advance(b"\x1b[?25hq", true).unwrap();
        assert!(!full);
        projection.process(diff.as_bytes());
        assert_eq!(projection.screen().contents(), "界e\u{301}q");
        assert!(!projection.screen().hide_cursor());
    }

    #[test]
    fn replies_to_device_queries_inside_the_model() {
        let mut terminal = Terminal::new(Size::DEFAULT);
        terminal.advance(b"abc\x1b[5n\x1b[6n\x1b[c\x1b[>c", false);
        assert_eq!(terminal.replies(), "\x1b[0n\x1b[1;4R\x1b[?1;2c\x1b[>0;0;0c");
        assert!(terminal.replies().is_empty());
    }

    #[test]
    fn maximum_busy_screen_fits_one_frame() {
        use std::fmt::Write as _;
        let size = Size::new(120, 300).unwrap();
        let mut terminal = Terminal::new(size);
        let mut input = String::new();
        for row in 0..size.rows().get() {
            for col in 0..size.cols().get() {
                let v = (row + col) % 2 + 253;
                write!(input, "\x1b[38;2;{v};{v};{v};48;2;{v};{v};{v}me\u{301}").unwrap();
            }
        }
        terminal.advance(input.as_bytes(), false);
        assert!(
            Message::Snapshot {
                seq: 0,
                size,
                ansi: terminal.snapshot()
            }
            .encode()
            .is_ok()
        );
    }

    #[test]
    fn terminal_retains_bounded_history_and_recovers_after_long_sequences() {
        let mut terminal = Terminal::new(Size::DEFAULT);
        for i in 0..256 {
            let size = Size::new(1 + i % 120, 1 + i % 300).unwrap();
            terminal.resize(size);
            terminal.advance(b"\x1b[?1049h\x1b[65535;65535H", false);
            terminal.advance("界\u{301}\x1b[65535P\x1b[65535L".as_bytes(), false);
            terminal.advance(b"\x1b[?1049l", false);
            terminal.advance(&b"history\r\n".repeat(256), false);
            terminal.advance(b"\x1b]2;", false);
            for _ in 0..16 {
                terminal.advance(&[b'x'; 8192], false);
            }
            terminal.advance(b"\x07", false);
            assert!(terminal.0.screen().scrollback_len() <= SCROLLBACK);
            assert!(terminal.snapshot().len() < teatime_protocol::MAX_RESPONSE);
        }
        terminal.resize(Size::DEFAULT);
        terminal.advance(b"\x1b[2J\x1b[Hstill-rendering\x1b[5n", false);
        let mut display = vt100::Parser::new(Size::DEFAULT.rows(), Size::DEFAULT.cols(), 0);
        display.process(terminal.snapshot().as_bytes());
        assert_eq!(display.screen().contents(), "still-rendering");
        assert_eq!(terminal.replies(), "\x1b[0n");
    }
}
