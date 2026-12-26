//! Track live and absolute selection endpoints, capture rows while dragging and publish copied text.

use std::{collections::BTreeMap, ops::RangeInclusive, sync::Arc, time::Duration};

use eframe::egui::{self, Pos2, Rect, Ui, Vec2};
use teatime_protocol::ScrollbackPosition;
use vt100::Screen;

use super::{
    ScrollbackCache, Terminal,
    rows::{RenderedRow, RowSource},
};

const MAX_SELECTED_ROWS: usize = 4096;
const DRAG_SCROLL_BASE_LINES_PER_SEC: f32 = 6.0;
const DRAG_SCROLL_OVERSHOOT_LINES_PER_SEC: f32 = 10.0;
const DRAG_SCROLL_MAX_LINES_PER_SEC: f32 = 60.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SelectionSpan {
    /// Endpoints relative to the live screen (`0..rows`) before scrolling into scrollback.
    Live { anchor: (u16, u16), end: (u16, u16) },
    /// Endpoints in absolute line numbers from `ScrollbackPage`.
    /// `live` records the `page.live` line number used to map live rows when `scroll.top == None`.
    Absolute {
        anchor: (u64, u16),
        end: (u64, u16),
        live: u64,
    },
}

#[derive(Clone, Debug)]
pub(super) struct Selection {
    span: SelectionSpan,
    pub(super) dragging: bool,
    captured_rows: BTreeMap<u64, Arc<RenderedRow>>,
    cols: u16,
}

impl Selection {
    fn range(&self) -> RangeInclusive<(u64, u16)> {
        match self.span {
            SelectionSpan::Live { anchor, end } => {
                let first = anchor.min(end);
                let last = anchor.max(end);
                (u64::from(first.0), first.1)..=(u64::from(last.0), last.1)
            }
            SelectionSpan::Absolute { anchor, end, .. } => anchor.min(end)..=anchor.max(end),
        }
    }

    pub(super) fn visible_line(&self, scroll_top: Option<u64>, vrow: u16) -> Option<u64> {
        match self.span {
            SelectionSpan::Live { .. } => scroll_top.is_none().then_some(u64::from(vrow)),
            SelectionSpan::Absolute { live, .. } => {
                Some(scroll_top.unwrap_or(live).saturating_add(u64::from(vrow)))
            }
        }
    }
}

impl Terminal {
    pub(super) fn clear_selection(&mut self) {
        self.selection = None;
        self.drag_scroll_fraction = 0.0;
    }

    #[cfg(test)]
    fn select(&mut self, anchor: (u16, u16), end: (u16, u16)) {
        let cols = self.scroll.page.request.map_or(0, |req| req.cols);
        self.select_with_drag(anchor, end, cols, false);
    }

    pub(super) fn select_word(&mut self, screen: &Screen, row: u16, col: u16) {
        self.clear_selection();
        let (rows, cols) = screen.size();
        let cols = cols.get();
        let source = self.row_source(screen, row);
        // The pointer may be on the continuation cell of a wide glyph.
        let Some((start, text, width)) = source
            .text_cells(col.saturating_sub(1)..col + 1)
            .find(|&(start, _, width)| col < start + width)
        else {
            return;
        };
        if text.chars().all(char::is_whitespace) {
            return;
        }
        let mut first = (row, start);
        let mut last = (row, (start + width).min(cols) - 1);
        let is_word = |text: &str| {
            text.starts_with(|ch: char| {
                ch.is_alphanumeric() || matches!(ch, '_' | '-' | '.' | '/' | '~')
            })
        };
        if is_word(text) {
            // The row before a soft break owns the wrap flag.
            for r in (0..=row).rev() {
                let source = self.row_source(screen, r);
                if r != row && !source.wrapped(cols) {
                    break;
                }
                let end = if r == row { start } else { cols };
                for (col, text, _) in source.text_cells(0..end).rev() {
                    if !is_word(text) {
                        break;
                    }
                    first = (r, col);
                }
                if first != (r, 0) {
                    break;
                }
            }
            for r in row..rows.get() {
                let source = self.row_source(screen, r);
                let start = if r == row { last.1 + 1 } else { 0 };
                for (col, text, width) in source.text_cells(start..cols) {
                    if !is_word(text) {
                        break;
                    }
                    last = (r, (col + width).min(cols) - 1);
                }
                if last != (r, cols - 1) || !source.wrapped(cols) {
                    break;
                }
            }
        }
        self.select_with_drag(first, last, cols, false);
    }

