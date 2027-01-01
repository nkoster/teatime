use std::{hint::black_box, time::Instant};

use teatime_protocol::{SEARCH_CASE_SENSITIVE, SEARCH_REGEX, Size};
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
            "80x24 scrollback=10000 attached={attached}: {mib:.2} MiB in {seconds:.3}s ({:.2} MiB/s), retained={} lines ({:.2} MiB)",
            mib / seconds,
            terminal.scrollback_len(),
            terminal.scrollback_bytes() as f64 / (1024.0 * 1024.0)
        );
    }

    for (rows, cols) in [(120, 300), (200, 400)] {
        let size = Size::new(rows, cols).unwrap();
        let mut terminal = Terminal::new(size);
        let start = Instant::now();
        for _ in 0..200 {
            black_box(terminal.advance(black_box(&chunk), true));
        }
        let seconds = start.elapsed().as_secs_f64();
        let mib = (chunk.len() * 200) as f64 / (1024.0 * 1024.0);
        println!(
            "{rows}x{cols} attached=true: {mib:.2} MiB in {seconds:.3}s ({:.2} MiB/s)",
            mib / seconds
        );
    }

    // Benchmark server-side search across 10,000 scrollback lines.
    let mut populated = Terminal::new(Size::DEFAULT);
    for i in 0..10_000 {
        let line = if i % 1_000 == 42 {
            format!("\x1b[31mERROR request_id=req-{i:05} timed out\x1b[0m\r\n")
        } else {
            format!("INFO  worker=4 seq={i:05} processed batch ok\r\n")
        };
        populated.advance(line.as_bytes(), false);
    }
    for (label, query, flags) in [
        ("search plain ci", "timed out", 0u8),
        ("search plain cs", "ERROR request_id", SEARCH_CASE_SENSITIVE),
        ("search regex", r"req-0[0-9]{4}", SEARCH_REGEX),
    ] {
        bench_search(&populated, label, query, flags);
    }

    let mut mixed = Terminal::new(Size::DEFAULT);
    for i in 0..10_000 {
        let status = if i % 1_000 == 42 { "timed out" } else { "ok" };
        let line = format!("INFO 界 café cafe\u{301} ΟΣ seq={i:05} processed {status}\r\n");
        mixed.advance(line.as_bytes(), false);
    }
    bench_search(&mixed, "search mixed ci", "timed out", 0);
}

fn bench_search(populated: &Terminal, label: &str, query: &str, flags: u8) {
    let start = Instant::now();
    let rounds = 50;
    let mut count = 0usize;
    for _ in 0..rounds {
        let outcome = populated.search(black_box(query), flags, 1000).unwrap();
        count = outcome.hits.len();
    }
    let ms = start.elapsed().as_secs_f64() * 1000.0 / f64::from(rounds);
    println!(
        "{label} ({} lines): {ms:.2} ms/query ({count} hits)",
        populated.scrollback_len()
    );
}
