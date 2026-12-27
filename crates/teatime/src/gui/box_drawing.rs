use eframe::egui::{
    Color32, Painter, Rangef, Rect, Shape, Stroke,
    epaint::{CubicBezierShape, RectShape},
    pos2, vec2,
};

pub(super) fn paint(painter: &Painter, rect: Rect, text: &str, size: f32, color: Color32) -> bool {
    let mut chars = text.chars();
    let Some(symbol) = chars.next() else {
        return false;
    };
    if chars.next().is_some() {
        return false;
    }

    let scale = painter.pixels_per_point();
    let unrounded = rect;
    let rect = (rect * scale).round();
    match symbol {
        '─'..='╿' => {
            // Keep shared edges and stroke widths in physical pixels until painting.
            let unit = (size * scale / 16.0).round().max(1.0);
            match symbol {
                '╭' => paint_arc(painter, rect, unit, scale, color, true, true),
                '╮' => paint_arc(painter, rect, unit, scale, color, false, true),
                '╯' => paint_arc(painter, rect, unit, scale, color, false, false),
                '╰' => paint_arc(painter, rect, unit, scale, color, true, false),
                '═'..='╬' => {
                    let index = (u32::from(symbol) - u32::from('═')) as usize;
                    paint_double(painter, rect, unit, scale, color, DOUBLE_STROKES[index]);
                }
                _ => {
                    let Some(weights) = single_strokes(symbol) else {
                        return false;
                    };
                    paint_single(painter, rect, unit, scale, color, weights);
                }
            }
            true
        }
        '\u{2580}'..='\u{259f}' => {
            paint_block(painter, rect, scale, color, symbol);
            true
        }
        '\u{2800}'..='\u{28ff}' => {
            paint_braille(painter, unrounded, color, symbol);
            true
        }
        _ => false,
    }
}

fn paint_block(painter: &Painter, rect: Rect, scale: f32, color: Color32, symbol: char) {
    let w = rect.width();
    let h = rect.height();
    let x0 = rect.left();
    let y0 = rect.top();
    let x1 = rect.right();
    let y1 = rect.bottom();
    let fill = |min_x: f32, min_y: f32, max_x: f32, max_y: f32, tint: Color32| {
        if min_x < max_x && min_y < max_y {
            painter.rect_filled(
                Rect::from_min_max(pos2(min_x, min_y), pos2(max_x, max_y)) / scale,
                0,
                tint,
            );
        }
    };
    let mid_x = x0 + (w / 2.0).floor();
    let mid_y = y0 + (h / 2.0).floor();
    match symbol {
        '▀' => fill(x0, y0, x1, mid_y, color),
        '▄' => fill(x0, mid_y, x1, y1, color),
        '█' => fill(x0, y0, x1, y1, color),
        '▁' | '▂' | '▃' | '▅' | '▆' | '▇' => {
            let eighths = (u32::from(symbol) - 0x2580) as f32;
            let top = y1 - (h * eighths / 8.0).round().clamp(1.0, h);
            fill(x0, top, x1, y1, color);
        }
        '▌' => fill(x0, y0, mid_x, y1, color),
        '▐' => fill(mid_x, y0, x1, y1, color),
        '▉' | '▊' | '▋' | '▍' | '▎' | '▏' => {
            let eighths = (0x2590 - u32::from(symbol)) as f32;
            let right = x0 + (w * eighths / 8.0).round().clamp(1.0, w);
            fill(x0, y0, right, y1, color);
        }
        '▔' => {
            let bottom = y0 + (h / 8.0).round().clamp(1.0, h);
            fill(x0, y0, x1, bottom, color);
        }
        '▕' => {
            let left = x1 - (w / 8.0).round().clamp(1.0, w);
            fill(left, y0, x1, y1, color);
        }
        '░' => fill(x0, y0, x1, y1, color.gamma_multiply(0.25)),
        '▒' => fill(x0, y0, x1, y1, color.gamma_multiply(0.50)),
        '▓' => fill(x0, y0, x1, y1, color.gamma_multiply(0.75)),
        '\u{2596}'..='\u{259f}' => {
            // Bits: TL=1, TR=2, BL=4, BR=8.
            const QUADRANTS: [u8; 10] = [
                0b0100, // ▖
                0b1000, // ▗
                0b0001, // ▘
                0b1101, // ▙
                0b1001, // ▚
                0b0111, // ▛
                0b1011, // ▜
                0b0010, // ▝
                0b0110, // ▞
                0b1110, // ▟
            ];
            let mask = QUADRANTS[(u32::from(symbol) - 0x2596) as usize];
            let top = mask & 0b0011;
            let bottom = (mask >> 2) & 0b0011;
            if top == 0b11 {
                fill(x0, y0, x1, mid_y, color);
            } else {
                if top & 0b01 != 0 {
                    fill(x0, y0, mid_x, mid_y, color);
                }
                if top & 0b10 != 0 {
                    fill(mid_x, y0, x1, mid_y, color);
                }
            }
            if bottom == 0b11 {
                fill(x0, mid_y, x1, y1, color);
            } else {
                if bottom & 0b01 != 0 {
                    fill(x0, mid_y, mid_x, y1, color);
                }
                if bottom & 0b10 != 0 {
                    fill(mid_x, mid_y, x1, y1, color);
                }
            }
        }
        _ => {}
    }
}

