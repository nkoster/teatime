//! Cell alignment, glyphs, styles and cursor geometry.

use super::*;
use crate::gui::terminal::rows::RenderedRow;

#[test]
fn row_backgrounds_merge_across_wide_and_styled_cells() {
    let mut parser = vt100::Parser::new(
        std::num::NonZeroU16::new(2).unwrap(),
        std::num::NonZeroU16::new(20).unwrap(),
        0,
    );
    parser.process("\x1b[44mhello\x1b[3;32m界ok\x1b[0m".as_bytes());
    let theme = crate::config::fallback_theme(true);
    let source = RowSource::Live(parser.screen(), 0);
    let ctx = RowRenderContext {
        vrow: 0,
        global_line: 0,
        theme,
        selection: None,
        selection_background: None,
        search: None,
        row_links: &[],
        hover_link: None,
    };
    let resolved: Vec<_> = (0..20)
        .map(|col| resolve_cell(&source, col, &ctx))
        .collect();
    let bg_runs = build_background_runs(&resolved);

    // Background color 44 spans columns 0..9 continuously (5 + 2 wide + 2).
    assert_eq!(bg_runs.len(), 1);
    assert_eq!(bg_runs[0].start_col, 0);
    assert_eq!(bg_runs[0].end_col, 9);
}

#[test]
fn selection_swaps_resolved_colors_in_live_rows_and_scrollback() {
    let size = Size::new(1, 8).unwrap();
    let mut parser = vt100::Parser::new(size.rows(), size.cols(), 0);
    parser.process(
        "A\x1b[31;44mB\x1b[7m界\x1b[27;2mD\x1b[0;38;2;12;34;56;48;2;78;90;123mX\x1b[0mE".as_bytes(),
    );
    let screen = parser.screen();
    let cols = size.cols().get();
    let history = RenderedRow::from_screen_row(screen, 0, cols);
    let theme = config::fallback_theme(true);
    let red = rgb(theme.palette[1]);
    let blue = rgb(theme.palette[4]);
    let mut ctx = RowRenderContext {
        vrow: 0,
        global_line: 0,
        theme,
        selection: None,
        selection_background: None,
        search: None,
        row_links: &[],
        hover_link: None,
    };
    for source in [
        RowSource::Live(screen, 0),
        RowSource::Scrollback(Some(&history)),
    ] {
        // Start the drag on the second half of the wide character.
        ctx.selection = source.selected_columns(0, cols, &((0, 3)..=(0, 5)));
        assert_eq!(ctx.selection, Some(2..6));
        let wide = resolve_cell(&source, 2, &ctx).unwrap();
        assert!(wide.wide);
        assert_eq!((wide.fg, wide.bg), (red, Some(blue)));

        ctx.selection = source.selected_columns(0, cols, &((0, 0)..=(0, 5)));
        for (col, expected) in [
            (0, (rgb(theme.background), Some(rgb(theme.foreground)))),
            (1, (blue, Some(red))),
            (4, (blue, Some(red.gamma_multiply(0.65)))),
            (
                5,
                (
                    Color32::from_rgb(78, 90, 123),
                    Some(Color32::from_rgb(12, 34, 56)),
                ),
            ),
            (6, (rgb(theme.foreground), None)),
        ] {
            let cell = resolve_cell(&source, col, &ctx).unwrap();
            assert_eq!((cell.fg, cell.bg), expected, "column {col}");
        }

        ctx.selection_background = Some(theme.selection);
        let themed = resolve_cell(&source, 1, &ctx).unwrap();
        assert_eq!((themed.fg, themed.bg), (red, Some(rgb(theme.selection))));
        ctx.selection_background = None;
    }
}

