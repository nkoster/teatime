//! Selection across live output, soft wraps and scrollback pages.

use std::path::PathBuf;

use eframe::egui::{Event, FontId, Modifiers, MouseWheelUnit, PointerButton, pos2, vec2};
use teatime_protocol::Size;
use tokio::sync::{mpsc, watch};

use super::*;
use crate::{
    client::Target,
    config::{self, Config},
    gui::{
        layout::Session,
        terminal::{
            Connection, Display, INPUT_QUEUE, Launch, Presentation, ScrollRequest, Status, rgb,
        },
        theme::Chrome,
    },
};

fn selection_terminal() -> (tokio::runtime::Runtime, Terminal) {
    let ctx = egui::Context::default();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let terminal = Terminal::spawn(
        runtime.handle(),
        &ctx,
        egui::ViewportId::ROOT,
        &Session {
            name: "selection".into(),
            host: None,
        },
        Connection {
            target: Target::Local(PathBuf::new()),
            local_state: PathBuf::new(),
            auto_start: false,
            scrollback_lines: 0,
        },
        Launch::Attach,
    );
    (runtime, terminal)
}

#[test]
fn word_selection_uses_cell_boundaries_in_live_rows_and_scrollback() {
    let (_runtime, mut terminal) = selection_terminal();
    let text = "(~/cafe\u{301}-界.txt) x";
    let cols = Size::DEFAULT.cols().get();
    let mut parser = vt100::Parser::new(Size::DEFAULT.rows(), Size::DEFAULT.cols(), 0);
    parser.process(text.as_bytes());
    let screen = parser.screen();
    terminal.scroll.page = Arc::new(ScrollbackCache {
        rows: vec![Arc::new(RenderedRow::from_screen_row(screen, 0, cols))],
        includes_live: true,
        ..Default::default()
    });
    for top in [None, Some(0)] {
        terminal.scroll.top = top;
        terminal.select_word(screen, 0, 0);
        assert_eq!(terminal.selected_text(screen).as_deref(), Some("("));
        // Both columns of 界 belong to the same word as the rest of the path.
        for col in 1..=13 {
            terminal.select_word(screen, 0, col);
            assert_eq!(terminal.range(), Some((0, 1)..=(0, 13)), "column {col}");
        }
        terminal.select_word(screen, 0, 15);
        assert_eq!(terminal.range(), None);
        terminal.select_word(screen, 0, 16);
        assert_eq!(terminal.selected_text(screen).as_deref(), Some("x"));
        terminal.select_word(screen, 0, 17);
        assert_eq!(terminal.range(), None);
    }
}

#[test]
fn word_selection_follows_only_soft_wraps_in_both_directions() {
    let (_runtime, mut terminal) = selection_terminal();
    let size = Size::new(5, 5).unwrap();
    let mut parser = vt100::Parser::new(size.rows(), size.cols(), 0);
    let mut server = teatimed::terminal::Terminal::new(size);
    server.advance(b"a per", false);
    parser.process(server.snapshot().as_bytes());
    let (_, ansi) = server.advance(b"formance x\r\nyyyyy\r\nzz", true).unwrap();
    parser.process(ansi.as_bytes());
    let screen = parser.screen();
    for (row, col) in [(0, 4), (1, 2), (2, 0)] {
        terminal.select_word(screen, row, col);
        assert_eq!(terminal.range(), Some((0, 2)..=(2, 2)));
        assert_eq!(
            terminal.selected_text(screen).as_deref(),
            Some("performance")
        );
    }
    terminal.select_word(screen, 3, 0);
    assert_eq!(terminal.selected_text(screen).as_deref(), Some("yyyyy"));
}

