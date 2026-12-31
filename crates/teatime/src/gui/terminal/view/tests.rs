//! Focus, context menus and event routing with multiple panes.

use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

use eframe::egui::{Event, Modifiers, PointerButton, Pos2};
use teatime_protocol::Size;
use tokio::sync::{mpsc, watch};

use super::*;
use crate::{
    client::Target,
    config::Config,
    gui::{
        layout::Session,
        terminal::{Connection, Display, INPUT_QUEUE, Launch, Projection},
        theme::Chrome,
    },
};

#[test]
fn cursor_repaints_only_at_half_second_boundaries() {
    let ctx = egui::Context::default();
    let frame = |time, blinking, visible| {
        let mut output = ctx.run_ui(
            egui::RawInput {
                time: Some(time),
                ..Default::default()
            },
            |ui| assert_eq!(cursor_visible(ui.ctx(), blinking), visible),
        );
        output.textures_delta.clear();
        output.viewport_output[&egui::ViewportId::ROOT].repaint_delay
    };
    // Let egui consume the initial viewport repaints.
    for _ in 0..3 {
        frame(0.0, true, true);
    }
    for (time, visible, delay_ms) in [
        (0.25, true, 250),
        (0.499, true, 1),
        (0.5, false, 500),
        (0.9, false, 100),
        (1.0, true, 500),
        (37.625, false, 375),
    ] {
        assert_eq!(frame(time, true, visible), Duration::from_millis(delay_ms));
    }
    assert_eq!(frame(37.75, false, true), Duration::MAX);
}