    pub(super) fn select_with_drag(
        &mut self,
        anchor: (u16, u16),
        end: (u16, u16),
        cols: u16,
        dragging: bool,
    ) {
        let span = if let Some(top) = self.scroll.top {
            SelectionSpan::Absolute {
                anchor: (top.saturating_add(u64::from(anchor.0)), anchor.1),
                end: (top.saturating_add(u64::from(end.0)), end.1),
                live: self.scroll.page.live,
            }
        } else {
            SelectionSpan::Live { anchor, end }
        };
        let mut selection = Selection {
            span,
            dragging,
            captured_rows: BTreeMap::new(),
            cols,
        };
        if let SelectionSpan::Absolute { anchor, end, .. } = selection.span {
            capture_page_rows(
                &mut selection.captured_rows,
                &self.scroll.page,
                anchor.0,
                end.0,
            );
        }
        self.selection = Some(selection);
    }

    pub(super) fn sync_selection(&mut self, screen: &Screen, cols: u16) {
        if screen.alternate_screen()
            && matches!(
                self.selection.as_ref().map(|s| s.span),
                Some(SelectionSpan::Absolute { .. })
            )
        {
            self.selection = None;
            self.drag_scroll_fraction = 0.0;
            return;
        }
        let Some(selection) = &mut self.selection else {
            return;
        };
        if selection.cols != 0 && selection.cols != cols {
            self.clear_selection();
            return;
        }
        match (selection.span, self.scroll.top) {
            (SelectionSpan::Live { .. }, None) => {}
            (SelectionSpan::Live { anchor, end }, Some(_)) => {
                if selection.dragging {
                    let live = self.scroll.page.live;
                    let abs_anchor = (live.saturating_add(u64::from(anchor.0)), anchor.1);
                    let abs_end = (live.saturating_add(u64::from(end.0)), end.1);
                    selection.span = SelectionSpan::Absolute {
                        anchor: abs_anchor,
                        end: abs_end,
                        live,
                    };
                    capture_page_rows(
                        &mut selection.captured_rows,
                        &self.scroll.page,
                        abs_anchor.0,
                        abs_end.0,
                    );
                    capture_live_rows(
                        &mut selection.captured_rows,
                        screen,
                        live,
                        abs_anchor.0,
                        abs_end.0,
                        cols,
                    );
                } else {
                    self.selection = None;
                }
            }
            (SelectionSpan::Absolute { anchor, end, .. }, Some(_)) => {
                capture_page_rows(
                    &mut selection.captured_rows,
                    &self.scroll.page,
                    anchor.0,
                    end.0,
                );
            }
            (
                SelectionSpan::Absolute {
                    anchor,
                    end,
                    ref mut live,
                },
                None,
            ) => {
                if self.scroll.page.request.is_some() {
                    *live = self.scroll.page.live;
                }
                capture_page_rows(
                    &mut selection.captured_rows,
                    &self.scroll.page,
                    anchor.0,
                    end.0,
                );
            }
        }
    }