#[test]
fn double_click_copies_a_wrapped_word_without_newlines() {
    let (_runtime, mut terminal) = selection_terminal();
    let size = Size::new(4, 3).unwrap();
    let mut parser = vt100::Parser::new(size.rows(), size.cols(), 0);
    parser.process(b"performance");
    let (_tx, display) = watch::channel(Display {
        status: Status::Attached,
        generation: 1,
        screen: Some(Arc::new(parser.screen().clone())),
        pane_id: Some(1),
        title: String::new(),
        hyperlinks: Vec::new(),
    });
    terminal.sync_attachment(&display.borrow());
    terminal.display = display;
    let ctx = egui::Context::default();
    let mut config = Config::default();
    config.terminal.copy_on_select = true;
    let padding = f32::from(config.appearance.padding);
    let cell_height = config.terminal.font_size * config.terminal.line_height;
    let pos = pos2(padding + 2.0, padding + 0.75 * cell_height);
    let button = |pressed| Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    let mut frame = |events| selection_frame(&ctx, &mut terminal, &config, events);
    frame(vec![Event::PointerMoved(pos)]);
    frame(vec![button(true), button(false)]);
    let selected = frame(vec![button(true), button(false)]);
    assert_eq!(
        selected.platform_output.commands,
        [
            egui::OutputCommand::CopyText("performance".into()),
            egui::OutputCommand::TextSelectionSettled("performance".into()),
        ]
    );
}

#[test]
fn word_selection_respects_separators_and_wide_cells_at_the_margin() {
    let (_runtime, mut terminal) = selection_terminal();
    let size = Size::new(2, 4).unwrap();
    for (text, left, right) in [
        ("ab界cd", "ab界cd", "ab界cd"),
        ("abc def", "abc", "def"),
        ("abcd ef", "abcd", "ef"),
        ("abc)def", "abc", "def"),
        ("abcd(ef", "abcd", "ef"),
    ] {
        let mut parser = vt100::Parser::new(size.rows(), size.cols(), 0);
        parser.process(text.as_bytes());
        let screen = parser.screen();
        assert!(screen.row_wrapped(0));
        for (row, col, expected) in [(0, 2, left), (1, 1, right)] {
            terminal.select_word(screen, row, col);
            assert_eq!(terminal.selected_text(screen).as_deref(), Some(expected));
        }
        terminal.select_word(screen, 0, 3);
        match text {
            "abc)def" => assert_eq!(terminal.selected_text(screen).as_deref(), Some(")")),
            "abc def" => assert_eq!(terminal.range(), None),
            _ => assert_eq!(terminal.selected_text(screen).as_deref(), Some(left)),
        }
    }
}

#[test]
fn word_selection_crosses_the_history_boundary_only_with_matching_wraps() {
    let (_runtime, mut terminal) = selection_terminal();
    let size = Size::new(4, 5).unwrap();
    let mut server = teatimed::terminal::Terminal::new(size);
    server.advance(b"old\r\na performance x\r\nyyyyy\r\nzz", false);
    let mut parser = vt100::Parser::new(size.rows(), size.cols(), 0);
    parser.process(server.snapshot().as_bytes());
    let screen = parser.screen();
    terminal.scroll.move_lines(1);
    let req = terminal.scroll.request(4, 5).unwrap();
    let mut page = server.scrollback_page(req.position, req.before, req.limit);
    assert_eq!(page.wrap_cols.as_deref(), Some(&[0, 5, 5, 0, 0, 0][..]));
    let mut history_parser = vt100::Parser::new(std::num::NonZeroU16::MIN, size.cols(), 0);
    for (widths, expected) in [
        (page.wrap_cols.take(), "performance"),
        (Some(vec![0, 6, 6, 0, 0, 0]), "per"),
        (None, "per"),
    ] {
        page.wrap_cols = widths;
        let cache = Arc::new(ScrollbackCache::from_page(
            page.clone(),
            true,
            req,
            &mut history_parser,
        ));
        terminal.scroll.page = cache;
        terminal.scroll.top = Some(1);
        terminal.select_word(screen, 0, 4);
        assert_eq!(terminal.selected_text(screen).as_deref(), Some(expected));
        if expected == "performance" {
            terminal.select_word(screen, 2, 1);
            assert_eq!(terminal.range(), Some((1, 2)..=(3, 2)));
            assert_eq!(terminal.selected_text(screen).as_deref(), Some(expected));
        }
    }
}

