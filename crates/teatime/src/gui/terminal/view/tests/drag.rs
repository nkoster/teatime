//! Exercise the complete pane tree with real egui pointer frames.
use super::*;
use crate::gui::{
    layout::{Axis, Pane},
    panes::{PaneDrag, PaneView},
};
use std::collections::BTreeMap;

const GRIP: Pos2 = pos2(782., 18.);
const CENTER: Pos2 = pos2(180., 180.);

fn button(pos: Pos2, pressed: bool) -> Event {
    Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    }
}

struct Desktop {
    ctx: egui::Context,
    pane: Pane,
    active: Session,
    source: Session,
    terminals: BTreeMap<Session, Terminal>,
    inboxes: Vec<mpsc::Receiver<(u64, Vec<u8>)>>,
    config: Config,
    drag: PaneDrag,
    region: Rect,
    tab: usize,
    focused: bool,
    blocked: bool,
    zoomed: bool,
    moved: Option<Session>,
    link: Option<String>,
}

impl Desktop {
    fn new(tracking: bool) -> Self {
        let ctx = egui::Context::default();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let local = Session {
            name: "dev".into(),
            host: None,
        };
        let remote = Session {
            host: Some("example.org".into()),
            ..local.clone()
        };
        let mut original = Pane::Terminal(local.clone());
        assert!(original.split(&local, remote.clone(), Axis::Horizontal));
        let mut terminals = BTreeMap::new();
        let mut inboxes = Vec::new();
        let mut projection = Projection::new();
        projection
            .parser
            .process(b"\x1b[?1003h\x1b[?1006hhttp://localhost");
        for session in [&local, &remote] {
            let mut terminal = Terminal::spawn(
                runtime.handle(),
                &ctx,
                egui::ViewportId::ROOT,
                session,
                Connection {
                    target: Target::Local(PathBuf::new()),
                    local_state: PathBuf::new(),
                    auto_start: false,
                    scrollback_lines: 0,
                },
                Launch::Attach,
            );
            let (_, display) = watch::channel(Display {
                status: Status::Attached,
                generation: 0,
                screen: Some(Arc::new(projection.parser.screen().clone())),
                pane_id: None,
                title: String::new(),
                hyperlinks: vec![HyperlinkSpan {
                    row: 0,
                    start_col: 0,
                    end_col: 80,
                    uri: "https://example.org".into(),
                }],
            });
            let (input, inbox) = mpsc::channel(INPUT_QUEUE);
            terminal.display = display;
            terminal.input = input;
            inboxes.push(inbox);
            terminals.insert(session.clone(), terminal);
        }
        let mut config = Config::default();
        config.terminal.mouse_reporting = tracking;

        let mut desktop = Self {
            ctx,
            pane: original,
            active: local,
            source: remote,
            terminals,
            inboxes,
            config,
            drag: PaneDrag::default(),
            region: Rect::from_min_size(Pos2::ZERO, vec2(800., 400.)),
            tab: 0,
            focused: true,
            blocked: false,
            zoomed: false,
            moved: None,
            link: None,
        };
        desktop.frame(vec![]);
        desktop
    }

    fn frame(&mut self, events: Vec<Event>) -> egui::FullOutput {
        let mut output = self.ctx.run_ui(
            egui::RawInput {
                focused: self.focused,
                events,
                screen_rect: Some(self.region),
                ..Default::default()
            },
            |ui| {
                self.drag.consume_escape(ui.ctx());
                let mut view = PaneView {
                    #[cfg(target_os = "linux")]
                    batch: None,
                    config: &self.config,
                    theme: config::fallback_theme(true),
                    opacity: 1.,
                    active: Some(&self.active),
                    focused: None,
                    context_action: None,
                    open_link: None,
                    terminals: &mut self.terminals,
                    shortcut_hints: &BTreeMap::new(),
                    chrome: Chrome::new(true),
                    accept_input: !self.blocked,
                    find_open: self.blocked,
                    pane_numbers: &BTreeMap::new(),
                    search: None,
                    search_total_scrollback: None,
                    zoomed: self.zoomed,
                    is_split: !self.zoomed && self.pane.count() > 1,
                };
                let pane = if self.zoomed {
                    &mut Pane::Terminal(self.active.clone())
                } else {
                    &mut self.pane
                };
                self.moved = view.show(ui, pane, self.region, &mut self.drag, self.tab);
                self.link = view.open_link;
                if let Some(session) = view.focused {
                    self.active = session;
                }
                assert!(!ui.input(|i| i.key_pressed(Key::Escape)));
            },
        );
        output.textures_delta.clear();
        output
    }

