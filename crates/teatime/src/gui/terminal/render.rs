//! Cell geometry, glyph layout and painting for the terminal grid and block cursor.

#[cfg(target_os = "linux")]
pub(super) mod cache;
#[cfg(target_os = "linux")]
use {crate::gui::freetype::Style, cache::Draw};

use std::{ops::Range, sync::Arc};

use eframe::egui::{
    self, Color32, FontId, Pos2, Rect, Shape, Stroke, Vec2, emath::GuiRounding as _, pos2,
    text::LayoutJob, vec2,
};
use teatime_protocol::{HyperlinkSpan, MAX_COLS, MAX_ROWS, Size};
use vt100::{Color, Screen, Underline};

use super::{SearchMatch, rgb, rows::RowSource};
use crate::config::{self, Theme};

const PRINTABLE_ASCII: usize = (b'~' - b' ' + 1) as usize;
const MAX_JOINED_EMOJI_BYTES: usize = 64;

#[derive(Clone, Copy)]
struct ResolvedCell<'a> {
    contents: &'a str,
    fg: Color32,
    bg: Option<Color32>,
    bold: bool,
    italic: bool,
    underline: Underline,
    underline_color: Option<Color32>,
    strike: bool,
    wide: bool,
    wide_continuation: bool,
}

impl ResolvedCell<'_> {
    fn has_foreground(&self) -> bool {
        !self.wide_continuation
            && !self.contents.is_empty()
            && (self.contents != " " || self.underline != Underline::None || self.strike)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct BgRun {
    start_col: u16,
    end_col: u16,
    color: Color32,
}

// Keep sizes and hit tests in the same units as the renderer. FreeType uses
// integral physical pixels, egui keeps its existing fractional point metrics.
#[derive(Clone, Copy, PartialEq)]
pub(super) struct CellGrid {
    pub(super) bounds: Rect,
    pub(super) step: Vec2,
    pub(super) scale: f32,
}

impl CellGrid {
    pub(super) fn size(self) -> Size {
        let cells = self.bounds.size() / self.step;
        Size::new(
            cells.y.floor().clamp(1.0, f32::from(MAX_ROWS)) as u16,
            cells.x.floor().clamp(1.0, f32::from(MAX_COLS)) as u16,
        )
        .unwrap_or(Size::DEFAULT)
    }

    pub(super) fn position(self, pointer: Pos2) -> (u16, u16) {
        let offset = (pointer * self.scale - self.bounds.min) / self.step;
        (offset.y as u16, offset.x as u16)
    }

    pub(super) fn clamped_position(self, pointer: Pos2, screen: &Screen) -> (u16, u16) {
        let (row, col) = self.position(pointer);
        let (rows, cols) = screen.size();
        (row.min(rows.get() - 1), col.min(cols.get() - 1))
    }
}

pub(super) struct CellText<'a> {
    #[cfg(target_os = "linux")]
    pub(super) batch: Option<crate::gui::freetype::Batch>,
    #[cfg(target_os = "linux")]
    pub(super) recording: Option<cache::Cache>,
    font: &'a FontId,
    bold_font: FontId,
    ascii: [Option<CellGalley>; 4 * PRINTABLE_ASCII],
    shapes: Vec<Shape>,
}

impl<'a> CellText<'a> {
    pub(super) fn new(font: &'a FontId) -> Self {
        Self {
            font,
            #[cfg(target_os = "linux")]
            batch: None,
            #[cfg(target_os = "linux")]
            recording: None,
            bold_font: crate::gui::fonts::bold_id(font.size),
            ascii: [const { None }; 4 * PRINTABLE_ASCII],
            shapes: Vec::new(),
        }
    }

    pub(super) fn grid(&self, painter: &egui::Painter, bounds: Rect, line_height: f32) -> CellGrid {
        #[cfg(target_os = "linux")]
        if let Some(batch) = &self.batch {
            let scale = painter.pixels_per_point();
            return CellGrid {
                bounds: (bounds * scale).round(),
                step: batch.cell_pixels(),
                scale,
            };
        }
        let width = painter
            .layout_no_wrap("M".into(), self.font.clone(), Color32::WHITE)
            .size()
            .x
            .max(1.0);
        CellGrid {
            bounds,
            step: vec2(width, (self.font.size * line_height).max(self.font.size)),
            scale: 1.0,
        }
    }