#[test]
fn selection_stops_at_text_in_live_rows_and_scrollback() {
    let size = Size::new(4, 12).unwrap();
    let cols = size.cols().get();
    let lines = ["\x1b[3Ga\x1b[6G界  ", "   ", "  end  "];
    let mut parser = vt100::Parser::new(size.rows(), size.cols(), 0);
    parser.process(lines.join("\r\n").as_bytes());
    let screen = parser.screen();
    let (_runtime, mut terminal) = selection_terminal();
    let mut history_parser = vt100::Parser::new(std::num::NonZeroU16::MIN, size.cols(), 0);
    let history = Arc::new(ScrollbackCache {
        rows: lines
            .iter()
            .map(|line| {
                Arc::new(RenderedRow::from_basic_ansi(
                    line,
                    cols,
                    &mut history_parser,
                ))
            })
            .collect(),
        includes_live: true,
        ..Default::default()
    });

    for top in [None, Some(0)] {
        terminal.scroll.top = top;
        terminal.scroll.page = Arc::clone(&history);

        terminal.select((0, 7), (1, 11));
        assert_eq!(terminal.selected_text(screen), None);

        terminal.select((2, 11), (0, 0));
        assert_eq!(
            terminal.selected_text(screen).as_deref(),
            Some("  a  界\n\n  end")
        );
        let range = terminal.range().unwrap();
        for (row, expected) in [(0, Some(0..7)), (1, None), (2, Some(0..5))] {
            assert_eq!(
                terminal
                    .row_source(screen, row)
                    .selected_columns(u64::from(row), cols, &range),
                expected
            );
        }

        for col in [5, 6] {
            terminal.select((0, col), (0, col));
            assert_eq!(terminal.selected_text(screen).as_deref(), Some("界"));
        }
    }

    let size = Size::new(2, 4).unwrap();
    let mut wrapped = vt100::Parser::new(size.rows(), size.cols(), 0);
    wrapped.process(b"ab  cd");
    terminal.scroll.follow_live();
    terminal.select((0, 0), (1, 3));
    assert_eq!(
        terminal.selected_text(wrapped.screen()).as_deref(),
        Some("ab  cd")
    );
}

fn selection_frame(
    ctx: &egui::Context,
    terminal: &mut Terminal,
    config: &Config,
    events: Vec<Event>,
) -> egui::FullOutput {
    let style = Presentation {
        #[cfg(target_os = "linux")]
        batch: None,
        config,
        theme: config::fallback_theme(true),
        chrome: Chrome::new(true),
        opacity: 1.0,
        active: true,
        accept_input: true,
        find_open: false,
        pane_number: None,
        pane_drag: false,
        is_split: false,
        search: None,
        search_total_scrollback: None,
    };
    let region = Rect::from_min_size(Pos2::ZERO, vec2(400.0, 100.0));
    let mut output = ctx.run_ui(
        egui::RawInput {
            focused: true,
            screen_rect: Some(region),
            events,
            ..Default::default()
        },
        |ui| {
            terminal.show(ui, region, &style);
        },
    );
    output.textures_delta.clear();
    output
}

#[test]
fn resize_clears_stale_selection_before_copy_and_allows_reselecting_reflowed_text() {
    let (_runtime, mut terminal) = selection_terminal();
    let ctx = egui::Context::default();
    let config = Config::default();
    let size = Size::new(5, 16).unwrap();
    let mut server = teatimed::terminal::Terminal::new(size);
    server.advance(b"performance\r\n$ ", false);
    let snapshot = |server: &teatimed::terminal::Terminal, size: Size| {
        let mut parser = vt100::Parser::new(size.rows(), size.cols(), 0);
        parser.process(server.snapshot().as_bytes());
        Arc::new(parser.screen().clone())
    };
    let screen = snapshot(&server, size);
    let (tx, display) = watch::channel(Display {
        status: Status::Attached,
        generation: 1,
        screen: Some(Arc::clone(&screen)),
        pane_id: Some(1),
        title: String::new(),
        hyperlinks: Vec::new(),
    });
    terminal.sync_attachment(&display.borrow());
    terminal.display = display;
    selection_frame(&ctx, &mut terminal, &config, vec![]);
    terminal.select_word(&screen, 0, 0);
    assert_eq!(
        terminal.selected_text(&screen).as_deref(),
        Some("performance")
    );

    let narrow = Size::new(5, 5).unwrap();
    server.resize(narrow);
    let reflowed = snapshot(&server, narrow);
    tx.send_modify(|display| display.screen = Some(Arc::clone(&reflowed)));
    let frame = selection_frame(&ctx, &mut terminal, &config, vec![Event::Copy]);
    assert!(terminal.selection.is_none());
    assert!(
        !frame
            .platform_output
            .commands
            .iter()
            .any(|command| { matches!(command, egui::OutputCommand::CopyText(_)) })
    );

    terminal.select_word(&reflowed, 1, 0);
    assert_eq!(terminal.range(), Some((0, 0)..=(2, 0)));
    assert_eq!(
        terminal.selected_text(&reflowed).as_deref(),
        Some("performance")
    );
}