    fn start(&mut self) {
        let output = self.frame(vec![Event::PointerMoved(GRIP), button(GRIP, true)]);
        assert_eq!(output.platform_output.cursor_icon, egui::CursorIcon::Grab);
    }

    fn release(&mut self, pos: Pos2) {
        self.frame(vec![button(pos, false)]);
        assert!(self.link.is_none());
        assert!(
            self.terminals
                .values()
                .all(|t| t.selection.is_none() && t.paste.is_none())
        );
        assert!(
            self.inboxes
                .iter_mut()
                .all(|inbox| inbox.try_recv().is_err())
        );
    }
}

#[test]
fn cancelled_drag_guards_both_terminals_through_release() {
    let mut d = Desktop::new(true);
    let original = d.pane.clone();
    let active = d.active.clone();
    for pos in [GRIP, pos2(400., 50.), pos2(799., 200.), pos2(-2., 80.)] {
        d.start();
        d.release(pos);
        assert!(d.moved.is_none());
        assert_eq!(d.pane, original);
        assert_eq!(d.active, active);
    }
    for cancel in [
        "escape", "focus", "overlay", "zoom", "tab", "exit", "resize",
    ] {
        d.start();
        d.frame(vec![Event::PointerMoved(CENTER)]);
        let mut events = vec![Event::Paste("ignored".into())];
        match cancel {
            "escape" => events.push(Event::Key {
                key: Key::Escape,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::NONE,
            }),
            "focus" => d.focused = false,
            "overlay" => d.blocked = true,
            "zoom" => d.zoomed = true,
            "tab" => d.tab = 1,
            "exit" => {
                d.pane.remove(&d.source);
            }
            "resize" => {
                d.pane.resize(&active, crate::action::Direction::Right, 0.1);
            }
            _ => unreachable!(),
        }
        let expected = d.pane.clone();
        d.frame(events);
        d.focused = true;
        d.blocked = false;
        d.zoomed = false;
        d.tab = 0;
        d.release(CENTER);
        assert!(d.moved.is_none(), "{cancel}");
        assert_eq!(d.pane, expected);
        assert_eq!(d.active, active);
        d.pane = original.clone();
    }
}

#[test]
fn preview_uses_final_bounds_but_keeps_original_grid_and_hit_targets() {
    for scale in [1., 1.25] {
        let mut d = Desktop::new(true);
        d.ctx.set_pixels_per_point(scale);
        d.frame(vec![]);
        let original = d.pane.clone();
        let sizes: Vec<_> = d.terminals.values().map(|t| t.size.subscribe()).collect();
        d.start();
        for (delta, icon) in [
            (3., egui::CursorIcon::Grab),
            (4., egui::CursorIcon::Grabbing),
        ] {
            let frame = d.frame(vec![Event::PointerMoved(GRIP - vec2(delta, 0.))]);
            assert_eq!(frame.platform_output.cursor_icon, icon);
        }
        let bottom = pos2(180., 380.);
        for (pos, label, expected) in [
            (
                CENTER,
                "Swap",
                Rect::from_min_max(Pos2::ZERO, pos2(400., 400.)),
            ),
            (
                bottom,
                "Move below",
                Rect::from_min_max(pos2(0., 201.), pos2(800., 400.)),
            ),
        ] {
            let preview = d.frame(vec![Event::PointerMoved(pos)]);
            assert!(
                preview.shapes.iter().any(
                    |s| matches!(&s.shape, egui::Shape::Text(t) if t.galley.job.text == label)
                )
            );
            assert!(preview.shapes.iter().any(|s| matches!(&s.shape, egui::Shape::Rect(r) if r.rect == expected && r.stroke.width == 2.)));
            assert_eq!(d.pane, original);
        }
        d.release(bottom);
        assert_eq!(d.moved.as_ref(), Some(&d.source));
        assert!(matches!(
            d.pane,
            Pane::Split {
                axis: Axis::Vertical,
                ..
            }
        ));
        assert!(sizes.iter().all(|s| !s.has_changed().unwrap()));
        d.frame(vec![]);
        assert!(sizes.iter().all(|s| s.has_changed().unwrap()));
    }
}