    fn galley(
        &mut self,
        painter: &egui::Painter,
        contents: &str,
        bold: bool,
        italic: bool,
    ) -> CellGalley {
        let layout =
            || layout_styled_text(painter, contents, self.font, &self.bold_font, bold, italic);
        // Share layouts across cells and foreground colors in this pane's paint pass.
        if let [byte @ b' '..=b'~'] = contents.as_bytes() {
            let style = 2 * usize::from(bold) + usize::from(italic);
            let index = 4 * usize::from(*byte - b' ') + style;
            return self.ascii[index].get_or_insert_with(layout).clone();
        }
        layout()
    }

    #[cfg(target_os = "linux")]
    fn flush_glyphs(&mut self, painter: &egui::Painter) {
        if let Some(batch) = &mut self.batch
            && let Some(bytes) = batch.take_instances()
        {
            batch.paint(painter, bytes.clone());
            self.record(|| Draw::Glyphs(bytes));
        }
    }

    pub(super) fn flush_shapes(&mut self, painter: &egui::Painter) {
        #[cfg(target_os = "linux")]
        self.flush_glyphs(painter);
        #[cfg(target_os = "linux")]
        if self.recording.is_some() {
            for i in 0..self.shapes.len() {
                let shape = self.shapes[i].clone();
                self.record(|| Draw::Decoration(shape));
            }
        }
        if !self.shapes.is_empty() {
            painter.extend(self.shapes.drain(..));
        }
    }
}

#[derive(Clone)]
struct CellGalley {
    galley: Arc<egui::Galley>,
    synthetic_bold: bool,
    is_color: bool,
}

impl CellGalley {
    fn shapes(self, pos: Pos2, color: Color32, scale: f32) -> impl Iterator<Item = Shape> {
        let overprint = self.synthetic_bold.then(|| {
            // egui snaps each shape separately. Start from the snapped origin and
            // offset by whole physical pixels so the two copies never coincide.
            let offset = (0.45 * scale).round().max(1.0) / scale;
            Shape::galley(
                pos.round_to_pixels(scale) + vec2(offset, 0.0),
                self.galley.clone(),
                color,
            )
        });
        std::iter::once(Shape::galley(pos, self.galley, color)).chain(overprint)
    }
}

pub(super) struct RowRenderContext<'a> {
    pub(super) vrow: u16,
    pub(super) global_line: u32,
    pub(super) theme: &'a Theme,
    pub(super) selection: Option<Range<u16>>,
    pub(super) selection_background: Option<config::Rgb>,
    pub(super) search: Option<(&'a [SearchMatch], usize)>,
    pub(super) row_links: &'a [HyperlinkSpan],
    pub(super) hover_link: Option<&'a HyperlinkSpan>,
}

