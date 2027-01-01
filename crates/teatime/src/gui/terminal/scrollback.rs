//! Anchor the viewport to retained lines and match incoming pages to the requested grid.

use std::sync::Arc;

use eframe::egui::MouseWheelUnit;
use teatime_protocol::{MAX_SCROLLBACK_SLICE, ScrollbackPage, ScrollbackPosition};
use vt100::Screen;

use super::{
    Attachment, Terminal,
    rows::{RenderedRow, RowSource},
};

const SCROLL_WHEEL_LINES: f32 = 3.0;

pub(super) fn wheel_rows(unit: MouseWheelUnit, delta: f32, cell_height: f32, rows: u16) -> f32 {
    match unit {
        MouseWheelUnit::Point => delta / cell_height,
        MouseWheelUnit::Line => delta * SCROLL_WHEEL_LINES,
        MouseWheelUnit::Page => delta * f32::from(rows),
    }
}

#[derive(Clone, Debug, Default)]
pub(super) struct ScrollbackCache {
    pub(super) first: u64,
    pub(super) live: u64,
    pub(super) start: u64,
    pub(super) rows: Vec<Arc<RenderedRow>>,
    pub(super) request: Option<ScrollRequest>,
    pub(super) includes_live: bool,
    pub(super) supported: bool,
}

impl ScrollbackCache {
    pub(super) fn empty() -> Arc<Self> {
        static EMPTY: std::sync::LazyLock<Arc<ScrollbackCache>> = std::sync::LazyLock::new(|| {
            Arc::new(ScrollbackCache {
                supported: true,
                ..Default::default()
            })
        });
        Arc::clone(&EMPTY)
    }

    pub(super) fn from_page(
        page: ScrollbackPage,
        includes_live: bool,
        request: ScrollRequest,
        parser: &mut vt100::Parser,
    ) -> Self {
        let rows = page
            .rows
            .iter()
            .enumerate()
            .map(|(index, raw)| {
                let mut row = RenderedRow::from_basic_ansi(raw, request.cols, parser);
                // A resize can change which cells meet at the right margin.
                row.wrapped = page.wrap_cols.as_ref().and_then(|widths| widths.get(index))
                    == Some(&request.cols);
                Arc::new(row)
            })
            .collect();
        Self {
            first: page.first,
            live: page.live,
            start: page.start,
            rows,
            request: Some(request),
            includes_live,
            supported: true,
        }
    }

    pub(super) fn row(&self, line: u64) -> Option<&RenderedRow> {
        let idx = usize::try_from(line.checked_sub(self.start)?).ok()?;
        self.rows.get(idx).map(Arc::as_ref)
    }

    fn covers(&self, top: u64, rows: u16, cols: u16) -> bool {
        let Some(request) = self
            .request
            .filter(|req| req.cols == cols && req.rows == rows)
        else {
            return false;
        };
        let cached_end = self.start.saturating_add(self.rows.len() as u64);
        let end = top.saturating_add(u64::from(rows));
        let end = if self.includes_live {
            if self.rows.len() < usize::from(request.limit) {
                end.min(cached_end)
            } else {
                end
            }
        } else {
            end.min(self.live)
        };
        self.start <= top && top < cached_end && end <= cached_end
    }