#[test]
fn emoji_join_preserves_model_columns_and_splits_at_cursor_or_selection() {
    let mut parser = vt100::Parser::new(1.try_into().unwrap(), 10.try_into().unwrap(), 0);
    parser.process("👩‍💻X".as_bytes());
    let screen = parser.screen();
    let mut cells = (0..5)
        .map(|col| {
            let c = screen.cell(0, col)?;
            Some(ResolvedCell {
                contents: c.contents(),
                wide: c.is_wide(),
                wide_continuation: c.is_wide_continuation(),
                bold: false,
                italic: false,
                underline: Underline::None,
                underline_color: None,
                strike: false,
                fg: Color32::WHITE,
                bg: None,
            })
        })
        .collect::<Vec<_>>();
    let (cluster, end) = joined_emoji(&cells, 0, None).unwrap();
    assert_eq!(cluster, "👩‍💻");
    assert_eq!(screen.cell(0, end).unwrap().contents(), "X");
    assert!(joined_emoji(&cells, 0, Some(2)).is_none());
    cells[2].as_mut().unwrap().bg = Some(Color32::BLUE);
    assert!(joined_emoji(&cells, 0, None).is_none());

    // Default egui renderer joins adjacent ZWJ cells into one painted cluster
    // while keeping the following column at its original position.
    let ctx = egui::Context::default();
    let font = FontId::monospace(16.0);
    let theme = config::fallback_theme(true);
    let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
        render_row(
            ui.painter(),
            Pos2::ZERO,
            vec2(10.0, 20.0),
            5,
            &RowSource::Live(screen, 0),
            &RowRenderContext {
                vrow: 0,
                global_line: 0,
                theme,
                selection: None,
                selection_background: None,
                search: None,
                row_links: &[],
                hover_link: None,
            },
            &mut CellText::new(&font),
        );
    });
    output.textures_delta.clear();
    let painted: Vec<_> = output
        .shapes
        .iter()
        .filter_map(|shape| match &shape.shape {
            Shape::Text(text) => Some(text.galley.text()),
            _ => None,
        })
        .collect();
    assert_eq!(painted, ["👩‍💻", "X"]);
}

#[test]
fn physical_grid_matches_cell_edges_and_pointer_positions() {
    for scale in [1.0, 1.25, 1.5, 2.0] {
        let step = vec2(11., 23.);
        let bounds = Rect::from_min_size(pos2(7., 13.), vec2(80. * step.x, 24. * step.y));
        let grid = CellGrid {
            bounds,
            step,
            scale,
        };
        assert_eq!(grid.size(), Size::new(24, 80).unwrap());
        for col in 0..80 {
            let rect = cell_span_rect(bounds.min / scale, step / scale, 17, col, col + 1);
            let px = (rect * scale).round();
            assert_eq!(px.size(), step);
            assert_eq!(grid.position(px.min / scale), (17, col));
            assert_eq!(grid.position((px.max - Vec2::splat(1.)) / scale), (17, col));
        }
    }
}

#[test]
fn terminal_glyph_positions_stay_fixed_when_foreground_color_moves() {
    use std::num::NonZeroU16;

    let cols = NonZeroU16::new(16).unwrap();
    let text = "M".repeat(usize::from(cols.get()));
    let theme = config::fallback_theme(true);
    let font = FontId::monospace(16.0);
    let row_ctx = RowRenderContext {
        vrow: 0,
        global_line: 0,
        theme,
        selection: None,
        selection_background: None,
        search: None,
        row_links: &[],
        hover_link: None,
    };

    for scale in [1.0, 1.25, 1.5, 2.0] {
        let ctx = egui::Context::default();
        ctx.set_pixels_per_point(scale);
        let paint = |source: RowSource<'_>| {
            let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                let painter = ui.painter();
                let width = painter
                    .layout_no_wrap("M".into(), font.clone(), Color32::WHITE)
                    .size()
                    .x;
                render_row(
                    painter,
                    pos2(8.0, 8.0),
                    vec2(width, font.size * 1.3),
                    cols.get(),
                    &source,
                    &row_ctx,
                    &mut CellText::new(&font),
                );
            });
            output.textures_delta.clear();
            output
                .shapes
                .retain(|shape| matches!(shape.shape, egui::Shape::Text(_)));
            ctx.tessellate(output.shapes, scale)
                .into_iter()
                .flat_map(|primitive| match primitive.primitive {
                    egui::epaint::Primitive::Mesh(mesh) => mesh.vertices,
                    _ => unreachable!("only text shapes were tessellated"),
                })
                .collect::<Vec<_>>()
        };

        let mut parser = vt100::Parser::new(NonZeroU16::MIN, cols, 0);
        parser.process(text.as_bytes());
        let plain_vertices = paint(RowSource::Live(parser.screen(), 0));
        assert_eq!(plain_vertices.len(), text.len() * 4);

        for col in 0..text.len() {
            let highlighted = format!("{}\x1b[31mM\x1b[0m{}", &text[..col], &text[col + 1..],);
            parser.process(b"\r");
            parser.process(highlighted.as_bytes());
            let scrollback = RenderedRow::from_basic_ansi(
                &highlighted,
                cols.get(),
                &mut vt100::Parser::new(NonZeroU16::MIN, cols, 0),
            );

            for source in [
                RowSource::Live(parser.screen(), 0),
                RowSource::Scrollback(Some(&scrollback)),
            ] {
                let vertices = paint(source);
                assert_eq!(vertices.len(), plain_vertices.len());
                for (i, (plain, actual)) in plain_vertices.iter().zip(vertices).enumerate() {
                    let glyph_col = i / 4;
                    assert_eq!(
                        actual.pos.round_to_pixels(scale),
                        plain.pos.round_to_pixels(scale),
                        "scale {scale}, highlight column {col}, glyph column {glyph_col}",
                    );
                    assert_eq!(
                        actual.color,
                        if glyph_col == col {
                            rgb(theme.palette[1])
                        } else {
                            rgb(theme.foreground)
                        },
                    );
                }
            }
        }
    }
}