fn resolve_cell<'a>(
    source: &'a RowSource<'a>,
    col: u16,
    ctx: &RowRenderContext<'_>,
) -> Option<ResolvedCell<'a>> {
    let RowRenderContext {
        vrow,
        global_line,
        theme,
        ref selection,
        selection_background,
        search,
        row_links,
        hover_link,
    } = *ctx;
    let cell = source.cell(col)?;
    let mut underline = cell.underline_style();
    let underline_color = cell.underline_color();
    let bg_raw = cell.bgcolor();
    let inverse = cell.inverse();
    let selected = selection
        .as_ref()
        .is_some_and(|columns| columns.contains(&col));
    let search_hit = search.and_then(|(matches, active_idx)| {
        matches.iter().enumerate().find_map(|(i, hit)| {
            (hit.line == global_line && col >= hit.col && col < hit.col.saturating_add(hit.len))
                .then_some(i == active_idx)
        })
    });

    let mut fg = terminal_color(cell.fgcolor(), theme.foreground, theme);
    let mut bg_color = terminal_color(bg_raw, theme.background, theme);
    if inverse {
        std::mem::swap(&mut fg, &mut bg_color);
    }
    if let Some(is_current) = search_hit {
        bg_color = if is_current {
            rgb(theme.palette[3])
        } else {
            rgb(theme.palette[3]).gamma_multiply(0.45)
        };
        if is_current {
            fg = rgb(theme.background);
        }
    }
    if cell.dim() {
        fg = fg.gamma_multiply(0.65);
    }
    if selected {
        if let Some(background) = selection_background {
            bg_color = rgb(background);
        } else {
            std::mem::swap(&mut fg, &mut bg_color);
        }
    }
    let linked = hover_link
        .is_some_and(|link| link.row == vrow && col >= link.start_col && col < link.end_col)
        || row_links
            .iter()
            .any(|link| link.row == vrow && col >= link.start_col && col < link.end_col);
    if linked && underline == Underline::None {
        underline = Underline::Single;
    }

    let bg = (selected || search_hit.is_some() || inverse || bg_raw != Color::Default)
        .then_some(bg_color);

    Some(ResolvedCell {
        contents: cell.contents(),
        fg,
        bg,
        bold: cell.bold(),
        italic: cell.italic(),
        underline,
        underline_color: (underline_color != Color::Default)
            .then(|| terminal_color(underline_color, theme.foreground, theme)),
        strike: cell.strikethrough(),
        wide: cell.is_wide(),
        wide_continuation: cell.is_wide_continuation(),
    })
}