#[test]
fn terminal_context_menu_works_with_mouse_reporting_enabled() {
    use crate::gui::{
        fonts, layout::Pane, panes::PaneView, shortcuts::build_shortcut_hints, theme,
    };
    use std::collections::BTreeMap;

    let ctx = egui::Context::default();
    let chrome = Chrome::new(true);
    let palette = config::fallback_theme(true);
    chrome.apply(&ctx, theme::terminal_text_transfer(palette));
    ctx.set_fonts(fonts::definitions(None));
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let session = Session {
        name: "links".into(),
        host: None,
    };
    let mut terminal = Terminal::spawn(
        runtime.handle(),
        &ctx,
        egui::ViewportId::ROOT,
        &session,
        Connection {
            target: Target::Local(PathBuf::new()),
            local_state: PathBuf::new(),
            auto_start: false,
            scrollback_lines: 0,
        },
        Launch::Attach,
    );
    let mut projection = Projection::new();
    projection
        .parser
        .process(b"\x1b[?1002h\x1b[?1006hhttp://localhost");
    let (_display_tx, display) = watch::channel(Display {
        status: Status::Attached,
        generation: 0,
        screen: Some(Arc::new(projection.parser.screen().clone())),
        pane_id: None,
        title: String::new(),
        hyperlinks: Vec::new(),
    });
    let (input, mut inbox) = mpsc::channel(INPUT_QUEUE);
    terminal.display = display;
    terminal.input = input;
    let mut terminals = BTreeMap::from([(session.clone(), terminal)]);
    let mut pane = Pane::Terminal(session.clone());
    let config = Config::default();
    let mut forward_right_click = config.clone();
    forward_right_click.terminal.mouse_reporting_right_click = true;
    let hints = build_shortcut_hints(&config);
    let padding = f32::from(config.appearance.padding);
    let region = Rect::from_min_size(Pos2::ZERO, vec2(800.0, 600.0));
    let mut view = PaneView {
        #[cfg(target_os = "linux")]
        batch: None,
        config: &config,
        theme: palette,
        opacity: 1.0,
        active: Some(&session),
        focused: None,
        context_action: None,
        open_link: None,
        terminals: &mut terminals,
        shortcut_hints: &hints,
        chrome,
        accept_input: true,
        find_open: false,
        pane_numbers: &BTreeMap::new(),
        search: None,
        search_total_scrollback: None,
        zoomed: false,
        is_split: false,
    };
    let mut frame = |mut events: Vec<Event>, config, modifiers| {
        view.config = config;
        events.insert(0, Event::ModifiersChanged(modifiers));
        let mut output = ctx.run_ui(
            egui::RawInput {
                focused: true,
                events,
                screen_rect: Some(region),
                ..Default::default()
            },
            |ui| {
                view.show(ui, &mut pane, region, &mut Default::default(), 0);
            },
        );
        output.textures_delta.clear();
        output
    };
    let button_event = |pos, button, pressed, modifiers| Event::PointerButton {
        pos,
        button,
        pressed,
        modifiers,
    };
    let menu_text = |output: &egui::FullOutput, label| {
        output.shapes.iter().find_map(|shape| match &shape.shape {
            egui::Shape::Text(text) if text.galley.job.text == label => {
                Some(Rect::from_min_size(text.pos, text.galley.size()))
            }
            _ => None,
        })
    };
    let mut show = |events| frame(events, &config, Modifiers::NONE);
    let button = |pos, button, pressed| button_event(pos, button, pressed, Modifiers::NONE);
    show(vec![]);
    let cell_height = config.terminal.font_size * config.terminal.line_height;
    let link = pos2(padding + 15.0, padding + 0.75 * cell_height);
    show(vec![
        Event::PointerMoved(link),
        button(link, PointerButton::Secondary, true),
    ]);
    show(vec![button(link, PointerButton::Secondary, false)]);
    let menu = show(vec![]);
    assert!(inbox.try_recv().is_err());
    assert!(menu_text(&menu, "Open link").is_some());
    let copy_label = menu_text(&menu, "Copy").unwrap();
    let copy_hint = menu_text(&menu, "Ctrl+Shift+C").unwrap();
    let find_hint = menu_text(&menu, "Ctrl+Shift+F").unwrap();
    let detach_label = menu_text(&menu, "Detach pane").unwrap();
    let detach_hint = menu_text(&menu, "Ctrl+Shift+W").unwrap();
    assert!(detach_hint.left() - detach_label.right() >= 28.0);
    assert!((copy_hint.right() - find_hint.right()).abs() < 0.5);
    assert!((207.0..240.0).contains(&(copy_hint.right() - copy_label.left())));
    let copy = menu_text(&menu, "Copy link address").unwrap().center();
    show(vec![
        Event::PointerMoved(copy),
        button(copy, PointerButton::Primary, true),
    ]);
    let output = show(vec![button(copy, PointerButton::Primary, false)]);
    assert!(output.platform_output.commands.iter().any(|command| {
        matches!(command, egui::OutputCommand::CopyText(text) if text == "http://localhost")
    }));
    assert!(inbox.try_recv().is_err());

    let blank = pos2(450.0, 50.0);
    show(vec![Event::PointerMoved(blank)]);
    show(vec![button(blank, PointerButton::Secondary, true)]);
    show(vec![button(blank, PointerButton::Secondary, false)]);
    let menu = show(vec![]);
    let copy = menu_text(&menu, "Copy").unwrap().center();
    assert!(menu_text(&menu, "Copy link address").is_none());
    show(vec![
        Event::PointerMoved(copy),
        button(copy, PointerButton::Primary, true),
    ]);
    show(vec![button(copy, PointerButton::Primary, false)]);
    assert!(inbox.try_recv().is_err());

    show(vec![Event::PointerMoved(blank)]);
    for (mouse_button, code, preferences) in [
        (PointerButton::Primary, 0, &config),
        (PointerButton::Secondary, 2, &forward_right_click),
    ] {
        for (pressed, suffix) in [(true, b'M'), (false, b'm')] {
            frame(
                vec![button(blank, mouse_button, pressed)],
                preferences,
                Modifiers::NONE,
            );
            let (_, bytes) = inbox.try_recv().unwrap();
            assert!(bytes.starts_with(format!("\x1b[<{code};").as_bytes()));
            assert_eq!(bytes.last(), Some(&suffix));
        }
    }
    let closed = frame(vec![], &forward_right_click, Modifiers::NONE);
    assert!(menu_text(&closed, "Copy").is_none());

    for pressed in [true, false] {
        frame(
            vec![button_event(
                blank,
                PointerButton::Secondary,
                pressed,
                Modifiers::SHIFT,
            )],
            &forward_right_click,
            Modifiers::SHIFT,
        );
    }
    let menu = frame(vec![], &forward_right_click, Modifiers::NONE);
    assert!(menu_text(&menu, "Copy").is_some());
    assert!(inbox.try_recv().is_err());
}