#[test]
fn terminal_bold_has_consistent_ink_across_columns_at_fractional_scale() {
    use std::num::NonZeroU16;

    let cols = NonZeroU16::new(9).unwrap();
    let mut parser = vt100::Parser::new(NonZeroU16::MIN, cols, 0);
    parser.process(b"M\x1b[1mMMMMMMMM");
    let font = FontId::monospace(16.0);
    let origin = pos2(8.0, 8.0);
    let theme = config::fallback_theme(true);

    for scale in [1.0, 1.25, 1.5, 2.0] {
        for native in [true, false] {
            let ctx = egui::Context::default();
            ctx.set_pixels_per_point(scale);
            if native {
                ctx.set_fonts(crate::gui::fonts::definitions(None));
            }
            let mut width = 0.0;
            let mut output = ctx.run_ui(Default::default(), |ui| {
                let painter = ui.painter();
                width = painter
                    .layout_no_wrap("M".into(), font.clone(), Color32::WHITE)
                    .size()
                    .x;
                render_row(
                    painter,
                    origin,
                    vec2(width, font.size * 1.3),
                    cols.get(),
                    &RowSource::Live(parser.screen(), 0),
                    &RowRenderContext {
                        vrow: 0,
                        global_line: 0,
                        theme,
                        selection: None,
                        selection_background: None,
                        search: None,
                        row_links: &[],
                        hover_link: None,
                    },
                    &mut CellText::new(&font),
                );
            });
            output.textures_delta.clear();
            output
                .shapes
                .retain(|shape| matches!(shape.shape, Shape::Text(_)));
            let bold_quads = if native { 1 } else { 2 };
            assert_eq!(output.shapes.len(), 1 + 8 * bold_quads);
            for (i, shape) in output.shapes.iter().enumerate() {
                let Shape::Text(text) = &shape.shape else {
                    unreachable!();
                };
                let expected = if native && i != 0 {
                    crate::gui::fonts::bold_id(font.size)
                } else {
                    font.clone()
                };
                assert_eq!(text.galley.job.sections[0].format.font_id, expected);
            }

            let vertices: Vec<_> = ctx
                .tessellate(output.shapes, scale)
                .into_iter()
                .flat_map(|primitive| match primitive.primitive {
                    egui::epaint::Primitive::Mesh(mesh) => mesh.vertices,
                    _ => unreachable!("only text shapes were tessellated"),
                })
                .collect();
            let per_cell = 4 * bold_quads;
            assert_eq!(vertices.len(), 4 + 8 * per_cell);
            let mut ink = None;
            for (i, glyph) in vertices[4..].chunks_exact(per_cell).enumerate() {
                let x = glyph[0].pos.x;
                let anchor = ((origin.x + (i + 1) as f32 * width) * scale).round();
                let relative_ink = (x * scale).round() - anchor;
                assert_eq!(*ink.get_or_insert(relative_ink), relative_ink);
                if !native {
                    assert_eq!(((glyph[4].pos.x - x) * scale).round(), 1.0);
                }
            }
        }
    }
}

