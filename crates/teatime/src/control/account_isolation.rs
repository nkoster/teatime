//! Two accounts in a disposable Linux container with a shared group.
use super::*;
use crate::client::{self, Client, Target};
use teatime_protocol::{
    AGENT_IO, ANSI_DISPLAY, ErrorCode, FrameReader, Incoming, Message, Name, PaneInput, PaneTarget,
    Size, VERSION, write_frame,
};
use tokio::time::sleep;

const WAIT: Duration = Duration::from_secs(3);
const DAEMON: &str = "/fixture/daemon/control.sock";
const AGENT: &str = "/fixture/agent.sock";
const VIEW: &str = "/fixture/view.sock";
const GUI: &str = "/fixture/clients/gui.sock";
const SYNC: &str = "/fixture/sync";
const ENDPOINTS: [&str; 2] = [DAEMON, GUI];

#[tokio::test]
#[ignore = "run crates/teatime/tests/fixtures/account-isolation.sh with Docker"]
async fn two_uids() {
    timeout(Duration::from_secs(15), async {
        match effective_uid() {
            10001 => owner().await,
            10002 => other_account().await,
            uid => panic!("unexpected fixture UID {uid}"),
        }
    })
    .await
    .expect("account isolation timed out");
}

fn relax_mode(path: &Path, expected: u32, next: u32) {
    let stat = fs::symlink_metadata(path).unwrap();
    assert_eq!(stat.uid(), effective_uid());
    assert_eq!(stat.mode() & 0o7777, expected, "{}", path.display());
    fs::set_permissions(path, fs::Permissions::from_mode(next)).unwrap();
}

async fn owner() {
    let grant = format!("10002:shared:{AGENT}").parse().unwrap();
    let daemon = tokio::spawn(teatimed::serve_with_grants(
        Path::new(DAEMON),
        Default::default(),
        teatimed::Grants {
            agent: Some(grant),
            viewer: Some(format!("10002:shared,logs:{VIEW}").parse().unwrap()),
        },
    ));
    let (tx, mut actions) = mpsc::channel(1);
    let gui = ControlServer::start(
        &tokio::runtime::Handle::current(),
        Arc::new(ClientMeta {
            id: "fixture".into(),
            label: None,
            windows: 1.into(),
            socket: GUI.into(),
        }),
        tx,
        Arc::new(|| {}),
    )
    .unwrap();
    while !Path::new(DAEMON).exists() {
        assert!(!daemon.is_finished());
        sleep(Duration::from_millis(10)).await;
    }
    let target = Target::Local(DAEMON.into());
    assert!(client::query_status(&target, WAIT).await.unwrap().is_some());
    let info = query_client(Path::new(GUI), WAIT).await.unwrap();

    // Even the owner has the wrong UID on the agent endpoint.
    assert_eq!(fs::metadata(AGENT).unwrap().mode() & 0o777, 0o620);
    rejected(AGENT, &hello().encode().unwrap()).await;
    let shared = "shared".parse::<Name>().unwrap();
    for name in [
        shared.clone(),
        "private".parse().unwrap(),
        "logs".parse().unwrap(),
    ] {
        assert_eq!(
            Client::request(&target, Message::New(name)).await.unwrap(),
            Message::Ok
        );
    }
    probe_owner_shell(&target).await;

    let listener = UnixListener::bind(SYNC).unwrap();
    fs::set_permissions(SYNC, fs::Permissions::from_mode(0o620)).unwrap();
    let (mut peer, _) = listener.accept().await.unwrap();
    assert_eq!(peer.peer_cred().unwrap().uid(), 10002);

    // Advance only after both probes at the previous protection level finished.
    assert_eq!(peer.read_u8().await.unwrap(), 1);
    for path in ENDPOINTS {
        relax_mode(Path::new(path).parent().unwrap(), 0o700, 0o710);
    }
    peer.write_u8(2).await.unwrap();
    assert_eq!(peer.read_u8().await.unwrap(), 2);
    for path in ENDPOINTS {
        relax_mode(Path::new(path), 0o600, 0o620);
    }
    peer.write_u8(3).await.unwrap();
    assert_eq!(peer.read_u8().await.unwrap(), 3);

    assert!(actions.is_empty());
    Client::request(&target, Message::Kill(shared.clone()))
        .await
        .unwrap();
    Client::request(&target, Message::New(shared))
        .await
        .unwrap();
    peer.write_u8(4).await.unwrap();
    assert_eq!(peer.read_u8().await.unwrap(), 4);
    assert_eq!(
        client::query_status(&target, WAIT)
            .await
            .unwrap()
            .unwrap()
            .session_count,
        3
    );
    assert_eq!(query_client(Path::new(GUI), WAIT).await.unwrap(), info);
    let (result, ()) = tokio::join!(
        dispatch_to_client(&info, Action::SidebarToggle, WAIT),
        async {
            let command = actions.recv().await.unwrap();
            assert_eq!(command.action, Action::SidebarToggle);
            command.reply.send(Ok(())).unwrap();
        }
    );
    result.unwrap();
    client::request_shutdown(&target, WAIT).await.unwrap();
    daemon.await.unwrap().unwrap();
    assert!(!Path::new(AGENT).exists());
    assert!(!Path::new(VIEW).exists());
    drop(gui);
    assert!(!Path::new(GUI).exists());
}