#[test]
fn focus_lock_keeps_tab_arrows_and_escape_inside_terminal() {
    let ctx = egui::Context::default();
    let mut button_id = egui::Id::NULL;
    let mut term_id = egui::Id::NULL;

    let run_frame = |ctx: &egui::Context,
                     events: Vec<Event>,
                     request_focus: bool,
                     button_id: &mut egui::Id,
                     term_id: &mut egui::Id| {
        let input = egui::RawInput {
            focused: true,
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(400.0, 300.0))),
            events,
            ..Default::default()
        };
        let mut seen_keys = Vec::new();
        let mut output = ctx.run_ui(input, |ui| {
            egui::Panel::top("chrome").show(ui, |ui| {
                *button_id = ui.button("Tab 1").id;
            });
            egui::CentralPanel::default().show(ui, |ui| {
                let region = ui.available_rect_before_wrap();
                let response = ui.allocate_rect(region, Sense::click_and_drag());
                *term_id = response.id;
                if request_focus || ui.memory(|memory| memory.focused().is_none()) {
                    response.request_focus();
                }
                if response.has_focus() {
                    ui.input(|input| {
                        for event in &input.events {
                            if let Event::Key {
                                key,
                                pressed: true,
                                modifiers,
                                ..
                            } = event
                            {
                                seen_keys.push((*key, *modifiers));
                            }
                        }
                    });
                }
                if ui.memory(|memory| memory.has_focus(response.id)) {
                    lock_terminal_focus(ui, &response);
                }
            });
        });
        output.textures_delta.clear();
        (output, seen_keys)
    };

    // Frame 1: terminal acquires initial focus and requests a repaint so the
    // focus lock filter can be installed on the next pass.
    let (out1, _) = run_frame(&ctx, Vec::new(), true, &mut button_id, &mut term_id);
    assert!(ctx.memory(|m| m.has_focus(term_id)));
    assert!(
        out1.viewport_output
            .values()
            .any(|vp| vp.repaint_delay.is_zero()),
        "gaining focus should schedule an immediate repaint to install the lock filter"
    );

    // Frame 2: repaint runs with no events and installs `TERMINAL_FOCUS_FILTER`.
    let _ = run_frame(&ctx, Vec::new(), false, &mut button_id, &mut term_id);
    assert!(ctx.memory(|m| m.has_focus(term_id)));

    // Re-requesting focus (as happens on a mouse click inside the focused terminal)
    // must preserve the lock filter on the same frame.
    let _ = run_frame(&ctx, Vec::new(), true, &mut button_id, &mut term_id);
    assert!(ctx.memory(|m| m.has_focus(term_id)));

    // Pressing Tab, Shift+Tab, arrows, and Escape must reach the terminal and never
    // move focus to the toolbar button.
    let keys = [
        (Key::Tab, Modifiers::NONE),
        (Key::Tab, Modifiers::SHIFT),
        (Key::ArrowUp, Modifiers::NONE),
        (Key::ArrowDown, Modifiers::NONE),
        (Key::ArrowLeft, Modifiers::NONE),
        (Key::ArrowRight, Modifiers::NONE),
        (Key::Escape, Modifiers::NONE),
    ];
    for (key, modifiers) in keys {
        let press = Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        };
        let (_, seen) = run_frame(&ctx, vec![press], false, &mut button_id, &mut term_id);
        assert_eq!(seen, vec![(key, modifiers)]);
        assert!(
            ctx.memory(|m| m.has_focus(term_id)),
            "terminal lost focus immediately on {key:?} ({modifiers:?})"
        );
        assert!(
            !ctx.memory(|m| m.has_focus(button_id)),
            "toolbar button stole focus immediately on {key:?} ({modifiers:?})"
        );

        // Verify focus also survives the following frame (when `give_to_next` or
        // `widget_next_frame` would otherwise transfer focus to the toolbar button).
        let _ = run_frame(&ctx, Vec::new(), false, &mut button_id, &mut term_id);
        assert!(
            ctx.memory(|m| m.has_focus(term_id)),
            "terminal lost focus on the frame after {key:?} ({modifiers:?})"
        );
        assert!(
            !ctx.memory(|m| m.has_focus(button_id)),
            "toolbar button stole focus on the frame after {key:?} ({modifiers:?})"
        );
    }
}

