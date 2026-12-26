use super::{Grid, Size};
use crate::{Callbacks, Cell, row::Row};
use alloc::{collections::VecDeque, vec::Vec};
use core::num::NonZeroU16;

// Limit history work even for a single uninterrupted stream with no newlines.
const MAX_RESTORE_ROWS: usize = 4096;
const MAX_RESTORE_CELLS: usize = 500_000;

impl Grid {
    /// Rebuild the completed lines above the cursor before the normal resize
    /// handles the input area, clipped rows and final viewport height.
    pub(crate) fn reflow(&mut self, size: Size, callbacks: &mut impl Callbacks) {
        if size.cols() < 2
            || self.scrollback_capacity() != 0
            || (size.cols == self.size.cols && size.rows <= self.size.rows)
        {
            return;
        }
        let mut start = self.pos.row;
        while start > 0 && self.rows[usize::from(start - 1)].wrap_width().is_some() {
            start -= 1;
        }
        let cursor_offset = self.pos.row - start;
        let capacity = size.rows().saturating_sub(cursor_offset + 1);
        // The intermediate grid contains the new prefix and the old input area.
        let tail = self.size.rows() - start;
        if capacity == 0 || capacity.checked_add(tail).is_none() {
            return;
        }
        let target =
            usize::from(size.rows()).saturating_sub(usize::from(tail) + self.rows_below.len());
        let capacity = usize::from(capacity);
        let mut output = VecDeque::with_capacity(capacity);
        let mut line = Vec::new();
        let mut budget = RestoreBudget {
            rows: MAX_RESTORE_ROWS,
            cells: MAX_RESTORE_CELLS,
        };
        if (size.cols > self.size.cols || size.rows > self.size.rows) && start > 0 {
            restore_line(callbacks, true, &mut budget, &mut line);
        }
        for row in &self.rows[..usize::from(start)] {
            row.append_to_line(&mut line);
            if row.wrap_width().is_none() {
                append_line(&mut output, &line, size.cols(), capacity, callbacks);
                line.clear();
            }
        }

        // Pull only as much history as fits in the newly available space.
        // The oldest logical line may itself extend above the new viewport.
        while output.len() < target && restore_line(callbacks, false, &mut budget, &mut line) {
            let available = target - output.len();
            let mut older = VecDeque::new();
            append_line(&mut older, &line, size.cols(), available, callbacks);
            for row in older.into_iter().rev() {
                output.push_front(row);
            }
            line.clear();
        }

        // Output is capped at capacity and tail contains at least the cursor row.
        let new_start = u16::try_from(output.len()).unwrap_or(u16::MAX);
        let shift = |row: u16| {
            row.saturating_sub(start.saturating_sub(new_start))
                .saturating_add(new_start.saturating_sub(start))
        };
        self.pos.row = new_start + cursor_offset;
        self.saved_pos.row = shift(self.saved_pos.row).min(new_start + tail - 1);
        if let Some(pos) = &mut self.resized_pos {
            pos.row = shift(pos.row);
        }
        self.rows.splice(..usize::from(start), output);
        self.size.rows = NonZeroU16::new(new_start + tail).unwrap_or(NonZeroU16::MIN);
        self.scroll_top = 0;
        self.scroll_bottom = self.size.rows() - 1;
    }
}

fn append_line(
    output: &mut VecDeque<Row>,
    line: &[Cell],
    cols: u16,
    capacity: usize,
    callbacks: &mut impl Callbacks,
) {
    for row in Row::wrap_line(line, cols) {
        if output.len() == capacity {
            if let Some(oldest) = output.pop_front() {
                callbacks.on_scroll(crate::capture::RowContents(&oldest), false);
            }
        }
        output.push_back(row);
    }
}

struct RestoreBudget {
    rows: usize,
    cells: usize,
}

fn restore_line(
    callbacks: &mut impl Callbacks,
    mut wrapped_only: bool,
    budget: &mut RestoreBudget,
    line: &mut Vec<Cell>,
) -> bool {
    let mut rows = Vec::new();
    while budget.rows > 0 && budget.cells > 0 {
        let Some((text, cols)) = callbacks.pop_scrollback(wrapped_only) else {
            break;
        };
        budget.rows -= 1;
        budget.cells = budget.cells.saturating_sub(usize::from(cols.get()));
        rows.push((text, cols));
        wrapped_only = true;
    }
    let restored = !rows.is_empty();
    for (text, cols) in rows.into_iter().rev() {
        let mut parser = crate::Parser::new(NonZeroU16::MIN, cols, 0);
        parser.process(text.as_bytes());
        if let Some(row) = parser.screen().grid().drawing_row(0) {
            row.append_to_line(line);
        }
    }
    restored
}
