#![no_main]

use libfuzzer_sys::fuzz_target;
use teatime_protocol::{ALTERNATE_SCREEN, EXTENDED_SGR, Incoming, KEYBOARD_MODES, Message, Size};
use teatimed::terminal::Terminal;

fuzz_target!(|input: &[u8]| {
    const LINES: usize = 96;
    const BYTES: usize = 32 * 1024;
    const CAPABILITIES: u32 = EXTENDED_SGR | KEYBOARD_MODES | ALTERNATE_SCREEN;
    let mut size = Size::DEFAULT;
    let mut terminal = Terminal::with_scrollback_limits(size, LINES, BYTES);
    for chunk in input.chunks(256).take(128) {
        if let [rows, cols, 0, ..] = chunk {
            size = Size::new(u16::from(*rows % 48 + 1), u16::from(*cols % 120 + 1)).unwrap();
            terminal.resize(size);
        }
        if let Some((full, ansi)) = terminal.advance(chunk, true) {
            let message = if full {
                Message::Snapshot { seq: 0, size, ansi }
            } else {
                Message::Update { seq: 0, ansi }
            };
            let frame = message
                .encode()
                .expect("projection fits within the response frame limit");
            Message::decode_with_capabilities(&frame[4..], Incoming::Responses, CAPABILITIES)
                .expect("projection emits only allowed display operations");
        }
        assert!(terminal.scrollback_len() <= LINES);
        assert!(terminal.scrollback_bytes() <= BYTES);
        assert!(terminal.replies().len() <= 4096);
    }
    let snapshot = Message::Snapshot {
        seq: 0,
        size,
        ansi: terminal.snapshot(),
    };
    let frame = snapshot
        .encode()
        .expect("snapshot fits within the response frame limit");
    Message::decode_with_capabilities(&frame[4..], Incoming::Responses, CAPABILITIES)
        .expect("snapshot emits only allowed display operations");
});
