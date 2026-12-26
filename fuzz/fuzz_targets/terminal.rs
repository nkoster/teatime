#![no_main]

use libfuzzer_sys::fuzz_target;
use teatime_protocol::{
    EXTENDED_SGR, KEYBOARD_MODES, MAX_RESPONSE, Size, validate_display_with_capabilities,
};
use teatimed::terminal::Terminal;

fuzz_target!(|input: &[u8]| {
    const LINES: usize = 96;
    const BYTES: usize = 32 * 1024;
    let mut terminal = Terminal::with_scrollback_limits(Size::DEFAULT, LINES, BYTES);
    for chunk in input.chunks(256).take(128) {
        if let [rows, cols, 0, ..] = chunk {
            let size = Size::new(u16::from(*rows % 48 + 1), u16::from(*cols % 120 + 1)).unwrap();
            terminal.resize(size);
        }
        if let Some((_, diff)) = terminal.advance(chunk, true) {
            assert!(diff.len() < MAX_RESPONSE);
            validate_display_with_capabilities(&diff, EXTENDED_SGR | KEYBOARD_MODES)
                .expect("projection emits only allowed display operations");
        }
        assert!(terminal.scrollback_len() <= LINES);
        assert!(terminal.scrollback_bytes() <= BYTES);
        assert!(terminal.replies().len() <= 4096);
    }
    let snapshot = terminal.snapshot();
    assert!(snapshot.len() < MAX_RESPONSE);
    validate_display_with_capabilities(&snapshot, EXTENDED_SGR | KEYBOARD_MODES)
        .expect("snapshot emits only allowed display operations");
});
