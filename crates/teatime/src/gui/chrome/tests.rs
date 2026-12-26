use eframe::egui::Event;

use super::*;
use crate::gui::{
    layout::new_session, settings::selected_theme, shortcuts::build_shortcut_hints, theme,
};

#[test]
fn auto_hide_tab_bar_only_hides_single_tab_without_sidebar() {
    let mut config = Config::default();
    let mut win = Window::new(0);
    win.add(new_session(None, 1));

    // Default: always visible.
    assert!(should_show_chrome(&win, &config));

    // Auto-hide enabled with 1 tab and closed sidebar -> hidden for maximum viewport.
    config.appearance.auto_hide_tab_bar = true;
    assert!(!should_show_chrome(&win, &config));

    // Opening sidebar reveals chrome bar.
    win.sidebar_visible = true;
    assert!(should_show_chrome(&win, &config));

    // Closing sidebar and adding a 2nd tab reveals chrome bar.
    win.sidebar_visible = false;
    win.add(new_session(None, 2));
    assert!(should_show_chrome(&win, &config));
}

#[test]
fn hidden_tab_bar_menu_keeps_settings_accessible() {
    let ctx = egui::Context::default();
    let chrome = Chrome::new(true);
    let mut config = Config::default();
    config.appearance.auto_hide_tab_bar = true;
    chrome.apply(
        &ctx,
        theme::terminal_text_transfer(selected_theme(&ctx, &config)),
    );
    ctx.style_mut_of(egui::Theme::Dark, |style| style.animation_time = 0.0);
    let canvas = Rect::from_min_size(pos2(0.0, 0.0), vec2(430.0, 320.0));
    let hints = build_shortcut_hints(&config);
    let frame = |events| {
        let mut action = None;
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(canvas),
                events,
                ..Default::default()
            },
            |_| action = hidden_chrome_trigger(&ctx, 0, canvas, &config, &hints, chrome),
        );
        output.textures_delta.clear();
        (output, action)
    };
    let visible_label = |output: &egui::FullOutput, label| {
        output
            .shapes
            .iter()
            .find_map(|clipped| match &clipped.shape {
                egui::Shape::Text(text) if text.galley.text() == label => {
                    let bounds = text.visual_bounding_rect();
                    clipped
                        .clip_rect
                        .contains_rect(bounds)
                        .then(|| bounds.center())
                }
                _ => None,
            })
    };
    let label_pos = |output: &egui::FullOutput, label| {
        visible_label(output, label).unwrap_or_else(|| panic!("missing {label}"))
    };
    let click = |pos| {
        let button = |pressed| Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        frame(vec![Event::PointerMoved(pos), button(true)]);
        let (_, action) = frame(vec![button(false)]);
        (frame(vec![]).0, action)
    };

    frame(vec![]);
    let trigger = label_pos(&frame(vec![]).0, "⋯");
    let (menu, _) = click(trigger);
    for (section, first_item) in [
        ("Sessions", "Attach local session…"),
        ("View", "New window"),
    ] {
        let (hovered, _) = frame(vec![Event::PointerMoved(label_pos(&menu, section))]);
        assert!(visible_label(&hovered, first_item).is_none());
        let (hovered, _) = frame(vec![]);
        assert!(visible_label(&hovered, first_item).is_none());
    }
    assert_eq!(
        click(label_pos(&menu, "Settings…")).1,
        Some(Action::SettingsOpen)
    );

    let (menu, _) = click(trigger);
    let (expanded, _) = click(label_pos(&menu, "View"));
    assert!(visible_label(&expanded, "New window").is_some());
    assert_eq!(
        click(label_pos(&expanded, "Settings…")).1,
        Some(Action::SettingsOpen),
    );

    let (menu, _) = click(trigger);
    let (expanded, _) = click(label_pos(&menu, "Sessions"));
    let (closed, action) = click(label_pos(&expanded, "Attach local session…"));
    assert_eq!(action, Some(Action::SessionsPick { host: None }));
    assert!(visible_label(&closed, "Settings…").is_none());
}

fn visit_shapes(shapes: &[egui::Shape], f: &mut impl FnMut(&egui::Shape)) {
    for shape in shapes {
        f(shape);
        if let egui::Shape::Vec(children) = shape {
            visit_shapes(children, f);
        }
    }
}

