use std::{
    fs::{self, DirBuilder, File},
    mem::MaybeUninit,
    os::{
        fd::{AsRawFd, FromRawFd},
        unix::{fs::DirBuilderExt, process::CommandExt},
    },
    path::PathBuf,
    process::{Child, Command, ExitStatus, Stdio},
    ptr,
    sync::atomic::{AtomicU32, Ordering},
    time::Duration,
};

use teatime_protocol::{
    ANSI_DISPLAY, ATTACH_CAPABILITIES, FrameReader, Incoming, Message, PaneIdentity, Size, VERSION,
    write_frame,
};
use teatime_unix::{PollFile, cvt};
use tokio::{
    io::AsyncWriteExt,
    net::{UnixListener, unix::OwnedWriteHalf},
    time::{sleep, timeout},
};

const WAIT: Duration = Duration::from_secs(4);
static SERIAL: AtomicU32 = AtomicU32::new(0);

struct Client {
    child: Child,
    directory: PathBuf,
    host: UnixListener,
    master: PollFile,
    slave: File,
    saved: libc::termios,
}

impl Client {
    fn start() -> Self {
        Self::start_with(|command, directory| {
            command
                .arg("--socket")
                .arg(directory.join("control.sock"))
                .args(["attach", "fixture"]);
        })
    }

    fn start_with(configure: impl FnOnce(&mut Command, &std::path::Path)) -> Self {
        let directory = loop {
            let path = std::env::temp_dir().join(format!(
                "teatime-client-{}-{}",
                std::process::id(),
                SERIAL.fetch_add(1, Ordering::Relaxed)
            ));
            match DirBuilder::new().mode(0o700).create(&path) {
                Ok(()) => break path,
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(error) => panic!("could not create fixture directory: {error}"),
            }
        };
        let socket = directory.join("control.sock");
        let host = UnixListener::bind(&socket).unwrap();
        let (master, slave) = open_pty();
        let saved = attributes(&slave);
        assert_ne!(saved.c_lflag & libc::ICANON, 0);
        let mut command = Command::new(env!("CARGO_BIN_EXE_teatime"));
        configure(&mut command, &directory);
        command
            .stdin(Stdio::from(slave.try_clone().unwrap()))
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        // SAFETY: The child exclusively uses stdin as its new controlling TTY.
        // Both operations are async-signal-safe and do not allocate.
        unsafe {
            command.pre_exec(|| {
                cvt(libc::setsid())?;
                cvt(libc::ioctl(libc::STDIN_FILENO, libc::TIOCSCTTY as _, 0))?;
                Ok(())
            });
        }
        let child = command.spawn().unwrap();
        Self {
            child,
            directory,
            host,
            master,
            slave,
            saved,
        }
    }

    async fn attach(&self, ansi: String) -> OwnedWriteHalf {
        let (stream, _) = timeout(WAIT, self.host.accept()).await.unwrap().unwrap();
        let (reader, mut writer) = stream.into_split();
        let mut reader = FrameReader::new(reader, Incoming::Requests);
        assert!(matches!(
            timeout(WAIT, reader.read()).await.unwrap().unwrap(),
            Some(Message::Hello {
                min: VERSION,
                max: VERSION,
                capabilities,
            }) if capabilities & ATTACH_CAPABILITIES == ATTACH_CAPABILITIES && capabilities & teatime_protocol::ALTERNATE_SCREEN == 0
        ));
        write_frame(
            &mut writer,
            &Message::Welcome {
                version: VERSION,
                capabilities: ATTACH_CAPABILITIES,
            },
        )
        .await
        .unwrap();
        assert!(matches!(
            timeout(WAIT, reader.read()).await.unwrap().unwrap(),
            Some(Message::Attach {
                size: Size::DEFAULT,
                ..
            })
        ));
        write_frame(
            &mut writer,
            &Message::AttachedIdentity(PaneIdentity {
                daemon: [1; 16],
                session: 1,
                pane_id: 1,
            }),
        )
        .await
        .unwrap();
        timeout(
            WAIT,
            write_frame(
                &mut writer,
                &Message::Snapshot {
                    seq: 0,
                    size: Size::DEFAULT,
                    ansi,
                },
            ),
        )
        .await
        .unwrap()
        .unwrap();
        writer
    }