#[test]
fn terminal_block_cursor_reuses_styled_glyphs_and_clips_to_their_cells() {
    use std::num::NonZeroU16;

    let cols = NonZeroU16::new(3).unwrap();
    let font = FontId::monospace(16.0);
    let origin = pos2(8.3, 5.5);
    let cell_size = vec2(9.625, 16.0);
    let theme = config::fallback_theme(true);
    let cursor_color = rgb(config::CursorColor::default().resolve(theme));
    let row_ctx = RowRenderContext {
        vrow: 0,
        global_line: 0,
        theme,
        selection: None,
        selection_background: None,
        search: None,
        row_links: &[],
        hover_link: None,
    };
    let fixtures = [
        (" \x1b[1;3;4mM\x1b[2G", 1, 1..2),
        (" \x1b[1;3;4m界\x1b[2G", 1, 1..3),
        (" \x1b[1;3;4m界\x1b[3G", 2, 1..3),
        (" \x1b[1;3;4m界", 3, 1..3),
    ];
    for scale in [1.0, 1.25, 1.5, 2.0] {
        let ctx = egui::Context::default();
        ctx.set_pixels_per_point(scale);
        ctx.set_fonts(crate::gui::fonts::definitions(None));
        for (ansi, col, span) in &fixtures {
            let mut parser = vt100::Parser::new(NonZeroU16::MIN, cols, 0);
            parser.process(ansi.as_bytes());
            let screen = parser.screen();
            assert_eq!(screen.cursor_position(), (0, *col));
            let cursor_bounds =
                cell_span_rect(origin, cell_size, 0, span.start, span.end).round_to_pixels(scale);
            let mut output = ctx.run_ui(Default::default(), |ui| {
                let mut text = CellText::new(&font);
                render_row(
                    ui.painter(),
                    origin,
                    cell_size,
                    cols.get(),
                    &RowSource::Live(screen, 0),
                    &row_ctx,
                    &mut text,
                );
                render_block_cursor(
                    ui.painter(),
                    origin,
                    cell_size,
                    screen,
                    &row_ctx,
                    cursor_color,
                    &mut text,
                );
            });
            output.textures_delta.clear();
            let cursor_fill = output
                .shapes
                .iter()
                .position(|shape| matches!(
                    shape.shape,
                    Shape::Rect(ref rect) if rect.fill == rgb(theme.foreground) && rect.rect == cursor_bounds
                ))
                .expect("block cursor fills its entire span");
            let normal: Vec<_> = output.shapes[..cursor_fill]
                .iter()
                .filter(|shape| matches!(shape.shape, Shape::Text(_) | Shape::LineSegment { .. }))
                .collect();
            let cursor = &output.shapes[cursor_fill + 1..];
            assert!(normal.len() >= 2, "styled glyph and underline");
            assert_eq!(cursor.len(), normal.len());
            for (normal, cursor) in normal.into_iter().zip(cursor) {
                assert_eq!(cursor.clip_rect, cursor_bounds);
                match (&normal.shape, &cursor.shape) {
                    (Shape::Text(a), Shape::Text(b)) => {
                        assert_eq!(a.pos, b.pos);
                        assert!(Arc::ptr_eq(&a.galley, &b.galley));
                        assert_eq!(b.fallback_color, rgb(theme.background));
                    }
                    (
                        Shape::LineSegment { points: a, .. },
                        Shape::LineSegment { points: b, stroke },
                    ) => {
                        assert_eq!(a, b);
                        assert_eq!(stroke.color, rgb(theme.background));
                    }
                    _ => panic!("cursor changed the foreground shape"),
                }
            }
        }
    }
}

#[test]
fn terminal_underlines_join_at_cell_boundaries_including_spaces() {
    use std::num::NonZeroU16;

    let cols = NonZeroU16::new(3).unwrap();
    let mut parser = vt100::Parser::new(NonZeroU16::MIN, cols, 0);
    parser.process(b"\x1b[4mM M");
    let ctx = egui::Context::default();
    let scale = 1.25;
    ctx.set_pixels_per_point(scale);
    let font = FontId::monospace(16.0);
    let origin = pos2(7.5, 5.5);
    let cell_size = vec2(9.625, 20.8);
    let theme = config::fallback_theme(true);
    let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
        render_row(
            ui.painter(),
            origin,
            cell_size,
            cols.get(),
            &RowSource::Live(parser.screen(), 0),
            &RowRenderContext {
                vrow: 0,
                global_line: 0,
                theme,
                selection: None,
                selection_background: None,
                search: None,
                row_links: &[],
                hover_link: None,
            },
            &mut CellText::new(&font),
        );
    });
    output.textures_delta.clear();
    let lines: Vec<_> = output
        .shapes
        .into_iter()
        .filter_map(|shape| match shape.shape {
            egui::Shape::LineSegment { points, stroke } => {
                assert_eq!(stroke.color, rgb(theme.foreground));
                Some(points)
            }
            _ => None,
        })
        .collect();
    assert_eq!(lines.len(), usize::from(cols.get()));
    for pair in lines.windows(2) {
        assert_eq!(pair[0][1], pair[1][0]);
    }
}

