//! Exercise wheel routing through egui, including the daemon's display projection.

use super::*;
use egui::{Event, Modifiers, MouseWheelUnit, PointerButton, Rect, pos2, vec2};
use teatime_protocol::{ALTERNATE_SCREEN, Incoming, KEYBOARD_MODES, ScrollbackPosition};

fn wheel(unit: MouseWheelUnit, y: f32, modifiers: Modifiers) -> Event {
    Event::MouseWheel {
        unit,
        delta: vec2(0.0, y),
        phase: egui::TouchPhase::Move,
        modifiers,
        source: egui::MouseWheelSource::Wheel,
    }
}

fn lines(y: f32) -> Event {
    wheel(MouseWheelUnit::Line, y, Modifiers::NONE)
}

#[derive(Default)]
struct Desktop {
    ctx: egui::Context,
    config: Config,
    pane_drag: bool,
}

impl Desktop {
    fn frame(&self, panes: &mut [&mut Terminal], events: Vec<Event>) {
        let bounds = Rect::from_min_size(egui::Pos2::ZERO, vec2(800., 360.));
        let mut input = egui::RawInput {
            screen_rect: Some(bounds),
            events,
            ..Default::default()
        };
        crate::gui::filter_wheel_motion(&mut input);
        let width = bounds.width() / panes.len() as f32;
        let split = panes.len() > 1;
        let mut output = self.ctx.run_ui(input, |ui| {
            for (index, pane) in panes.iter_mut().enumerate() {
                let rect = Rect::from_min_size(
                    pos2(index as f32 * width, 0.),
                    vec2(width, bounds.height()),
                );
                let mut child = ui.new_child(egui::UiBuilder::new().id_salt(index).max_rect(rect));
                let style = Presentation {
                    #[cfg(target_os = "linux")]
                    batch: None,
                    config: &self.config,
                    theme: config::fallback_theme(true),
                    chrome: Chrome::new(true),
                    opacity: 1.0,
                    active: index == 0,
                    accept_input: true,
                    pane_drag: self.pane_drag,
                    is_split: split,
                    find_open: false,
                    pane_number: None,
                    search: None,
                    search_total_scrollback: None,
                };
                let (response, _) = pane.show(&mut child, rect, &style);
                if split {
                    assert_eq!(response.has_focus(), index == 0);
                }
            }
        });
        output.textures_delta.clear();
    }
}

struct Pane {
    terminal: Terminal,
    display: watch::Sender<Display>,
    inbox: mpsc::Receiver<(u64, Vec<u8>)>,
}