    pub(super) fn update_selection_end(&mut self, screen: &Screen, point: (u16, u16), cols: u16) {
        let Some(selection) = &mut self.selection else {
            return;
        };
        match &mut selection.span {
            SelectionSpan::Live { end, .. } => {
                *end = point;
            }
            SelectionSpan::Absolute { anchor, end, live } => {
                let base = self.scroll.top.unwrap_or(*live);
                *end = (base.saturating_add(u64::from(point.0)), point.1);
                capture_page_rows(
                    &mut selection.captured_rows,
                    &self.scroll.page,
                    anchor.0,
                    end.0,
                );
                if self.scroll.top.is_none() {
                    capture_live_rows(
                        &mut selection.captured_rows,
                        screen,
                        *live,
                        anchor.0,
                        end.0,
                        cols,
                    );
                }
            }
        }
    }

    pub(super) fn auto_scroll_selection(
        &mut self,
        ui: &Ui,
        screen: &Screen,
        cache: &ScrollbackCache,
        grid: Rect,
        cell: Vec2,
        pointer: Pos2,
    ) {
        if screen.alternate_screen() || !cache.supported {
            self.drag_scroll_fraction = 0.0;
            return;
        }
        let scroll_pending = self.scroll.is_pending();
        if pointer.y < grid.top() {
            let at_top = self
                .scroll
                .top
                .is_some_and(|top| top <= self.scroll.page.first)
                && self.scroll.requested == Some(ScrollbackPosition::Line(self.scroll.page.first));
            if at_top || scroll_pending {
                return;
            }
            let overshoot = grid.top() - pointer.y;
            let dt = ui.input(|i| i.stable_dt).clamp(1.0 / 240.0, 0.1);
            let rate = (DRAG_SCROLL_BASE_LINES_PER_SEC
                + (overshoot / cell.y) * DRAG_SCROLL_OVERSHOOT_LINES_PER_SEC)
                .min(DRAG_SCROLL_MAX_LINES_PER_SEC);
            self.drag_scroll_fraction = self.drag_scroll_fraction.max(0.0) + rate * dt;
            let whole = self.drag_scroll_fraction.floor() as i32;
            if whole > 0 {
                self.drag_scroll_fraction -= whole as f32;
                self.scroll.move_lines(whole);
            }
            ui.ctx().request_repaint_after(Duration::from_millis(16));
        } else if pointer.y >= grid.bottom() {
            if self.scroll.requested.is_none() || scroll_pending {
                self.drag_scroll_fraction = 0.0;
                return;
            }
            let overshoot = pointer.y - grid.bottom();
            let dt = ui.input(|i| i.stable_dt).clamp(1.0 / 240.0, 0.1);
            let rate = (DRAG_SCROLL_BASE_LINES_PER_SEC
                + (overshoot / cell.y) * DRAG_SCROLL_OVERSHOOT_LINES_PER_SEC)
                .min(DRAG_SCROLL_MAX_LINES_PER_SEC);
            self.drag_scroll_fraction = self.drag_scroll_fraction.min(0.0) - rate * dt;
            let whole = self.drag_scroll_fraction.ceil() as i32;
            if whole < 0 {
                self.drag_scroll_fraction -= whole as f32;
                self.scroll.move_lines(whole);
            }
            ui.ctx().request_repaint_after(Duration::from_millis(16));
        } else {
            self.drag_scroll_fraction = 0.0;
        }
    }

    pub(super) fn range(&self) -> Option<RangeInclusive<(u64, u16)>> {
        self.selection.as_ref().map(Selection::range)
    }