#[test]
fn terminal_graphics_tile_the_cell_background_at_fractional_scale() {
    use std::num::NonZeroU16;

    let rows = NonZeroU16::new(2).unwrap();
    let cols = NonZeroU16::new(5).unwrap();
    let mut parser = vt100::Parser::new(rows, cols, 0);
    parser.process("\x1b[31;44m\u{e0b0}\u{e0b2}▀▄█\r\n▀▄".as_bytes());

    let ctx = egui::Context::default();
    let scale = 1.25;
    ctx.set_pixels_per_point(scale);
    let theme = config::fallback_theme(true);
    let origin = pos2(7.5, 5.5);
    let cell = vec2(10.6, 21.6);
    let font = FontId::monospace(17.0);
    let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
        let mut text = CellText::new(&font);
        for vrow in 0..rows.get() {
            render_row(
                ui.painter(),
                origin,
                cell,
                cols.get(),
                &RowSource::Live(parser.screen(), vrow),
                &RowRenderContext {
                    vrow,
                    global_line: u32::from(vrow),
                    theme,
                    selection: None,
                    selection_background: None,
                    search: None,
                    row_links: &[],
                    hover_link: None,
                },
                &mut text,
            );
        }
    });
    assert_eq!(output.pixels_per_point, scale);
    output.textures_delta.clear();

    let rect_in_pixels = |rect: Rect| {
        [rect.left(), rect.top(), rect.right(), rect.bottom()]
            .map(|coordinate| (coordinate * scale).round() as i32)
    };
    let foreground = rgb(theme.palette[1]);
    let background = rgb(theme.palette[4]);
    let mut blocks = Vec::new();
    let mut arrows = Vec::new();
    let mut backgrounds = Vec::new();
    for shape in output.shapes {
        match shape.shape {
            egui::Shape::Rect(rect) if rect.fill == foreground => {
                assert_eq!(rect.rect, rect.rect.round_to_pixels(scale));
                blocks.push(rect_in_pixels(rect.rect));
            }
            egui::Shape::Rect(rect) if rect.fill == background => {
                backgrounds.push(rect_in_pixels(rect.rect));
            }
            egui::Shape::Path(path) if path.fill == foreground => {
                assert_eq!(path.visual_bounding_rect(), shape.clip_rect);
                arrows.push(rect_in_pixels(shape.clip_rect));
            }
            egui::Shape::Text(glyph) => {
                panic!("cell graphic used font glyph {}", glyph.galley.text())
            }
            _ => {}
        }
    }
    assert_eq!(backgrounds, [[9, 7, 76, 34], [9, 34, 36, 61]]);
    assert_eq!(arrows, [[9, 7, 23, 34], [23, 7, 36, 34]]);
    assert_eq!(
        blocks,
        [
            [36, 7, 49, 20],
            [49, 20, 62, 34],
            [62, 7, 76, 34],
            [9, 34, 23, 47],
            [23, 47, 36, 61]
        ]
    );
}