fn build_background_runs(cells: &[Option<ResolvedCell<'_>>]) -> Vec<BgRun> {
    let mut bg_runs: Vec<BgRun> = Vec::new();

    for (idx, cell) in cells.iter().enumerate() {
        let col = idx as u16;
        let Some(cell) = cell else {
            continue;
        };
        if cell.wide_continuation {
            continue;
        }
        let span_end = col.saturating_add(if cell.wide { 2 } else { 1 });
        if let Some(bg) = cell.bg {
            if let Some(last) = bg_runs.last_mut()
                && last.color == bg
                && last.end_col == col
            {
                last.end_col = span_end;
            } else {
                bg_runs.push(BgRun {
                    start_col: col,
                    end_col: span_end,
                    color: bg,
                });
            }
        }
    }
    bg_runs
}

// vt100 stores a ZWJ with the preceding wide cell. Present adjacent
// components together only when their original paint spans are compatible.
fn joined_emoji(
    cells: &[Option<ResolvedCell<'_>>],
    col: u16,
    cursor: Option<u16>,
) -> Option<(String, u16)> {
    let first = cells.get(usize::from(col))?.as_ref()?;
    if !first.wide || !first.contents.ends_with('\u{200d}') {
        return None;
    }
    let mut joined = first.contents.to_owned();
    let mut end = col.checked_add(2)?;
    while joined.ends_with('\u{200d}') {
        let next = cells.get(usize::from(end))?.as_ref()?;
        if !next.wide
            || next.wide_continuation
            || next.contents.is_empty()
            || joined.len() + next.contents.len() > MAX_JOINED_EMOJI_BYTES
            || (
                first.fg,
                first.bg,
                first.bold,
                first.italic,
                first.underline,
                first.underline_color,
                first.strike,
            ) != (
                next.fg,
                next.bg,
                next.bold,
                next.italic,
                next.underline,
                next.underline_color,
                next.strike,
            )
        {
            return None;
        }
        joined.push_str(next.contents);
        end = end.checked_add(2)?;
    }
    if usize::from(end) > cells.len() || cursor.is_some_and(|c| (col..end).contains(&c)) {
        return None;
    }
    Some((joined, end))
}

pub(super) fn render_row(
    painter: &egui::Painter,
    origin: Pos2,
    cell_size: Vec2,
    cols: u16,
    source: &RowSource<'_>,
    ctx: &RowRenderContext<'_>,
    text: &mut CellText<'_>,
) {
    let cells: Vec<_> = (0..cols)
        .map(|col| resolve_cell(source, col, ctx))
        .collect();
    for bg in build_background_runs(&cells) {
        let rect = cell_span_rect(origin, cell_size, ctx.vrow, bg.start_col, bg.end_col);
        painter.rect_filled(rect, 0, bg.color);
        #[cfg(target_os = "linux")]
        text.record(|| Draw::Background(rect, bg.color));
    }

    let scale = painter.pixels_per_point();
    // Anchor each cell before egui rounds its text position to physical pixels.
    // A color change must never move the text relative to the column.
    let mut col = 0;
    while col < cols {
        let Some(cell) = cells[usize::from(col)].filter(ResolvedCell::has_foreground) else {
            col += 1;
            continue;
        };
        if cell.wide && cell.contents.ends_with('\u{200d}') {
            let cursor = match source {
                RowSource::Live(screen, row)
                    if !screen.hide_cursor() && screen.cursor_position().0 == *row =>
                {
                    Some(screen.cursor_position().1)
                }
                _ => None,
            };
            if let Some((joined, end)) = joined_emoji(&cells, col, cursor) {
                let rect = cell_span_rect(origin, cell_size, ctx.vrow, col, end);
                let joined = ResolvedCell {
                    contents: &joined,
                    ..cell
                };
                paint_cell_foreground(painter, rect, cell_size.y, scale, &joined, text);
                col = end;
                continue;
            }
        }
        let end_col = col + if cell.wide { 2 } else { 1 };
        let rect = cell_span_rect(origin, cell_size, ctx.vrow, col, end_col);
        paint_cell_foreground(painter, rect, cell_size.y, scale, &cell, text);
        col += 1;
    }
    // FreeType quads are clipped to physical cells. Later rows' backgrounds
    // are disjoint, but strokes may cross an edge and must finish this row.
    if !text.shapes.is_empty() {
        text.flush_shapes(painter);
    }
}

pub(super) fn render_block_cursor(
    painter: &egui::Painter,
    origin: Pos2,
    cell_size: Vec2,
    screen: &Screen,
    ctx: &RowRenderContext<'_>,
    color: Color32,
    text: &mut CellText<'_>,
) {
    let cols = screen.size().1.get();
    // The parser can report the column just past the right margin while waiting to wrap.
    let mut col = screen.cursor_position().1.min(cols - 1);
    let source = RowSource::Live(screen, ctx.vrow);
    let mut cell = resolve_cell(&source, col, ctx);
    if cell.is_some_and(|cell| cell.wide_continuation)
        && let Some(previous) = col.checked_sub(1)
        && let Some(lead) = resolve_cell(&source, previous, ctx).filter(|cell| cell.wide)
    {
        col = previous;
        cell = Some(lead);
    }

    let width = if cell.is_some_and(|cell| cell.wide) {
        2
    } else {
        1
    };
    let rect = cell_span_rect(origin, cell_size, ctx.vrow, col, (col + width).min(cols));
    let scale = painter.pixels_per_point();
    let bounds = rect.round_to_pixels(scale);
    let cursor = painter.with_clip_rect(bounds);
    if ctx.selection_background.is_none()
        && ctx
            .selection
            .as_ref()
            .is_some_and(|span| span.contains(&col))
        && let Some(cell) = cell
    {
        // Keep both selected colors visible under the cursor.
        let outline = if cell.bg == Some(color) {
            cell.fg
        } else {
            color
        };
        cursor.rect_stroke(
            bounds,
            0,
            Stroke::new(1.0, outline),
            egui::StrokeKind::Inside,
        );
        return;
    }
    cursor.rect_filled(bounds, 0, color);
    if let Some(mut cell) = cell.filter(ResolvedCell::has_foreground) {
        // Keep the original rectangle for layout. Only the overlay's color and clip change.
        cell.fg = rgb(ctx.theme.background);
        paint_cell_foreground(&cursor, rect, cell_size.y, scale, &cell, text);
        text.flush_shapes(&cursor);
    }
}

fn paint_cell_foreground(
    painter: &egui::Painter,
    rect: Rect,
    cell_height: f32,
    scale: f32,
    cell: &ResolvedCell<'_>,
    text: &mut CellText<'_>,
) {
    paint_glyph(painter, rect, cell_height, scale, cell, text);
    if cell.underline != Underline::None || cell.strike {
        paint_decoration(&mut text.shapes, rect.round_to_pixels(scale), scale, cell);
    }
}

fn paint_decoration(shapes: &mut Vec<Shape>, bounds: Rect, scale: f32, cell: &ResolvedCell<'_>) {
    let pixel = scale.recip();
    let weight = scale.round().max(1.0) * pixel;
    if cell.strike {
        shapes.push(Shape::hline(
            bounds.x_range(),
            bounds.center().y,
            Stroke::new(weight, cell.fg),
        ));
    }
    let stroke = Stroke::new(weight, cell.underline_color.unwrap_or(cell.fg));
    let y = bounds.bottom() - weight;
    match cell.underline {
        Underline::None => {}
        Underline::Single => shapes.push(Shape::hline(bounds.x_range(), y, stroke)),
        Underline::Double => {
            shapes.push(Shape::hline(bounds.x_range(), y - 2.0 * weight, stroke));
            shapes.push(Shape::hline(bounds.x_range(), y, stroke));
        }
        Underline::Curly => {
            // Complete each wave at the cell boundary, including wide glyphs.
            let waves = (bounds.width() / (6.0 * weight)).round().clamp(1.0, 16.0) as usize;
            let steps = 4 * waves;
            let points = (0..=steps)
                .map(|i| {
                    let x = bounds.left() + bounds.width() * i as f32 / steps as f32;
                    let offset = [1.0, 0.0, 1.0, 2.0][i % 4];
                    pos2(x, y - offset * weight)
                })
                .collect();
            shapes.push(Shape::line(points, stroke));
        }
        Underline::Dotted | Underline::Dashed => {
            let period = if cell.underline == Underline::Dotted {
                2.0
            } else {
                6.0
            };
            let count = (bounds.width() / (period * weight))
                .round()
                .clamp(1.0, 64.0) as usize;
            let step = bounds.width() / count as f32;
            for i in 0..count {
                let x = bounds.left() + step * i as f32;
                shapes.push(Shape::hline(x..=x + step * 0.5, y, stroke));
            }
        }
    }
}

fn paint_glyph(
    painter: &egui::Painter,
    rect: Rect,
    cell_height: f32,
    scale: f32,
    cell: &ResolvedCell<'_>,
    text: &mut CellText<'_>,
) {
    #[cfg(target_os = "linux")]
    let style = Style {
        color: cell.fg,
        bold: cell.bold,
        italic: cell.italic,
    };
    if !cell.contents.is_ascii() {
        // Graphics can draw immediately using a different clip rectangle.
        text.flush_shapes(painter);
        if paint_cell_graphic(
            painter,
            rect,
            cell.contents,
            text.font,
            cell.fg,
            cell.bold,
            cell.italic,
        ) {
            #[cfg(target_os = "linux")]
            text.record(|| Draw::Special(rect, cell.contents.to_owned(), style));
            return;
        }
    }
    #[cfg(target_os = "linux")]
    if let Some(batch) = &mut text.batch {
        if !batch.push(painter.ctx(), cell.contents, rect, style) {
            text.flush_glyphs(painter);
            text.record(|| Draw::Special(rect, cell.contents.to_owned(), style));
            text.paint_fallback(painter, rect, cell.contents, style);
        }
        return;
    }
    let layout = text.galley(painter, cell.contents, cell.bold, cell.italic);
    let galley = &layout.galley;
    let top = rect.top() + ((cell_height - galley.size().y) / 2.0).max(0.0);
    if layout.is_color {
        let bounds = rect.round_to_pixels(scale);
        let ink = galley.mesh_bounds;
        if !ink.is_positive() {
            return;
        }
        if ink.width() > bounds.width() || ink.height() > bounds.height() {
            text.flush_shapes(painter);
            let mut font = text.font.clone();
            font.size *= (bounds.size() / ink.size()).min_elem();
            let fitted = layout_styled_text(
                painter,
                cell.contents,
                &font,
                &crate::gui::fonts::bold_id(font.size),
                cell.bold,
                cell.italic,
            );
            let ink = fitted.galley.mesh_bounds;
            if ink.is_positive() {
                let origin = bounds.center() - ink.center().to_vec2();
                painter.with_clip_rect(bounds).extend(fitted.shapes(
                    origin.round_to_pixels(scale),
                    cell.fg,
                    scale,
                ));
            }
            return;
        }
        let x = bounds.center().x - ink.center().x;
        let y = top.clamp(bounds.top() - ink.top(), bounds.bottom() - ink.bottom());
        text.shapes
            .extend(layout.shapes(pos2(x, y).round_to_pixels(scale), cell.fg, scale));
        return;
    }
    let pos = pos2(rect.left(), top);
    if !galley.is_empty() {
        text.shapes.extend(layout.shapes(pos, cell.fg, scale));
    }
}

#[cfg(target_os = "linux")]
impl CellText<'_> {
    fn paint_fallback(
        &mut self,
        painter: &egui::Painter,
        rect: Rect,
        contents: &str,
        style: Style,
    ) {
        let scale = painter.pixels_per_point();
        let layout = self.galley(painter, contents, style.bold, style.italic);
        // Bitmap emoji, variable weights, missing glyphs and oversized ink
        // use egui inside the exact same physical cell or wide-cell span.
        let bounds = rect.round_to_pixels(scale);
        let painter = painter.with_clip_rect(bounds);
        let mut layout = layout;
        let mut ink = layout.galley.mesh_bounds;
        if ink.is_positive() && (ink.width() > bounds.width() || ink.height() > bounds.height()) {
            let mut font = self.font.clone();
            font.size *= (bounds.size() / ink.size()).min_elem();
            layout = layout_styled_text(
                &painter,
                contents,
                &font,
                &crate::gui::fonts::bold_id(font.size),
                style.bold,
                style.italic,
            );
            ink = layout.galley.mesh_bounds;
        }
        if ink.is_positive() {
            let origin = bounds.center() - ink.center().to_vec2();
            painter.extend(layout.shapes(origin.round_to_pixels(scale), style.color, scale));
        }
    }
}

fn layout_styled_text(
    painter: &egui::Painter,
    text: &str,
    font: &FontId,
    bold_font: &FontId,
    bold: bool,
    italic: bool,
) -> CellGalley {
    let native_bold = bold
        && painter.fonts_mut(|fonts| {
            fonts.definitions().families.contains_key(&bold_font.family)
                && fonts.has_glyphs(bold_font, text)
        });
    let font = if native_bold { bold_font } else { font };
    let galley = layout_terminal_text(painter, text, font, italic);
    let is_color = galley
        .rows
        .iter()
        .any(|row| row.glyphs.iter().any(|glyph| glyph.is_color));
    let synthetic_bold = bold && !native_bold && !is_color;
    CellGalley {
        galley,
        synthetic_bold,
        is_color,
    }
}

fn layout_terminal_text(
    painter: &egui::Painter,
    text: &str,
    font: &FontId,
    italic: bool,
) -> Arc<egui::Galley> {
    let color = Color32::PLACEHOLDER;
    if italic {
        let format = egui::TextFormat {
            font_id: font.clone(),
            color,
            italics: true,
            ..Default::default()
        };
        painter.layout_job(LayoutJob::single_section(text.to_owned(), format))
    } else {
        painter.layout_no_wrap(text.to_owned(), font.clone(), color)
    }
}

fn paint_cell_graphic(
    painter: &egui::Painter,
    rect: Rect,
    text: &str,
    font: &FontId,
    color: Color32,
    bold: bool,
    italic: bool,
) -> bool {
    if text.is_ascii() {
        return false;
    }
    let scale = painter.pixels_per_point();
    match text {
        "▀" | "▄" | "█" => {
            let middle = rect.center().y.round_to_pixels(scale);
            let mut block = rect.round_to_pixels(scale);
            match text {
                "▀" => block.max.y = middle,
                "▄" => block.min.y = middle,
                _ => {}
            }
            painter.rect_filled(block, 0, color);
        }
        "\u{e0b0}" | "\u{e0b2}" => {
            let rect = rect.round_to_pixels(scale);
            let points = if text == "\u{e0b0}" {
                [rect.left_top(), rect.right_center(), rect.left_bottom()]
            } else {
                [rect.right_top(), rect.right_bottom(), rect.left_center()]
            };
            painter
                .with_clip_rect(rect)
                .add(egui::Shape::convex_polygon(
                    points.into(),
                    color,
                    Stroke::NONE,
                ));
        }
        "\u{e0a0}" | "\u{e0a1}" | "\u{e0a2}" | "\u{e0a3}" => {
            // Powerline icons can inherit a taller line box from the chosen font.
            let rect = rect.round_to_pixels(scale);
            let layout_at_size = |font: &FontId| {
                let bold_font = crate::gui::fonts::bold_id(font.size);
                layout_styled_text(painter, text, font, &bold_font, bold, italic)
            };
            let mut layout = layout_at_size(font);
            if layout.galley.mesh_bounds.height() > rect.height() {
                let mut fitted = font.clone();
                fitted.size *= rect.height() / layout.galley.mesh_bounds.height();
                layout = layout_at_size(&fitted);
            }
            let galley = &layout.galley;
            if galley.mesh_bounds.is_positive() {
                let x = rect.left() + (rect.width() - galley.size().x) / 2.0;
                let y = rect.center().y - galley.mesh_bounds.center().y;
                let painter = painter.with_clip_rect(Rect::from_min_max(
                    pos2(painter.clip_rect().left(), rect.top()),
                    pos2(painter.clip_rect().right(), rect.bottom()),
                ));
                painter.extend(layout.shapes(pos2(x, y), color, scale));
            }
        }
        _ => {
            return crate::gui::box_drawing::paint(painter, rect, text, font.size, color)
                || paint_braille_fallback(painter, rect, text, font, color, bold, italic);
        }
    }
    true
}

fn paint_braille_fallback(
    painter: &egui::Painter,
    rect: Rect,
    text: &str,
    font: &FontId,
    color: Color32,
    bold: bool,
    italic: bool,
) -> bool {
    let mut chars = text.chars();
    let Some(glyph @ '\u{2800}'..='\u{28ff}') = chars.next() else {
        return false;
    };
    if chars.next().is_some() || painter.fonts_mut(|fonts| fonts.has_glyph(font, glyph)) {
        return false;
    }

    let dots = u32::from(glyph) - 0x2800;
    let pitch = vec2(rect.width() / 2.0, rect.height() / 4.0);
    let radius = pitch.x.min(pitch.y) * if bold { 0.27 } else { 0.22 };
    // Unicode numbers the first three dots down each column, then the bottom pair.
    for (row, masks) in [[1, 8], [2, 16], [4, 32], [64, 128]]
        .into_iter()
        .enumerate()
    {
        let row = row as f32;
        let slant = if italic { (1.5 - row) * 0.12 } else { 0.0 };
        for (col, mask) in masks.into_iter().enumerate() {
            if dots & mask != 0 {
                let center =
                    rect.min + vec2((col as f32 + 0.5 + slant) * pitch.x, (row + 0.5) * pitch.y);
                painter.circle_filled(center, radius, color);
            }
        }
    }
    true
}

fn terminal_color(color: Color, default: config::Rgb, theme: &Theme) -> Color32 {
    match color {
        Color::Default => rgb(default),
        Color::Rgb(r, g, b) => Color32::from_rgb(r, g, b),
        Color::Idx(index @ 0..=15) => rgb(theme.palette[usize::from(index)]),
        Color::Idx(index @ 16..=231) => {
            let index = index - 16;
            let component = |value| if value == 0 { 0 } else { 55 + value * 40 };
            Color32::from_rgb(
                component(index / 36),
                component(index / 6 % 6),
                component(index % 6),
            )
        }
        Color::Idx(index) => Color32::from_gray(8 + (index - 232) * 10),
    }
}

pub(super) fn cell_span_rect(
    origin: Pos2,
    cell: Vec2,
    row: u16,
    start_col: u16,
    end_col: u16,
) -> Rect {
    Rect::from_min_max(
        origin + vec2(f32::from(start_col) * cell.x, f32::from(row) * cell.y),
        origin + vec2(f32::from(end_col) * cell.x, (f32::from(row) + 1.0) * cell.y),
    )
}

#[cfg(test)]
mod tests;