fn paint_braille(painter: &Painter, rect: Rect, color: Color32, symbol: char) {
    let dots = u32::from(symbol) - 0x2800;
    if dots == 0 || !rect.is_positive() {
        return;
    }
    // Place dots on the exact unrounded 2x4 cell pitch with subpixel AA so
    // fractional cell sizes do not produce periodic 1 px seams across columns or rows.
    let pitch_x = rect.width() / 2.0;
    let pitch_y = rect.height() / 4.0;
    let dot_size = vec2(pitch_x, pitch_y) * 0.6;
    // Unicode numbers the first three dots down each column, then the bottom pair.
    for (row, masks) in [[1, 8], [2, 16], [4, 32], [64, 128]]
        .into_iter()
        .enumerate()
    {
        let center_y = rect.top() + (row as f32 + 0.5) * pitch_y;
        for (col, mask) in masks.into_iter().enumerate() {
            if dots & mask != 0 {
                let center = pos2(rect.left() + (col as f32 + 0.5) * pitch_x, center_y);
                let mut shape =
                    RectShape::filled(Rect::from_center_size(center, dot_size), 0, color);
                shape.round_to_pixels = Some(false);
                painter.add(Shape::Rect(shape));
            }
        }
    }
}

fn paint_single(
    painter: &Painter,
    rect: Rect,
    unit: f32,
    scale: f32,
    color: Color32,
    [up, right, down, left]: [u8; 4],
) {
    let x = rect.x_range();
    let y = rect.y_range();
    let span = |axis, weight| centered_span(axis, unit * f32::from(weight));
    let vertical = span(x, up.max(down));
    let horizontal = span(y, left.max(right));
    // The junction owns the center so dim or translucent strokes blend only once.
    let pieces = [
        (vertical, horizontal),
        (span(x, up), Rangef::new(y.min, horizontal.min)),
        (Rangef::new(vertical.max, x.max), span(y, right)),
        (span(x, down), Rangef::new(horizontal.max, y.max)),
        (Rangef::new(x.min, vertical.min), span(y, left)),
    ];
    for (x, y) in pieces {
        if x.min < x.max && y.min < y.max {
            painter.rect_filled(Rect::from_x_y_ranges(x, y) / scale, 0, color);
        }
    }
}

fn paint_arc(
    painter: &Painter,
    rect: Rect,
    unit: f32,
    scale: f32,
    color: Color32,
    right: bool,
    down: bool,
) {
    let center_x = centered_span(rect.x_range(), unit).center();
    let center_y = centered_span(rect.y_range(), unit).center();
    let edge_x = if right { rect.right() } else { rect.left() };
    let edge_y = if down { rect.bottom() } else { rect.top() };
    // A quarter ellipse with horizontal and vertical tangents at the cell edges.
    let control = 0.552_284_8;
    let points = [
        pos2(edge_x, center_y),
        pos2(edge_x + (center_x - edge_x) * control, center_y),
        pos2(center_x, edge_y + (center_y - edge_y) * control),
        pos2(center_x, edge_y),
    ];
    painter.with_clip_rect(rect / scale).add(Shape::CubicBezier(
        CubicBezierShape::from_points_stroke(
            points.map(|point| point / scale),
            false,
            Color32::TRANSPARENT,
            Stroke::new(unit / scale, color),
        ),
    ));
}

fn centered_span(axis: Rangef, width: f32) -> Rangef {
    let min = (axis.center() - width / 2.0).round().max(axis.min);
    let max = (min + width).min(axis.max);
    Rangef::new(min, max)
}