#[test]
fn terminal_box_drawing_strokes_join_across_cells() {
    use std::num::NonZeroU16;

    let rows = NonZeroU16::new(5).unwrap();
    let cols = NonZeroU16::new(5).unwrap();
    let theme = config::fallback_theme(true);
    let origin = pos2(7.5, 5.5);
    let font = FontId::monospace(16.0);

    for (scale, line_height, double) in [
        (1.0, 1.3, false),
        (1.25, 1.3, false),
        (1.25, 1.6, true),
        (1.5, 1.6, false),
        (2.0, 1.0, true),
    ] {
        let frame = if double {
            "╔═╦═╗\r\n║ ║ ║\r\n╠═╬═╣\r\n║ ║ ║\r\n╚═╩═╝"
        } else {
            "┌─┬─┐\r\n│ │ │\r\n├─┼─┤\r\n│ │ │\r\n└─┴─┘"
        };
        let mut parser = vt100::Parser::new(rows, cols, 0);
        parser.process(frame.as_bytes());
        let ctx = egui::Context::default();
        ctx.set_pixels_per_point(scale);
        let mut cell = Vec2::ZERO;
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            let painter = ui.painter();
            let width = painter
                .layout_no_wrap("M".into(), font.clone(), Color32::WHITE)
                .size()
                .x;
            cell = vec2(width, font.size * line_height);
            let mut text = CellText::new(&font);
            for vrow in 0..rows.get() {
                render_row(
                    painter,
                    origin,
                    cell,
                    cols.get(),
                    &RowSource::Live(parser.screen(), vrow),
                    &RowRenderContext {
                        vrow,
                        global_line: u32::from(vrow),
                        theme,
                        selection: None,
                        selection_background: None,
                        search: None,
                        row_links: &[],
                        hover_link: None,
                    },
                    &mut text,
                );
            }
        });
        output.textures_delta.clear();
        let foreground = rgb(theme.foreground);
        let rectangles: Vec<_> = output
            .shapes
            .into_iter()
            .filter_map(|shape| match shape.shape {
                Shape::Rect(rect) if rect.fill == foreground => {
                    assert_eq!(rect.rect, rect.rect.round_to_pixels(scale));
                    Some(rect.rect)
                }
                Shape::Text(text) => {
                    panic!("box drawing used font glyph {}", text.galley.text())
                }
                _ => None,
            })
            .collect();
        let center = |row, col| {
            (cell_span_rect(origin, cell, row, col, col + 1) * scale)
                .round()
                .center()
        };
        let first = center(0, 0);
        let last = center(4, 4);
        let stroke_px = (font.size * scale / 16.0).round() as i32;
        let stroke_start = |center: f32| (center - stroke_px as f32 / 2.0).round() as i32;
        let filled = |x: i32, y: i32| {
            let sample = pos2((x as f32 + 0.5) / scale, (y as f32 + 0.5) / scale);
            rectangles.iter().any(|rect| rect.contains(sample))
        };
        let inset = if double { stroke_px + 1 } else { 0 };
        let tracks: &[i32] = if double { &[-1, stroke_px] } else { &[0] };
        for col in [0, 2, 4] {
            let x = stroke_start(center(0, col).x);
            for y in (first.y.ceil() as i32 + inset)..(last.y.floor() as i32 - inset) {
                if double && (y - center(2, col).y as i32).abs() <= inset {
                    // The inner rails turn at the middle junction.
                    continue;
                }
                for track in tracks {
                    assert!(
                        filled(x + track, y),
                        "gap at scale {scale}, column {col}, y {y}"
                    );
                }
            }
            if double {
                assert!(
                    !filled(x, center(1, col).y as i32),
                    "joined double rails at scale {scale}"
                );
            }
        }
        for row in [0, 2, 4] {
            let y = stroke_start(center(row, 0).y);
            for x in (first.x.ceil() as i32 + inset)..(last.x.floor() as i32 - inset) {
                if double && (x - center(row, 2).x as i32).abs() <= inset {
                    continue;
                }
                for track in tracks {
                    assert!(
                        filled(x, y + track),
                        "gap at scale {scale}, row {row}, x {x}"
                    );
                }
            }
        }
    }
}

#[test]
fn terminal_draws_braille_procedurally_with_seamless_cell_spacing() {
    use std::num::NonZeroU16;

    let rows = NonZeroU16::new(2).unwrap();
    let cols = NonZeroU16::new(5).unwrap();
    let mut parser = vt100::Parser::new(rows, cols, 0);
    parser.process("\u{2800}\u{2841}\u{2888}\u{28ff}A\r\n\u{28ff}\u{28ff}   ".as_bytes());

    let ctx = egui::Context::default();
    let font = FontId::monospace(16.0);
    let theme = config::fallback_theme(true);
    let cell = vec2(10.25, 25.2);
    let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
        let painter = ui.painter();
        let mut text = CellText::new(&font);
        for vrow in 0..rows.get() {
            render_row(
                painter,
                Pos2::ZERO,
                cell,
                cols.get(),
                &RowSource::Live(parser.screen(), vrow),
                &RowRenderContext {
                    vrow,
                    global_line: u32::from(vrow),
                    theme,
                    selection: None,
                    selection_background: None,
                    search: None,
                    row_links: &[],
                    hover_link: None,
                },
                &mut text,
            );
        }
    });
    output.textures_delta.clear();
    let mut dots = Vec::new();
    let mut text = Vec::new();
    for shape in &output.shapes {
        match &shape.shape {
            egui::Shape::Rect(rect) if rect.fill == rgb(theme.foreground) => dots.push(rect.rect),
            egui::Shape::Text(glyph) => text.push(glyph.galley.text()),
            _ => {}
        }
    }
    // Row 0: 0 + 2 + 2 + 8 = 12 dots; Row 1: 8 + 8 = 16 dots.
    assert_eq!(dots.len(), 28);
    assert_eq!(text, ["A"]);

    // Verify exact horizontal continuity across adjacent full Braille cells on row 1.
    let row1_top_dots: Vec<_> = dots
        .iter()
        .filter(|r| r.top() >= cell.y && r.top() < cell.y + cell.y / 4.0)
        .copied()
        .collect();
    assert_eq!(row1_top_dots.len(), 4);
    let inner_gap = row1_top_dots[1].left() - row1_top_dots[0].right();
    let cross_cell_gap = row1_top_dots[2].left() - row1_top_dots[1].right();
    assert!((inner_gap - cross_cell_gap).abs() < 1e-3);
}

