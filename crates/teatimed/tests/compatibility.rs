use std::{
    fs::{self, DirBuilder, File},
    io,
    os::unix::fs::DirBuilderExt,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::atomic::{AtomicU32, Ordering},
    time::{Duration, Instant},
};

use teatime_protocol::{
    ANSI_DISPLAY, ErrorCode, FrameReader, HyperlinkSpan, Incoming, MULTI_ATTACH, Message, Name,
    PaneTarget, SCROLLBACK, SEARCH_CASE_SENSITIVE, SEARCH_REGEX, Size, TERMINAL_META, VERSION,
    write_frame,
};
use tokio::{
    net::{
        UnixStream,
        unix::{OwnedReadHalf, OwnedWriteHalf},
    },
    time::{sleep, timeout},
};

const WAIT: Duration = Duration::from_secs(10);
static SERIAL: AtomicU32 = AtomicU32::new(0);

struct Daemon {
    child: Child,
    directory: PathBuf,
    socket: PathBuf,
}

impl Daemon {
    async fn start(shell: &Path, scrollback: u32) -> Self {
        let directory = loop {
            let path = std::env::temp_dir().join(format!(
                "teatime-compat-{}-{}",
                std::process::id(),
                SERIAL.fetch_add(1, Ordering::Relaxed)
            ));
            match DirBuilder::new().mode(0o700).create(&path) {
                Ok(()) => break path,
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(error) => panic!("could not create fixture directory: {error}"),
            }
        };
        let socket = directory.join("control.sock");
        let child = Command::new(env!("CARGO_BIN_EXE_teatimed"))
            .args([
                "--foreground",
                "--socket",
                socket.to_str().unwrap(),
                "--scrollback",
                &scrollback.to_string(),
            ])
            .current_dir(&directory)
            .env("HOME", &directory)
            .env("SHELL", shell)
            .env("TERM", "xterm-256color")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(File::create(directory.join("daemon.log")).unwrap())
            .spawn()
            .unwrap();
        let mut daemon = Self {
            child,
            directory,
            socket,
        };
        let deadline = Instant::now() + WAIT;
        loop {
            if let Some(status) = daemon.child.try_wait().unwrap() {
                panic!("daemon exited during startup: {status}");
            }
            if UnixStream::connect(&daemon.socket).await.is_ok() {
                break;
            }
            assert!(Instant::now() < deadline, "daemon did not bind");
            sleep(Duration::from_millis(10)).await;
        }
        daemon
    }

    async fn create(&self, name: &Name) {
        let mut peer = Peer::connect(&self.socket, ANSI_DISPLAY).await;
        peer.send(Message::New(name.clone())).await;
        assert_eq!(peer.receive().await, Message::Ok);
    }

    async fn shutdown(&mut self) {
        // SAFETY: self.child.id() is a live direct child PID owned by this fixture.
        let _ = unsafe { libc::kill(self.child.id() as libc::pid_t, libc::SIGTERM) };
        let deadline = Instant::now() + WAIT;
        loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                assert!(status.success(), "daemon shutdown: {status}");
                return;
            }
            assert!(Instant::now() < deadline, "daemon did not stop");
            sleep(Duration::from_millis(10)).await;
        }
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = fs::remove_dir_all(&self.directory);
    }
}

struct Peer {
    reader: FrameReader<OwnedReadHalf>,
    writer: OwnedWriteHalf,
}

impl Peer {
    async fn connect(socket: &Path, capabilities: u32) -> Self {
        let stream = timeout(WAIT, UnixStream::connect(socket))
            .await
            .unwrap()
            .unwrap();
        let (reader, mut writer) = stream.into_split();
        let mut reader = FrameReader::new(reader, Incoming::Responses);
        write_frame(
            &mut writer,
            &Message::Hello {
                min: VERSION,
                max: VERSION,
                capabilities,
            },
        )
        .await
        .unwrap();
        match timeout(WAIT, reader.read())
            .await
            .unwrap()
            .unwrap()
            .unwrap()
        {
            Message::Welcome {
                version: VERSION,
                capabilities: agreed,
            } => assert_eq!(agreed, capabilities),
            other => panic!("unexpected handshake reply: {other:?}"),
        }
        Self { reader, writer }
    }

    async fn send(&mut self, message: Message) {
        timeout(WAIT, write_frame(&mut self.writer, &message))
            .await
            .unwrap()
            .unwrap();
    }

    async fn receive(&mut self) -> Message {
        timeout(WAIT, self.reader.read())
            .await
            .unwrap()
            .unwrap()
            .unwrap()
    }
}