fn paint_double(
    painter: &Painter,
    rect: Rect,
    unit: f32,
    scale: f32,
    color: Color32,
    pattern: [u8; 5],
) {
    let boundaries = |axis: Rangef| {
        let middle = centered_span(axis, unit);
        [
            axis.min,
            (middle.min - unit).max(axis.min),
            middle.min,
            middle.max,
            (middle.max + unit).min(axis.max),
            axis.max,
        ]
    };
    let x = boundaries(rect.x_range());
    let y = boundaries(rect.y_range());
    let mut top = 0;
    for band in pattern.chunk_by(|a, b| a == b) {
        let bottom = top + band.len();
        let row: [bool; 5] = std::array::from_fn(|col| band[0] & (0b10000 >> col) != 0);
        let mut left = 0;
        for run in row.chunk_by(|a, b| a == b) {
            let right = left + run.len();
            if run[0] && x[left] < x[right] && y[top] < y[bottom] {
                painter.rect_filled(
                    Rect::from_min_max(pos2(x[left], y[top]), pos2(x[right], y[bottom])) / scale,
                    0,
                    color,
                );
            }
            left = right;
        }
        top = bottom;
    }
}

// Each mask describes one of five bands, from the top of the cell to the bottom.
// The three middle columns and rows share the single-stroke center and the
// two rails beside it. The outer columns and rows extend to the cell edges.
const DOUBLE_STROKES: [[u8; 5]; 29] = [
    [0b00000, 0b11111, 0b00000, 0b11111, 0b00000], // ═
    [0b01010, 0b01010, 0b01010, 0b01010, 0b01010], // ║
    [0b00000, 0b00111, 0b00100, 0b00111, 0b00100], // ╒
    [0b00000, 0b00000, 0b01111, 0b01010, 0b01010], // ╓
    [0b00000, 0b01111, 0b01000, 0b01011, 0b01010], // ╔
    [0b00000, 0b11100, 0b00100, 0b11100, 0b00100], // ╕
    [0b00000, 0b00000, 0b11110, 0b01010, 0b01010], // ╖
    [0b00000, 0b11110, 0b00010, 0b11010, 0b01010], // ╗
    [0b00100, 0b00111, 0b00100, 0b00111, 0b00000], // ╘
    [0b01010, 0b01010, 0b01111, 0b00000, 0b00000], // ╙
    [0b01010, 0b01011, 0b01000, 0b01111, 0b00000], // ╚
    [0b00100, 0b11100, 0b00100, 0b11100, 0b00000], // ╛
    [0b01010, 0b01010, 0b11110, 0b00000, 0b00000], // ╜
    [0b01010, 0b11010, 0b00010, 0b11110, 0b00000], // ╝
    [0b00100, 0b00111, 0b00100, 0b00111, 0b00100], // ╞
    [0b01010, 0b01010, 0b01011, 0b01010, 0b01010], // ╟
    [0b01010, 0b01011, 0b01000, 0b01011, 0b01010], // ╠
    [0b00100, 0b11100, 0b00100, 0b11100, 0b00100], // ╡
    [0b01010, 0b01010, 0b11010, 0b01010, 0b01010], // ╢
    [0b01010, 0b11010, 0b00010, 0b11010, 0b01010], // ╣
    [0b00000, 0b11111, 0b00000, 0b11111, 0b00100], // ╤
    [0b00000, 0b00000, 0b11111, 0b01010, 0b01010], // ╥
    [0b00000, 0b11111, 0b00000, 0b11011, 0b01010], // ╦
    [0b00100, 0b11111, 0b00000, 0b11111, 0b00000], // ╧
    [0b01010, 0b01010, 0b11111, 0b00000, 0b00000], // ╨
    [0b01010, 0b11011, 0b00000, 0b11111, 0b00000], // ╩
    [0b00100, 0b11111, 0b00100, 0b11111, 0b00100], // ╪
    [0b01010, 0b01010, 0b11111, 0b01010, 0b01010], // ╫
    [0b01010, 0b11011, 0b00000, 0b11011, 0b01010], // ╬
];