#[test]
fn middle_click_pastes_scrollback_selection_without_highlighting_live_text() {
    let ctx = egui::Context::default();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let mut terminal = Terminal::spawn(
        runtime.handle(),
        &ctx,
        egui::ViewportId::ROOT,
        &Session {
            name: "selection".into(),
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
    let size = Size::new(4, 40).unwrap();
    let mut parser = vt100::Parser::new(size.rows(), size.cols(), 0);
    parser.process(b"another-line\r\n\x1b[?2004h\x1b[?25l");
    let screen = Arc::new(parser.screen().clone());
    let (_display_tx, display) = watch::channel(Display {
        status: Status::Attached,
        generation: 1,
        screen: Some(Arc::clone(&screen)),
        pane_id: Some(1),
        title: String::new(),
        hyperlinks: Vec::new(),
    });
    let (input, mut inbox) = mpsc::channel(INPUT_QUEUE);
    terminal.sync_attachment(&display.borrow());
    terminal.display = display;
    terminal.input = input;

    let config = Config::default();
    let theme = config::fallback_theme(true);
    let frame = |terminal: &mut Terminal, events| selection_frame(&ctx, terminal, &config, events);

    let path = "dir/values.yaml";
    let mut history_parser = vt100::Parser::new(std::num::NonZeroU16::MIN, size.cols(), 0);
    terminal.scroll.move_lines(1);
    let request = terminal
        .scroll
        .request(size.rows().get(), size.cols().get());
    let (_scroll_tx, cache) = watch::channel(Arc::new(ScrollbackCache {
        live: 1,
        rows: vec![Arc::new(RenderedRow::from_basic_ansi(
            path,
            size.cols().get(),
            &mut history_parser,
        ))],
        request,
        supported: true,
        ..Default::default()
    }));
    terminal.scroll_cache = cache;
    frame(&mut terminal, vec![]);
    let cell_width = ctx
        .fonts_mut(|fonts| fonts.glyph_width(&FontId::monospace(config.terminal.font_size), 'M'));
    let padding = f32::from(config.appearance.padding);
    let cell_height = config.terminal.font_size * config.terminal.line_height;
    let start = pos2(padding + cell_width * 0.5, padding + 0.75 * cell_height);
    let end = start + vec2(cell_width * (path.len() - 1) as f32, 0.0);
    let button = |pos, button, pressed| Event::PointerButton {
        pos,
        button,
        pressed,
        modifiers: Modifiers::NONE,
    };
    frame(
        &mut terminal,
        vec![
            Event::PointerMoved(start),
            button(start, PointerButton::Primary, true),
        ],
    );
    frame(&mut terminal, vec![Event::PointerMoved(end)]);
    let selected = frame(
        &mut terminal,
        vec![button(end, PointerButton::Primary, false)],
    );
    assert_eq!(terminal.selected_text(&screen).as_deref(), Some(path));
    assert_eq!(
        selected.platform_output.commands,
        vec![egui::OutputCommand::TextSelectionSettled(path.into())]
    );
    assert!(selected.shapes.iter().any(|shape| matches!(
        &shape.shape, egui::Shape::Rect(rect) if rect.fill == rgb(theme.foreground)
    )));

    let pasted = frame(
        &mut terminal,
        vec![
            button(end, PointerButton::Middle, true),
            Event::MiddleClickPaste {
                pos: end,
                text: path.into(),
            },
        ],
    );
    assert_eq!(
        inbox.try_recv().unwrap().1,
        b"\x1b[200~dir/values.yaml\x1b[201~"
    );
    assert_eq!(terminal.scroll.offset(), 0);
    assert!(pasted.platform_output.commands.is_empty());
    assert_eq!(terminal.selected_text(&screen), None);
    assert!(!pasted.shapes.iter().any(|shape| matches!(
        &shape.shape, egui::Shape::Rect(rect) if rect.fill == rgb(theme.foreground)
    )));
}

#[test]
fn drag_selection_auto_scrolls_and_extends_until_mouse_release() {
    let ctx = egui::Context::default();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let mut terminal = Terminal::spawn(
        runtime.handle(),
        &ctx,
        egui::ViewportId::ROOT,
        &Session {
            name: "drag-autoscroll".into(),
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
    let size = Size::new(4, 30).unwrap();
    let cols = size.cols().get();
    let mut parser = vt100::Parser::new(size.rows(), size.cols(), 0);
    parser.process(b"live-0\r\nlive-1\r\nlive-2\r\nlive-3");
    let screen = Arc::new(parser.screen().clone());
    let (_display_tx, display) = watch::channel(Display {
        status: Status::Attached,
        generation: 1,
        screen: Some(Arc::clone(&screen)),
        pane_id: Some(1),
        title: String::new(),
        hyperlinks: Vec::new(),
    });
    terminal.sync_attachment(&display.borrow());
    terminal.display = display;

    let live_line: u64 = 12;
    let mut history_parser = vt100::Parser::new(std::num::NonZeroU16::MIN, size.cols(), 0);
    let all_rows: Vec<Arc<RenderedRow>> = (0..live_line)
        .map(|i| format!("sb-{i:02}"))
        .chain((0..4).map(|i| format!("live-{i}")))
        .map(|text| {
            Arc::new(RenderedRow::from_basic_ansi(
                &text,
                cols,
                &mut history_parser,
            ))
        })
        .collect();
    let (scroll_tx, scroll_cache) = watch::channel(Arc::new(ScrollbackCache {
        supported: true,
        ..Default::default()
    }));
    terminal.scroll_cache = scroll_cache;

    let config = Config::default();
    let theme = config::fallback_theme(true);
    let style = Presentation {
        #[cfg(target_os = "linux")]
        batch: None,
        config: &config,
        theme,
        chrome: Chrome::new(true),
        opacity: 1.0,
        active: true,
        accept_input: true,
        find_open: false,
        pane_number: None,
        pane_drag: false,
        is_split: false,
        search: None,
        search_total_scrollback: None,
    };
    let cell_height =
        (config.terminal.font_size * config.terminal.line_height).max(config.terminal.font_size);
    let padding = f32::from(config.appearance.padding);
    let region = Rect::from_min_size(Pos2::ZERO, vec2(300.0, padding * 2.0 + cell_height * 4.0));
    let mut now = 0.0_f64;
    let mut run = |terminal: &mut Terminal, events: Vec<Event>| {
        now += 0.05;
        let mut output = ctx.run_ui(
            egui::RawInput {
                focused: true,
                time: Some(now),
                predicted_dt: 0.05,
                screen_rect: Some(region),
                events,
                ..Default::default()
            },
            |ui| {
                terminal.show(ui, region, &style);
            },
        );
        output.textures_delta.clear();
        if let Some(req) = *terminal.scroll_req.borrow() {
            let _ = scroll_tx.send_replace(Arc::new(ScrollbackCache {
                first: 0,
                live: live_line,
                start: 0,
                rows: all_rows.clone(),
                request: Some(req),
                includes_live: true,
                supported: true,
            }));
        }
        output
    };

    run(&mut terminal, vec![]);
    let cell_width = ctx
        .fonts_mut(|fonts| fonts.glyph_width(&FontId::monospace(config.terminal.font_size), 'M'));
    let button = |pos, pressed| Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    };

    // Start dragging on live row 1 ("live-1") and drag above the top edge to auto-scroll into scrollback.
    let anchor = pos2(padding + cell_width * 5.5, padding + cell_height * 1.5);
    let above_top = pos2(padding + cell_width * 0.5, padding - cell_height * 2.0);
    run(
        &mut terminal,
        vec![Event::PointerMoved(anchor), button(anchor, true)],
    );
    run(&mut terminal, vec![Event::PointerMoved(above_top)]);
    for _ in 0..8 {
        run(&mut terminal, vec![]);
    }
    assert!(
        terminal.scroll.top.is_some(),
        "dragging above the top edge should scroll into scrollback"
    );
    let top_after_scroll = terminal.scroll.top.unwrap();
    assert!(
        top_after_scroll < live_line,
        "viewport top {top_after_scroll} should be above live line {live_line}"
    );
    assert!(
        terminal.selection.as_ref().is_some_and(|s| s.dragging),
        "selection must remain active while mouse button is held"
    );

    // Release mouse button; selection should settle with all scrolled lines through live-1.
    let settled = run(&mut terminal, vec![button(above_top, false)]);
    assert!(
        terminal.selection.as_ref().is_some_and(|s| !s.dragging),
        "selection should stop dragging on release"
    );
    let expected: String = (top_after_scroll..live_line)
        .map(|i| format!("sb-{i:02}"))
        .chain(["live-0".to_owned(), "live-1".to_owned()])
        .collect::<Vec<_>>()
        .join("\n");
    assert_eq!(
        terminal.selected_text(&screen).as_deref(),
        Some(expected.as_str())
    );
    assert_eq!(
        settled.platform_output.commands,
        vec![egui::OutputCommand::TextSelectionSettled(expected)]
    );

    // Now start dragging in scrollback and drag below the bottom edge to auto-scroll back to live.
    let sb_anchor = pos2(padding + cell_width * 0.5, padding + cell_height * 0.5);
    let below_bottom = pos2(
        padding + cell_width * 5.5,
        region.bottom() + cell_height * 2.0,
    );
    run(
        &mut terminal,
        vec![Event::PointerMoved(sb_anchor), button(sb_anchor, true)],
    );
    run(&mut terminal, vec![Event::PointerMoved(below_bottom)]);
    for _ in 0..16 {
        run(&mut terminal, vec![]);
    }
    assert_eq!(
        terminal.scroll.top, None,
        "dragging below the bottom edge should auto-scroll back to the live screen"
    );
    let settled_down = run(&mut terminal, vec![button(below_bottom, false)]);
    let expected_down: String = (top_after_scroll..live_line)
        .map(|i| format!("sb-{i:02}"))
        .chain((0..4).map(|i| format!("live-{i}")))
        .collect::<Vec<_>>()
        .join("\n");
    assert_eq!(
        terminal.selected_text(&screen).as_deref(),
        Some(expected_down.as_str())
    );
    assert_eq!(
        settled_down.platform_output.commands,
        vec![egui::OutputCommand::TextSelectionSettled(expected_down)]
    );
}

#[test]
fn drag_selection_persists_across_mouse_wheel_scrolling_and_pages() {
    let ctx = egui::Context::default();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let mut terminal = Terminal::spawn(
        runtime.handle(),
        &ctx,
        egui::ViewportId::ROOT,
        &Session {
            name: "wheel-select".into(),
            host: None,
        },
        Connection {
            target: Target::Local(PathBuf::new()),
            local_state: PathBuf::new(),
            auto_start: false,
            scrollback_lines: 300,
        },
        Launch::Attach,
    );
    let size = Size::new(4, 30).unwrap();
    let cols = size.cols().get();
    let mut parser = vt100::Parser::new(size.rows(), size.cols(), 0);
    parser.process(b"live-0\r\nlive-1\r\nlive-2\r\nlive-3\x1b[?25l");
    let screen = Arc::new(parser.screen().clone());
    let (_display_tx, display) = watch::channel(Display {
        status: Status::Attached,
        generation: 1,
        screen: Some(Arc::clone(&screen)),
        pane_id: Some(1),
        title: String::new(),
        hyperlinks: Vec::new(),
    });
    terminal.sync_attachment(&display.borrow());
    terminal.display = display;

    let live_line: u64 = 180;
    let mut history_parser = vt100::Parser::new(std::num::NonZeroU16::MIN, size.cols(), 0);
    let all_rows: Vec<Arc<RenderedRow>> = (0..live_line)
        .map(|i| format!("row-{i:03}"))
        .chain((0..4).map(|i| format!("live-{i}")))
        .map(|text| {
            Arc::new(RenderedRow::from_basic_ansi(
                &text,
                cols,
                &mut history_parser,
            ))
        })
        .collect();
    let (scroll_tx, scroll_cache) = watch::channel(Arc::new(ScrollbackCache {
        supported: true,
        ..Default::default()
    }));
    terminal.scroll_cache = scroll_cache;

    let config = Config::default();
    let theme = config::fallback_theme(true);
    let style = Presentation {
        #[cfg(target_os = "linux")]
        batch: None,
        config: &config,
        theme,
        chrome: Chrome::new(true),
        opacity: 1.0,
        active: true,
        accept_input: true,
        find_open: false,
        pane_number: None,
        pane_drag: false,
        is_split: false,
        search: None,
        search_total_scrollback: None,
    };
    let cell_height =
        (config.terminal.font_size * config.terminal.line_height).max(config.terminal.font_size);
    let padding = f32::from(config.appearance.padding);
    let region = Rect::from_min_size(Pos2::ZERO, vec2(300.0, padding * 2.0 + cell_height * 4.0));
    let deliver_page = |req: ScrollRequest| {
        let target = match req.position {
            ScrollbackPosition::BeforeLive(offset) => live_line.saturating_sub(u64::from(offset)),
            ScrollbackPosition::Line(line) => line,
        }
        .clamp(0, live_line);
        let start = target.saturating_sub(u64::from(req.before));
        let end = start
            .saturating_add(u64::from(req.limit))
            .min(all_rows.len() as u64);
        let rows = all_rows[start as usize..end as usize].to_vec();
        let _ = scroll_tx.send_replace(Arc::new(ScrollbackCache {
            first: 0,
            live: live_line,
            start,
            rows,
            request: Some(req),
            includes_live: true,
            supported: true,
        }));
    };
    let mut now = 0.0_f64;
    let mut run = |terminal: &mut Terminal, events: Vec<Event>| {
        now += 0.02;
        let mut output = ctx.run_ui(
            egui::RawInput {
                focused: true,
                time: Some(now),
                predicted_dt: 0.02,
                screen_rect: Some(region),
                events,
                ..Default::default()
            },
            |ui| {
                terminal.show(ui, region, &style);
            },
        );
        output.textures_delta.clear();
        if let Some(req) = *terminal.scroll_req.borrow() {
            deliver_page(req);
        }
        output
    };

    run(&mut terminal, vec![]);
    let cell_width = ctx
        .fonts_mut(|fonts| fonts.glyph_width(&FontId::monospace(config.terminal.font_size), 'M'));
    let button = |pos, pressed| Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    };

    // Press without moving the pointer, then scroll up across multiple scrollback pages with the wheel.
    let start_pos = pos2(padding + cell_width * 5.5, padding + cell_height * 0.5);
    run(
        &mut terminal,
        vec![Event::PointerMoved(start_pos), button(start_pos, true)],
    );
    for _ in 0..55 {
        run(
            &mut terminal,
            vec![Event::MouseWheel {
                unit: MouseWheelUnit::Line,
                delta: vec2(0.0, 1.0),
                phase: egui::TouchPhase::Move,
                modifiers: Modifiers::NONE,
                source: egui::MouseWheelSource::Wheel,
            }],
        );
    }
    // Deliver any final in-flight page and release at column 0 of the top visible row.
    run(&mut terminal, vec![]);
    let top = terminal
        .scroll
        .top
        .expect("should be scrolled into history");
    assert!(
        top + 128 < live_line,
        "scrollback page ({top}..{}) should no longer include live line {live_line}",
        top + 128
    );

    let end_pos = pos2(padding + cell_width * 0.5, padding + cell_height * 0.5);
    let settled = run(
        &mut terminal,
        vec![Event::PointerMoved(end_pos), button(end_pos, false)],
    );
    let expected: String = (top..live_line)
        .map(|i| format!("row-{i:03}"))
        .chain(std::iter::once("live-0".to_owned()))
        .collect::<Vec<_>>()
        .join("\n");
    assert_eq!(
        terminal.selected_text(&screen).as_deref(),
        Some(expected.as_str())
    );
    assert_eq!(
        settled.platform_output.commands,
        vec![egui::OutputCommand::TextSelectionSettled(expected)]
    );

    // Scrolling back to live with a settled scrollback-only selection does not highlight live rows.
    terminal.select_with_drag((0, 0), (0, 6), cols, false);
    terminal.scroll.follow_live();
    let live_frame = run(&mut terminal, vec![]);
    assert!(!live_frame.shapes.iter().any(|shape| matches!(
        &shape.shape,
        egui::Shape::Rect(rect) if rect.fill == rgb(theme.foreground)
    )));
}
