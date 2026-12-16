use eframe::egui::{Color32, Painter, Rangef, Rect, Shape, Stroke, epaint::CubicBezierShape, pos2};

pub(super) fn paint(painter: &Painter, rect: Rect, text: &str, size: f32, color: Color32) -> bool {
    let mut chars = text.chars();
    let Some(symbol @ '─'..='╿') = chars.next() else {
        return false;
    };
    if chars.next().is_some() {
        return false;
    }

    let scale = painter.pixels_per_point();
    // Keep shared edges and stroke widths in physical pixels until painting.
    let unit = (size * scale / 16.0).round().max(1.0);
    let rect = (rect * scale).round();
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
}