async fn other_account() {
    let mut sync = loop {
        match UnixStream::connect(SYNC).await {
            Ok(stream) => break stream,
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::PermissionDenied
                ) =>
            {
                sleep(Duration::from_millis(10)).await;
            }
            Err(e) => panic!("fixture synchronization failed: {e}"),
        }
    };
    assert_eq!(sync.peer_cred().unwrap().uid(), 10001);

    // First the directory blocks lookup. Then lookup succeeds but Linux
    // still requires write permission on the socket itself to connect.
    for phase in 1..=2 {
        for path in ENDPOINTS {
            let stat = fs::symlink_metadata(path);
            if phase == 1 {
                assert_eq!(stat.unwrap_err().kind(), io::ErrorKind::PermissionDenied);
            } else {
                assert!(stat.unwrap().file_type().is_socket());
            }
            let err = UnixStream::connect(path).await.unwrap_err();
            assert_eq!(err.kind(), io::ErrorKind::PermissionDenied, "{path}");
        }
        sync.write_u8(phase).await.unwrap();
        assert_eq!(sync.read_u8().await.unwrap(), phase + 1);
    }

    // Bypass the client checks with valid raw requests. The listeners must
    // close without returning even one byte or dispatching a GUI action.
    rejected(DAEMON, &hello().encode().unwrap()).await;
    for request in [
        ControlRequest::Info,
        ControlRequest::Dispatch {
            action: Action::SidebarToggle,
        },
    ] {
        let mut frame = Vec::new();
        write_json(&mut frame, &request).await.unwrap();
        rejected(GUI, &frame).await;
    }

    // Now use the real clients against the same reachable foreign listeners.
    let target = Target::Local(DAEMON.into());
    denied(client::query_status(&target, WAIT).await.unwrap_err());
    denied(
        client::start_local_with_timeout(Path::new(DAEMON), Path::new("/fixture"), false, WAIT)
            .await
            .unwrap_err(),
    );
    denied(client::proxy(Path::new(DAEMON), WAIT).await.unwrap_err());
    denied(query_client(Path::new(GUI), WAIT).await.unwrap_err());
    let stream = UnixStream::connect(GUI).await.unwrap();
    denied(
        dispatch_on_stream(stream, Action::SidebarToggle, WAIT)
            .await
            .unwrap_err(),
    );
    check_agent_access().await;
    let original = check_viewer_access().await;
    sync.write_u8(3).await.unwrap();
    assert_eq!(sync.read_u8().await.unwrap(), 4);
    // The owner replaced the session with a new one of the same name.
    for target in [
        PaneTarget::Session("shared".parse().unwrap()),
        PaneTarget::Pane(4),
    ] {
        assert!(matches!(
            request(capture(target)).await,
            Message::Error {
                code: ErrorCode::Missing,
                ..
            }
        ));
    }
    for request in [
        Message::ResumeView(original),
        Message::View(PaneTarget::Session("shared".parse().unwrap())),
    ] {
        assert_view_denied(request, ErrorCode::Missing).await;
    }
    sync.write_u8(4).await.unwrap();
}

fn denied(error: io::Error) {
    assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
    assert_eq!(error.to_string(), "peer UID differs from effective UID");
}

