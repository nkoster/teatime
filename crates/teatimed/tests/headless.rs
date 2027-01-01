use std::{
    fs::{self, DirBuilder, File},
    io,
    os::unix::fs::{DirBuilderExt, MetadataExt, symlink},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::atomic::{AtomicU32, Ordering},
    time::{Duration, Instant},
};

use teatime_protocol::{
    ANSI_DISPLAY, ATTACH_CAPABILITIES, ErrorCode, FrameReader, HISTORY, Incoming, LayoutNode,
    MAX_INPUT, MAX_REQUEST, MAX_SESSIONS, MULTI_ATTACH, MULTIPLEX, Message, Name, PaneIdentity,
    PaneTarget, RESUME_PANE, SCROLLBACK_PAGE, SCROLLBACK_WRAPS, SERVER_CONTROL, ScrollbackPosition,
    SessionInfo, Size, SplitAxis, VERSION, WORKING_DIRECTORY, write_frame,
};
use tokio::{
    io::AsyncWriteExt,
    net::{
        UnixStream,
        unix::{OwnedReadHalf, OwnedWriteHalf},
    },
    task::JoinSet,
    time::{sleep, timeout},
};

const WAIT: Duration = Duration::from_secs(8);
static SERIAL: AtomicU32 = AtomicU32::new(0);

struct Daemon {
    child: Child,
    directory: PathBuf,
    socket: PathBuf,
}

impl Daemon {
    async fn start() -> Self {
        Self::start_with_shell(Path::new("/bin/sh")).await
    }