async fn wait_for_screen(
    peer: &mut Peer,
    parser: &mut vt100::Parser,
    needle: &str,
) -> Vec<(String, Vec<HyperlinkSpan>)> {
    let mut metas = Vec::new();
    timeout(WAIT, async {
        while !parser.screen().contents().contains(needle) {
            match peer.receive().await {
                Message::Snapshot { size, ansi, .. } => {
                    *parser = vt100::Parser::new(size.rows(), size.cols(), 0);
                    parser.process(ansi.as_bytes());
                }
                Message::Update { ansi, .. } => {
                    parser.process(ansi.as_bytes());
                }
                Message::TerminalMeta { title, hyperlinks } => {
                    metas.push((title, hyperlinks));
                }
                other => panic!("unexpected frame while waiting for {needle:?}: {other:?}"),
            }
        }
    })
    .await
    .unwrap_or_else(|_| {
        panic!(
            "timed out waiting for {needle:?}; screen was:\n{}",
            parser.screen().contents()
        )
    });
    metas
}

#[tokio::test]
async fn deep_scrollback_pagination_search_and_configurable_limit() {
    let mut daemon = Daemon::start(Path::new("/bin/sh"), 2000).await;
    let name: Name = "deep".parse().unwrap();
    daemon.create(&name).await;

    let size = Size::new(10, 80).unwrap();
    let mut attached = Peer::connect(&daemon.socket, ANSI_DISPLAY | MULTI_ATTACH).await;
    attached
        .send(Message::Attach {
            name: name.clone(),
            size,
        })
        .await;
    let mut parser = vt100::Parser::new(size.rows(), size.cols(), 0);
    if let Message::Snapshot { ansi, .. } = attached.receive().await {
        parser.process(ansi.as_bytes());
    } else {
        panic!("expected initial snapshot");
    }

    // Generate 1200 lines from a script file so PTY echo of the command line cannot
    // match DONE_DEEP_MARKER before the loop completes.
    fs::write(
        daemon.directory.join("gen.sh"),
        "i=0\nwhile [ $i -lt 1200 ]; do\n  if [ $i -eq 150 ]; then\n    printf '\\033[31mALERT-150 界 needle\\033[0m\\n'\n  else\n    printf 'row-%04d payload\\n' $i\n  fi\n  i=$((i+1))\ndone\necho DONE_DEEP_MARKER\n",
    )
    .unwrap();
    attached.send(Message::Input(b"sh gen.sh\n".to_vec())).await;
    wait_for_screen(&mut attached, &mut parser, "DONE_DEEP_MARKER").await;

    // Querying scrollback without negotiating SCROLLBACK must be rejected.
    let mut legacy = Peer::connect(&daemon.socket, ANSI_DISPLAY).await;
    legacy
        .send(Message::ScrollbackQuery {
            target: PaneTarget::Session(name.clone()),
            offset: 0,
            limit: 10,
        })
        .await;
    assert!(matches!(
        legacy.receive().await,
        Message::Error {
            code: ErrorCode::Invalid,
            ..
        }
    ));

    // Paginate deep scrollback over SCROLLBACK capability.
    let mut q1 = Peer::connect(&daemon.socket, ANSI_DISPLAY | SCROLLBACK).await;
    q1.send(Message::ScrollbackQuery {
        target: PaneTarget::Session(name.clone()),
        offset: 0,
        limit: 50,
    })
    .await;
    let (total_lines, rows_page1) = match q1.receive().await {
        Message::ScrollbackSlice {
            total_lines,
            offset,
            rows,
        } => {
            assert_eq!(offset, 0);
            assert_eq!(rows.len(), 50);
            assert!(
                total_lines >= 1150,
                "expected >1150 scrollback lines, got {total_lines}"
            );
            (total_lines, rows)
        }
        other => panic!("expected ScrollbackSlice, got {other:?}"),
    };

    let mut q2 = Peer::connect(&daemon.socket, ANSI_DISPLAY | SCROLLBACK).await;
    q2.send(Message::ScrollbackQuery {
        target: PaneTarget::Session(name.clone()),
        offset: 50,
        limit: 50,
    })
    .await;
    match q2.receive().await {
        Message::ScrollbackSlice { offset, rows, .. } => {
            assert_eq!(offset, 50);
            assert_eq!(rows.len(), 50);
            assert_ne!(rows[0], rows_page1[0]);
        }
        other => panic!("expected second ScrollbackSlice, got {other:?}"),
    }

    // Server-side case-insensitive search finds styled deep scrollback line.
    let mut s1 = Peer::connect(&daemon.socket, ANSI_DISPLAY | SCROLLBACK).await;
    s1.send(Message::SearchQuery {
        target: PaneTarget::Session(name.clone()),
        query: "alert-150 界 needle".into(),
        flags: 0,
        max_matches: 20,
    })
    .await;
    match s1.receive().await {
        Message::SearchResults {
            total_scrollback,
            screen_rows,
            truncated,
            hits,
        } => {
            assert_eq!(total_scrollback, total_lines);
            assert_eq!(screen_rows, 10);
            assert!(!truncated);
            assert_eq!(hits.len(), 1);
            assert!(hits[0].line < total_scrollback);
            assert!(hits[0].preview.contains("ALERT-150"));
        }
        other => panic!("expected SearchResults, got {other:?}"),
    }

    // Case-sensitive search misses lowercase, regex search matches multiple and truncates.
    let mut s2 = Peer::connect(&daemon.socket, ANSI_DISPLAY | SCROLLBACK).await;
    s2.send(Message::SearchQuery {
        target: PaneTarget::Session(name.clone()),
        query: "alert-150".into(),
        flags: SEARCH_CASE_SENSITIVE,
        max_matches: 20,
    })
    .await;
    match s2.receive().await {
        Message::SearchResults { hits, .. } => assert!(hits.is_empty()),
        other => panic!("expected empty SearchResults, got {other:?}"),
    }

    let mut s3 = Peer::connect(&daemon.socket, ANSI_DISPLAY | SCROLLBACK).await;
    s3.send(Message::SearchQuery {
        target: PaneTarget::Session(name.clone()),
        query: r"row-0[0-9]{3}".into(),
        flags: SEARCH_REGEX,
        max_matches: 15,
    })
    .await;
    match s3.receive().await {
        Message::SearchResults {
            truncated, hits, ..
        } => {
            assert!(truncated);
            assert_eq!(hits.len(), 15);
        }
        other => panic!("expected truncated SearchResults, got {other:?}"),
    }

    // Invalid regex returns ErrorCode::Invalid.
    let mut s4 = Peer::connect(&daemon.socket, ANSI_DISPLAY | SCROLLBACK).await;
    s4.send(Message::SearchQuery {
        target: PaneTarget::Session(name.clone()),
        query: "[unclosed".into(),
        flags: SEARCH_REGEX,
        max_matches: 10,
    })
    .await;
    assert!(matches!(
        s4.receive().await,
        Message::Error {
            code: ErrorCode::Invalid,
            ..
        }
    ));

    attached.send(Message::Detach).await;
    daemon.shutdown().await;
}

