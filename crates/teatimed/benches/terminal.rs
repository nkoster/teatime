use std::{hint::black_box, time::Instant};

use teatime_protocol::Size;
use teatimed::terminal::Terminal;

fn main() {
    let chunk = b"\x1b[32mTeatime terminal benchmark\x1b[0m\r\n".repeat(128);
    let iterations = 1_000;
    for attached in [false, true] {
        let mut terminal = Terminal::new(Size::DEFAULT);
        let start = Instant::now();
        for _ in 0..iterations {
            black_box(terminal.advance(black_box(&chunk), attached));
        }
        let seconds = start.elapsed().as_secs_f64();
        let mib = (chunk.len() * iterations) as f64 / (1024.0 * 1024.0);
        println!(
            "attached={attached}: {mib:.2} MiB in {seconds:.3}s ({:.2} MiB/s)",
            mib / seconds
        );
    }
}