#[test]
fn terminal_views_route_input_and_tint_unfocused_panes() {
    let ctx = egui::Context::default();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let mut projection = Projection::new();
    projection.parser.process(b"selected text");
    let screen = Arc::new(projection.parser.screen().clone());
    let mut panes: Vec<_> = (0..3)
        .map(|index| {
            let session = Session {
                name: format!("pane-{index}"),
                host: None,
            };
            // The runtime stays idle. Drive the display and observe input through the real channels.
            let mut terminal = Terminal::spawn(
                runtime.handle(),
                &ctx,
                egui::ViewportId::ROOT,
                &session,
                Connection {
                    target: Target::Local(PathBuf::new()),
                    local_state: PathBuf::new(),
                    auto_start: false,
                    scrollback_lines: 100,
                },
                Launch::Attach,
            );
            let (display_tx, display) = watch::channel(Display {
                status: Status::Connecting,
                generation: 0,
                screen: None,
                pane_id: None,
                title: String::new(),
                hyperlinks: Vec::new(),
            });
            let (input, inbox) = mpsc::channel(INPUT_QUEUE);
            terminal.display = display;
            terminal.input = input;
            (terminal, display_tx, inbox)
        })
        .collect();
    let config = Config::default();
    let theme = config::fallback_theme(true);
    let mut ids = [egui::Id::NULL; 3];
    let pane_rects =
        [0.0, 200.0, 400.0].map(|x| Rect::from_min_size(pos2(x, 0.0), vec2(200.0, 300.0)));
    let frame = |panes: &mut Vec<(Terminal, watch::Sender<Display>, mpsc::Receiver<_>)>,
                 ids: &mut [egui::Id; 3],
                 active,
                 window_focused,
                 events| {
        let input = egui::RawInput {
            focused: window_focused,
            events,
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(600.0, 300.0))),
            ..Default::default()
        };
        let mut output = ctx.run_ui(input, |ui| {
            for (i, (terminal, _, _)) in panes.iter_mut().enumerate() {
                let rect = pane_rects[i];
                let mut child = ui.new_child(egui::UiBuilder::new().id_salt(i).max_rect(rect));
                let style = Presentation {
                    #[cfg(target_os = "linux")]
                    batch: None,
                    config: &config,
                    theme,
                    chrome: Chrome::new(true),
                    opacity: 1.0,
                    active: i == active,
                    accept_input: true,
                    find_open: false,
                    pane_number: None,
                    pane_drag: false,
                    is_split: false,
                    search: None,
                    search_total_scrollback: None,
                };
                let (response, _) = terminal.show(&mut child, rect, &style);
                ids[i] = response.id;
            }
        });
        output.textures_delta.clear();
        if window_focused {
            assert!(ctx.memory(|memory| memory.has_focus(ids[active])));
        }
        let tinted: Vec<_> = output
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::Shape::Rect(rect) if rect.fill == INACTIVE_PANE_TINT => Some(rect.rect),
                _ => None,
            })
            .collect();
        let expected: Vec<_> = pane_rects
            .into_iter()
            .enumerate()
            .filter_map(|(i, rect)| (i != active || !window_focused).then_some(rect))
            .collect();
        assert_eq!(tinted, expected);
    };
    for (index, active) in [0, 1, 2, 0, 1, 2, 1, 0, 2].into_iter().enumerate() {
        panes[active].0.request_focus();
        if matches!(panes[active].0.status(), Status::Connecting) {
            frame(&mut panes, &mut ids, active, true, Vec::new());
            panes[active].1.send_modify(|display| {
                display.screen = Some(Arc::clone(&screen));
                display.status = Status::Attached;
            });
        }
        let (event, expected): (_, &[u8]) = match index % 3 {
            0 => (Event::Text("input".into()), b"input"),
            1 => (
                Event::Ime(egui::ImeEvent::Commit("é".into())),
                "é".as_bytes(),
            ),
            _ => (
                Event::Key {
                    key: Key::D,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: Modifiers::CTRL,
                },
                b"\x04",
            ),
        };
        for (terminal, _, _) in &mut panes {
            terminal.select_with_drag((0, 0), (0, 7), Size::DEFAULT.cols().get(), false);
        }
        frame(&mut panes, &mut ids, active, true, vec![event]);
        for (i, (terminal, _, receiver)) in panes.iter_mut().enumerate() {
            if i == active {
                assert_eq!(receiver.try_recv().unwrap().1, expected);
                assert!(terminal.selection.is_none());
            } else {
                assert!(terminal.selection.is_some());
            }
            assert!(receiver.try_recv().is_err());
        }
    }
    frame(&mut panes, &mut ids, 2, false, Vec::new());
    frame(&mut panes, &mut ids, 2, true, Vec::new());
    projection.parser.process(b"\x1b[>1u");
    panes[2].1.send_modify(|display| {
        display.screen = Some(Arc::new(projection.parser.screen().clone()));
    });
    // A printable Alt chord can generate both Key and Text. Preserve
    // composed text and send no duplicate character after a CSI u key.
    for (text, expected) in [("a", "\x1b[97;3u"), ("á", "á")] {
        let press = Event::Key {
            key: Key::A,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::ALT,
        };
        frame(
            &mut panes,
            &mut ids,
            2,
            true,
            vec![press, Event::Text(text.into())],
        );
        assert_eq!(panes[2].2.try_recv().unwrap().1, expected.as_bytes());
        assert!(panes[2].2.try_recv().is_err());
    }
}