    async fn start_with_shell(shell: &Path) -> Self {
        let directory = loop {
            let path = std::env::temp_dir().join(format!(
                "teatime-test-{}-{}",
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
        let child = daemon_command(&socket, &directory)
            .env("SHELL", directory.join(shell))
            .env("HOME", &directory)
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
        let mode = fs::symlink_metadata(&daemon.socket).unwrap().mode();
        assert_eq!(mode & 0o777, 0o600);
        daemon
    }

    async fn request(&self, message: Message) -> Message {
        let mut client = Peer::connect(&self.socket).await;
        client.send(message).await;
        client.receive().await
    }

    async fn list(&self) -> Vec<SessionInfo> {
        match self.request(Message::List).await {
            Message::Sessions(sessions) => sessions,
            other => panic!("expected session list, received {other:?}"),
        }
    }

    async fn create(&self, name: &Name) -> u32 {
        assert_eq!(self.request(Message::New(name.clone())).await, Message::Ok);
        self.list()
            .await
            .into_iter()
            .find(|entry| &entry.name == name)
            .unwrap()
            .pid
    }

    async fn wait_until_missing(&self, name: &Name) {
        timeout(WAIT, async {
            while self.list().await.iter().any(|entry| &entry.name == name) {
                sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
    }

    async fn wait_for_attachments(&self, name: &Name, expected: u16) {
        timeout(WAIT, async {
            loop {
                let mut peer = Peer::connect_with(&self.socket, ANSI_DISPLAY | MULTIPLEX).await;
                peer.send(Message::LayoutQuery(name.clone())).await;
                let Message::Layout(layout) = peer.receive().await else {
                    panic!("expected layout for {name}");
                };
                let LayoutNode::Leaf { attachments, .. } = layout.windows[0].root else {
                    panic!("expected a single pane for {name}");
                };
                if attachments == expected {
                    break;
                }
                sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("expected {expected} attachments for {name}"));
    }

    async fn wait_for_file(&self, name: &str) {
        timeout(WAIT, async {
            while !self.directory.join(name).exists() {
                sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("missing marker {name}"));
    }

    async fn shutdown(&mut self) {
        signal(self.child.id(), libc::SIGTERM).unwrap();
        let deadline = Instant::now() + WAIT;
        loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                assert!(status.success(), "daemon shutdown: {status}");
                assert!(!self.socket.exists());
                return;
            }
            assert!(
                Instant::now() < deadline,
                "daemon did not finish shutting down"
            );
            sleep(Duration::from_millis(10)).await;
        }
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        if self.child.try_wait().ok().flatten().is_none() {
            let _ = signal(self.child.id(), libc::SIGTERM);
            for _ in 0..100 {
                if self.child.try_wait().ok().flatten().is_some() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            if self.child.try_wait().ok().flatten().is_none() {
                let _ = self.child.kill();
                let _ = self.child.wait();
            }
        }
        if std::thread::panicking()
            && let Ok(log) = fs::read_to_string(self.directory.join("daemon.log"))
        {
            eprintln!("{log}");
        }
        let _ = fs::remove_dir_all(&self.directory);
    }
}

fn daemon_command(socket: &Path, directory: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_teatimed"));
    command
        .arg("--foreground")
        .arg("--socket")
        .arg(socket)
        .env("SHELL", "/bin/sh")
        .env("PS1", "test-shell$ ")
        .env_remove("ENV")
        .env_remove("BASH_ENV")
        .current_dir(directory)
        .stdin(Stdio::null())
        .stdout(Stdio::null());
    command
}

fn signal(pid: u32, kind: libc::c_int) -> io::Result<()> {
    // SAFETY: Use a positive PID from a child started by this test.
    let result = unsafe { libc::kill(libc::pid_t::try_from(pid).unwrap(), kind) };
    if result == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

fn assert_reaped(pid: u32) {
    // Signal 0 sees zombies, so ESRCH also checks that the daemon waited.
    assert_eq!(
        signal(pid, 0).unwrap_err().raw_os_error(),
        Some(libc::ESRCH)
    );
}

struct Peer {
    reader: FrameReader<OwnedReadHalf>,
    writer: OwnedWriteHalf,
}

impl Peer {
    async fn open(path: &Path) -> Self {
        let (reader, writer) = timeout(WAIT, UnixStream::connect(path))
            .await
            .unwrap()
            .unwrap()
            .into_split();
        Self {
            reader: FrameReader::new(reader, Incoming::Responses),
            writer,
        }
    }

    async fn connect(path: &Path) -> Self {
        Self::connect_with(path, ATTACH_CAPABILITIES).await
    }

    async fn connect_with(path: &Path, capabilities: u32) -> Self {
        let mut peer = Self::open(path).await;
        peer.send(Message::Hello {
            min: VERSION,
            max: VERSION,
            capabilities,
        })
        .await;
        assert_eq!(
            peer.receive().await,
            Message::Welcome {
                version: VERSION,
                capabilities,
            }
        );
        peer
    }

    async fn send(&mut self, message: Message) {
        timeout(WAIT, write_frame(&mut self.writer, &message))
            .await
            .unwrap()
            .unwrap();
    }

    async fn input(&mut self, input: &[u8]) {
        self.send(Message::Input(input.to_vec())).await;
    }

    async fn detach(&mut self) {
        self.send(Message::Detach).await;
        timeout(WAIT, async {
            loop {
                match self.receive().await {
                    Message::Ok => break,
                    Message::Update { .. } | Message::Snapshot { .. } => {}
                    other => panic!("unexpected detach response: {other:?}"),
                }
            }
        })
        .await
        .unwrap();
    }

    async fn receive(&mut self) -> Message {
        timeout(WAIT, self.reader.read())
            .await
            .unwrap()
            .unwrap()
            .expect("daemon disconnected")
    }
}

struct Display {
    terminal: vt100::Parser,
    seq: Option<u64>,
}

impl Display {
    async fn attach(daemon: &Daemon, name: &Name, size: Size) -> (Self, Peer) {
        Self::attach_with(daemon, name, size, size, ATTACH_CAPABILITIES).await
    }

    async fn attach_shared(
        daemon: &Daemon,
        name: &Name,
        size: Size,
        expected: Size,
    ) -> (Self, Peer) {
        Self::attach_with(
            daemon,
            name,
            size,
            expected,
            ATTACH_CAPABILITIES | MULTI_ATTACH,
        )
        .await
    }

    async fn attach_with(
        daemon: &Daemon,
        name: &Name,
        size: Size,
        expected: Size,
        capabilities: u32,
    ) -> (Self, Peer) {
        let mut peer = Peer::connect_with(&daemon.socket, capabilities).await;
        peer.send(Message::Attach {
            name: name.clone(),
            size,
        })
        .await;
        let mut display = Self {
            terminal: vt100::Parser::new(size.rows(), size.cols(), 0),
            seq: None,
        };
        assert!(matches!(peer.receive().await, Message::AttachedIdentity(_)));
        let first = peer.receive().await;
        assert!(
            matches!(first, Message::Snapshot { seq: 0, size: actual, .. } if actual == expected),
            "expected initial snapshot for {name}, got {first:?}"
        );
        display.apply(first);
        (display, peer)
    }

    fn apply(&mut self, message: Message) {
        let (seq, ansi) = match message {
            Message::Snapshot { seq, size, ansi } => {
                self.terminal.set_size(size.rows(), size.cols());
                (seq, ansi)
            }
            Message::Update { seq, ansi } => (seq, ansi),
            other => panic!("unexpected display message: {other:?}"),
        };
        assert_eq!(seq, self.seq.map_or(0, |seq| seq + 1));
        self.seq = Some(seq);
        self.terminal.process(ansi.as_bytes());
    }

    fn contents(&self) -> String {
        self.terminal.screen().contents()
    }

    async fn until_size(&mut self, peer: &mut Peer, size: Size) {
        timeout(WAIT, async {
            while self.terminal.screen().size() != (size.rows(), size.cols()) {
                self.apply(peer.receive().await);
            }
        })
        .await
        .unwrap_or_else(|_| panic!("expected {size:?}, got {:?}", self.terminal.screen().size()));
    }

    async fn until(&mut self, peer: &mut Peer, needle: &str) {
        timeout(WAIT, async {
            while !self.contents().contains(needle) {
                self.apply(peer.receive().await);
            }
        })
        .await
        .unwrap_or_else(|_| panic!("missing {needle:?}, got {:?}", self.contents()));
    }
}

fn assert_error(message: Message, expected: ErrorCode) {
    assert!(
        matches!(message, Message::Error { code, .. } if code == expected),
        "{message:?}"
    );
}

#[tokio::test]
async fn resume_rejects_replaced_sessions_and_reused_ids_before_resizing() {
    let name: Name = "reused".parse().unwrap();
    let size = Size::new(30, 100).unwrap();
    let caps = ANSI_DISPLAY | RESUME_PANE | MULTI_ATTACH;
    async fn identity(daemon: &Daemon, caps: u32, request: Message) -> PaneIdentity {
        let mut peer = Peer::connect_with(&daemon.socket, caps).await;
        peer.send(request).await;
        let Message::AttachedIdentity(identity) = peer.receive().await else {
            panic!("missing pane identity");
        };
        assert!(matches!(
            peer.receive().await,
            Message::Snapshot { seq: 0, .. }
        ));
        peer.detach().await;
        identity
    }
    let attach = || Message::Attach {
        name: name.clone(),
        size,
    };
    let resume = |identity| Message::ResumePane {
        identity,
        size: Size::new(5, 15).unwrap(),
    };
    let mut daemon = Daemon::start().await;
    daemon.create(&name).await;
    let old = identity(&daemon, caps | WORKING_DIRECTORY, attach()).await;
    let by_id = Message::AttachPane {
        pane_id: old.pane_id,
        size,
    };
    assert_eq!(identity(&daemon, caps | MULTIPLEX, by_id).await, old);
    for request in [
        attach(),
        Message::AttachPane {
            pane_id: old.pane_id,
            size,
        },
        resume(old),
    ] {
        let mut legacy = Peer::connect_with(
            &daemon.socket,
            ANSI_DISPLAY | WORKING_DIRECTORY | MULTIPLEX | MULTI_ATTACH,
        )
        .await;
        legacy.send(request).await;
        assert_error(legacy.receive().await, ErrorCode::Incompatible);
        assert!(
            timeout(WAIT, legacy.reader.read())
                .await
                .unwrap()
                .unwrap()
                .is_none()
        );
    }
    assert_eq!(identity(&daemon, caps, resume(old)).await, old);
    assert_eq!(
        daemon.request(Message::Kill(name.clone())).await,
        Message::Ok
    );
    daemon.create(&name).await;
    let recreated = identity(&daemon, caps, attach()).await;
    assert_eq!(recreated.daemon, old.daemon);
    assert_ne!(recreated.session, old.session);
    for stale in [
        old,
        PaneIdentity {
            session: old.session,
            ..recreated
        },
    ] {
        let mut peer = Peer::connect_with(&daemon.socket, caps).await;
        peer.send(resume(stale)).await;
        assert_error(peer.receive().await, ErrorCode::Missing);
    }
    daemon.shutdown().await;

    let mut replacement = Daemon::start().await;
    replacement.create(&name).await;
    let fresh = identity(&replacement, caps, attach()).await;
    assert_ne!(fresh.daemon, old.daemon);
    assert_eq!(
        fresh,
        PaneIdentity {
            daemon: fresh.daemon,
            ..old
        }
    );
    let (mut display, mut observer) = Display::attach_shared(&replacement, &name, size, size).await;
    let mut retry = Peer::connect_with(&replacement.socket, caps).await;
    retry.send(resume(old)).await;
    assert_error(retry.receive().await, ErrorCode::Missing);
    // Even a transient resize would queue a smaller snapshot for the observer.
    observer
        .input(b"printf 'verified-%s\\n' \"$(stty size)\"\r")
        .await;
    timeout(WAIT, async {
        while !display.contents().contains("verified-30 100") {
            display.apply(observer.receive().await);
            assert_eq!(display.terminal.screen().size(), (size.rows(), size.cols()));
        }
    })
    .await
    .unwrap();
    observer.detach().await;
    replacement.shutdown().await;
}

#[tokio::test]
async fn resize_reflows_ls_output_at_an_interactive_prompt() {
    let filename = "long-filename-visible-through-every-resize.txt";
    for shell in ["/bin/sh", "/bin/bash"].map(Path::new) {
        if !shell.exists() {
            continue;
        }
        let mut daemon = Daemon::start_with_shell(shell).await;
        fs::write(daemon.directory.join(filename), b"").unwrap();
        let name = "listing".parse::<Name>().unwrap();
        daemon.create(&name).await;
        let wide = Size::new(10, 140).unwrap();
        let (mut display, mut peer) = Display::attach(&daemon, &name, wide).await;
        peer.input(b"PS1='ready> '; printf '\\033[2J\\033[H'; ls -l *.txt\r")
            .await;
        display
            .until(&mut peer, &format!("{filename}\nready> "))
            .await;
        for width in [32, 24, 45, 140] {
            let size = Size::new(10, width).unwrap();
            peer.send(Message::Resize(size)).await;
            display.until_size(&mut peer, size).await;
            let screen = display.terminal.screen();
            assert!(
                screen.contents().ends_with(&format!("{filename}\nready> ")),
                "{shell:?} at {width}: {:?}",
                screen.contents()
            );
            assert_eq!(screen.row_wrapped(0), width < 140);
        }
        peer.input(b"printf 'after-%s\\n' resize\r").await;
        display.until(&mut peer, "after-resize").await;
        daemon.shutdown().await;
    }
}

#[tokio::test]
async fn resize_snapshots_reflow_completed_output_while_shell_is_idle() {
    let mut daemon = Daemon::start().await;
    let name = "resize-columns".parse::<Name>().unwrap();
    daemon.create(&name).await;
    let wide = Size::new(8, 24).unwrap();
    let narrow = Size::new(8, 12).unwrap();
    let (mut display, mut peer) = Display::attach(&daemon, &name, wide).await;
    peer.input(b"printf '\\033[2J\\033[Hresize-preserves-%s\\r\\n' letters; read -r unused\r")
        .await;
    display.until(&mut peer, "resize-preserves-letters").await;

    // The PTY can deliver the text before the line ending. Only completed
    // lines above the cursor are eligible for reflow.
    timeout(WAIT, async {
        while display.terminal.screen().cursor_position() != (1, 0) {
            display.apply(peer.receive().await);
        }
    })
    .await
    .expect("cursor did not advance past the completed line");

    peer.send(Message::Resize(narrow)).await;
    display.until_size(&mut peer, narrow).await;
    assert!(display.contents().contains("resize-preserves-letters"));
    assert!(display.terminal.screen().row_wrapped(0));
    assert_eq!(display.terminal.screen().cursor_position(), (2, 0));

    peer.send(Message::Resize(wide)).await;
    display.until_size(&mut peer, wide).await;
    assert!(display.contents().contains("resize-preserves-letters"));
    assert!(!display.terminal.screen().row_wrapped(0));
    assert_eq!(display.terminal.screen().cursor_position(), (1, 0));
    daemon.shutdown().await;
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn new_terminals_inherit_the_source_shell_working_directory() {
    let daemon = Daemon::start().await;
    let name = "source".parse::<Name>().unwrap();
    daemon.create(&name).await;
    fs::create_dir(daemon.directory.join("work dir")).unwrap();
    fs::create_dir(daemon.directory.join("other")).unwrap();
    let capabilities = ATTACH_CAPABILITIES | MULTIPLEX | WORKING_DIRECTORY;

    let mut origin = Peer::connect_with(&daemon.socket, capabilities).await;
    origin
        .send(Message::Attach {
            name: name.clone(),
            size: Size::DEFAULT,
        })
        .await;
    let Message::AttachedIdentity(PaneIdentity {
        pane_id: source_id, ..
    }) = origin.receive().await
    else {
        panic!("expected attached pane ID");
    };
    assert!(matches!(
        origin.receive().await,
        Message::Snapshot { seq: 0, .. }
    ));
    origin
        .input(b"cd 'work dir' && : > ../source-ready\r")
        .await;
    daemon.wait_for_file("source-ready").await;

    let mut split = Peer::connect_with(&daemon.socket, capabilities).await;
    split
        .send(Message::SplitPane {
            session: name.clone(),
            pane_id: source_id,
            axis: SplitAxis::Horizontal,
        })
        .await;
    assert!(matches!(split.receive().await, Message::PaneCreated { .. }));
    let (_, mut selected) = Display::attach(&daemon, &name, Size::DEFAULT).await;
    selected
        .input(b": > split-cwd && cd ../other && : > ../other-ready\r")
        .await;
    daemon.wait_for_file("other-ready").await;
    assert!(daemon.directory.join("work dir/split-cwd").is_file());

    let mut window = Peer::connect_with(&daemon.socket, capabilities).await;
    window
        .send(Message::NewWindow {
            session: name.clone(),
            title: "new window".into(),
        })
        .await;
    assert!(matches!(
        window.receive().await,
        Message::PaneCreated { .. }
    ));
    let (_, mut new_window) = Display::attach(&daemon, &name, Size::DEFAULT).await;
    new_window.input(b": > window-cwd\r").await;
    daemon.wait_for_file("other/window-cwd").await;

    // The session now selects another pane. The original attachment ID still
    // refers to the same shell and follows any subsequent cd in that shell.
    fs::create_dir(daemon.directory.join("work dir/deeper")).unwrap();
    origin.input(b"cd deeper && : > ../../deeper-ready\r").await;
    daemon.wait_for_file("deeper-ready").await;
    let inherited = "inherited".parse::<Name>().unwrap();
    let new_from = || Message::NewFrom {
        name: inherited.clone(),
        source: PaneTarget::Pane(source_id),
    };
    assert_error(daemon.request(new_from()).await, ErrorCode::Invalid);
    let mut create = Peer::connect_with(&daemon.socket, capabilities).await;
    create.send(new_from()).await;
    assert_eq!(create.receive().await, Message::Ok);
    let (_, mut pane) = Display::attach(&daemon, &inherited, Size::DEFAULT).await;
    pane.input(b": > inherited-cwd\r").await;
    daemon.wait_for_file("work dir/deeper/inherited-cwd").await;

    fs::remove_dir_all(daemon.directory.join("work dir/deeper")).unwrap();
    for (name, id) in [("missing-source", u32::MAX), ("deleted-dir", source_id)] {
        let fallback = name.parse::<Name>().unwrap();
        let mut create = Peer::connect_with(&daemon.socket, capabilities).await;
        create
            .send(Message::NewFrom {
                name: fallback.clone(),
                source: PaneTarget::Pane(id),
            })
            .await;
        assert_eq!(create.receive().await, Message::Ok);
        let (_, mut pane) = Display::attach(&daemon, &fallback, Size::DEFAULT).await;
        pane.input(format!(": > {name}\r").as_bytes()).await;
        daemon.wait_for_file(name).await;
    }
}

#[tokio::test]
async fn shell_io_resize_detach_reconnect_and_reap() {
    let mut daemon = Daemon::start().await;
    let name = "dev".parse::<Name>().unwrap();
    let pid = daemon.create(&name).await;
    let (mut display, mut peer) = Display::attach(&daemon, &name, Size::DEFAULT).await;
    peer.input(b"test -t 0 && test -t 1 && printf '\\033[2J\\033[Hpty-%s\\n' ready\r")
        .await;
    display.until(&mut peer, "pty-ready").await;

    let size = Size::new(31, 94).unwrap();
    peer.send(Message::Resize(size)).await;
    timeout(WAIT, async {
        loop {
            let frame = peer.receive().await;
            let resized = matches!(frame, Message::Snapshot { size: actual, .. } if actual == size);
            display.apply(frame);
            if resized {
                break;
            }
        }
    })
    .await
    .unwrap();
    peer.input(b"printf 'size-%s\\n' \"$(stty size)\"\r").await;
    display.until(&mut peer, "size-31 94").await;

    peer.input(
        b"STAYS=alive; printf '\\033[2J\\033[H\\033[38;2;1;2;3mshown-%s\\033[0m\\n' state\r",
    )
    .await;
    display.until(&mut peer, "shown-state").await;
    peer.detach().await;
    drop(peer);
    assert_eq!(daemon.list().await[0].pid, pid);

    let (mut display, mut peer) = Display::attach(&daemon, &name, size).await;
    assert!(
        display.contents().contains("shown-state"),
        "{:?}",
        display.contents()
    );
    assert_eq!(
        display.terminal.screen().cell(0, 0).unwrap().fgcolor(),
        vt100::Color::Rgb(1, 2, 3)
    );
    peer.input(b"printf 'shell-%s\\n' \"$STAYS\"\r").await;
    display.until(&mut peer, "shell-alive").await;

    peer.input(b"exit 23\r").await;
    timeout(WAIT, async {
        loop {
            let event = peer.receive().await;
            if let Message::Exit(status) = event {
                assert_eq!(status, 23);
                break;
            }
            display.apply(event);
        }
    })
    .await
    .unwrap();
    assert_reaped(pid);
    timeout(WAIT, async {
        while !daemon.list().await.is_empty() {
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    daemon.shutdown().await;
}

#[tokio::test]
async fn attachment_exclusion_abrupt_disconnect_and_alternate_screen() {
    let daemon = Daemon::start().await;
    let name = "shared".parse::<Name>().unwrap();
    let pid = daemon.create(&name).await;
    let other = "other".parse::<Name>().unwrap();
    let other_pid = daemon.create(&other).await;
    let (mut display, mut peer) = Display::attach(&daemon, &name, Size::DEFAULT).await;
    assert_error(
        daemon
            .request(Message::Attach {
                name: name.clone(),
                size: Size::DEFAULT,
            })
            .await,
        ErrorCode::Attached,
    );
    assert_error(
        daemon.request(Message::New(name.clone())).await,
        ErrorCode::Exists,
    );
    peer.input(b"printf '\\033[2J\\033[Hmain-%s\\n\\033[?1049h\\033[Halt-%s' screen screen\r")
        .await;
    display.until(&mut peer, "alt-screen").await;
    assert!(!display.contents().contains("main-screen"));

    // Independent clients are allowed on independent sessions.
    let (_other_display, mut other_peer) = Display::attach(&daemon, &other, Size::DEFAULT).await;
    other_peer.detach().await;

    drop(peer);
    daemon.wait_for_attachments(&name, 0).await;
    let (mut display, mut peer) = Display::attach(&daemon, &name, Size::DEFAULT).await;
    assert!(display.contents().contains("alt-screen"));
    peer.input(b"printf '\\033[?1049l'\r").await;
    display.until(&mut peer, "main-screen").await;
    assert!(!display.contents().contains("alt-screen"));

    assert_eq!(
        daemon.request(Message::Kill(name.clone())).await,
        Message::Ok
    );
    assert_reaped(pid);
    assert_eq!(
        daemon.list().await,
        vec![SessionInfo {
            name: other.clone(),
            pid: other_pid
        }]
    );
    // Kill acknowledgment makes the same name reusable immediately.
    daemon.create(&name).await;
}

#[tokio::test]
async fn malformed_frames_and_socket_lease_are_isolated() {
    let mut daemon = Daemon::start().await;
    let status = daemon_command(&daemon.socket, &daemon.directory)
        .status()
        .unwrap();
    assert!(!status.success());

    let mut incompatible = Peer::open(&daemon.socket).await;
    incompatible
        .send(Message::Hello {
            min: 2,
            max: 3,
            capabilities: 1,
        })
        .await;
    assert_error(incompatible.receive().await, ErrorCode::Incompatible);

    let mut bad = Peer::open(&daemon.socket).await;
    bad.writer
        .write_all(&(MAX_REQUEST as u32 + 1).to_be_bytes())
        .await
        .unwrap();
    assert!(
        timeout(WAIT, bad.reader.read())
            .await
            .unwrap()
            .unwrap()
            .is_none()
    );

    let mut bad = Peer::connect(&daemon.socket).await;
    bad.writer.write_all(b"\0\0\0\x02\x03\xff").await.unwrap();
    assert!(
        timeout(WAIT, bad.reader.read())
            .await
            .unwrap()
            .unwrap()
            .is_none()
    );

    let name = "survives".parse::<Name>().unwrap();
    let pid = daemon.create(&name).await;
    daemon.shutdown().await;
    assert_reaped(pid);
}

#[tokio::test]
async fn kill_reaps_shell_and_terminates_foreground_job() {
    let daemon = Daemon::start().await;
    let name = "job".parse::<Name>().unwrap();
    let shell = daemon.create(&name).await;
    let (mut display, mut peer) = Display::attach(&daemon, &name, Size::DEFAULT).await;
    peer.input(b"sh -c 'printf \"\\nforeground-%s\\n\" \"$$\"; exec sleep 30'\r")
        .await;
    display.until(&mut peer, "foreground-").await;
    let job = timeout(WAIT, async {
        loop {
            if let Some(pid) = display
                .contents()
                .lines()
                .find_map(|line| line.strip_prefix("foreground-")?.trim().parse::<u32>().ok())
            {
                break pid;
            }
            display.apply(peer.receive().await);
        }
    })
    .await
    .unwrap_or_else(|_| panic!("missing foreground pid in {:?}", display.contents()));
    assert_ne!(shell, job);
    // VINTR should reach the job's process group rather than the shell or daemon.
    signal(job, 0).unwrap();
    peer.input(b"\x03").await;
    let deadline = Instant::now() + WAIT;
    while signal(job, 0).is_ok() {
        assert!(Instant::now() < deadline, "foreground job ignored VINTR");
        sleep(Duration::from_millis(10)).await;
    }
    peer.input(b"printf 'back-%s\\n' shell\r").await;
    display.until(&mut peer, "back-shell").await;
    assert_eq!(daemon.request(Message::Kill(name)).await, Message::Ok);
    assert_reaped(shell);
}

#[tokio::test]
async fn detached_shell_output_reaches_fresh_snapshot() {
    let daemon = Daemon::start().await;
    let name = "detached".parse::<Name>().unwrap();
    daemon.create(&name).await;
    let (_display, mut peer) = Display::attach(&daemon, &name, Size::DEFAULT).await;
    peer.input(b"while [ ! -f go ]; do sleep 0.02; done; stty -icanon -echo min 1 time 0; printf '\\033[2J\\033[Hsaved-%s\\033[5n' output; dd bs=1 count=4 >/dev/null 2>&1; touch done; stty sane\r").await;
    peer.detach().await;
    drop(peer);
    fs::write(daemon.directory.join("go"), []).unwrap();

    // The marker file requires the terminal model to answer DSR while detached.
    let deadline = Instant::now() + WAIT;
    while !daemon.directory.join("done").exists() {
        assert!(
            Instant::now() < deadline,
            "detached terminal did not answer DSR"
        );
        sleep(Duration::from_millis(20)).await;
    }
    let (display, _peer) = Display::attach(&daemon, &name, Size::DEFAULT).await;
    assert!(display.contents().contains("saved-output"));
}

#[tokio::test]
async fn negotiated_history_reads_retained_rows_without_taking_the_attachment() {
    let daemon = Daemon::start().await;
    let name = "history".parse::<Name>().unwrap();
    daemon.create(&name).await;
    let size = Size::new(4, 80).unwrap();
    let (mut display, mut attached) = Display::attach(&daemon, &name, size).await;
    attached.input(b"printf '\\033[2J\\033[H'; i=0; while [ \"$i\" -lt 12 ]; do printf 'history-%02d\\n' \"$i\"; i=$((i+1)); done; printf '%s' complete\r").await;
    display.until(&mut attached, "history-11").await;
    display.until(&mut attached, "complete").await;

    let request = || Message::History {
        name: name.clone(),
        lines: 3,
    };
    assert_error(daemon.request(request()).await, ErrorCode::Invalid);
    let mut history = Peer::open(&daemon.socket).await;
    history
        .send(Message::Hello {
            min: VERSION,
            max: VERSION,
            capabilities: ANSI_DISPLAY | HISTORY,
        })
        .await;
    assert_eq!(
        history.receive().await,
        Message::Welcome {
            version: VERSION,
            capabilities: ANSI_DISPLAY | HISTORY
        }
    );
    history.send(request()).await;
    assert_eq!(
        history.receive().await,
        Message::HistoryText("history-06\nhistory-07\nhistory-08\n".into())
    );

    let page_request = || Message::ScrollbackPageQuery {
        target: PaneTarget::Session(name.clone()),
        position: ScrollbackPosition::BeforeLive(2),
        before: 1,
        limit: 6,
    };
    assert_error(daemon.request(page_request()).await, ErrorCode::Invalid);
    let mut history = Peer::open(&daemon.socket).await;
    history
        .send(Message::Hello {
            min: VERSION,
            max: VERSION,
            capabilities: ANSI_DISPLAY | SCROLLBACK_PAGE,
        })
        .await;
    assert_eq!(
        history.receive().await,
        Message::Welcome {
            version: VERSION,
            capabilities: ANSI_DISPLAY | SCROLLBACK_PAGE,
        }
    );
    history.send(page_request()).await;
    let Message::ScrollbackPage(page) = history.receive().await else {
        panic!("expected a negotiated scrollback page");
    };
    assert_eq!(page.start, page.live - 3);
    assert_eq!(page.rows.len(), 6);
    assert_eq!(&page.rows[..3], ["history-06", "history-07", "history-08"]);
    assert!(page.rows[3].contains("history-09"));
    assert_eq!(page.wrap_cols, None);

    let mut history = Peer::connect_with(
        &daemon.socket,
        ANSI_DISPLAY | SCROLLBACK_PAGE | SCROLLBACK_WRAPS,
    )
    .await;
    history.send(page_request()).await;
    let Message::ScrollbackPage(extended) = history.receive().await else {
        panic!("expected a scrollback page with wrap widths");
    };
    assert_eq!(extended.rows, page.rows);
    assert_eq!(extended.wrap_cols, Some(vec![0; 6]));

    attached.input(b"printf '\\nview-%s\\n' stays\r").await;
    display.until(&mut attached, "view-stays").await;
}

#[tokio::test]
async fn partial_attached_frame_expires_and_session_can_be_reattached() {
    let daemon = Daemon::start().await;
    let name = "partial".parse::<Name>().unwrap();
    let pid = daemon.create(&name).await;
    let (_, mut peer) = Display::attach(&daemon, &name, Size::DEFAULT).await;
    peer.writer.write_all(b"\0\0\0\x05\x08\0").await.unwrap();
    assert_eq!(
        daemon.list().await,
        vec![SessionInfo {
            name: name.clone(),
            pid
        }]
    );
    timeout(WAIT, async {
        while let Some(message) = peer.reader.read().await.unwrap() {
            assert!(matches!(message, Message::Update { .. }));
        }
    })
    .await
    .unwrap();
    let (mut display, mut replacement) = Display::attach(&daemon, &name, Size::DEFAULT).await;
    replacement
        .input(b"printf '\\nframe-%s\\n' recovered\r")
        .await;
    display.until(&mut replacement, "frame-recovered").await;
}

#[tokio::test]
async fn failed_exec_releases_name_and_pty_before_retry() {
    let mut daemon = Daemon::start_with_shell(Path::new("shell")).await;
    let name = "retry".parse::<Name>().unwrap();
    #[cfg(target_os = "linux")]
    let descriptors = descriptor_count(daemon.child.id());
    for _ in 0..24 {
        assert_error(
            daemon.request(Message::New(name.clone())).await,
            ErrorCode::System,
        );
    }
    assert!(daemon.list().await.is_empty());
    #[cfg(target_os = "linux")]
    wait_for_descriptor_count(daemon.child.id(), descriptors).await;
    symlink("/bin/sh", daemon.directory.join("shell")).unwrap();
    let pid = daemon.create(&name).await;
    daemon.shutdown().await;
    assert_reaped(pid);
}

#[tokio::test]
async fn closed_slave_is_reaped_even_with_live_shell() {
    let mut daemon = Daemon::start().await;
    let name = "closed".parse::<Name>().unwrap();
    let pid = daemon.create(&name).await;
    let (_, mut peer) = Display::attach(&daemon, &name, Size::DEFAULT).await;
    // Keep the shell alive after closing every slave descriptor it owns.
    peer.input(b"exec sleep 30 0<&- 1>&- 2>&-\r").await;
    timeout(WAIT, async {
        loop {
            match peer.receive().await {
                Message::Update { .. } | Message::Snapshot { .. } => {}
                other => {
                    assert_error(other, ErrorCode::System);
                    break;
                }
            }
        }
    })
    .await
    .unwrap();
    daemon.wait_until_missing(&name).await;
    assert_reaped(pid);
    let replacement = daemon.create(&name).await;
    daemon.shutdown().await;
    assert_reaped(replacement);
}

#[tokio::test]
async fn slow_display_peer_is_evicted_while_shell_output_keeps_advancing() {
    let daemon = Daemon::start().await;
    let name = "slow".parse::<Name>().unwrap();
    let pid = daemon.create(&name).await;
    let size = Size::new(120, 300).unwrap();
    let (_, mut slow) = Display::attach(&daemon, &name, size).await;
    slow.input(b"yes 0123456789abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ | head -n 40000; printf '\\033[2J\\033[Houtput-%s\\n' continued; touch output-done\r").await;
    // Do not drain any display messages until the PTY has finished producing output.
    daemon.wait_for_file("output-done").await;
    timeout(WAIT, async {
        loop {
            match slow.reader.read().await {
                Ok(Some(_)) => {}
                Ok(None) => break,
                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::UnexpectedEof | io::ErrorKind::ConnectionReset
                    ) =>
                {
                    break;
                }
                Err(error) => panic!("invalid display stream: {error}"),
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(daemon.list().await[0].pid, pid);
    let (mut display, mut peer) = Display::attach(&daemon, &name, size).await;
    display.until(&mut peer, "output-continued").await;
}

#[tokio::test]
async fn blocked_pty_input_is_bounded_and_kill_still_reaps() {
    let daemon = Daemon::start().await;
    let name = "blocked".parse::<Name>().unwrap();
    let pid = daemon.create(&name).await;
    let (_, mut peer) = Display::attach(&daemon, &name, Size::DEFAULT).await;
    peer.input(b"stty -icanon -echo min 1 time 0; touch input-blocked; kill -STOP $$\r")
        .await;
    daemon.wait_for_file("input-blocked").await;
    let frame = Message::Input(vec![b'x'; MAX_INPUT]).encode().unwrap();
    timeout(WAIT, async {
        for _ in 0..64 {
            if peer.writer.write_all(&frame).await.is_err() {
                break;
            }
        }
    })
    .await
    .unwrap();
    timeout(WAIT, async {
        loop {
            match peer.receive().await {
                Message::Update { .. } => {}
                other => {
                    assert_error(other, ErrorCode::Capacity);
                    break;
                }
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(daemon.request(Message::Kill(name)).await, Message::Ok);
    assert_reaped(pid);
}

#[tokio::test]
async fn concurrent_lifecycle_and_attachment_churn() {
    let mut daemon = Daemon::start().await;
    let name = "racing".parse::<Name>().unwrap();
    #[cfg(target_os = "linux")]
    let descriptors = descriptor_count(daemon.child.id());
    for _ in 0..16 {
        let mut contenders = race(&daemon, |_| Message::New(name.clone()));
        let mut created = 0;
        while let Some(result) = contenders.join_next().await {
            match result.unwrap().0 {
                Message::Ok => created += 1,
                other => assert_error(other, ErrorCode::Exists),
            }
        }
        assert_eq!(created, 1);
        let pid = daemon.list().await[0].pid;

        let mut contenders = race(&daemon, |i| Message::Attach {
            name: name.clone(),
            size: Size::new(24 + i, 80 + i).unwrap(),
        });
        let mut attached = None;
        while let Some(result) = contenders.join_next().await {
            let (response, mut peer) = result.unwrap();
            match response {
                Message::AttachedIdentity(_) => {
                    assert!(matches!(
                        peer.receive().await,
                        Message::Snapshot { seq: 0, .. }
                    ));
                    assert!(attached.replace(peer).is_none());
                }
                other => assert_error(other, ErrorCode::Attached),
            }
        }
        let mut attached = attached.expect("one attachment should win");
        attached
            .send(Message::Resize(Size::new(40, 100).unwrap()))
            .await;
        drop(attached);

        let mut contenders = race(&daemon, |_| Message::Kill(name.clone()));
        let mut killed = 0;
        while let Some(result) = contenders.join_next().await {
            match result.unwrap().0 {
                Message::Ok => killed += 1,
                other => assert_error(other, ErrorCode::Missing),
            }
        }
        assert!(killed >= 1);
        assert_reaped(pid);
        assert!(daemon.list().await.is_empty());
    }
    #[cfg(target_os = "linux")]
    wait_for_descriptor_count(daemon.child.id(), descriptors).await;
    daemon.shutdown().await;
}

#[tokio::test]
async fn shutdown_at_session_capacity_reaps_shells_with_partial_frames_in_flight() {
    let mut daemon = Daemon::start().await;
    let mut pids = Vec::new();
    for i in 0..MAX_SESSIONS {
        let name = format!("capacity-{i}").parse::<Name>().unwrap();
        let pid = daemon.create(&name).await;
        pids.push(pid);
        #[cfg(target_os = "linux")]
        assert_no_inherited_pty(pid);
    }
    let overflow = "overflow".parse::<Name>().unwrap();
    assert_error(
        daemon.request(Message::New(overflow)).await,
        ErrorCode::Capacity,
    );

    let mut handshake = Peer::open(&daemon.socket).await;
    handshake.writer.write_all(b"\0\0").await.unwrap();
    let name = "capacity-0".parse::<Name>().unwrap();
    let (_, mut attached) = Display::attach(&daemon, &name, Size::DEFAULT).await;
    attached
        .writer
        .write_all(b"\0\0\0\x05\x08\0")
        .await
        .unwrap();
    timeout(Duration::from_secs(3), daemon.shutdown())
        .await
        .unwrap();
    for pid in pids {
        assert_reaped(pid);
    }
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn kill_stops_a_live_foreground_job_that_ignores_hangup() {
    let daemon = Daemon::start().await;
    let name = "foreground".parse::<Name>().unwrap();
    let shell = daemon.create(&name).await;
    let (_, mut peer) = Display::attach(&daemon, &name, Size::DEFAULT).await;
    peer.input(b"sh -c 'trap \"\" HUP; echo $$ > fg-pid; exec sleep 30'\r")
        .await;
    let job = timeout(WAIT, async {
        loop {
            if let Ok(value) = fs::read_to_string(daemon.directory.join("fg-pid"))
                && let Ok(pid) = value.trim().parse::<u32>()
            {
                break pid;
            }
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    assert_ne!(job, shell);
    signal(job, 0).unwrap();
    assert_eq!(daemon.request(Message::Kill(name)).await, Message::Ok);
    assert_reaped(shell);
    timeout(WAIT, async {
        loop {
            match fs::read_to_string(format!("/proc/{job}/stat")) {
                Ok(stat)
                    if stat
                        .rsplit_once(") ")
                        .is_some_and(|(_, fields)| fields.starts_with(['Z', 'X'])) =>
                {
                    break;
                }
                // procfs can find the entry at open and lose the process before read.
                Err(error)
                    if error.kind() == io::ErrorKind::NotFound
                        || error.raw_os_error() == Some(libc::ESRCH) =>
                {
                    break;
                }
                Ok(_) => sleep(Duration::from_millis(10)).await,
                Err(error) => panic!("could not read foreground job state: {error}"),
            }
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn negotiated_server_control_reports_status_and_shuts_down_gracefully() {
    let mut daemon = Daemon::start().await;
    let name = "lifecycle".parse::<Name>().unwrap();
    let pid = daemon.create(&name).await;
    let (_display, _attached) = Display::attach(&daemon, &name, Size::DEFAULT).await;

    // Without SERVER_CONTROL negotiated, both Status and Shutdown are rejected.
    assert_error(daemon.request(Message::Status).await, ErrorCode::Invalid);
    assert_error(daemon.request(Message::Shutdown).await, ErrorCode::Invalid);

    // Negotiate SERVER_CONTROL and query Status.
    let mut control = Peer::open(&daemon.socket).await;
    control
        .send(Message::Hello {
            min: VERSION,
            max: VERSION,
            capabilities: ANSI_DISPLAY | SERVER_CONTROL,
        })
        .await;
    assert_eq!(
        control.receive().await,
        Message::Welcome {
            version: VERSION,
            capabilities: ANSI_DISPLAY | SERVER_CONTROL,
        }
    );
    control.send(Message::Status).await;
    let Message::ServerStatus(status) = control.receive().await else {
        panic!("expected ServerStatus");
    };
    assert_eq!(status.pid, daemon.child.id());
    assert_eq!(status.session_count, 1);
    assert_eq!(status.max_sessions, MAX_SESSIONS as u16);
    assert!(status.connection_count >= 2);
    assert!(status.max_connections >= status.connection_count);

    // Request graceful shutdown over the wire and confirm reaping and socket removal.
    let mut stopper = Peer::open(&daemon.socket).await;
    stopper
        .send(Message::Hello {
            min: VERSION,
            max: VERSION,
            capabilities: ANSI_DISPLAY | SERVER_CONTROL,
        })
        .await;
    assert_eq!(
        stopper.receive().await,
        Message::Welcome {
            version: VERSION,
            capabilities: ANSI_DISPLAY | SERVER_CONTROL,
        }
    );
    stopper.send(Message::Shutdown).await;
    assert_eq!(stopper.receive().await, Message::Ok);
    drop(stopper);

    let deadline = Instant::now() + WAIT;
    loop {
        if let Some(exit) = daemon.child.try_wait().unwrap() {
            assert!(exit.success(), "daemon exited with {exit}");
            break;
        }
        assert!(Instant::now() < deadline, "daemon did not stop on Shutdown");
        sleep(Duration::from_millis(10)).await;
    }
    assert!(!daemon.socket.exists());
    assert_reaped(pid);
}

#[tokio::test]
async fn multi_client_detach_and_disconnect_restore_the_remaining_viewport() {
    let daemon = Daemon::start().await;
    let name = "shared-multi".parse::<Name>().unwrap();
    daemon.create(&name).await;

    let big = Size::new(30, 100).unwrap();
    let small = Size::new(20, 80).unwrap();
    let (mut d1, mut p1) = Display::attach_shared(&daemon, &name, big, big).await;
    let (mut d2, mut p2) = Display::attach_shared(&daemon, &name, small, small).await;
    d1.until_size(&mut p1, small).await;

    // An exclusive client (without MULTI_ATTACH) is still rejected.
    assert_error(
        daemon
            .request(Message::Attach {
                name: name.clone(),
                size: Size::DEFAULT,
            })
            .await,
        ErrorCode::Attached,
    );

    // Input from client 2 reaches both clients and PTY reports 20x80.
    p2.input(b"printf '\\nmulti-size-%s\\n' \"$(stty size)\"\r")
        .await;
    d1.until(&mut p1, "multi-size-20 80").await;
    d2.until(&mut p2, "multi-size-20 80").await;

    // Detaching the smaller client expands the remaining client back to 30x100.
    p2.detach().await;
    drop(p2);
    daemon.wait_for_attachments(&name, 1).await;
    d1.until_size(&mut p1, big).await;
    p1.input(b"printf 'detached-%s\\n' \"$(stty size)\"\r")
        .await;
    d1.until(&mut p1, "detached-30 100").await;

    // An abrupt disconnect must also resize an idle pane before the next input.
    let (_, abrupt) = Display::attach_shared(&daemon, &name, small, small).await;
    d1.until_size(&mut p1, small).await;
    drop(abrupt);
    daemon.wait_for_attachments(&name, 1).await;
    d1.until_size(&mut p1, big).await;
    p1.input(b"printf 'disconnected-%s\\n' \"$(stty size)\"\r")
        .await;
    d1.until(&mut p1, "disconnected-30 100").await;
    assert_eq!(daemon.request(Message::Kill(name)).await, Message::Ok);
}

#[tokio::test]
async fn multi_client_eviction_restores_shared_size_for_both_survivors() {
    let daemon = Daemon::start().await;
    let name = "shared-lag".parse::<Name>().unwrap();
    daemon.create(&name).await;

    // Different survivors constrain rows and columns. Keep the flood within
    // the smallest viewport so the marker stays visible throughout resizing.
    let wide = Size::new(32, 110).unwrap();
    let tall = Size::new(36, 100).unwrap();
    let shared = Size::new(32, 100).unwrap();
    let small = Size::new(28, 98).unwrap();
    let (mut d1, mut p1) =
        Display::attach_shared(&daemon, &name, Size::DEFAULT, Size::DEFAULT).await;
    p1.send(Message::Resize(wide)).await;
    d1.until_size(&mut p1, wide).await;
    let (mut d2, mut p2) = Display::attach_shared(&daemon, &name, tall, shared).await;
    d1.until_size(&mut p1, shared).await;
    let (_, mut p_slow) = Display::attach_shared(&daemon, &name, small, small).await;
    d1.until_size(&mut p1, small).await;
    d2.until_size(&mut p2, small).await;
    daemon.wait_for_attachments(&name, 3).await;

    // Wait for both readers after each batch so only the slow queue fills.
    p1.input(
        b"awk 'BEGIN { printf \"flood-%s\\n\", \"ready\"; fflush() } \
          $0 == \"done\" { exit } \
          { printf \"\\033[2J\\033[H\"; \
            for (i=0; i<24; i++) { for (j=0; j<96; j++) printf \"%c\", 33+($0+i)%89; print \"\" }; \
            printf \"flood-%s\\n\", $0; fflush() }'; touch multi-done\r",
    )
    .await;
    d1.until(&mut p1, "flood-ready").await;
    d2.until(&mut p2, "flood-ready").await;
    for batch in 100..356 {
        p1.input(format!("{batch}\r").as_bytes()).await;
        let marker = format!("flood-{batch}");
        d1.until(&mut p1, &marker).await;
        d2.until(&mut p2, &marker).await;
    }
    p1.input(b"done\r").await;
    daemon.wait_for_file("multi-done").await;
    daemon.wait_for_attachments(&name, 2).await;

    timeout(WAIT, async {
        loop {
            match p_slow.reader.read().await {
                Ok(Some(_)) => {}
                Ok(None) => break,
                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::UnexpectedEof | io::ErrorKind::ConnectionReset
                    ) =>
                {
                    break;
                }
                Err(error) => panic!("unexpected slow-peer error: {error}"),
            }
        }
    })
    .await
    .unwrap();

    // No resize request from either survivor. Check the kernel independently
    // of the snapshots, then confirm input from the second peer reaches both.
    p1.input(b"stty size > measured; touch ready-size\r").await;
    daemon.wait_for_file("ready-size").await;
    let actual = fs::read_to_string(daemon.directory.join("measured")).unwrap();
    assert_eq!(actual.trim(), "32 100");
    d1.until_size(&mut p1, shared).await;
    d2.until_size(&mut p2, shared).await;
    p2.input(b"printf 'still-%s\\n' ok\r").await;
    d1.until(&mut p1, "still-ok").await;
    d2.until(&mut p2, "still-ok").await;
    assert_eq!(daemon.request(Message::Kill(name)).await, Message::Ok);
}

#[tokio::test]
async fn kill_and_pane_creation_in_both_orders_with_two_attached_clients() {
    let mut daemon = Daemon::start().await;
    let name = "reusable".parse::<Name>().unwrap();
    let other = "independent".parse::<Name>().unwrap();
    let other_pid = daemon.create(&other).await;
    let (mut display, mut peer) = Display::attach(&daemon, &other, Size::DEFAULT).await;
    let mut pid = daemon.create(&name).await;
    for window in [false, true] {
        for kill_first in [false, true] {
            let (_, left) =
                Display::attach_shared(&daemon, &name, Size::DEFAULT, Size::DEFAULT).await;
            let (_, right) =
                Display::attach_shared(&daemon, &name, Size::DEFAULT, Size::DEFAULT).await;
            let mut query = Peer::connect_with(&daemon.socket, ANSI_DISPLAY | MULTIPLEX).await;
            query.send(Message::LayoutQuery(name.clone())).await;
            let Message::Layout(layout) = query.receive().await else {
                panic!("expected Layout")
            };
            let LayoutNode::Leaf {
                pane_id,
                attachments: 2,
                ..
            } = layout.windows[0].root
            else {
                panic!("expected two attached clients");
            };
            let mut creator = Peer::connect_with(&daemon.socket, ANSI_DISPLAY | MULTIPLEX).await;
            let request = if window {
                Message::NewWindow {
                    session: name.clone(),
                    title: "logs".into(),
                }
            } else {
                Message::SplitPane {
                    session: name.clone(),
                    pane_id,
                    axis: SplitAxis::Horizontal,
                }
            };
            if kill_first {
                assert_eq!(
                    daemon.request(Message::Kill(name.clone())).await,
                    Message::Ok
                );
                assert_reaped(pid);
                creator.send(request).await;
                assert_error(creator.receive().await, ErrorCode::Missing);
            } else {
                creator.send(request).await;
                let Message::PaneCreated { pid: child, .. } = creator.receive().await else {
                    panic!("expected PaneCreated");
                };
                assert_eq!(
                    daemon.request(Message::Kill(name.clone())).await,
                    Message::Ok
                );
                assert_reaped(pid);
                assert_reaped(child);
            }
            pid = daemon.create(&name).await;
            for mut client in [left, right] {
                loop {
                    match client.receive().await {
                        Message::Snapshot { .. } | Message::Update { .. } => {}
                        Message::Exit(137) => break,
                        message => panic!("expected exit, got {message:?}"),
                    }
                }
            }
            let mut stale = Peer::connect_with(&daemon.socket, ANSI_DISPLAY | MULTIPLEX).await;
            stale
                .send(Message::ClosePane {
                    session: name.clone(),
                    pane_id,
                })
                .await;
            assert_error(stale.receive().await, ErrorCode::Missing);
            assert_eq!(daemon.list().await.len(), 2);
            signal(pid, 0).unwrap();
            peer.input(format!("echo round-{pid}-$$\r").as_bytes())
                .await;
            display
                .until(&mut peer, &format!("round-{pid}-{other_pid}"))
                .await;
        }
    }
    daemon.shutdown().await;
    assert_reaped(pid);
    assert_reaped(other_pid);
}

#[tokio::test]
async fn server_owned_multiplexing_windows_panes_split_close_and_kill_reap() {
    let daemon = Daemon::start().await;
    let name = "mux".parse::<Name>().unwrap();
    let pid1 = daemon.create(&name).await;

    let mux_request = |socket: PathBuf, req: Message| async move {
        let mut peer = Peer::open(&socket).await;
        peer.send(Message::Hello {
            min: VERSION,
            max: VERSION,
            capabilities: ANSI_DISPLAY | MULTIPLEX,
        })
        .await;
        assert_eq!(
            peer.receive().await,
            Message::Welcome {
                version: VERSION,
                capabilities: ANSI_DISPLAY | MULTIPLEX,
            }
        );
        peer.send(req).await;
        peer.receive().await
    };

    // Without MULTIPLEX negotiated, LayoutQuery is rejected.
    assert_error(
        daemon.request(Message::LayoutQuery(name.clone())).await,
        ErrorCode::Invalid,
    );

    // Initial layout has 1 window and 1 pane.
    let Message::Layout(initial) =
        mux_request(daemon.socket.clone(), Message::LayoutQuery(name.clone())).await
    else {
        panic!("expected Layout");
    };
    assert_eq!(initial.windows.len(), 1);
    let win1 = initial.windows[0].id;
    let pane1 = initial.windows[0].active_pane;

    // Split pane 1 horizontally -> creates pane 2 with its own live shell PID.
    let Message::PaneCreated {
        window_id,
        pane_id: pane2,
        pid: pid2,
    } = mux_request(
        daemon.socket.clone(),
        Message::SplitPane {
            session: name.clone(),
            pane_id: pane1,
            axis: SplitAxis::Horizontal,
        },
    )
    .await
    else {
        panic!("expected PaneCreated");
    };
    assert_eq!(window_id, win1);
    assert_ne!(pane2, pane1);
    assert_ne!(pid2, pid1);

    // Attach directly to pane 2 via AttachPane and run a command.
    let mut pane2_peer = Peer::open(&daemon.socket).await;
    pane2_peer
        .send(Message::Hello {
            min: VERSION,
            max: VERSION,
            capabilities: ATTACH_CAPABILITIES | MULTI_ATTACH | MULTIPLEX,
        })
        .await;
    let _ = pane2_peer.receive().await;
    pane2_peer
        .send(Message::AttachPane {
            pane_id: pane2,
            size: Size::DEFAULT,
        })
        .await;
    let mut pane2_display = Display {
        terminal: vt100::Parser::new(Size::DEFAULT.rows(), Size::DEFAULT.cols(), 0),
        seq: None,
    };
    assert!(
        matches!(pane2_peer.receive().await, Message::AttachedIdentity(id) if id.pane_id == pane2)
    );
    pane2_display.apply(pane2_peer.receive().await);
    pane2_peer.input(b"printf '\\npane-two-%s\\n' live\r").await;
    pane2_display.until(&mut pane2_peer, "pane-two-live").await;

    // Create a second window, rename window 1, resize split, and query layout.
    let Message::PaneCreated {
        window_id: win2,
        pane_id: pane3,
        pid: pid3,
    } = mux_request(
        daemon.socket.clone(),
        Message::NewWindow {
            session: name.clone(),
            title: "logs".into(),
        },
    )
    .await
    else {
        panic!("expected PaneCreated for window 2");
    };
    assert_ne!(win2, win1);
    assert_ne!(pane3, pane2);
    assert_eq!(
        mux_request(
            daemon.socket.clone(),
            Message::RenameWindow {
                session: name.clone(),
                window_id: win1,
                title: "editor".into(),
            },
        )
        .await,
        Message::Ok
    );
    assert_eq!(
        mux_request(
            daemon.socket.clone(),
            Message::ResizeSplit {
                session: name.clone(),
                pane_id: pane2,
                share_milli: 650,
            },
        )
        .await,
        Message::Ok
    );
    assert_eq!(
        mux_request(
            daemon.socket.clone(),
            Message::SelectPane {
                session: name.clone(),
                window_id: win1,
                pane_id: pane1,
            },
        )
        .await,
        Message::Ok
    );

    let Message::Layout(layout) =
        mux_request(daemon.socket.clone(), Message::LayoutQuery(name.clone())).await
    else {
        panic!("expected Layout");
    };
    assert_eq!(layout.active_window, win1);
    assert_eq!(layout.windows.len(), 2);
    assert_eq!(layout.windows[0].title, "editor");
    assert_eq!(layout.windows[1].title, "logs");
    assert!(matches!(
        &layout.windows[0].root,
        LayoutNode::Split {
            axis: SplitAxis::Horizontal,
            share_milli: 650,
            first,
            second,
        } if matches!(first.as_ref(), LayoutNode::Leaf { pane_id, .. } if *pane_id == pane1)
            && matches!(second.as_ref(), LayoutNode::Leaf { pane_id, attachments: 1, .. } if *pane_id == pane2)
    ));

    // Close pane 2 explicitly -> confirms reaping while pane 1 and pane 3 survive.
    drop(pane2_peer);
    assert_eq!(
        mux_request(
            daemon.socket.clone(),
            Message::ClosePane {
                session: name.clone(),
                pane_id: pane2,
            },
        )
        .await,
        Message::Ok
    );
    assert_reaped(pid2);
    signal(pid1, 0).unwrap();
    signal(pid3, 0).unwrap();

    // Kill the session -> reaps all remaining panes across all windows.
    assert_eq!(
        daemon.request(Message::Kill(name.clone())).await,
        Message::Ok
    );
    assert_reaped(pid1);
    assert_reaped(pid3);
    assert!(daemon.list().await.is_empty());
}

fn race(daemon: &Daemon, request: impl Fn(u16) -> Message) -> JoinSet<(Message, Peer)> {
    let mut tasks = JoinSet::new();
    for i in 0..8 {
        let path = daemon.socket.clone();
        let request = request(i);
        tasks.spawn(async move {
            let mut peer = Peer::connect(&path).await;
            peer.send(request).await;
            (peer.receive().await, peer)
        });
    }
    tasks
}

#[cfg(target_os = "linux")]
fn descriptor_count(pid: u32) -> usize {
    fs::read_dir(format!("/proc/{pid}/fd")).unwrap().count()
}

#[cfg(target_os = "linux")]
fn assert_no_inherited_pty(pid: u32) {
    let path = PathBuf::from(format!("/proc/{pid}/fd"));
    let slave = fs::read_link(path.join("0")).unwrap();
    assert!(slave.starts_with("/dev/pts/"), "{slave:?}");
    for entry in fs::read_dir(path).unwrap() {
        if let Ok(target) = fs::read_link(entry.unwrap().path())
            && (target.starts_with("/dev/pts/") || target == Path::new("/dev/ptmx"))
        {
            assert_eq!(target, slave, "shell inherited a foreign PTY descriptor");
        }
    }
}

#[cfg(target_os = "linux")]
async fn wait_for_descriptor_count(pid: u32, baseline: usize) {
    timeout(WAIT, async {
        while descriptor_count(pid) > baseline {
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap_or_else(|_| {
        panic!(
            "descriptor count {} did not return to baseline {baseline}",
            descriptor_count(pid)
        )
    });
}

#[tokio::test]
async fn viewers_follow_the_owner_without_changing_the_pty_or_writing_input() {
    let daemon = Daemon::start().await;
    let name: Name = "view".parse().unwrap();
    daemon.create(&name).await;
    let size = Size::new(33, 99).unwrap();
    let (mut owner, mut writer) = Display::attach_shared(&daemon, &name, size, size).await;
    let caps = ATTACH_CAPABILITIES | teatime_protocol::READ_ONLY | SCROLLBACK_PAGE;
    let view = || Message::View(PaneTarget::Session(name.clone()));
    assert_error(daemon.request(view()).await, ErrorCode::Invalid);
    let mut viewer = Peer::connect_with(&daemon.socket, caps).await;
    viewer.send(view()).await;
    let Message::AttachedIdentity(identity) = viewer.receive().await else {
        panic!("no viewer identity")
    };
    let mut screen = Display {
        terminal: vt100::Parser::new(size.rows(), size.cols(), 0),
        seq: None,
    };
    screen.apply(viewer.receive().await);
    writer
        .input(b"printf 'watched-%s\\n' \"$(stty size)\"\r")
        .await;
    screen.until(&mut viewer, "watched-33 99").await;
    let next = Size::new(21, 86).unwrap();
    writer.send(Message::Resize(next)).await;
    screen.until_size(&mut viewer, next).await;
    viewer.detach().await;
    writer
        .input(b"printf 'detached-%s\\n' \"$(stty size)\"\r")
        .await;
    owner.until(&mut writer, "detached-21 86").await;

    for forbidden in [
        Message::Resize(Size::new(2, 4).unwrap()),
        Message::Input(b"touch forbidden\r".to_vec()),
    ] {
        let mut peer = Peer::connect_with(&daemon.socket, caps).await;
        peer.send(Message::ResumeView(identity)).await;
        assert_eq!(peer.receive().await, Message::AttachedIdentity(identity));
        assert!(matches!(peer.receive().await, Message::Snapshot { size, .. } if size == next));
        peer.send(forbidden).await;
        loop {
            match peer.receive().await {
                Message::Update { .. } => continue,
                other => {
                    assert_error(other, ErrorCode::Invalid);
                    break;
                }
            }
        }
    }
    writer
        .input(b"printf 'protected-%s\\n' \"$(stty size)\"\r")
        .await;
    owner.until(&mut writer, "protected-21 86").await;
    assert!(!daemon.directory.join("forbidden").exists());
    writer.detach().await;
    let mut peer = Peer::connect_with(&daemon.socket, caps).await;
    peer.send(Message::ResumeView(identity)).await;
    assert_eq!(peer.receive().await, Message::AttachedIdentity(identity));
    assert!(matches!(peer.receive().await, Message::Snapshot { size, .. } if size == next));
    let (_, mut exclusive) = Display::attach(&daemon, &name, next).await;
    assert_error(peer.receive().await, ErrorCode::Attached);
    let mut refused = Peer::connect_with(&daemon.socket, caps).await;
    refused.send(view()).await;
    assert_error(refused.receive().await, ErrorCode::Attached);
    exclusive.detach().await;
    assert_eq!(
        daemon.request(Message::Kill(name.clone())).await,
        Message::Ok
    );
    daemon.create(&name).await;
    let mut stale = Peer::connect_with(&daemon.socket, caps).await;
    stale.send(Message::ResumeView(identity)).await;
    assert_error(stale.receive().await, ErrorCode::Missing);
}

#[tokio::test]
async fn list_details_reports_windows_panes_attachments_title_and_cwd() {
    use teatime_protocol::{MULTIPLEX, SESSION_INFO};

    let daemon = Daemon::start().await;

    // Requesting ListDetails without negotiating SESSION_INFO fails cleanly.
    assert_error(
        daemon.request(Message::ListDetails).await,
        ErrorCode::Invalid,
    );

    let list_details = || async {
        let mut peer = Peer::connect_with(&daemon.socket, ANSI_DISPLAY | SESSION_INFO).await;
        peer.send(Message::ListDetails).await;
        match peer.receive().await {
            Message::SessionDetails(entries) => entries,
            other => panic!("expected SessionDetails, got {other:?}"),
        }
    };
    assert!(list_details().await.is_empty());

    let name: Name = "work".parse().unwrap();
    daemon.create(&name).await;

    // Split the initial pane and open a second window (2 windows, 3 panes total).
    let mut ctl = Peer::connect_with(&daemon.socket, ANSI_DISPLAY | MULTIPLEX).await;
    ctl.send(Message::LayoutQuery(name.clone())).await;
    let Message::Layout(layout) = ctl.receive().await else {
        panic!("expected session layout");
    };
    let initial_pane = layout.windows[0].active_pane;

    let mut split = Peer::connect_with(&daemon.socket, ANSI_DISPLAY | MULTIPLEX).await;
    split
        .send(Message::SplitPane {
            session: name.clone(),
            pane_id: initial_pane,
            axis: SplitAxis::Horizontal,
        })
        .await;
    assert!(matches!(split.receive().await, Message::PaneCreated { .. }));

    let mut win = Peer::connect_with(&daemon.socket, ANSI_DISPLAY | MULTIPLEX).await;
    win.send(Message::NewWindow {
        session: name.clone(),
        title: "logs".into(),
    })
    .await;
    let Message::PaneCreated {
        pid: active_pid, ..
    } = win.receive().await
    else {
        panic!("expected PaneCreated for new window");
    };

    // Attach to the active pane and set an OSC 2 title from inside the shell.
    let (mut display, mut attached) = Display::attach(&daemon, &name, Size::DEFAULT).await;
    attached
        .input(b"printf '\\033]2;build-box\\007ready-%s\\n' title\r")
        .await;
    display.until(&mut attached, "ready-title").await;

    let details = list_details().await;
    assert_eq!(details.len(), 1);
    let entry = &details[0];
    assert_eq!(entry.name, name);
    assert_eq!(entry.pid, active_pid);
    assert_eq!(entry.windows, 2);
    assert_eq!(entry.panes, 3);
    assert_eq!(entry.attachments, 1);
    assert_eq!(entry.title, "build-box");
    #[cfg(target_os = "linux")]
    assert!(
        entry.cwd.starts_with('/'),
        "unexpected cwd: {:?}",
        entry.cwd
    );

    // Detaching updates attachment count to 0; legacy List remains compatible.
    attached.detach().await;
    let detached = list_details().await;
    assert_eq!(detached.len(), 1);
    assert_eq!(detached[0].attachments, 0);
    let legacy = daemon.list().await;
    assert_eq!(
        legacy,
        vec![SessionInfo {
            name: name.clone(),
            pid: active_pid,
        }]
    );
}

#[tokio::test]
async fn rename_session_preserves_attachments_resume_and_concurrent_splits() {
    use teatime_protocol::{MULTIPLEX, SESSION_RENAME};

    let daemon = Daemon::start().await;
    let old: Name = "old-box".parse().unwrap();
    let renamed: Name = "new-box".parse().unwrap();
    let other: Name = "other".parse().unwrap();
    daemon.create(&old).await;
    daemon.create(&other).await;

    // Requesting RenameSession without negotiating SESSION_RENAME fails.
    assert_error(
        daemon
            .request(Message::RenameSession {
                old: old.clone(),
                new: renamed.clone(),
            })
            .await,
        ErrorCode::Invalid,
    );

    let rename_req = |from: &Name, to: &Name| {
        let socket = daemon.socket.clone();
        let from = from.clone();
        let to = to.clone();
        async move {
            let mut peer = Peer::connect_with(&socket, ANSI_DISPLAY | SESSION_RENAME).await;
            peer.send(Message::RenameSession { old: from, new: to })
                .await;
            peer.receive().await
        }
    };

    // Attach to `old`, capture its verified identity, and rename while attached.
    let mut attached = Peer::connect_with(&daemon.socket, ATTACH_CAPABILITIES).await;
    attached
        .send(Message::Attach {
            name: old.clone(),
            size: Size::DEFAULT,
        })
        .await;
    let Message::AttachedIdentity(identity) = attached.receive().await else {
        panic!("expected attached identity");
    };
    let mut display = Display {
        terminal: vt100::Parser::new(Size::DEFAULT.rows(), Size::DEFAULT.cols(), 0),
        seq: None,
    };
    display.apply(attached.receive().await);
    attached
        .input(b"RENAME_STATE=kept; printf 'before-%s\\n' ok\r")
        .await;
    display.until(&mut attached, "before-ok").await;

    assert_eq!(rename_req(&old, &renamed).await, Message::Ok);
    // Idempotent self-rename succeeds; duplicate target and missing source fail cleanly.
    assert_eq!(rename_req(&renamed, &renamed).await, Message::Ok);
    assert_error(rename_req(&renamed, &other).await, ErrorCode::Exists);
    assert_error(rename_req(&old, &other).await, ErrorCode::Missing);

    // Existing attachment stays alive and verified ResumePane continues working by generation.
    attached
        .input(b"printf 'after-%s\\n' \"$RENAME_STATE\"\r")
        .await;
    display.until(&mut attached, "after-kept").await;
    attached.detach().await;

    let mut resumed = Peer::connect_with(&daemon.socket, ATTACH_CAPABILITIES).await;
    resumed
        .send(Message::ResumePane {
            identity,
            size: Size::DEFAULT,
        })
        .await;
    assert_eq!(resumed.receive().await, Message::AttachedIdentity(identity));
    assert!(matches!(
        resumed.receive().await,
        Message::Snapshot { seq: 0, .. }
    ));
    resumed.detach().await;

    // Layout query works under the new name and split panes publish cleanly under it.
    let mut ctl = Peer::connect_with(&daemon.socket, ANSI_DISPLAY | MULTIPLEX).await;
    ctl.send(Message::LayoutQuery(renamed.clone())).await;
    let Message::Layout(layout) = ctl.receive().await else {
        panic!("expected layout for renamed session");
    };
    assert_eq!(layout.session, renamed);
    let pane_id = layout.windows[0].active_pane;

    let mut split = Peer::connect_with(&daemon.socket, ANSI_DISPLAY | MULTIPLEX).await;
    split
        .send(Message::SplitPane {
            session: renamed.clone(),
            pane_id,
            axis: SplitAxis::Horizontal,
        })
        .await;
    assert!(matches!(split.receive().await, Message::PaneCreated { .. }));
}

#[tokio::test]
async fn new_auto_assigns_lowest_unused_short_shell_names_and_inherits_cwd() {
    use teatime_protocol::AUTO_SESSION_NAME;

    let daemon = Daemon::start().await;

    // Without AUTO_SESSION_NAME negotiation, NewAuto is rejected.
    assert_error(
        daemon.request(Message::NewAuto { source: None }).await,
        ErrorCode::Invalid,
    );

    let create_auto = |source: Option<PaneTarget>| {
        let socket = daemon.socket.clone();
        async move {
            let mut peer = Peer::connect_with(&socket, ANSI_DISPLAY | AUTO_SESSION_NAME).await;
            peer.send(Message::NewAuto { source }).await;
            match peer.receive().await {
                Message::SessionCreated(name) => name,
                other => panic!("expected SessionCreated, got {other:?}"),
            }
        }
    };

    let s1 = create_auto(None).await;
    let s2 = create_auto(None).await;
    let s3 = create_auto(None).await;
    assert_eq!(s1.to_string(), "shell-1");
    assert_eq!(s2.to_string(), "shell-2");
    assert_eq!(s3.to_string(), "shell-3");

    // Killing shell-2 frees that slot so the next NewAuto reuses shell-2.
    assert_eq!(daemon.request(Message::Kill(s2.clone())).await, Message::Ok);
    let reused = create_auto(Some(PaneTarget::Session(s1.clone()))).await;
    assert_eq!(reused.to_string(), "shell-2");
}