async fn rejected(path: &str, frame: &[u8]) {
    let mut stream = UnixStream::connect(path).await.unwrap();
    assert_eq!(stream.peer_cred().unwrap().uid(), 10001);
    // Peer verification may close the connection before the first write.
    if let Err(e) = stream.write_all(frame).await {
        assert!(matches!(
            e.kind(),
            io::ErrorKind::BrokenPipe | io::ErrorKind::ConnectionReset
        ));
        return;
    }
    match stream.read(&mut [0]).await {
        Ok(0) => {}
        Err(e) if e.kind() == io::ErrorKind::ConnectionReset => {}
        result => panic!("{path} did not reject the foreign request: {result:?}"),
    }
}

fn hello() -> Message {
    Message::Hello {
        min: VERSION,
        max: VERSION,
        capabilities: u32::MAX,
    }
}

fn capture(target: PaneTarget) -> Message {
    Message::Capture {
        target,
        history: true,
        offset: 0,
        limit: 100,
    }
}

// Exercise the same-UID risk via a real PTY before changing any permissions.
// An agent able to type into this shell would inherit access to both endpoints.
async fn probe_owner_shell(target: &Target) {
    let probe = format!(
        "python3 -c 'import socket; [socket.socket(socket.AF_UNIX).connect(p) for p in [\"{DAEMON}\",\"{GUI}\"]]' && touch /fixture/connected"
    );
    for input in [PaneInput::Text(probe), PaneInput::Key("enter".into())] {
        let mut client = Client::connect_with_timeout(target, ANSI_DISPLAY | AGENT_IO, WAIT)
            .await
            .unwrap();
        client
            .send(Message::SendPaneInput { pane_id: 1, input })
            .await
            .unwrap();
        assert_eq!(client.receive().await.unwrap(), Message::Ok);
    }
    timeout(WAIT, async {
        while !Path::new("/fixture/connected").exists() {
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("owner shell could not open both private sockets");
}

// Send requests regardless of negotiated features, as an untrusted client can.
async fn request(message: Message) -> Message {
    let mut stream = UnixStream::connect(AGENT).await.unwrap();
    let (read, mut write) = stream.split();
    let mut reader = FrameReader::new(read, Incoming::Responses);
    write_frame(&mut write, &hello()).await.unwrap();
    assert_eq!(
        reader.read().await.unwrap(),
        Some(Message::Welcome {
            version: VERSION,
            capabilities: ANSI_DISPLAY | AGENT_IO,
        })
    );
    write_frame(&mut write, &message).await.unwrap();
    reader.read().await.unwrap().unwrap()
}

async fn check_agent_access() {
    let agent = Path::new(AGENT);
    assert!(
        matches!(Client::connect_agent(agent, 10003, WAIT).await, Err(e) if e.kind() == io::ErrorKind::PermissionDenied)
    );
    let shared = "shared".parse::<Name>().unwrap();
    let mut client = Client::connect_agent(agent, 10001, WAIT).await.unwrap();
    client
        .send(capture(PaneTarget::Session(shared.clone())))
        .await
        .unwrap();
    let result = client.receive().await.unwrap();
    assert!(matches!(&result, Message::ScrollbackSlice { rows, .. } if !rows.is_empty()));
    assert!(matches!(
        request(capture(PaneTarget::Pane(1))).await,
        Message::ScrollbackSlice { .. }
    ));
    let missing = request(capture(PaneTarget::Pane(999))).await;
    assert!(matches!(
        missing,
        Message::Error {
            code: ErrorCode::Missing,
            ..
        }
    ));
    for target in [
        PaneTarget::Session("private".parse().unwrap()),
        PaneTarget::Pane(2),
        PaneTarget::Pane(3),
    ] {
        assert_eq!(request(capture(target)).await, missing);
    }
    let size = Size::new(20, 70).unwrap();
    for command in [
        Message::SendPaneInput {
            pane_id: 1,
            input: PaneInput::Text("echo forbidden".into()),
        },
        Message::SendPaneInput {
            pane_id: 1,
            input: PaneInput::Key("enter".into()),
        },
        Message::Attach {
            name: shared.clone(),
            size,
        },
        Message::AttachPane { pane_id: 1, size },
        Message::Resize(size),
        Message::New("other".parse().unwrap()),
        Message::NewAuto { source: None },
        Message::RenameSession {
            old: shared.clone(),
            new: "hijacked".parse().unwrap(),
        },
        Message::List,
        Message::ListDetails,
        Message::View(PaneTarget::Pane(1)),
        Message::Status,
        Message::Shutdown,
        Message::History {
            name: shared.clone(),
            lines: 1,
        },
        Message::LayoutQuery(shared.clone()),
        Message::ClosePane {
            session: shared.clone(),
            pane_id: 1,
        },
        Message::Kill(shared),
    ] {
        assert!(matches!(
            request(command).await,
            Message::Error {
                code: ErrorCode::Invalid,
                ..
            }
        ));
    }
}

async fn viewer() -> Client {
    use teatime_protocol::{
        ATTACH_CAPABILITIES, AUTO_SESSION_NAME, READ_ONLY, SCROLLBACK_PAGE, SERVER_CONTROL,
        SESSION_INFO, SESSION_RENAME,
    };
    let client = Client::connect_pinned(
        Path::new(VIEW),
        10001,
        ATTACH_CAPABILITIES | READ_ONLY | SCROLLBACK_PAGE,
        AGENT_IO | SERVER_CONTROL | SESSION_INFO | SESSION_RENAME | AUTO_SESSION_NAME,
        WAIT,
    )
    .await
    .unwrap();
    assert!(!client.supports(AGENT_IO));
    assert!(!client.supports(SERVER_CONTROL));
    assert!(!client.supports(SESSION_INFO));
    assert!(!client.supports(SESSION_RENAME));
    assert!(!client.supports(AUTO_SESSION_NAME));
    client
}

async fn assert_view_denied(request: Message, expected: ErrorCode) {
    let mut client = viewer().await;
    client.send(request).await.unwrap();
    assert_eq!(
        client::daemon_error_code(&client.receive().await.unwrap_err()),
        Some(expected)
    );
}

async fn check_viewer_access() -> teatime_protocol::PaneIdentity {
    use crate::client::AttachTarget;
    use teatime_protocol::ScrollbackPosition;
    let shared = "shared".parse::<Name>().unwrap();
    let size = Size::new(3, 10).unwrap();
    for target in [
        PaneTarget::Pane(2),
        PaneTarget::Session("private".parse().unwrap()),
    ] {
        assert_view_denied(Message::View(target), ErrorCode::Missing).await;
    }
    for request in [
        Message::Attach {
            name: shared.clone(),
            size,
        },
        Message::SendPaneInput {
            pane_id: 1,
            input: PaneInput::Key("enter".into()),
        },
        Message::Kill(shared.clone()),
        Message::ClosePane {
            session: shared.clone(),
            pane_id: 1,
        },
        Message::Shutdown,
    ] {
        assert_view_denied(request, ErrorCode::Invalid).await;
    }
    let page = |id| Message::ScrollbackPageQuery {
        target: PaneTarget::Pane(id),
        position: ScrollbackPosition::BeforeLive(1),
        before: 0,
        limit: 3,
    };
    let mut live = viewer().await;
    let first = live
        .attach(&AttachTarget::Session(shared), size)
        .await
        .unwrap();
    assert_eq!(first.size, Size::DEFAULT);
    live.send(page(1)).await.unwrap();
    assert!(matches!(
        live.receive().await.unwrap(),
        Message::ScrollbackPage(_)
    ));
    live.send(page(2)).await.unwrap();
    assert_eq!(
        client::daemon_error_code(&live.receive().await.unwrap_err()),
        Some(ErrorCode::Invalid)
    );
    for command in [
        Message::Input(b"touch forbidden\r".to_vec()),
        Message::Resize(size),
        Message::Detach,
    ] {
        let mut live = viewer().await;
        let resumed = live
            .attach(&AttachTarget::Resume(first.identity), size)
            .await
            .unwrap();
        assert_eq!(resumed.size, Size::DEFAULT);
        let detach = matches!(command, Message::Detach);
        live.send(command).await.unwrap();
        if detach {
            assert_eq!(live.receive().await.unwrap(), Message::Ok);
        } else {
            assert_eq!(
                client::daemon_error_code(&live.receive().await.unwrap_err()),
                Some(ErrorCode::Invalid)
            );
        }
    }
    first.identity
}