#[test]
fn live_and_cached_decorations_share_style_color_and_geometry() {
    let mut parser = vt100::Parser::default();
    let ansi = "\x1b[9;58;2;21;42;63;4m \x1b[4:2mB\x1b[4:3mC\x1b[4:4mD\x1b[4:5mE";
    parser.process(ansi.as_bytes());
    let cached = RenderedRow::from_basic_ansi(ansi, 5, &mut vt100::Parser::default());
    let ctx = RowRenderContext {
        vrow: 0,
        global_line: 0,
        theme: config::fallback_theme(true),
        selection: None,
        selection_background: None,
        search: None,
        row_links: &[],
        hover_link: None,
    };
    let bounds = Rect::from_min_size(Pos2::ZERO, vec2(12., 22.));
    for source in [
        RowSource::Live(parser.screen(), 0),
        RowSource::Scrollback(Some(&cached)),
    ] {
        for (col, count) in [1, 2, 1, 6, 2].into_iter().enumerate() {
            let cell = resolve_cell(&source, col as u16, &ctx).unwrap();
            assert!(cell.has_foreground());
            let mut shapes = Vec::new();
            paint_decoration(&mut shapes, bounds, 1., &cell);
            assert_eq!(shapes.len(), count + 1);
            assert!(
                matches!(shapes[0], Shape::LineSegment{points, stroke} if points[0].y == bounds.center().y && stroke.color == cell.fg)
            );
            let color = Color32::from_rgb(21, 42, 63);
            for shape in &shapes[1..] {
                match shape {
                    Shape::LineSegment { stroke, .. } => assert_eq!(stroke.color, color),
                    Shape::Path(path) => {
                        assert_eq!(col, 2);
                        assert_eq!(path.stroke.color, egui::epaint::ColorMode::Solid(color));
                    }
                    _ => panic!("unexpected decoration"),
                }
            }
        }
    }
}