#[test]
fn center_swap_and_small_edge_rejection() {
    let mut d = Desktop::new(false);
    d.start();
    d.frame(vec![Event::PointerMoved(CENTER)]);
    d.release(CENTER);
    assert_eq!(d.moved.as_ref(), Some(&d.source));
    assert_eq!(d.pane.first(), &d.source);
    d.region.max.y = 40.;
    d.frame(vec![]);
    let unchanged = d.pane.clone();
    d.start();
    d.release(pos2(180., 38.));
    assert_eq!(d.pane, unchanged);
    assert!(d.moved.is_none());
}

#[test]
fn shift_selection_and_divider_keep_their_gestures_over_a_grip() {
    let mut d = Desktop::new(false);
    let original = d.pane.clone();
    d.frame(vec![Event::PointerMoved(GRIP)]);
    d.frame(vec![
        Event::ModifiersChanged(Modifiers::SHIFT),
        Event::PointerButton {
            pos: GRIP,
            button: PointerButton::Primary,
            pressed: true,
            modifiers: Modifiers::SHIFT,
        },
    ]);
    d.frame(vec![Event::PointerMoved(CENTER)]);
    d.frame(vec![button(CENTER, false)]);
    assert!(d.terminals[&d.source].selection.is_some());
    assert_eq!(d.pane, original);
    let divider = pos2(400., 18.);
    d.frame(vec![
        Event::ModifiersChanged(Modifiers::NONE),
        Event::PointerMoved(divider),
    ]);
    d.frame(vec![button(divider, true)]);
    d.frame(vec![Event::PointerMoved(GRIP)]);
    d.frame(vec![button(GRIP, false)]);
    assert!(matches!(d.pane, Pane::Split { share, .. } if share > 0.5));
    assert_eq!(d.pane.first(), original.first());
}

#[test]
fn scroll_hint_shows_once_per_pane_and_both_parts_remain_clickable() {
    let mut d = Desktop::new(false);
    d.ctx
        .global_style_mut(|style| style.interaction.tooltip_delay = 0.1);
    let label = |frame: &egui::FullOutput, value: &str| {
        frame.shapes.iter().find_map(|shape| match &shape.shape {
            egui::Shape::Text(text) if text.galley.job.text == value => {
                Some(Rect::from_min_size(text.pos, text.galley.size()))
            }
            _ => None,
        })
    };
    let hint = |frame: &egui::FullOutput| label(frame, "Scroll to bottom").is_some();
    for session in [d.source.clone(), d.active.clone()] {
        for first in [true, false] {
            let scroll = &mut d.terminals.get_mut(&session).unwrap().scroll;
            scroll.page = Arc::new(crate::gui::terminal::ScrollbackCache {
                live: 1000,
                ..Default::default()
            });
            scroll.top = Some(958);
            let counter = label(&d.frame(vec![]), "↑ 42/1000").unwrap();
            let icon =
                counter.right_center() + vec2(SCROLL_LABEL_PADDING + SCROLL_ICON_WIDTH * 0.5, 0.);
            let pos = if first { counter.center() } else { icon };
            // A brief pass before the hover delay should not consume the hint.
            assert!(!hint(&d.frame(vec![Event::PointerMoved(pos)])));
            d.frame(vec![Event::PointerMoved(CENTER)]);
            // Let egui's post-click tooltip suppression expire between visits.
            for _ in 0..8 {
                d.frame(vec![]);
            }
            d.frame(vec![Event::PointerMoved(pos)]);
            for frame in 0..16 {
                let shown = hint(&d.frame(vec![]));
                if !first || frame >= 12 {
                    assert_eq!(shown, first);
                }
            }
            d.frame(vec![button(pos, true)]);
            d.frame(vec![button(pos, false)]);
            assert_eq!(d.terminals[&session].scroll.offset(), 0);
            assert!(label(&d.frame(vec![Event::PointerMoved(CENTER)]), "↑ 42/1000").is_none());
        }
    }
}