#[test]
fn terminal_file_drop_routes_to_active_pane_even_when_unfocused() {
    #[derive(Debug)]
    struct TestDroppedFile(PathBuf);

    impl egui::DroppedFile for TestDroppedFile {
        fn path(&self) -> &Path {
            &self.0
        }

        fn bytes(&self) -> Result<Vec<u8>, String> {
            Err("unused in test".into())
        }
    }

    let ctx = egui::Context::default();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let mut parser = vt100::Parser::new(Size::DEFAULT.rows(), Size::DEFAULT.cols(), 0);
    parser.process(b"\x1b[?2004h");
    let bracketed_screen = Arc::new(parser.screen().clone());

    let mut panes: Vec<_> = (0..2)
        .map(|index| {
            let session = Session {
                name: format!("drop-pane-{index}"),
                host: None,
            };
            let mut terminal = Terminal::spawn(
                runtime.handle(),
                &ctx,
                egui::ViewportId::ROOT,
                &session,
                Connection {
                    target: Target::Local(PathBuf::new()),
                    local_state: PathBuf::new(),
                    auto_start: false,
                    scrollback_lines: 100,
                },
                Launch::Attach,
            );
            let (_display_tx, display) = watch::channel(Display {
                status: Status::Attached,
                generation: 0,
                screen: Some(Arc::clone(&bracketed_screen)),
                pane_id: None,
                title: String::new(),
                hyperlinks: Vec::new(),
            });
            let (input, inbox) = mpsc::channel(INPUT_QUEUE);
            terminal.display = display;
            terminal.input = input;
            (terminal, inbox)
        })
        .collect();

    let config = Config::default();
    let theme = config::fallback_theme(true);
    let chrome = Chrome::new(true);
    let pane_rects = [0.0, 300.0].map(|x| Rect::from_min_size(pos2(x, 0.0), vec2(300.0, 300.0)));

    let run_frame = |panes: &mut Vec<(Terminal, mpsc::Receiver<_>)>,
                     active: usize,
                     accept_input: bool,
                     hovered_files: Vec<egui::HoveredFile>,
                     dropped_files: Vec<egui::DroppedFileHandle>| {
        let input = egui::RawInput {
            focused: false,
            hovered_files,
            dropped_files,
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(600.0, 300.0))),
            ..Default::default()
        };
        let mut output = ctx.run_ui(input, |ui| {
            for (i, (terminal, _)) in panes.iter_mut().enumerate() {
                let rect = pane_rects[i];
                let mut child = ui.new_child(egui::UiBuilder::new().id_salt(i).max_rect(rect));
                let style = Presentation {
                    #[cfg(target_os = "linux")]
                    batch: None,
                    config: &config,
                    theme,
                    chrome,
                    opacity: 1.0,
                    active: i == active,
                    accept_input,
                    find_open: false,
                    pane_number: None,
                    pane_drag: false,
                    is_split: false,
                    search: None,
                    search_total_scrollback: None,
                };
                terminal.show(&mut child, rect, &style);
            }
        });
        output.textures_delta.clear();
        output.shapes
    };

    // Hovering a file highlights only the active pane and sends no terminal input.
    let shapes = run_frame(
        &mut panes,
        1,
        true,
        vec![egui::HoveredFile {
            path: Some(PathBuf::from("/home/niels/screenshot.png")),
            ..Default::default()
        }],
        Vec::new(),
    );
    let drop_borders: Vec<_> = shapes
        .iter()
        .filter_map(|shape| match &shape.shape {
            egui::Shape::Rect(rect)
                if rect.stroke.width == 2.0 && rect.stroke.color == chrome.accent =>
            {
                Some(rect.rect)
            }
            _ => None,
        })
        .collect();
    assert_eq!(drop_borders, vec![pane_rects[1]]);
    assert!(panes[0].1.try_recv().is_err());
    assert!(panes[1].1.try_recv().is_err());

    // Dropping files while the window is unfocused pastes quoted paths to the active pane only.
    run_frame(
        &mut panes,
        1,
        true,
        Vec::new(),
        vec![Arc::new(TestDroppedFile(PathBuf::from(
            "/home/niels/my screenshot.png",
        )))],
    );
    assert!(panes[0].1.try_recv().is_err());
    assert_eq!(
        panes[1].1.try_recv().unwrap().1,
        b"\x1b[200~'/home/niels/my screenshot.png' \x1b[201~"
    );
    assert!(panes[1].1.try_recv().is_err());

    // Dropping while modals/overlays block terminal input is ignored.
    run_frame(
        &mut panes,
        1,
        false,
        Vec::new(),
        vec![Arc::new(TestDroppedFile(PathBuf::from("/tmp/ignored.png")))],
    );
    assert!(panes[0].1.try_recv().is_err());
    assert!(panes[1].1.try_recv().is_err());

    // A filename containing a newline respects multiline paste confirmation instead of sending immediately.
    run_frame(
        &mut panes,
        1,
        true,
        Vec::new(),
        vec![Arc::new(TestDroppedFile(PathBuf::from(
            "/tmp/line1\nline2.png",
        )))],
    );
    assert!(panes[1].1.try_recv().is_err());
    assert!(panes[1].0.paste.is_some());
}

mod drag;