#[test]
fn color_emoji_centers_on_baseline_and_scales_down_only_on_overflow() {
    use std::num::NonZeroU16;

    use eframe::egui::epaint::text::{
        FontPriority, GlyphBitmap, GlyphRasterizer, GlyphRasterizerRequest, RasterizedGlyph,
    };

    let rasterizer = GlyphRasterizer::new(
        "test::synthetic_emoji",
        |request: &GlyphRasterizerRequest<'_>| {
            if !crate::gui::fonts::wants_color_emoji(request.cluster) {
                return None;
            }
            // Oversize ✅ so it triggers shrink-to-fit; keep ⚡ and ⚠️ comfortably inside 2 cells.
            let scale = if request.cluster == "✅" { 2.5 } else { 0.85 };
            let side = (request.font_size_px * scale).round().max(1.0) as usize;
            let image = egui::ColorImage::new([side, side], vec![Color32::YELLOW; side * side]);
            Some(RasterizedGlyph {
                bitmap: GlyphBitmap {
                    image,
                    offset_px: vec2(0.0, -(side as f32) * 0.8),
                    is_color: true,
                },
                advance_px: side as f32,
            })
        },
    )
    .with_priority(FontPriority::Highest);

    let cols = NonZeroU16::new(10).unwrap();
    let mut parser = vt100::Parser::new(NonZeroU16::MIN, cols, 0);
    // Bold ⚡ (cols 0..2), oversized ✅ (cols 2..4), bare ⚠ (col 4), ⚠️ (cols 5..7).
    parser.process("\x1b[1m⚡\x1b[0m✅⚠⚠\u{fe0f}\x1b[1G".as_bytes());
    let screen = parser.screen();
    let font = FontId::monospace(16.0);
    let origin = pos2(8.0, 6.0);
    let cell = vec2(10.0, 20.0);
    let theme = config::fallback_theme(true);
    let cursor_color = rgb(config::CursorColor::default().resolve(theme));
    let row_ctx = RowRenderContext {
        vrow: 0,
        global_line: 0,
        theme,
        selection: None,
        selection_background: None,
        search: None,
        row_links: &[],
        hover_link: None,
    };

    for scale in [1.0, 1.25, 1.5, 2.0] {
        let ctx = egui::Context::default();
        ctx.set_pixels_per_point(scale);
        ctx.set_fonts(crate::gui::fonts::definitions(None));
        ctx.add_glyph_rasterizer(rasterizer.clone());

        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            let mut text = CellText::new(&font);
            render_row(
                ui.painter(),
                origin,
                cell,
                cols.get(),
                &RowSource::Live(screen, 0),
                &row_ctx,
                &mut text,
            );
            render_block_cursor(
                ui.painter(),
                origin,
                cell,
                screen,
                &row_ctx,
                cursor_color,
                &mut text,
            );
        });
        output.textures_delta.clear();

        let text_shapes: Vec<_> = output
            .shapes
            .iter()
            .filter_map(|clipped| match &clipped.shape {
                Shape::Text(text) => Some((clipped.clip_rect, text)),
                _ => None,
            })
            .collect();
        // 4 cells on row + 1 block-cursor overlay for ⚡ (no synthetic bold duplicates).
        assert_eq!(text_shapes.len(), 5, "scale {scale}");

        let check_cell = |idx: usize, start: u16, end: u16, expected_color: bool| {
            let (clip, shape) = text_shapes[idx];
            let bounds = cell_span_rect(origin, cell, 0, start, end).round_to_pixels(scale);
            let is_color = shape
                .galley
                .rows
                .iter()
                .any(|row| row.glyphs.iter().any(|g| g.is_color));
            assert_eq!(is_color, expected_color, "idx {idx} scale {scale}");
            if expected_color {
                let ink = shape.galley.mesh_bounds.translate(shape.pos.to_vec2());
                let tol = 1.0 / scale + 0.01;
                assert!(
                    ink.left() >= bounds.left() - tol
                        && ink.right() <= bounds.right() + tol
                        && ink.top() >= bounds.top() - tol
                        && ink.bottom() <= bounds.bottom() + tol,
                    "idx {idx} scale {scale}: ink {ink:?} outside {bounds:?}"
                );
                assert!(
                    (ink.center().x - bounds.center().x).abs() <= tol,
                    "idx {idx} scale {scale}: not horizontally centered ({ink:?} vs {bounds:?})"
                );
                if idx == 1 {
                    assert_eq!(clip, bounds, "oversized emoji must clip to cell bounds");
                }
            }
        };

        check_cell(0, 0, 2, true); // ⚡ (bold, no overprint)
        check_cell(1, 2, 4, true); // ✅ (oversized, scaled + clipped)
        check_cell(2, 4, 5, false); // bare ⚠ (monochrome)
        check_cell(3, 5, 7, true); // ⚠️ (color)
        check_cell(4, 0, 2, true); // ⚡ under block cursor
        assert_eq!(
            text_shapes[4].0,
            cell_span_rect(origin, cell, 0, 0, 2).round_to_pixels(scale)
        );
    }
}

#[test]
fn rows_stay_centered_at_the_protocol_limit() {
    let height = f32::from(MAX_ROWS) * 8.;
    let mut grid = CellGrid {
        bounds: Rect::from_min_size(Pos2::ZERO, vec2(800., height + 40.)),
        step: vec2(5., 8.),
        scale: 1.,
    };
    let size = grid.size();
    assert_eq!(size.rows().get(), MAX_ROWS);
    grid.center_rows(size, 1.);
    assert_eq!(grid.bounds.top(), 20.);
    assert_eq!(grid.bounds.bottom(), height + 20.);
}

#[test]
fn centered_rows_share_spare_pixels_and_keep_pointer_coordinates() {
    for pixels_per_point in [1., 1.25, 1.5, 2.] {
        for (scale, row_height) in [(pixels_per_point, 21.), (1., 20.8)] {
            let step = vec2(10., row_height);
            for spare in [0., 1., 11., 20.] {
                let bounds =
                    Rect::from_min_size(pos2(4., 371.), vec2(800., 15. * row_height + spare));
                let mut grid = CellGrid {
                    bounds,
                    step,
                    scale,
                };
                let size = grid.size();
                assert_eq!(size, Size::new(15, 80).unwrap());
                grid.center_rows(size, pixels_per_point);
                let top = grid.bounds.top() - bounds.top();
                let bottom = bounds.bottom() - grid.bounds.bottom();
                assert!((top - bottom).abs() * pixels_per_point / scale <= 1.001);
                assert_eq!(grid.bounds.x_range(), bounds.x_range());
                assert_eq!(
                    grid.position((grid.bounds.min + vec2(5., 1.)) / scale),
                    (0, 0)
                );
                assert_eq!(
                    grid.position((grid.bounds.max - vec2(5., 1.)) / scale),
                    (14, 79)
                );
            }
        }
    }
}
