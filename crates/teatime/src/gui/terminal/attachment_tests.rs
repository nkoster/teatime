use std::{path::PathBuf, time::Duration};

use teatime_protocol::{
    ANSI_DISPLAY, ErrorCode, HISTORY, MULTIPLEX, SCROLLBACK, SERVER_CONTROL, SplitAxis,
    WORKING_DIRECTORY,
};
use tokio::{
    runtime::Handle,
    time::{sleep, timeout},
};

use super::{rows::RenderedRow, *};
use crate::{
    client::{self, AttachTarget, Client, IO_TIMEOUT, Target},
    gui::layout::Session,
    storage::tests::Temp,
};

mod wheel;

async fn control(connection: &Connection, message: Message) -> Message {
    let mut client = Client::connect_with_timeout(
        &connection.target,
        ANSI_DISPLAY | MULTIPLEX | SERVER_CONTROL,
        IO_TIMEOUT,
    )
    .await
    .unwrap();
    client.send(message).await.unwrap();
    client.receive().await.unwrap()
}

async fn attach(connection: &Connection, session: &Session) -> Terminal {
    let mut terminal = Terminal::spawn(
        &Handle::current(),
        &egui::Context::default(),
        egui::ViewportId::ROOT,
        session,
        connection.clone(),
        Launch::Attach,
    );
    timeout(
        IO_TIMEOUT,
        terminal
            .display
            .wait_for(|d| matches!(d.status, Status::Attached)),
    )
    .await
    .unwrap()
    .unwrap();
    let display = terminal.display.borrow().clone();
    terminal.sync_attachment(&display);
    terminal
}

async fn fill(terminal: &mut Terminal, marker: &str) {
    let command = format!(
        "i=0; while [ $i -lt 50 ]; do echo {marker}; i=$((i+1)); done; printf 'done-%s\\n' {marker}\r"
    );
    terminal.send_raw(command.into_bytes());
    let done = format!("done-{marker}");
    timeout(
        IO_TIMEOUT,
        terminal.display.wait_for(|d| {
            d.screen
                .as_ref()
                .is_some_and(|s| s.contents().contains(&done))
        }),
    )
    .await
    .unwrap()
    .unwrap();
}

async fn check_reads(connection: &Connection, terminal: &mut Terminal, name: &Name, marker: &str) {
    let attachment = terminal.attachment().unwrap();
    let target = attachment.target(name.clone());
    let history = connection.history(target.clone(), 20).await.unwrap();
    let hits = connection
        .search(target, marker.into(), true, false, 100)
        .await
        .unwrap();
    terminal.scroll.move_lines(10);
    let req = terminal.scroll.request(24, 80).unwrap();
    assert_eq!(req.attachment, attachment);
    terminal.scroll_req.send_replace(Some(req));
    let page = timeout(
        IO_TIMEOUT,
        terminal.scroll_cache.wait_for(|p| p.request == Some(req)),
    )
    .await
    .unwrap()
    .unwrap()
    .clone();
    terminal.scroll.follow_live();
    assert!(
        history.contains(marker)
            && !hits.hits.is_empty()
            && page.rows.iter().any(|r| r
                .cells
                .iter()
                .map(vt100::Cell::contents)
                .collect::<String>()
                .contains(marker)),
        "attached {:?}, expected {marker}, history {history:?}, hits {}, page rows {}",
        attachment.pane_id,
        hits.hits.len(),
        page.rows.len()
    );
}