    pub(super) fn retained(&self) -> u32 {
        (self.live - self.first) as u32
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct ScrollRequest {
    pub(super) attachment: Attachment,
    pub(super) position: ScrollbackPosition,
    pub(super) legacy_offset: u32,
    pub(super) before: u16,
    pub(super) limit: u16,
    pub(super) rows: u16,
    pub(super) cols: u16,
    pub(super) epoch: u64,
}

#[derive(Default)]
pub(super) struct ScrollViewport {
    pub(super) attachment: Attachment,
    // Keep painting the current top and page until the requested rows arrive.
    pub(super) requested: Option<ScrollbackPosition>,
    pub(super) top: Option<u64>,
    pub(super) page: Arc<ScrollbackCache>,
    pub(super) fraction: f32,
    pub(super) epoch: u64,
}

impl ScrollViewport {
    pub(super) fn follow_live(&mut self) {
        if self.requested.take().is_some() {
            self.epoch = self.epoch.wrapping_add(1);
        }
        self.top = None;
        self.fraction = 0.0;
    }

    pub(super) fn wheel(&mut self, unit: MouseWheelUnit, delta: f32, cell_height: f32, rows: u16) {
        let lines = wheel_rows(unit, delta, cell_height, rows);
        if lines.is_finite() {
            let mut accumulated = self.fraction + lines;
            if self.requested.is_none() {
                accumulated = accumulated.max(0.0);
            }
            let whole = accumulated as i32;
            self.fraction = accumulated.fract();
            self.move_lines(whole);
        }
    }

    pub(super) fn move_lines(&mut self, lines: i32) {
        if lines == 0 {
            return;
        }
        match self.requested {
            Some(ScrollbackPosition::Line(top)) => {
                let top = top
                    .saturating_add_signed(-i64::from(lines))
                    .max(self.page.first);
                self.requested = Some(ScrollbackPosition::Line(top));
            }
            position => {
                let offset = match position {
                    Some(ScrollbackPosition::BeforeLive(offset)) => offset,
                    _ => 0,
                }
                .saturating_add_signed(lines);
                if offset == 0 {
                    self.follow_live();
                } else {
                    self.requested = Some(ScrollbackPosition::BeforeLive(offset));
                }
            }
        }
    }

    pub(super) fn request(&self, rows: u16, cols: u16) -> Option<ScrollRequest> {
        let position = self.requested?;
        let limit = rows.saturating_mul(4).clamp(128, MAX_SCROLLBACK_SLICE);
        let before = (limit - rows) / 2;
        let legacy_offset = match position {
            ScrollbackPosition::BeforeLive(offset) => offset,
            ScrollbackPosition::Line(top) => self.page.live.saturating_sub(top) as u32,
        };
        Some(ScrollRequest {
            attachment: self.attachment,
            position,
            legacy_offset,
            before,
            limit,
            rows,
            cols,
            epoch: self.epoch,
        })
    }

    pub(super) fn update(
        &mut self,
        incoming: &Arc<ScrollbackCache>,
        rows: u16,
        cols: u16,
    ) -> Option<ScrollRequest> {
        let request = self.request(rows, cols)?;
        if !incoming.supported {
            self.follow_live();
            return None;
        }
        if let ScrollbackPosition::Line(top) = request.position
            && top < self.page.live
            && self.page.covers(top, rows, cols)
        {
            self.top = Some(top);
            return None;
        }
        if let Some(delivered) = incoming.request
            && delivered.epoch == request.epoch
            && delivered.cols == cols
            && delivered.rows == rows
        {
            let top = match request.position {
                ScrollbackPosition::Line(top) if incoming.includes_live => top,
                _ => incoming
                    .live
                    .saturating_sub(u64::from(request.legacy_offset)),
            }
            .clamp(incoming.first, incoming.live);
            if top == incoming.live && delivered == request {
                self.follow_live();
                self.page = Arc::clone(incoming);
                return None;
            }
            if top < incoming.live && incoming.covers(top, rows, cols) {
                self.requested = Some(ScrollbackPosition::Line(top));
                self.top = Some(top);
                self.page = Arc::clone(incoming);
                return None;
            }
        }
        Some(request)
    }

    pub(super) fn offset(&self) -> u32 {
        self.top.map_or(0, |top| (self.page.live - top) as u32)
    }

    pub(super) fn is_pending(&self) -> bool {
        match self.requested {
            None => false,
            Some(ScrollbackPosition::BeforeLive(_)) => true,
            Some(ScrollbackPosition::Line(req)) => self.top != Some(req),
        }
    }
}

impl Terminal {
    pub fn scroll_to_line(&mut self, global_line: u32, total_scrollback: u32) {
        let guard = self.display.borrow();
        let rows = guard
            .screen
            .as_ref()
            .map_or(24u32, |s| u32::from(s.size().0.get()));
        drop(guard);

        if global_line >= total_scrollback {
            self.scroll.follow_live();
            return;
        }
        let dist_above_live = total_scrollback.saturating_sub(global_line);
        let desired = dist_above_live
            .saturating_add(rows / 2)
            .min(total_scrollback);
        self.scroll.requested = Some(ScrollbackPosition::BeforeLive(desired));
        self.scroll.fraction = 0.0;
    }

    pub(super) fn row_source<'a>(&'a self, screen: &'a Screen, vrow: u16) -> RowSource<'a> {
        if let Some(top) = self.scroll.top {
            let page = &self.scroll.page;
            let line = top.saturating_add(u64::from(vrow));
            if page.includes_live || line < page.live {
                return RowSource::Scrollback(page.row(line));
            }
            return RowSource::Live(screen, vrow - self.scroll.offset() as u16);
        }
        RowSource::Live(screen, vrow)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scrollback_wheel_scales_by_unit_and_accumulates_touchpad_motion() {
        use ScrollbackPosition::BeforeLive;

        let mut viewport = ScrollViewport::default();
        for _ in 0..3 {
            viewport.wheel(MouseWheelUnit::Point, 4.0, 16.0, 20);
            assert_eq!(viewport.requested, None);
        }
        viewport.wheel(MouseWheelUnit::Point, 4.0, 16.0, 20);
        assert_eq!(viewport.requested, Some(BeforeLive(1)));
        viewport.wheel(MouseWheelUnit::Line, 2.0, 16.0, 20);
        assert_eq!(viewport.requested, Some(BeforeLive(7)));
        viewport.wheel(MouseWheelUnit::Page, 0.5, 16.0, 20);
        assert_eq!(viewport.requested, Some(BeforeLive(17)));
        viewport.wheel(MouseWheelUnit::Point, -32.0, 16.0, 20);
        assert_eq!(viewport.requested, Some(BeforeLive(15)));
        viewport.wheel(MouseWheelUnit::Line, -5.0, 16.0, 20);
        assert_eq!(viewport.requested, None);
    }

    #[test]
    fn resize_requests_a_matching_page_even_when_cached_rows_cover_the_view() {
        let empty_row = Arc::new(RenderedRow::default());
        let page = |request| {
            Arc::new(ScrollbackCache {
                live: 10,
                rows: vec![Arc::clone(&empty_row); 16],
                request: Some(request),
                includes_live: true,
                supported: true,
                ..Default::default()
            })
        };
        for (rows, cols) in [(4, 80), (6, 40)] {
            let mut viewport = ScrollViewport::default();
            viewport.move_lines(3);
            let old = page(viewport.request(6, 80).unwrap());
            assert_eq!(viewport.update(&old, 6, 80), None);
            assert_eq!(viewport.top, Some(7));

            let request = viewport.update(&old, rows, cols).unwrap();
            assert_eq!((request.rows, request.cols), (rows, cols));
            assert_eq!(request.position, ScrollbackPosition::Line(7));
            // A delayed reply for the previous grid cannot satisfy the new request.
            let delayed = page(old.request.unwrap());
            assert_eq!(viewport.update(&delayed, rows, cols), Some(request));
            assert!(Arc::ptr_eq(&viewport.page, &old));

            let resized = page(request);
            assert_eq!(viewport.update(&resized, rows, cols), None);
            assert!(Arc::ptr_eq(&viewport.page, &resized));
            assert_eq!(viewport.top, Some(7));
        }
    }

    #[test]
    fn scrollback_keeps_visible_page_until_new_anchor_and_confirms_live_edge() {
        let mut viewport = ScrollViewport::default();
        let empty_row = Arc::new(RenderedRow::default());
        let page = |request, first, live, start, count| {
            Arc::new(ScrollbackCache {
                first,
                live,
                start,
                request: Some(request),
                includes_live: true,
                supported: true,
                rows: vec![Arc::clone(&empty_row); count],
            })
        };
        viewport.move_lines(3);
        let request = viewport.request(6, 80).unwrap();
        let initial = page(request, 90, 100, 90, 16);
        assert!(viewport.update(&initial, 6, 80).is_none());
        assert_eq!(viewport.top, Some(97));

        viewport.move_lines(-3);
        let request = viewport.update(&initial, 6, 80).unwrap();
        assert_eq!(request.position, ScrollbackPosition::Line(100));
        assert_eq!(viewport.top, Some(97));
        assert!(Arc::ptr_eq(&viewport.page, &initial));
        let advanced = page(request, 96, 106, 96, 16);
        assert!(viewport.update(&advanced, 6, 80).is_none());
        assert_eq!(viewport.top, Some(100));

        viewport.move_lines(-6);
        let request = viewport.update(&advanced, 6, 80).unwrap();
        let live = page(request, 96, 106, 96, 16);
        assert!(viewport.update(&live, 6, 80).is_none());
        assert_eq!(viewport.top, None);
        assert_eq!(viewport.requested, None);

        viewport.move_lines(3);
        assert!(viewport.update(&advanced, 6, 80).is_some());
        assert_eq!(viewport.top, None);
    }
}
