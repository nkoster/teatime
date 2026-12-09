use std::{
    fs::{self, DirBuilder},
    io,
    os::unix::fs::{DirBuilderExt, MetadataExt},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::atomic::{AtomicU32, Ordering},
    time::{Duration, Instant},
};

use teatime_protocol::{
    ANSI_DISPLAY, ErrorCode, FrameReader, Incoming, MAX_REQUEST, Message, Name, SessionInfo, Size,
    VERSION, write_frame,
};
use tokio::{
    io::AsyncWriteExt,
    net::{
        UnixStream,
        unix::{OwnedReadHalf, OwnedWriteHalf},
    },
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
        let child = daemon_command(&socket, &directory).spawn().unwrap();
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
        let mut peer = Self::open(path).await;
        peer.send(Message::hello()).await;
        assert_eq!(
            peer.receive().await,
            Message::Welcome {
                version: VERSION,
                capabilities: ANSI_DISPLAY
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
        let mut peer = Peer::connect(&daemon.socket).await;
        peer.send(Message::Attach {
            name: name.clone(),
            size,
        })
        .await;
        let mut display = Self {
            terminal: vt100::Parser::new(size.rows(), size.cols(), 0),
            seq: None,
        };
        let first = peer.receive().await;
        assert!(matches!(first, Message::Snapshot { seq: 0, size: actual, .. } if actual == size));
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
    drop(peer);

    // Independent clients are allowed on independent sessions.
    let (_other_display, mut other_peer) = Display::attach(&daemon, &other, Size::DEFAULT).await;
    other_peer.detach().await;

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
    peer.input(b"sh -c 'printf \"foreground-%s\\n\" \"$$\"; exec sleep 30'\r")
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
    .unwrap();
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