    fn selection_row_source<'a>(
        &'a self,
        screen: &'a Screen,
        selection: &'a Selection,
        line: u64,
        live: u64,
    ) -> RowSource<'a> {
        let rows = u64::from(screen.size().0.get());
        if self.scroll.top.is_none() && line >= live {
            let offset = line - live;
            if offset < rows {
                return RowSource::Live(screen, offset as u16);
            }
        }
        let page = &self.scroll.page;
        if (page.includes_live || line < page.live)
            && let Some(row) = page.row(line)
        {
            return RowSource::Scrollback(Some(row));
        }
        if let Some(row) = selection.captured_rows.get(&line) {
            return RowSource::Scrollback(Some(row.as_ref()));
        }
        if line >= live {
            let offset = line - live;
            if offset < rows {
                return RowSource::Live(screen, offset as u16);
            }
        }
        RowSource::Scrollback(None)
    }

    pub(super) fn copy(&self, ui: &Ui, screen: &Screen) {
        if let Some(text) = self.selected_text(screen) {
            ui.ctx().copy_text(text);
        }
    }

    pub(super) fn publish_selection(&self, ui: &Ui, screen: &Screen, copy_on_select: bool) {
        let Some(text) = self.selected_text(screen) else {
            return;
        };
        if copy_on_select {
            ui.ctx().copy_text(text.clone());
        }
        ui.ctx()
            .send_cmd(egui::OutputCommand::TextSelectionSettled(text));
    }

    fn selected_text(&self, screen: &Screen) -> Option<String> {
        let selection = self.selection.as_ref()?;
        let range = selection.range();
        let (rows, cols) = screen.size();
        let mut text = String::new();
        let mut has_selected_cells = false;
        match selection.span {
            SelectionSpan::Live { .. } => {
                if self.scroll.top.is_some() {
                    return None;
                }
                let first_row = range.start().0 as u16;
                let last_row = (range.end().0 as u16).min(rows.get() - 1);
                for row in first_row..=last_row {
                    let source = RowSource::Live(screen, row);
                    if let Some(columns) =
                        source.selected_columns(u64::from(row), cols.get(), &range)
                    {
                        source.write_text(&mut text, columns);
                        has_selected_cells = true;
                    }
                    if row < last_row && !source.wrapped(cols.get()) {
                        text.push('\n');
                    }
                }
            }
            SelectionSpan::Absolute { live, .. } => {
                let first_line = range.start().0;
                let last_line = range
                    .end()
                    .0
                    .min(first_line.saturating_add((MAX_SELECTED_ROWS - 1) as u64));
                for line in first_line..=last_line {
                    let source = self.selection_row_source(screen, selection, line, live);
                    if let Some(columns) = source.selected_columns(line, cols.get(), &range) {
                        source.write_text(&mut text, columns);
                        has_selected_cells = true;
                    }
                    if line < last_line && !source.wrapped(cols.get()) {
                        text.push('\n');
                    }
                }
            }
        }
        has_selected_cells.then_some(text)
    }
}

fn capture_page_rows(
    captured: &mut BTreeMap<u64, Arc<RenderedRow>>,
    page: &ScrollbackCache,
    a: u64,
    b: u64,
) {
    let min_line = a.min(b);
    let max_line = a.max(b);
    captured.retain(|&line, _| (min_line..=max_line).contains(&line));
    if page.rows.is_empty() {
        return;
    }
    let page_end = page.start.saturating_add(page.rows.len() as u64);
    let from = min_line.max(page.start);
    let to = max_line.saturating_add(1).min(page_end);
    for line in from..to {
        if captured.len() >= MAX_SELECTED_ROWS {
            break;
        }
        if !captured.contains_key(&line)
            && let Some(idx) = usize::try_from(line - page.start).ok()
            && let Some(row) = page.rows.get(idx)
        {
            captured.insert(line, Arc::clone(row));
        }
    }
}

fn capture_live_rows(
    captured: &mut BTreeMap<u64, Arc<RenderedRow>>,
    screen: &Screen,
    live: u64,
    a: u64,
    b: u64,
    cols: u16,
) {
    let min_line = a.min(b);
    let max_line = a.max(b);
    let rows = u64::from(screen.size().0.get());
    let from = min_line.max(live);
    let to = max_line.saturating_add(1).min(live.saturating_add(rows));
    for line in from..to {
        if captured.len() >= MAX_SELECTED_ROWS {
            break;
        }
        captured.entry(line).or_insert_with(|| {
            let vrow = (line - live) as u16;
            Arc::new(RenderedRow::from_screen_row(screen, vrow, cols))
        });
    }
}

#[cfg(test)]
mod tests;