async fn start_session() -> (Temp, tokio::process::Child, Connection, Session) {
    let temp = Temp::new();
    let mut daemon = tokio::process::Command::new(std::env::current_exe().unwrap())
        .arg("::reads_follow_the_attached_pane_across_external_layout_changes")
        .current_dir(&temp.0)
        .env_clear()
        .env("TEATIME_TEST_PANE_SERVER", "1")
        .env("HOME", &temp.0)
        .env("SHELL", "/bin/sh")
        .env("PATH", "/usr/bin:/bin")
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let connection = Connection {
        target: Target::Local(temp.0.join("control.sock")),
        local_state: temp.0.clone(),
        auto_start: false,
        scrollback_lines: 10000,
    };
    timeout(IO_TIMEOUT, async {
        while connection.prepare().await.is_err() {
            assert!(daemon.try_wait().unwrap().is_none());
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    let session = Session {
        name: "gui-test".into(),
        host: None,
    };
    let name: Name = session.name.parse().unwrap();
    assert_eq!(
        control(&connection, Message::New(name.clone())).await,
        Message::Ok
    );
    (temp, daemon, connection, session)
}

#[tokio::test]
async fn reads_follow_the_attached_pane_across_external_layout_changes() {
    // Run the foreground server with an isolated, predictable interactive shell.
    if std::env::var_os("TEATIME_TEST_PANE_SERVER").is_some() {
        teatimed::serve(&std::env::current_dir().unwrap().join("control.sock"))
            .await
            .unwrap();
        return;
    }
    let (_temp, mut daemon, connection, session) = start_session().await;
    let name: Name = session.name.parse().unwrap();
    let mut first = attach(&connection, &session).await;
    let original = first.attachment().unwrap();
    let a = original.pane_id.unwrap();
    let Message::PaneCreated {
        window_id,
        pane_id: b,
        ..
    } = control(
        &connection,
        Message::SplitPane {
            session: name.clone(),
            pane_id: a,
            axis: SplitAxis::Horizontal,
        },
    )
    .await
    else {
        panic!("split failed")
    };
    let mut second = attach(&connection, &session).await;
    assert_eq!(second.attachment().unwrap().pane_id, Some(b));
    fill(&mut first, "ALPHA").await;
    fill(&mut second, "BRAVO").await;
    check_reads(&connection, &mut first, &name, "ALPHA").await;
    assert_eq!(
        control(
            &connection,
            Message::SelectPane {
                session: name.clone(),
                window_id,
                pane_id: a
            }
        )
        .await,
        Message::Ok
    );
    check_reads(&connection, &mut second, &name, "BRAVO").await;
    assert_eq!(
        control(
            &connection,
            Message::ClosePane {
                session: name.clone(),
                pane_id: a
            }
        )
        .await,
        Message::Ok
    );
    check_reads(&connection, &mut second, &name, "BRAVO").await;
    timeout(
        IO_TIMEOUT,
        first.display.wait_for(|d| d.attachment().is_none()),
    )
    .await
    .unwrap()
    .unwrap();
    let closed = original.target(name.clone());
    let err = connection.history(closed.clone(), 20).await.unwrap_err();
    assert_eq!(client::daemon_error_code(&err), Some(ErrorCode::Missing));
    let err = connection
        .search(closed, "BRAVO".into(), true, false, 10)
        .await
        .unwrap_err();
    assert_eq!(client::daemon_error_code(&err), Some(ErrorCode::Missing));
    first.scroll.move_lines(10);
    let req = first.scroll.request(24, 80).unwrap();
    let err = connection
        .scrollback_page(name.clone(), req)
        .await
        .unwrap_err();
    assert_eq!(client::daemon_error_code(&err), Some(ErrorCode::Missing));

    // Reattaching by name now selects B, even though the old view was on A.
    let mut reopened = attach(&connection, &session).await;
    assert_eq!(reopened.pane_id(), Some(b));
    assert_ne!(reopened.attachment(), second.attachment());
    check_reads(&connection, &mut reopened, &name, "BRAVO").await;
    assert_eq!(control(&connection, Message::Shutdown).await, Message::Ok);
    assert!(
        timeout(IO_TIMEOUT, daemon.wait())
            .await
            .unwrap()
            .unwrap()
            .success()
    );
}

#[tokio::test]
async fn reconnect_discards_old_reads_even_when_the_pane_id_is_reused() {
    use super::super::{FindState, ReadJob};

    let ctx = egui::Context::default();
    let viewport = egui::ViewportId::ROOT;
    let mut terminal = Terminal::spawn(
        &Handle::current(),
        &ctx,
        viewport,
        &Session {
            name: "test".into(),
            host: None,
        },
        Connection {
            target: Target::Local(PathBuf::new()),
            local_state: PathBuf::new(),
            auto_start: false,
            scrollback_lines: 100,
        },
        Launch::Attach,
    );
    let (tx, rx) = watch::channel(terminal.display.borrow().clone());
    terminal.display = rx;
    let updates = Updates {
        display: &tx,
        ctx: &ctx,
        viewport,
    };
    let projection = Projection::new();
    updates.publish_initial(&projection, Some(7));
    terminal.sync_attachment(&tx.borrow());
    let original = terminal.attachment().unwrap();
    let job = ReadJob {
        id: 1,
        window_id: 0,
        attachment: original,
    };
    let mut find = FindState {
        window_id: 0,
        query: "needle".into(),
        case_sensitive: false,
        regex: false,
        current: 0,
        focus: false,
        last_dispatched: None,
        job: job.id,
        results: None,
        error: None,
        pending_scroll: false,
    };
    assert!(find.next_search(Some(original)).is_some());
    assert!(find.next_search(Some(original)).is_none());
    find.results = Some(ServerSearchResults {
        total_scrollback: 10,
        screen_rows: 24,
        truncated: false,
        hits: vec![],
    });
    terminal.scroll.move_lines(5);
    let old = terminal.scroll.request(24, 80).unwrap();
    let row = Arc::new(RenderedRow::default());
    let page = Arc::new(ScrollbackCache {
        request: Some(old),
        live: 10,
        rows: vec![row; 34],
        includes_live: true,
        supported: true,
        ..Default::default()
    });
    terminal.scroll.update(&page, 24, 80);
    assert_eq!(terminal.scroll.top, Some(5));
    let (pages, rx) = watch::channel(Arc::clone(&page));
    terminal.scroll_cache = rx;
    assert!(job.is_current(terminal.attachment()));
    updates.reconnecting();
    assert!(!job.is_current(terminal.attachment()));
    updates.publish_initial(&projection, Some(7));
    terminal.sync_attachment(&tx.borrow());
    assert!(!job.is_current(terminal.attachment()));
    assert!(find.next_search(terminal.attachment()).is_some());
    assert!(find.results.is_none());
    assert!(terminal.scroll.top.is_none());
    assert!(terminal.scroll.page.rows.is_empty());
    terminal.scroll.move_lines(5);
    for supported in [true, false] {
        pages.send_replace(Arc::new(ScrollbackCache {
            supported,
            ..(*page).clone()
        }));
        let cache = terminal.cache_for(&tx.borrow());
        assert_eq!(cache.retained(), 0);
        let fresh = terminal.scroll.update(&cache, 24, 80).unwrap();
        assert_ne!(fresh, old);
        assert_eq!(Some(fresh.attachment), terminal.attachment());
    }
}

#[tokio::test]
async fn older_daemons_use_the_session_only_without_an_attached_id() {
    use teatime_protocol::{FrameReader, Incoming, VERSION, write_frame};
    use tokio::net::UnixListener;

    let temp = Temp::new();
    let path = temp.0.join("old.sock");
    let listener = UnixListener::bind(&path).unwrap();
    let connection = Connection {
        target: Target::Local(path),
        local_state: temp.0.clone(),
        auto_start: false,
        scrollback_lines: 100,
    };
    let name: Name = "old".parse().unwrap();
    let session = PaneTarget::Session(name.clone());
    let size = Size::DEFAULT;
    let slice = || Message::ScrollbackSlice {
        total_lines: 1,
        offset: 0,
        rows: vec!["old".into()],
    };
    let server = async {
        for (optional, request, response) in [
            (
                0,
                Message::Attach {
                    name: name.clone(),
                    size,
                },
                Message::Snapshot {
                    seq: 0,
                    size,
                    ansi: String::new(),
                },
            ),
            (
                HISTORY,
                Message::History {
                    name: name.clone(),
                    lines: 20,
                },
                Message::HistoryText("old".into()),
            ),
            (
                SCROLLBACK,
                Message::ScrollbackQuery {
                    target: session.clone(),
                    offset: 0,
                    limit: 20,
                },
                slice(),
            ),
            (
                SCROLLBACK,
                Message::SearchQuery {
                    target: session.clone(),
                    query: "old".into(),
                    flags: 0,
                    max_matches: 10,
                },
                Message::SearchResults {
                    total_scrollback: 1,
                    screen_rows: 24,
                    truncated: false,
                    hits: vec![],
                },
            ),
            (
                SCROLLBACK,
                Message::ScrollbackQuery {
                    target: session.clone(),
                    offset: 0,
                    limit: 128,
                },
                slice(),
            ),
            (
                SCROLLBACK,
                Message::ScrollbackQuery {
                    target: PaneTarget::Pane(7),
                    offset: 0,
                    limit: 128,
                },
                slice(),
            ),
        ] {
            let (socket, _) = listener.accept().await.unwrap();
            let (reader, mut writer) = socket.into_split();
            let mut reader = FrameReader::new(reader, Incoming::Requests);
            let Some(Message::Hello { capabilities, .. }) = reader.read().await.unwrap() else {
                panic!("missing hello")
            };
            write_frame(
                &mut writer,
                &Message::Welcome {
                    version: VERSION,
                    capabilities: capabilities & (ANSI_DISPLAY | optional),
                },
            )
            .await
            .unwrap();
            assert_eq!(reader.read().await.unwrap(), Some(request));
            write_frame(&mut writer, &response).await.unwrap();
        }
    };
    let client = async {
        let mut client = Client::connect_negotiated(
            &connection.target,
            ANSI_DISPLAY,
            WORKING_DIRECTORY,
            IO_TIMEOUT,
        )
        .await
        .unwrap();
        let initial = client
            .attach(&AttachTarget::Session(name.clone()), size)
            .await
            .unwrap();
        let attachment = Attachment {
            generation: 1,
            pane_id: initial.pane_id,
        };
        let target = attachment.target(name.clone());
        assert_eq!(target, session);
        assert_eq!(connection.history(target.clone(), 20).await.unwrap(), "old");
        assert_eq!(
            connection.history(target.clone(), 20).await.unwrap(),
            "old\n"
        );
        assert!(
            connection
                .search(target, "old".into(), false, false, 10)
                .await
                .unwrap()
                .hits
                .is_empty()
        );
        let mut view = ScrollViewport {
            attachment,
            ..Default::default()
        };
        view.move_lines(1);
        for id in [None, Some(7)] {
            view.attachment.pane_id = id;
            let (page, anchored) = connection
                .scrollback_page(name.clone(), view.request(24, 80).unwrap())
                .await
                .unwrap();
            assert!(!anchored);
            assert_eq!(page.rows, ["old"]);
        }
    };
    timeout(IO_TIMEOUT, async { tokio::join!(server, client) })
        .await
        .unwrap();
}