#[test]
fn grip_visibility_respects_zoom_blockers_and_scroll_button_space() {
    let mut d = Desktop::new(false);
    let hover = || vec![Event::PointerMoved(GRIP)];
    let cursor = egui::CursorIcon::Grab;
    assert_eq!(d.frame(hover()).platform_output.cursor_icon, cursor);
    d.blocked = true;
    assert_ne!(d.frame(hover()).platform_output.cursor_icon, cursor);
    d.blocked = false;
    d.zoomed = true;
    assert_ne!(d.frame(hover()).platform_output.cursor_icon, cursor);
    d.zoomed = false;
    d.pane.remove(&d.active);
    assert_ne!(d.frame(hover()).platform_output.cursor_icon, cursor);

    let terminal = d.terminals.get_mut(&d.source).unwrap();
    let narrow = Rect::from_min_size(Pos2::ZERO, vec2(115., 100.));
    let mut output = d.ctx.run_ui(Default::default(), |ui| {
        let painter = ui.painter();
        terminal.scroll.top = None;
        assert!(terminal.grip_rect(painter, narrow).is_some());
        terminal.scroll.page = Arc::new(crate::gui::terminal::ScrollbackCache {
            live: 180,
            ..Default::default()
        });
        terminal.scroll.top = Some(30);
        assert!(terminal.grip_rect(painter, narrow).is_none());
        let grip = terminal.grip_rect(painter, d.region).unwrap();
        assert_eq!(grip.size(), vec2(24., 24.));
        assert_eq!(grip.right_top(), d.region.right_top() + vec2(-6., 6.));
    });
    output.textures_delta.clear();
}

#[test]
fn grip_reserves_link_click_and_middle_paste_until_release() {
    let mut d = Desktop::new(false);
    let active = d.active.clone();
    let ctrl = |pos, pressed| Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::CTRL,
    };
    d.frame(vec![
        Event::ModifiersChanged(Modifiers::CTRL),
        Event::PointerMoved(GRIP),
    ]);
    d.frame(vec![ctrl(GRIP, true)]);
    d.frame(vec![ctrl(GRIP, false)]);
    assert!(d.link.is_none());
    assert_eq!(d.active, active);
    d.start();
    d.frame(vec![
        Event::PointerMoved(CENTER),
        Event::PointerButton {
            pos: CENTER,
            button: PointerButton::Middle,
            pressed: true,
            modifiers: Modifiers::NONE,
        },
        Event::MiddleClickPaste {
            pos: CENTER,
            text: "ignored".into(),
        },
        Event::PointerButton {
            pos: CENTER,
            button: PointerButton::Middle,
            pressed: false,
            modifiers: Modifiers::NONE,
        },
    ]);
    d.release(CENTER);
    assert_eq!(d.moved.as_ref(), Some(&d.source));
}

#[test]
fn single_and_zoomed_panes_center_rows_for_painting_and_mouse_reports() {
    for zoomed in [false, true] {
        let mut d = Desktop::new(true);
        d.zoomed = zoomed;
        if !zoomed {
            d.pane = Pane::Terminal(d.active.clone());
        }
        d.config.terminal.font_size = 16.;
        d.config.terminal.line_height = 1.25;
        d.config.terminal.cursor_blink = false;
        d.config.appearance.padding = 4;
        d.region.max.y = 407.;

        // Nineteen 20-point rows leave 14 points above and 13 below.
        let output = d.frame(vec![]);
        assert_eq!(d.terminals[&d.active].size.borrow().rows().get(), 19);
        assert!(output.shapes.iter().any(|s| matches!(&s.shape,
            egui::Shape::Rect(r) if r.rect.top() == 14. && r.rect.bottom() == 34.
        )));
        d.frame(vec![button(pos2(6., 33.), true)]);
        assert_eq!(d.inboxes[0].try_recv().unwrap().1, b"\x1b[<0;1;1M");
    }
}

#[test]
fn moved_pane_centers_rows_for_painting_and_mouse_reports() {
    let mut d = Desktop::new(true);
    d.config.terminal.font_size = 16.;
    d.config.terminal.line_height = 1.25;
    d.config.appearance.padding = 4;
    d.region.max.y = 410.;
    d.frame(vec![]);
    d.start();
    d.release(pos2(180., 380.));

    // The lower pane spans y=206..410. Nine 20-point rows leave 12
    // points on each side, including padding. The first row ends at 238.
    let output = d.frame(vec![]);
    assert_eq!(d.terminals[&d.source].size.borrow().rows().get(), 9);
    assert!(output.shapes.iter().any(|s| matches!(&s.shape,
        egui::Shape::Rect(r) if r.rect.top() == 218. && r.rect.bottom() == 238.
    )));
    d.frame(vec![button(pos2(6., 233.), true)]);
    assert_eq!(d.inboxes[1].try_recv().unwrap().1, b"\x1b[<0;1;1M");
}