// Weights in clockwise order from the top. Zero denotes an absent stroke.
fn single_strokes(symbol: char) -> Option<[u8; 4]> {
    Some(match symbol {
        '─' => [0, 1, 0, 1],
        '━' => [0, 2, 0, 2],
        '│' => [1, 0, 1, 0],
        '┃' => [2, 0, 2, 0],
        '┌' => [0, 1, 1, 0],
        '┍' => [0, 2, 1, 0],
        '┎' => [0, 1, 2, 0],
        '┏' => [0, 2, 2, 0],
        '┐' => [0, 0, 1, 1],
        '┑' => [0, 0, 1, 2],
        '┒' => [0, 0, 2, 1],
        '┓' => [0, 0, 2, 2],
        '└' => [1, 1, 0, 0],
        '┕' => [1, 2, 0, 0],
        '┖' => [2, 1, 0, 0],
        '┗' => [2, 2, 0, 0],
        '┘' => [1, 0, 0, 1],
        '┙' => [1, 0, 0, 2],
        '┚' => [2, 0, 0, 1],
        '┛' => [2, 0, 0, 2],
        '├' => [1, 1, 1, 0],
        '┝' => [1, 2, 1, 0],
        '┞' => [2, 1, 1, 0],
        '┟' => [1, 1, 2, 0],
        '┠' => [2, 1, 2, 0],
        '┡' => [2, 2, 1, 0],
        '┢' => [1, 2, 2, 0],
        '┣' => [2, 2, 2, 0],
        '┤' => [1, 0, 1, 1],
        '┥' => [1, 0, 1, 2],
        '┦' => [2, 0, 1, 1],
        '┧' => [1, 0, 2, 1],
        '┨' => [2, 0, 2, 1],
        '┩' => [2, 0, 1, 2],
        '┪' => [1, 0, 2, 2],
        '┫' => [2, 0, 2, 2],
        '┬' => [0, 1, 1, 1],
        '┭' => [0, 1, 1, 2],
        '┮' => [0, 2, 1, 1],
        '┯' => [0, 2, 1, 2],
        '┰' => [0, 1, 2, 1],
        '┱' => [0, 1, 2, 2],
        '┲' => [0, 2, 2, 1],
        '┳' => [0, 2, 2, 2],
        '┴' => [1, 1, 0, 1],
        '┵' => [1, 1, 0, 2],
        '┶' => [1, 2, 0, 1],
        '┷' => [1, 2, 0, 2],
        '┸' => [2, 1, 0, 1],
        '┹' => [2, 1, 0, 2],
        '┺' => [2, 2, 0, 1],
        '┻' => [2, 2, 0, 2],
        '┼' => [1, 1, 1, 1],
        '┽' => [1, 1, 1, 2],
        '┾' => [1, 2, 1, 1],
        '┿' => [1, 2, 1, 2],
        '╀' => [2, 1, 1, 1],
        '╁' => [1, 1, 2, 1],
        '╂' => [2, 1, 2, 1],
        '╃' => [2, 1, 1, 2],
        '╄' => [2, 2, 1, 1],
        '╅' => [1, 1, 2, 2],
        '╆' => [1, 2, 2, 1],
        '╇' => [2, 2, 1, 2],
        '╈' => [1, 2, 2, 2],
        '╉' => [2, 1, 2, 2],
        '╊' => [2, 2, 2, 1],
        '╋' => [2, 2, 2, 2],
        '╴' => [0, 0, 0, 1],
        '╵' => [1, 0, 0, 0],
        '╶' => [0, 1, 0, 0],
        '╷' => [0, 0, 1, 0],
        '╸' => [0, 0, 0, 2],
        '╹' => [2, 0, 0, 0],
        '╺' => [0, 2, 0, 0],
        '╻' => [0, 0, 2, 0],
        '╼' => [0, 2, 0, 1],
        '╽' => [1, 0, 2, 0],
        '╾' => [0, 1, 0, 2],
        '╿' => [2, 0, 1, 0],
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rounded_corner_meets_neighboring_strokes() {
        let ctx = eframe::egui::Context::default();
        ctx.set_pixels_per_point(1.25);
        let corner = Rect::from_min_max(pos2(7.5, 5.5), pos2(17.125, 26.3));
        let right = corner.translate(eframe::egui::vec2(corner.width(), 0.0));
        let below = corner.translate(eframe::egui::vec2(0.0, corner.height()));
        let mut output = ctx.run_ui(Default::default(), |ui| {
            for (rect, symbol) in [(corner, "╭"), (right, "─"), (below, "│")] {
                assert!(paint(ui.painter(), rect, symbol, 16.0, Color32::WHITE));
            }
        });
        output.textures_delta.clear();
        let [start, .., end] = output
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                Shape::CubicBezier(curve) => Some(curve.points),
                _ => None,
            })
            .unwrap();
        let rects: Vec<_> = output
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                Shape::Rect(rect) if rect.fill == Color32::WHITE => Some(rect.rect),
                _ => None,
            })
            .collect();
        assert!(
            rects
                .iter()
                .any(|rect| rect.left_center().distance(start) < 0.001)
        );
        assert!(
            rects
                .iter()
                .any(|rect| rect.center_top().distance(end) < 0.001)
        );
    }

    #[test]
    fn braille_grid_has_exact_uniform_pitch_across_fractional_cells_and_scales() {
        for scale in [1.0, 1.25, 1.5, 2.0] {
            let ctx = eframe::egui::Context::default();
            ctx.set_pixels_per_point(scale);
            let origin = pos2(7.5, 5.5);
            // Fractional cell dimensions (as in the default egui renderer) must
            // not introduce periodic seam gaps across 4-column or 5-row spans.
            let cell = vec2(10.25, 25.2);
            let mut output = ctx.run_ui(Default::default(), |ui| {
                let empty = Rect::from_min_size(origin, cell);
                assert!(paint(ui.painter(), empty, "\u{2800}", 16.0, Color32::WHITE));
                for row in 0..2 {
                    for col in 0..4 {
                        let rect = Rect::from_min_size(
                            origin + vec2(col as f32 * cell.x, row as f32 * cell.y),
                            cell,
                        );
                        assert!(paint(ui.painter(), rect, "\u{28ff}", 16.0, Color32::WHITE));
                    }
                }
            });
            output.textures_delta.clear();
            let rects: Vec<_> = output
                .shapes
                .iter()
                .filter_map(|shape| match &shape.shape {
                    Shape::Rect(rect) if rect.fill == Color32::WHITE => {
                        assert_eq!(rect.round_to_pixels, Some(false));
                        Some(rect.rect)
                    }
                    _ => None,
                })
                .collect();
            assert_eq!(rects.len(), 64, "scale {scale}");

            // Check top row of dots across 4 horizontal cells (8 dots).
            let mut xs: Vec<(f32, f32)> = rects
                .iter()
                .filter(|r| (r.top() - rects[0].top()).abs() < 1e-3)
                .map(|r| (r.left(), r.right()))
                .collect();
            xs.sort_by(|a, b| a.0.total_cmp(&b.0));
            assert_eq!(xs.len(), 8, "scale {scale}");
            let expected_gap_x = (cell.x / 2.0) * 0.4;
            for pair in xs.windows(2) {
                let gap = pair[1].0 - pair[0].1;
                assert!(
                    (gap - expected_gap_x).abs() < 1e-3,
                    "scale {scale}: horizontal gap {gap} != {expected_gap_x}"
                );
            }

            // Check leftmost column of dots across 2 vertical cells (8 dots).
            let mut ys: Vec<(f32, f32)> = rects
                .iter()
                .filter(|r| (r.left() - rects[0].left()).abs() < 1e-3)
                .map(|r| (r.top(), r.bottom()))
                .collect();
            ys.sort_by(|a, b| a.0.total_cmp(&b.0));
            assert_eq!(ys.len(), 8, "scale {scale}");
            let expected_gap_y = (cell.y / 4.0) * 0.4;
            for pair in ys.windows(2) {
                let gap = pair[1].0 - pair[0].1;
                assert!(
                    (gap - expected_gap_y).abs() < 1e-3,
                    "scale {scale}: vertical gap {gap} != {expected_gap_y}"
                );
            }
        }
    }

    #[test]
    fn all_block_elements_paint_procedurally_inside_cell_bounds() {
        let ctx = eframe::egui::Context::default();
        let rect = Rect::from_min_size(pos2(4.0, 8.0), eframe::egui::vec2(12.0, 24.0));
        let mut buf = [0u8; 4];
        for symbol in '\u{2580}'..='\u{259f}' {
            let text = symbol.encode_utf8(&mut buf);
            let mut output = ctx.run_ui(Default::default(), |ui| {
                assert!(
                    paint(ui.painter(), rect, text, 16.0, Color32::WHITE),
                    "U+{:04X}",
                    u32::from(symbol)
                );
            });
            output.textures_delta.clear();
            let rects: Vec<_> = output
                .shapes
                .iter()
                .filter_map(|shape| match &shape.shape {
                    Shape::Rect(r) => Some((r.rect, r.fill)),
                    _ => None,
                })
                .collect();
            assert!(
                !rects.is_empty(),
                "U+{:04X} drew nothing",
                u32::from(symbol)
            );
            for (drawn, _) in &rects {
                assert!(
                    rect.contains_rect(*drawn),
                    "U+{:04X} {drawn:?} outside {rect:?}",
                    u32::from(symbol)
                );
            }
            // No overlapping rectangles inside a quadrant glyph.
            for (i, (a, _)) in rects.iter().enumerate() {
                for (b, _) in &rects[i + 1..] {
                    assert!(
                        !a.intersect(*b).is_positive(),
                        "U+{:04X} overlapping rects {a:?} and {b:?}",
                        u32::from(symbol)
                    );
                }
            }
        }
    }
}