#[test]
fn chrome_bar_renders_vector_sidebar_switch_in_open_and_closed_states() {
    let ctx = egui::Context::default();
    let terminals = BTreeMap::new();
    let hints = BTreeMap::new();
    let chrome = Chrome::new(true);

    for toolbar in [Toolbar::Above, Toolbar::Left] {
        for decorations in [true, false] {
            for sidebar_visible in [false, true] {
                let mut window = Window::new(0);
                window.sidebar_visible = sidebar_visible;
                let mut config = Config::default();
                config.appearance.toolbar = toolbar;
                config.window.decorations = decorations;

                let mut output = ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(800.0, 600.0))),
                        ..Default::default()
                    },
                    |ui| {
                        let _ = chrome_bar(ui, &window, &config, &terminals, &hints, chrome, 1.0);
                    },
                );
                output.textures_delta.clear();

                let expected_fg = if sidebar_visible {
                    chrome.text
                } else {
                    chrome.text_muted
                };
                let mut icon_outlines = 0usize;
                let mut pane_fills = 0usize;
                let mut divider_lines = 0usize;
                let mut mesh_shapes = 0usize;
                let top_level: Vec<egui::Shape> =
                    output.shapes.into_iter().map(|c| c.shape).collect();
                visit_shapes(&top_level, &mut |shape| match shape {
                    egui::Shape::Mesh(_) => mesh_shapes += 1,
                    egui::Shape::Rect(rect) => {
                        if rect.rect.size() == SIDEBAR_ICON_SIZE
                            && rect.corner_radius == CornerRadius::same(SIDEBAR_ICON_CORNER)
                            && rect.stroke == Stroke::new(1.35, expected_fg)
                        {
                            icon_outlines += 1;
                        }
                        if rect.fill == expected_fg
                            && rect.corner_radius
                                == (CornerRadius {
                                    nw: SIDEBAR_ICON_CORNER - 1,
                                    sw: SIDEBAR_ICON_CORNER - 1,
                                    ne: 0,
                                    se: 0,
                                })
                        {
                            pane_fills += 1;
                        }
                    }
                    egui::Shape::LineSegment { stroke, .. }
                        if *stroke == Stroke::new(1.25, expected_fg) =>
                    {
                        divider_lines += 1;
                    }
                    _ => {}
                });

                assert_eq!(
                    mesh_shapes, 0,
                    "chrome bar should not render raster meshes (toolbar={toolbar:?} decorations={decorations} sidebar_visible={sidebar_visible})"
                );
                assert_eq!(
                    icon_outlines, 1,
                    "expected one vector sidebar outline (toolbar={toolbar:?} decorations={decorations} sidebar_visible={sidebar_visible})"
                );
                assert_eq!(
                    divider_lines, 1,
                    "expected one vector sidebar divider (toolbar={toolbar:?} decorations={decorations} sidebar_visible={sidebar_visible})"
                );
                assert_eq!(
                    pane_fills,
                    usize::from(sidebar_visible),
                    "expected filled sidebar pane only when open (toolbar={toolbar:?} decorations={decorations} sidebar_visible={sidebar_visible})"
                );
            }
        }
    }
}

#[test]
fn active_tab_renders_as_neutral_elevated_pill_without_accent_line() {
    let ctx = egui::Context::default();
    let mut window = Window::new(0);
    window.add(new_session(None, 1));
    window.add(new_session(None, 2));
    let terminals = BTreeMap::new();
    let hints = BTreeMap::new();

    for dark in [true, false] {
        let chrome = Chrome::new(dark);
        for toolbar in [
            Toolbar::Above,
            Toolbar::Below,
            Toolbar::Left,
            Toolbar::Right,
        ] {
            let mut config = Config::default();
            config.appearance.toolbar = toolbar;

            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(800.0, 600.0))),
                    ..Default::default()
                },
                |ui| {
                    let _ = chrome_bar(ui, &window, &config, &terminals, &hints, chrome, 1.0);
                },
            );
            output.textures_delta.clear();

            let mut elevated_pills = 0usize;
            let mut accent_shapes = 0usize;
            let top_level: Vec<egui::Shape> = output.shapes.into_iter().map(|c| c.shape).collect();
            visit_shapes(&top_level, &mut |shape| match shape {
                egui::Shape::Rect(rect) => {
                    if rect.fill == chrome.surface_raised
                        && rect.stroke == Stroke::new(1.0, chrome.edge_strong)
                        && rect.corner_radius == CornerRadius::same(RADIUS_SM)
                    {
                        elevated_pills += 1;
                    }
                    if rect.fill == chrome.accent || rect.stroke.color == chrome.accent {
                        accent_shapes += 1;
                    }
                }
                egui::Shape::LineSegment { stroke, .. } if stroke.color == chrome.accent => {
                    accent_shapes += 1;
                }
                egui::Shape::Path(path)
                    if path.stroke.color == egui::epaint::ColorMode::Solid(chrome.accent) =>
                {
                    accent_shapes += 1;
                }
                _ => {}
            });

            assert_eq!(
                elevated_pills, 1,
                "expected one elevated active tab pill for dark={dark} toolbar={toolbar:?}"
            );
            assert_eq!(
                accent_shapes, 0,
                "expected no accent line or fill in tab bar for dark={dark} toolbar={toolbar:?}"
            );
        }
    }
}