impl Pane {
    fn new(desktop: &Desktop) -> Self {
        let mut terminal = Terminal::spawn(
            &Handle::current(),
            &desktop.ctx,
            egui::ViewportId::ROOT,
            &Session {
                name: "wheel".into(),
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
        let (display, receiver) = watch::channel(terminal.display.borrow().clone());
        terminal.display = receiver;
        let (input, inbox) = mpsc::channel(INPUT_QUEUE);
        terminal.input = input;
        let mut pane = Self {
            terminal,
            display,
            inbox,
        };
        pane.project("\x1b[?1049h");
        pane
    }

    fn project(&mut self, modes: &str) {
        let size = Size::new(12, 40).unwrap();
        let mut daemon = teatimed::terminal::Terminal::new(size);
        daemon.advance(modes.as_bytes(), false);
        let frame = Message::Snapshot {
            seq: 0,
            size,
            ansi: daemon.snapshot(),
        }
        .encode()
        .unwrap();
        let mut projection = Projection::new();
        projection
            .apply(
                Message::decode_with_capabilities(
                    &frame[4..],
                    Incoming::Responses,
                    ALTERNATE_SCREEN | KEYBOARD_MODES,
                )
                .unwrap(),
            )
            .unwrap();
        self.display.send_modify(|d| {
            d.status = Status::Attached;
            d.screen = Some(Arc::new(projection.parser.screen().clone()));
        });
    }

    fn expect(&mut self, expected: &[u8]) {
        if !expected.is_empty() {
            assert_eq!(self.inbox.try_recv().unwrap().1, expected);
        }
        assert!(self.inbox.is_empty());
        assert!(self.terminal.scroll_req.borrow().is_none());
    }
}

#[tokio::test]
async fn wheel_batches_use_projected_modes_and_respect_the_queue_limit() {
    let desktop = Desktop::default();
    let mut pane = Pane::new(&desktop);
    desktop.frame(
        &mut [&mut pane.terminal],
        vec![Event::PointerMoved(pos2(40., 40.))],
    );
    for (modes, up, down) in [
        ("", b"\x1b[A", b"\x1b[B"),
        ("\x1b[?1h", b"\x1bOA", b"\x1bOB"),
        ("\x1b[?1h\x1b[>4;2m", b"\x1bOA", b"\x1bOB"),
        ("\x1b[?1h\x1b[>1u", b"\x1b[A", b"\x1b[B"),
    ] {
        pane.project(&format!("\x1b[?1049h{modes}"));
        for (event, expected) in [
            (lines(1.), up.repeat(3)),
            (
                wheel(MouseWheelUnit::Page, -0.5, Modifiers::NONE),
                down.repeat(6),
            ),
            (lines(-1e9), down.repeat(12)),
            (lines(1e9), up.repeat(12)),
        ] {
            desktop.frame(&mut [&mut pane.terminal], vec![event]);
            pane.expect(&expected);
        }
    }
    let mut horizontal = lines(0.);
    if let Event::MouseWheel { delta, .. } = &mut horizontal {
        delta.x = 2.;
    }
    desktop.frame(
        &mut [&mut pane.terminal],
        vec![
            horizontal,
            lines(f32::NAN),
            lines(f32::INFINITY),
            lines(f32::NEG_INFINITY),
        ],
    );
    pane.expect(&[]);
    desktop.frame(&mut [&mut pane.terminal], vec![lines(1.); INPUT_QUEUE + 1]);
    assert!(pane.terminal.input_notice.is_some());
    for _ in 0..INPUT_QUEUE {
        assert_eq!(pane.inbox.try_recv().unwrap().1, b"\x1b[A".repeat(3));
    }
    desktop.frame(&mut [&mut pane.terminal], vec![]);
    pane.expect(&[]);
}

#[tokio::test]
async fn fractional_motion_is_signed_and_scoped_to_the_hovered_pane_and_attachment() {
    let desktop = Desktop::default();
    let mut left = Pane::new(&desktop);
    let mut right = Pane::new(&desktop);
    let settings = &desktop.config.terminal;
    let half = settings.font_size * settings.line_height / 2.;
    let frame = |left: &mut Pane, right: &mut Pane, x, y| {
        desktop.frame(
            &mut [&mut left.terminal, &mut right.terminal],
            vec![
                Event::PointerMoved(pos2(x, 40.)),
                wheel(MouseWheelUnit::Point, y, Modifiers::NONE),
            ],
        );
    };
    desktop.frame(&mut [&mut left.terminal, &mut right.terminal], vec![]);
    frame(&mut left, &mut right, 440., -half);
    frame(&mut left, &mut right, 40., -half);
    left.expect(&[]);
    right.expect(&[]);
    frame(&mut left, &mut right, 440., -half);
    right.expect(b"\x1b[B");
    frame(&mut left, &mut right, 40., half);
    frame(&mut left, &mut right, 40., half);
    left.expect(&[]);
    left.display.send_modify(|d| d.generation += 1);
    frame(&mut left, &mut right, 40., half);
    left.expect(&[]);
    left.project("\x1b[?1h");
    desktop.frame(&mut [&mut left.terminal, &mut right.terminal], vec![]);
    left.project("\x1b[?1049h");
    frame(&mut left, &mut right, 40., half);
    left.expect(&[]);
    frame(&mut left, &mut right, 40., half);
    left.expect(b"\x1b[A");
}

#[tokio::test]
async fn tracking_and_input_guards_never_fall_through_to_arrows() {
    let mut desktop = Desktop::default();
    let mut pane = Pane::new(&desktop);
    let corner = f32::from(desktop.config.appearance.padding) + 1.;
    let pos = pos2(corner, corner);
    let frame = |desktop: &Desktop, pane: &mut Pane, events| {
        desktop.frame(&mut [&mut pane.terminal], events)
    };
    frame(&desktop, &mut pane, vec![Event::PointerMoved(pos)]);
    pane.project("\x1b[?1049h\x1b[?1000h\x1b[?1006h");
    for (delta, expected) in [(1., b"\x1b[<64;1;1M"), (-1., b"\x1b[<65;1;1M")] {
        frame(&desktop, &mut pane, vec![lines(delta)]);
        pane.expect(expected);
    }
    let shift = wheel(MouseWheelUnit::Line, 1., Modifiers::SHIFT);
    frame(&desktop, &mut pane, vec![shift.clone()]);
    desktop.config.terminal.mouse_reporting = false;
    frame(&desktop, &mut pane, vec![lines(1.)]);
    pane.project("\x1b[?1049h");
    frame(&desktop, &mut pane, vec![lines(1.)]);
    desktop.config.terminal.mouse_reporting = true;
    desktop.pane_drag = true;
    frame(&desktop, &mut pane, vec![lines(1.)]);
    desktop.pane_drag = false;
    frame(
        &desktop,
        &mut pane,
        vec![
            shift.clone(),
            wheel(MouseWheelUnit::Line, -1., Modifiers::CTRL),
        ],
    );
    let button = |pressed| Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    frame(&desktop, &mut pane, vec![button(true)]);
    frame(
        &desktop,
        &mut pane,
        vec![Event::PointerMoved(pos2(100., 40.)), lines(1.)],
    );
    assert!(pane.terminal.selection.as_ref().is_some_and(|s| s.dragging));
    frame(&desktop, &mut pane, vec![button(false)]);
    frame(
        &desktop,
        &mut pane,
        vec![Event::Paste("one\ntwo".into()), lines(-1.)],
    );
    assert!(pane.terminal.confirming_paste());
    pane.expect(&[]);

    pane.terminal.paste = None;
    pane.project("\x1b[?1h\x1b[?1000h");
    frame(&desktop, &mut pane, vec![shift]);
    assert_eq!(
        pane.terminal.scroll.requested,
        Some(ScrollbackPosition::BeforeLive(3))
    );
    // A primary-screen pager can request application cursor keys without switching buffers.
    pane.project("\x1b[?1h");
    frame(&desktop, &mut pane, vec![lines(1.)]);
    assert_eq!(
        pane.terminal.scroll.requested,
        Some(ScrollbackPosition::BeforeLive(6))
    );
    assert!(pane.inbox.is_empty());
}

async fn wait_for_screen(terminal: &mut Terminal, matches: impl Fn(&Screen) -> bool) {
    let received = matches!(
        timeout(
            IO_TIMEOUT,
            terminal
                .display
                .wait_for(|d| d.screen.as_deref().is_some_and(&matches))
        )
        .await,
        Ok(Ok(_))
    );
    assert!(
        received,
        "unexpected screen:\n{}",
        terminal
            .display
            .borrow()
            .screen
            .as_ref()
            .unwrap()
            .contents()
    );
}

#[tokio::test]
async fn pager_wheel_navigation_survives_resize_and_reattach_then_returns_to_history() {
    // The isolated shell runs with PATH=/usr/bin:/bin and a private HOME.
    if !std::path::Path::new("/usr/bin/less").is_file() {
        eprintln!("SKIP pager wheel test: missing less");
        return;
    }
    let (temp, mut daemon, connection, session) = start_session().await;
    let desktop = Desktop::default();
    let mut terminal = attach(&connection, &session).await;
    desktop.frame(
        &mut [&mut terminal],
        vec![Event::PointerMoved(pos2(40., 40.))],
    );
    fill(&mut terminal, "SHELL_HISTORY").await;
    let pager = |screen: &Screen| screen.alternate_screen() && screen.application_cursor();
    let top = |screen: &Screen| pager(screen) && screen.contents().contains("Line001");
    let middle = |screen: &Screen| {
        let contents = screen.contents();
        pager(screen) && !contents.contains("Line001") && contents.contains("Line010")
    };
    for (command, file) in [("less", "sample.txt"), ("glow -p", "sample.md")] {
        if command == "glow -p" && !std::path::Path::new("/usr/bin/glow").is_file() {
            eprintln!("SKIP Markdown pager: missing glow");
            continue;
        }
        let body: String = (1..=100)
            .map(|i| format!("Line{i:03} sample text\n\n"))
            .collect();
        std::fs::write(temp.0.join(file), body).unwrap();
        terminal.send_raw(format!(
            "{command} {file}; stty -echo; printf 'back-%s\\n' {file}; IFS= read -r keys; stty echo; printf 'keys=<%s>\\n' \"$keys\"\r"
        ).into_bytes());
        wait_for_screen(&mut terminal, top).await;
        desktop.frame(&mut [&mut terminal], vec![lines(-2.)]);
        wait_for_screen(&mut terminal, middle).await;
        assert!(terminal.scroll_req.borrow().is_none());

        let resized = Size::new(22, 75).unwrap();
        terminal.size.send_replace(resized);
        wait_for_screen(&mut terminal, |s| {
            s.size() == (resized.rows(), resized.cols()) && middle(s)
        })
        .await;
        drop(terminal);
        terminal = attach(&connection, &session).await;
        wait_for_screen(&mut terminal, middle).await;
        desktop.frame(&mut [&mut terminal], vec![lines(3.)]);
        wait_for_screen(&mut terminal, top).await;
        terminal.send_raw(b"q".to_vec());
        wait_for_screen(&mut terminal, |s| {
            !s.alternate_screen() && s.contents().contains(&format!("back-{file}"))
        })
        .await;

        desktop.frame(&mut [&mut terminal], vec![lines(1.)]);
        let request = terminal.scroll_req.borrow().unwrap();
        let page = timeout(
            IO_TIMEOUT,
            terminal
                .scroll_cache
                .wait_for(|p| p.request == Some(request)),
        )
        .await
        .unwrap()
        .unwrap();
        assert!(page.rows.iter().any(|row| {
            row.cells
                .iter()
                .map(vt100::Cell::contents)
                .collect::<String>()
                .contains("SHELL_HISTORY")
        }));
        drop(page);
        terminal.send_raw(format!("{file}\r").into_bytes());
        wait_for_screen(&mut terminal, |s| {
            s.contents().contains(&format!("keys=<{file}>"))
        })
        .await;
    }
    assert_eq!(control(&connection, Message::Shutdown).await, Message::Ok);
    assert!(
        timeout(IO_TIMEOUT, daemon.wait())
            .await
            .unwrap()
            .unwrap()
            .success()
    );
}