#[tokio::test]
async fn osc2_titles_and_osc8_hyperlinks_flow_via_terminal_meta_without_raw_osc_leak() {
    let mut daemon = Daemon::start(Path::new("/bin/sh"), 512).await;
    let name: Name = "meta".parse().unwrap();
    daemon.create(&name).await;

    let size = Size::new(12, 80).unwrap();
    let mut with_meta =
        Peer::connect(&daemon.socket, ANSI_DISPLAY | MULTI_ATTACH | TERMINAL_META).await;
    let mut without_meta = Peer::connect(&daemon.socket, ANSI_DISPLAY | MULTI_ATTACH).await;

    with_meta
        .send(Message::Attach {
            name: name.clone(),
            size,
        })
        .await;
    without_meta
        .send(Message::Attach {
            name: name.clone(),
            size,
        })
        .await;

    let mut parser = vt100::Parser::new(size.rows(), size.cols(), 0);
    if let Message::Snapshot { ansi, .. } = with_meta.receive().await {
        parser.process(ansi.as_bytes());
    }
    let _ = without_meta.receive().await;

    // Run from a script file so PTY line echo does not print the raw OSC literals.
    fs::write(
        daemon.directory.join("osc.sh"),
        "printf '\\033]2;Teatime-Title\\007\\033]52;c;c2VjcmV0\\007\\033]8;;https://teatime.example/docs\\033\\\\docs\\033]8;;\\033\\\\ \\033]8;;javascript:evil()\\033\\\\no\\033]8;;\\033\\\\ META_DONE\\n'\n",
    )
    .unwrap();
    with_meta
        .send(Message::Input(b"sh osc.sh\n".to_vec()))
        .await;

    let mut saw_title = false;
    let mut saw_link = false;
    timeout(WAIT, async {
        while !(saw_title && saw_link && parser.screen().contents().contains("META_DONE")) {
            match with_meta.receive().await {
                Message::Snapshot { ansi, .. } | Message::Update { ansi, .. } => {
                    // Raw OSC payloads must never leak onto the display stream.
                    assert!(!ansi.contains("c2VjcmV0"));
                    assert!(!ansi.contains("javascript:evil"));
                    assert!(!ansi.contains("https://teatime.example/docs"));
                    parser.process(ansi.as_bytes());
                }
                Message::TerminalMeta { title, hyperlinks } => {
                    if title == "Teatime-Title" {
                        saw_title = true;
                    }
                    if hyperlinks
                        .iter()
                        .any(|h| h.uri == "https://teatime.example/docs")
                    {
                        assert!(hyperlinks.iter().all(|h| !h.uri.starts_with("javascript:")));
                        saw_link = true;
                    }
                }
                other => panic!("unexpected frame: {other:?}"),
            }
        }
    })
    .await
    .unwrap();

    // Verify client without TERMINAL_META never receives TerminalMeta frames.
    let mut other_parser = vt100::Parser::new(size.rows(), size.cols(), 0);
    timeout(WAIT, async {
        while !other_parser.screen().contents().contains("META_DONE") {
            match without_meta.receive().await {
                Message::Snapshot { ansi, .. } | Message::Update { ansi, .. } => {
                    other_parser.process(ansi.as_bytes());
                }
                Message::TerminalMeta { .. } => {
                    panic!("client without TERMINAL_META received TerminalMeta");
                }
                other => panic!("unexpected frame: {other:?}"),
            }
        }
    })
    .await
    .unwrap();

    with_meta
        .send(Message::Input(
            b"printf '\\033[2J\\033[Hrewritten-%s\\n' screen\n".to_vec(),
        ))
        .await;
    timeout(WAIT, async {
        let mut links_cleared = false;
        while !(links_cleared && parser.screen().contents().contains("rewritten-screen")) {
            match with_meta.receive().await {
                Message::Snapshot { ansi, .. } | Message::Update { ansi, .. } => {
                    parser.process(ansi.as_bytes());
                }
                Message::TerminalMeta { title, hyperlinks } => {
                    assert_eq!(title, "Teatime-Title");
                    links_cleared = hyperlinks.is_empty();
                }
                other => panic!("unexpected frame: {other:?}"),
            }
        }
    })
    .await
    .expect("erasing a linked screen clears its hyperlink metadata");

    daemon.shutdown().await;
}