    async fn read_through(&self, needle: &[u8]) {
        timeout(WAIT, async {
            let mut output = Vec::new();
            let mut chunk = [0; 4096];
            while !output.windows(needle.len()).any(|window| window == needle) {
                let count = self.master.read(&mut chunk).await.unwrap();
                assert!(count > 0);
                output.extend_from_slice(&chunk[..count]);
            }
        })
        .await
        .unwrap_or_else(|_| panic!("missing TTY output {needle:?}"));
    }

    async fn exit(&mut self) -> ExitStatus {
        timeout(WAIT, async {
            loop {
                if let Some(status) = self.child.try_wait().unwrap() {
                    return status;
                }
                sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap()
    }

    fn assert_restored(&self) {
        let current = attributes(&self.slave);
        assert_eq!(current.c_iflag, self.saved.c_iflag);
        assert_eq!(current.c_oflag, self.saved.c_oflag);
        assert_eq!(current.c_cflag, self.saved.c_cflag);
        assert_eq!(current.c_lflag, self.saved.c_lflag);
        assert_eq!(current.c_cc, self.saved.c_cc);
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        if self.child.try_wait().ok().flatten().is_none() {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
        let _ = fs::remove_dir_all(&self.directory);
    }
}

fn open_pty() -> (PollFile, File) {
    let (mut master, mut slave) = (-1, -1);
    let mut size = libc::winsize {
        ws_row: 24,
        ws_col: 80,
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    // SAFETY: openpty receives writable outputs and a valid winsize pointer.
    // Each returned descriptor becomes uniquely owned before another operation can fail.
    let (master, slave) = unsafe {
        cvt(libc::openpty(
            &mut master,
            &mut slave,
            ptr::null_mut(),
            ptr::null_mut(),
            &raw mut size,
        ))
        .unwrap();
        (File::from_raw_fd(master), File::from_raw_fd(slave))
    };
    // SAFETY: Both descriptors are live and fcntl receives the matching integer flags.
    unsafe {
        for file in [&master, &slave] {
            cvt(libc::fcntl(
                file.as_raw_fd(),
                libc::F_SETFD,
                libc::FD_CLOEXEC,
            ))
            .unwrap();
        }
        let flags = cvt(libc::fcntl(master.as_raw_fd(), libc::F_GETFL)).unwrap();
        cvt(libc::fcntl(
            master.as_raw_fd(),
            libc::F_SETFL,
            flags | libc::O_NONBLOCK,
        ))
        .unwrap();
    }
    (PollFile::new(master).unwrap(), slave)
}

fn attributes(tty: &File) -> libc::termios {
    let mut out = MaybeUninit::uninit();
    // SAFETY: The TTY descriptor is live and tcgetattr initializes out on success.
    unsafe {
        cvt(libc::tcgetattr(tty.as_raw_fd(), out.as_mut_ptr())).unwrap();
        out.assume_init()
    }
}

#[tokio::test]
async fn tty_rejects_an_old_daemon_before_sending_attach() {
    let mut client = Client::start();
    let (stream, _) = timeout(WAIT, client.host.accept()).await.unwrap().unwrap();
    let (reader, mut writer) = stream.into_split();
    let mut reader = FrameReader::new(reader, Incoming::Requests);
    assert!(
        matches!(timeout(WAIT, reader.read()).await.unwrap().unwrap(),
        Some(Message::Hello { capabilities, .. }) if capabilities & ATTACH_CAPABILITIES == ATTACH_CAPABILITIES)
    );
    write_frame(
        &mut writer,
        &Message::Welcome {
            version: VERSION,
            capabilities: ANSI_DISPLAY,
        },
    )
    .await
    .unwrap();
    assert_eq!(timeout(WAIT, reader.read()).await.unwrap().unwrap(), None);
    assert!(!client.exit().await.success());
    client.assert_restored();
}

#[tokio::test]
async fn truncated_daemon_frame_restores_tty_and_leaves_alternate_screen() {
    let mut client = Client::start();
    let mut writer = client.attach("initial-screen".into()).await;
    client.read_through(b"initial-screen").await;
    assert_eq!(attributes(&client.slave).c_lflag & libc::ICANON, 0);
    writer.write_all(b"\0\0\0\x0f\x0e\0").await.unwrap();
    drop(writer);
    client.read_through(b"\x1b[?1049l").await;
    assert_eq!(client.exit().await.code(), Some(1));
    client.assert_restored();
}

#[tokio::test]
async fn signal_restores_termios_before_blocked_screen_cleanup() {
    let mut client = Client::start();
    let _writer = client.attach("x".repeat(512 * 1024)).await;
    client.read_through(b"xxxxxxxxxxxxxxxx").await;
    assert_eq!(attributes(&client.slave).c_lflag & libc::ICANON, 0);
    // SAFETY: The positive PID belongs to the live child owned by Client.
    unsafe {
        cvt(libc::kill(
            client.child.id().try_into().unwrap(),
            libc::SIGTERM,
        ))
        .unwrap();
    }
    // Keep the master unread until the client has restored termios.
    timeout(Duration::from_millis(800), async {
        while attributes(&client.slave).c_lflag & libc::ICANON == 0 {
            sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    client.assert_restored();
    client.read_through(b"\x1b[?1049l").await;
    assert_eq!(client.exit().await.code(), Some(143));
}

#[tokio::test]
async fn ssh_attach_gets_a_fresh_snapshot_after_proxy_loss_without_replaying_input() {
    use std::{os::unix::fs::PermissionsExt as _, time::Instant};

    struct Daemon(Child);

    impl Drop for Daemon {
        fn drop(&mut self) {
            // SAFETY: this foreground daemon is the child owned by this guard.
            unsafe { libc::kill(self.0.id().try_into().unwrap(), libc::SIGTERM) };
            for _ in 0..100 {
                if self.0.try_wait().unwrap().is_some() {
                    return;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    let executable = env!("CARGO_BIN_EXE_teatime");
    let mut daemon = None;
    let mut client = Client::start_with(|command, directory| {
        let socket = directory.join("server.sock");
        let binary_dir = directory.join("bin");
        fs::create_dir(&binary_dir).unwrap();
        let script = binary_dir.join("ssh");
        fs::write(
            &script,
            r#"#!/bin/sh
set -eu
[ ! -f "$RECONNECT_FIXTURE/offline" ] || exit 255
echo $$ > "$RECONNECT_FIXTURE/ssh.pid"
exec "$RECONNECT_TEATIME" --socket "$RECONNECT_FIXTURE/server.sock" proxy
"#,
        )
        .unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o700)).unwrap();
        let private_environment = |command: &mut Command| {
            command
                .env("XDG_CONFIG_HOME", directory.join("config"))
                .env("XDG_STATE_HOME", directory.join("state"))
                .env("XDG_CACHE_HOME", directory.join("cache"))
                .env("XDG_RUNTIME_DIR", directory)
                .env("SHELL", "/bin/sh")
                .env_remove("ENV")
                .env_remove("BASH_ENV");
        };
        let mut server = Command::new(executable);
        private_environment(&mut server);
        daemon = Some(Daemon(
            server
                .arg("--socket")
                .arg(&socket)
                .args(["server", "run", "--scrollback", "300"])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .unwrap(),
        ));
        let deadline = Instant::now() + WAIT;
        while !socket.exists() {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(5));
        }
        let status = Command::new(executable)
            .arg("--socket")
            .arg(&socket)
            .args(["new", "fixture"])
            .status()
            .unwrap();
        assert!(status.success());
        private_environment(command);
        let path = std::env::join_paths(std::iter::once(binary_dir).chain(std::env::split_paths(
            &std::env::var_os("PATH").unwrap_or_default(),
        )))
        .unwrap();
        command
            .args([
                "-S",
                "ssh://fixture",
                "attach",
                "fixture",
                "--exclusive",
                "--timeout",
                "2s",
            ])
            .env("PATH", path)
            .env("RECONNECT_FIXTURE", directory)
            .env("RECONNECT_TEATIME", executable);
    });

    client.read_through(b"$ ").await;
    client
        .master
        .write_all(b"RECONNECT_VALUE=persistent; printf 'old-%s\\n' surface\r")
        .await
        .unwrap();
    client.read_through(b"old-surface").await;
    let list_sessions = || -> serde_json::Value {
        let out = Command::new(executable)
            .arg("--socket")
            .arg(client.directory.join("server.sock"))
            .args(["list", "--json"])
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        serde_json::from_slice(&out.stdout).unwrap()
    };
    let active_shells = |rows: &serde_json::Value| -> Vec<(String, u64)> {
        rows.as_array()
            .unwrap()
            .iter()
            .map(|r| {
                (
                    r["name"].as_str().unwrap().to_owned(),
                    r["pid"].as_u64().unwrap(),
                )
            })
            .collect()
    };
    let sessions = list_sessions();
    assert_eq!(sessions[0]["attachments"], 1);

    fs::write(client.directory.join("offline"), "").unwrap();
    let pid: libc::pid_t = fs::read_to_string(client.directory.join("ssh.pid"))
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    // SAFETY: the PID file identifies the fixture's live SSH proxy.
    assert_eq!(unsafe { libc::kill(pid, libc::SIGTERM) }, 0);
    client.read_through(b"Reconnecting to Teatime").await;
    // The split activates a different shell while the SSH proxy is offline.
    let split = Command::new(executable)
        .arg("--socket")
        .arg(client.directory.join("server.sock"))
        .args(["pane", "split", "fixture", "1", "right"])
        .output()
        .unwrap();
    assert!(split.status.success(), "{split:?}");
    let changed = list_sessions();
    assert_ne!(active_shells(&changed), active_shells(&sessions));
    assert_eq!(changed[0]["attachments"], 0);
    assert_eq!(changed[0]["panes"], 2);
    client
        .master
        .write_all(b"RECONNECT_VALUE=wrong\r")
        .await
        .unwrap();
    sleep(Duration::from_millis(500)).await;
    fs::remove_file(client.directory.join("offline")).unwrap();
    client.read_through(b"old-surface").await;
    // Resuming must neither follow nor change the session's active pane.
    let resumed = list_sessions();
    assert_eq!(active_shells(&resumed), active_shells(&changed));
    assert_eq!(resumed[0]["attachments"], 1);
    client
        .master
        .write_all(b"printf 'state=%s\\n' \"$RECONNECT_VALUE\"\r")
        .await
        .unwrap();
    client.read_through(b"state=persistent").await;
    client.master.write_all(b"\x1d").await.unwrap();
    client.read_through(b"\x1b[?1049l").await;
    assert_eq!(client.exit().await.code(), Some(0));
    client.assert_restored();

    drop(daemon);
}

#[tokio::test]
async fn viewer_scrolls_resizes_locally_and_reconnects_without_sending_input() {
    use teatime_protocol::{PaneTarget, READ_ONLY, SCROLLBACK_PAGE, ScrollbackPage};
    let mut client = Client::start_with(|command, directory| {
        command
            .arg("--socket")
            .arg(directory.join("control.sock"))
            .args(["attach", "--read-only", "fixture"]);
    });
    let identity = PaneIdentity {
        daemon: [7; 16],
        session: 8,
        pane_id: 9,
    };
    let caps = ATTACH_CAPABILITIES | READ_ONLY | SCROLLBACK_PAGE;
    for restart in [false, true] {
        let (stream, _) = timeout(WAIT, client.host.accept()).await.unwrap().unwrap();
        let (read, mut write) = stream.into_split();
        let mut reader = FrameReader::new(read, Incoming::Requests);
        assert!(
            matches!(timeout(WAIT, reader.read()).await.unwrap().unwrap(),
            Some(Message::Hello { capabilities, .. }) if capabilities & caps == caps)
        );
        write_frame(
            &mut write,
            &Message::Welcome {
                version: VERSION,
                capabilities: caps,
            },
        )
        .await
        .unwrap();
        let request = timeout(WAIT, reader.read())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert_eq!(
            request,
            if restart {
                Message::ResumeView(identity)
            } else {
                Message::View(PaneTarget::Session("fixture".parse().unwrap()))
            }
        );
        write_frame(&mut write, &Message::AttachedIdentity(identity))
            .await
            .unwrap();
        write_frame(
            &mut write,
            &Message::Snapshot {
                seq: 0,
                size: Size::new(35, 110).unwrap(),
                ansi: "live-output".into(),
            },
        )
        .await
        .unwrap();
        client.read_through(b"live-output").await;
        if restart {
            client.master.write_all(b"ignored\x1d").await.unwrap();
            assert_eq!(
                timeout(WAIT, reader.read()).await.unwrap().unwrap(),
                Some(Message::Detach)
            );
            write_frame(&mut write, &Message::Ok).await.unwrap();
            break;
        }
        let size = libc::winsize {
            ws_row: 12,
            ws_col: 45,
            ws_xpixel: 0,
            ws_ypixel: 0,
        };
        // SAFETY: the live slave is owned by this test and size is valid for TIOCSWINSZ.
        unsafe {
            cvt(libc::ioctl(
                client.slave.as_raw_fd(),
                libc::TIOCSWINSZ,
                &size,
            ))
            .unwrap();
        }
        client.read_through(b"live-output").await;
        client.master.write_all(b"test\r\x1b[5~").await.unwrap();
        assert!(matches!(
            timeout(WAIT, reader.read()).await.unwrap().unwrap(),
            Some(Message::ScrollbackPageQuery {
                target: PaneTarget::Pane(9),
                limit: 12,
                ..
            })
        ));
        write_frame(
            &mut write,
            &Message::ScrollbackPage(ScrollbackPage {
                first: 0,
                start: 0,
                live: 1,
                rows: vec!["before-view".into()],
                wrap_cols: None,
            }),
        )
        .await
        .unwrap();
        client.read_through(b"before-view").await;
        write_frame(
            &mut write,
            &Message::Update {
                seq: 1,
                ansi: "\rnext-output".into(),
            },
        )
        .await
        .unwrap();
        client.master.write_all(b"\x1b[F").await.unwrap();
        client.read_through(b"next-output").await;
    }
    assert!(client.exit().await.success());
    client.assert_restored();
}

#[tokio::test]
async fn read_only_never_falls_back_to_writable_attach() {
    let mut client = Client::start_with(|command, directory| {
        command
            .arg("--socket")
            .arg(directory.join("control.sock"))
            .args(["pane", "attach", "7", "--read-only"]);
    });
    let (stream, _) = timeout(WAIT, client.host.accept()).await.unwrap().unwrap();
    let (read, mut write) = stream.into_split();
    let mut reader = FrameReader::new(read, Incoming::Requests);
    assert!(
        matches!(timeout(WAIT, reader.read()).await.unwrap().unwrap(),
        Some(Message::Hello { capabilities, .. }) if capabilities & teatime_protocol::READ_ONLY != 0)
    );
    write_frame(
        &mut write,
        &Message::Welcome {
            version: VERSION,
            capabilities: ATTACH_CAPABILITIES | teatime_protocol::SCROLLBACK_PAGE,
        },
    )
    .await
    .unwrap();
    assert_eq!(timeout(WAIT, reader.read()).await.unwrap().unwrap(), None);
    assert!(!client.exit().await.success());
    client.assert_restored();
}