#[tokio::test]
async fn synchronized_output_flushes_when_the_pty_is_idle() {
    let mut daemon = Daemon::start(Path::new("/bin/sh"), 512).await;
    let name: Name = "sync-output".parse().unwrap();
    daemon.create(&name).await;
    fs::write(
        daemon.directory.join("sync.sh"),
        r"stty -echo
printf '\033[2J\033[HSYNC_READY'
IFS= read -r line
printf '\033[?2026h\r\033[2KSYNC_VISIBLE'
IFS= read -r line
printf '\r\033[2KSTILL_RUNNING'
IFS= read -r line
",
    )
    .unwrap();

    let size = Size::new(12, 80).unwrap();
    let mut peer = Peer::connect(&daemon.socket, ANSI_DISPLAY).await;
    peer.send(Message::Attach { name, size }).await;
    let mut parser = vt100::Parser::new(size.rows(), size.cols(), 0);
    peer.send(Message::Input(b"sh sync.sh\n".to_vec())).await;
    wait_for_screen(&mut peer, &mut parser, "SYNC_READY").await;

    let start = Instant::now();
    peer.send(Message::Input(b"\n".to_vec())).await;
    wait_for_screen(&mut peer, &mut parser, "SYNC_VISIBLE").await;
    assert!(start.elapsed() >= Duration::from_millis(250));

    peer.send(Message::Input(b"\n".to_vec())).await;
    wait_for_screen(&mut peer, &mut parser, "STILL_RUNNING").await;
    daemon.shutdown().await;
}

#[tokio::test]
async fn interactive_pty_device_queries_round_trip_to_shell() {
    if Command::new("python3")
        .arg("--version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_err()
    {
        return;
    }

    let mut daemon = Daemon::start(Path::new("/bin/sh"), 256).await;
    let name: Name = "queries".parse().unwrap();
    daemon.create(&name).await;

    let probe = daemon.directory.join("probe.py");
    fs::write(
        &probe,
        r#"import os, select, sys, termios, tty

fd = sys.stdin.fileno()
old = termios.tcgetattr(fd)
tty.setraw(fd)
try:
    os.write(1, b"\x1b[?2004h\x1b[5n\x1b[6n\x1b[?6n\x1b[18t\x1b[?u\x1b[?2004$p\x1b]11;?\x07")
    buf = b""
    for _ in range(40):
        r, _, _ = select.select([fd], [], [], 0.08)
        if not r:
            if b"\x1b\\" in buf and b"$y" in buf:
                break
            continue
        buf += os.read(fd, 1024)
finally:
    termios.tcsetattr(fd, termios.TCSADRAIN, old)

open("reply.txt", "wb").write(buf)
print("PROBE_DONE")
"#,
    )
    .unwrap();

    let size = Size::new(24, 80).unwrap();
    let mut attached = Peer::connect(&daemon.socket, ANSI_DISPLAY).await;
    attached
        .send(Message::Attach {
            name: name.clone(),
            size,
        })
        .await;
    let mut parser = vt100::Parser::new(size.rows(), size.cols(), 0);
    if let Message::Snapshot { ansi, .. } = attached.receive().await {
        parser.process(ansi.as_bytes());
    }

    attached
        .send(Message::Input(b"python3 probe.py\n".to_vec()))
        .await;
    wait_for_screen(&mut attached, &mut parser, "PROBE_DONE").await;

    let reply = fs::read_to_string(daemon.directory.join("reply.txt")).unwrap();
    assert!(reply.contains("\x1b[0n"), "missing DSR reply: {reply:?}");
    assert!(
        reply.contains("\x1b[8;24;80t"),
        "missing XTWINOPS reply: {reply:?}"
    );
    assert!(
        reply.contains("\x1b[?0u"),
        "missing Kitty query reply: {reply:?}"
    );
    assert!(
        reply.contains("\x1b[?2004;1$y"),
        "missing DECRQM reply: {reply:?}"
    );
    assert!(
        reply.contains("\x1b]11;rgb:"),
        "missing OSC 11 reply: {reply:?}"
    );

    daemon.shutdown().await;
}

#[tokio::test]
async fn interactive_bash_and_less_alternate_screen_restore_scrollback() {
    let bash = Path::new("/bin/bash");
    let shell = if bash.exists() {
        bash
    } else {
        Path::new("/bin/sh")
    };
    let mut daemon = Daemon::start(shell, 1000).await;
    let name: Name = "apps".parse().unwrap();
    daemon.create(&name).await;

    let sample = daemon.directory.join("sample.txt");
    let mut body = String::new();
    for i in 1..=80 {
        body.push_str(&format!("LESS_LINE_{i:03} sample text for pager\n"));
    }
    fs::write(&sample, body).unwrap();

    let size = Size::new(12, 80).unwrap();
    let mut attached = Peer::connect(&daemon.socket, ANSI_DISPLAY | SCROLLBACK).await;
    attached
        .send(Message::Attach {
            name: name.clone(),
            size,
        })
        .await;
    let mut parser = vt100::Parser::new(size.rows(), size.cols(), 0);
    if let Message::Snapshot { ansi, .. } = attached.receive().await {
        parser.process(ansi.as_bytes());
    }

    // Emit primary screen lines + scrollback, then enter `less` if available.
    attached
        .send(Message::Input(
            b"for i in $(seq 1 40); do echo PRIMARY_$i; done; echo BEFORE_LESS\n".to_vec(),
        ))
        .await;
    wait_for_screen(&mut attached, &mut parser, "BEFORE_LESS").await;

    if Command::new("less")
        .arg("--version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok()
    {
        attached
            .send(Message::Input(b"less -R sample.txt\n".to_vec()))
            .await;
        wait_for_screen(&mut attached, &mut parser, "LESS_LINE_001").await;
        // Page forward inside less, then quit cleanly.
        attached.send(Message::Input(b" ".to_vec())).await;
        wait_for_screen(&mut attached, &mut parser, "LESS_LINE_015").await;
        attached.send(Message::Input(b"q".to_vec())).await;
        attached
            .send(Message::Input(b"echo AFTER_LESS\n".to_vec()))
            .await;
        wait_for_screen(&mut attached, &mut parser, "AFTER_LESS").await;
    }

    // Verify primary scrollback survived alternate screen usage intact.
    let mut query = Peer::connect(&daemon.socket, ANSI_DISPLAY | SCROLLBACK).await;
    query
        .send(Message::SearchQuery {
            target: PaneTarget::Session(name.clone()),
            query: "PRIMARY_1".into(),
            flags: SEARCH_CASE_SENSITIVE,
            max_matches: 20,
        })
        .await;
    match query.receive().await {
        Message::SearchResults { hits, .. } => {
            assert!(!hits.is_empty(), "primary scrollback lost after less");
        }
        other => panic!("expected SearchResults, got {other:?}"),
    }

    daemon.shutdown().await;
}
