//! Shared cell access for live and cached rows, including wraps, text ranges and links.

use std::ops::{Range, RangeInclusive};

use teatime_protocol::{HyperlinkSpan, Size};
use vt100::{Color, Screen};

use super::is_web_link;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct StyledCell {
    pub(super) contents: String,
    pub(super) fg: Color,
    pub(super) bg: Color,
    pub(super) bold: bool,
    pub(super) dim: bool,
    pub(super) italic: bool,
    pub(super) underline: bool,
    pub(super) inverse: bool,
    pub(super) wide: bool,
    pub(super) wide_continuation: bool,
}

#[derive(Clone, Debug, Default)]
pub(super) struct RenderedRow {
    pub(super) cells: Vec<StyledCell>,
    pub(super) wrapped: bool,
}

impl RenderedRow {
    pub(super) fn from_screen_row(screen: &Screen, row: u16, cols: u16) -> Self {
        let mut cells = Vec::with_capacity(usize::from(cols));
        for col in 0..cols {
            if let Some(cell) = screen.cell(row, col) {
                cells.push(StyledCell {
                    contents: cell.contents().to_owned(),
                    fg: cell.fgcolor(),
                    bg: cell.bgcolor(),
                    bold: cell.bold(),
                    dim: cell.dim(),
                    italic: cell.italic(),
                    underline: cell.underline(),
                    inverse: cell.inverse(),
                    wide: cell.is_wide(),
                    wide_continuation: cell.is_wide_continuation(),
                });
            }
        }
        Self {
            cells,
            wrapped: screen.row_wrapped(row),
        }
    }

    pub(super) fn from_basic_ansi(ansi: &str, cols: u16, parser: &mut vt100::Parser) -> Self {
        let cols_nz = std::num::NonZeroU16::new(cols.max(1)).unwrap_or(Size::DEFAULT.cols());
        if parser.screen().size().1 != cols_nz {
            *parser = vt100::Parser::new(std::num::NonZeroU16::new(1).unwrap(), cols_nz, 0);
        }
        parser.process(b"\x1b[0m\x1b[2J\x1b[H");
        parser.process(ansi.as_bytes());
        let mut rendered = Self::from_screen_row(parser.screen(), 0, cols);
        rendered.wrapped = false;
        rendered
    }
}

pub(super) enum RowSource<'a> {
    Live(&'a Screen, u16),
    Scrollback(Option<&'a RenderedRow>),
}

impl RowSource<'_> {
    pub(super) fn text_cells(
        &self,
        columns: Range<u16>,
    ) -> impl DoubleEndedIterator<Item = (u16, &str, u16)> {
        columns.filter_map(|col| {
            let (contents, wide, continuation) = match self {
                Self::Live(screen, row) => {
                    let cell = screen.cell(*row, col)?;
                    (cell.contents(), cell.is_wide(), cell.is_wide_continuation())
                }
                Self::Scrollback(row) => {
                    let cell = row.as_ref()?.cells.get(usize::from(col))?;
                    (cell.contents.as_str(), cell.wide, cell.wide_continuation)
                }
            };
            (!continuation).then_some((col, contents, if wide { 2 } else { 1 }))
        })
    }

    pub(super) fn wrapped(&self, cols: u16) -> bool {
        match self {
            Self::Live(screen, row) => screen.row_wrapped(*row),
            Self::Scrollback(row) => {
                row.is_some_and(|row| row.wrapped && row.cells.len() == usize::from(cols))
            }
        }
    }

    pub(super) fn selected_columns(
        &self,
        row: u64,
        cols: u16,
        selection: &RangeInclusive<(u64, u16)>,
    ) -> Option<Range<u16>> {
        let &(first_row, first_col) = selection.start();
        let &(last_row, last_col) = selection.end();
        if !(first_row..=last_row).contains(&row) {
            return None;
        }
        let mut start = if row == first_row { first_col } else { 0 };
        let mut end = if row == last_row {
            last_col.saturating_add(1).min(cols)
        } else {
            cols
        };
        if start >= end {
            return None;
        }

        // A space at a soft wrap belongs to the middle of the logical line.
        let wrapped = self.wrapped(cols);
        let (col, _, width) = self.text_cells(0..cols).rfind(|&(_, text, _)| {
            if wrapped {
                !text.is_empty()
            } else {
                !text.trim_end().is_empty()
            }
        })?;
        end = end.min(col + width);
        if start >= end {
            return None;
        }

        // Include both cells of a wide character when either half is selected.
        if let Some(previous) = start.checked_sub(1)
            && self
                .text_cells(previous..start)
                .any(|(_, _, width)| width == 2)
        {
            start = previous;
        }
        if self
            .text_cells(end - 1..end)
            .any(|(_, _, width)| width == 2)
        {
            end = (end + 1).min(cols);
        }
        Some(start..end)
    }

    pub(super) fn write_text(&self, out: &mut String, columns: Range<u16>) {
        for (_, contents, _) in self.text_cells(columns) {
            out.push_str(if contents.is_empty() { " " } else { contents });
        }
    }

    pub(super) fn web_link_at(&self, row: u16, col: u16, cols: u16) -> Option<HyperlinkSpan> {
        let mut text = String::new();
        let mut cells = Vec::with_capacity(usize::from(cols));
        for (col, contents, width) in self.text_cells(0..cols) {
            cells.push((text.len(), col, col + width));
            text.push_str(if contents.is_empty() { " " } else { contents });
        }
        let &(offset, _, _) = cells
            .iter()
            .find(|&&(_, start, end)| (start..end).contains(&col))?;
        let range = web_link_range_at(&text, offset)?;
        // A soft wrap through the address can hide part of its destination.
        if let Self::Live(screen, row) = self
            && range.end == text.len()
            && screen.row_wrapped(*row)
        {
            return None;
        }
        let start = cells.partition_point(|&(offset, _, _)| offset < range.start);
        let end = cells.partition_point(|&(offset, _, _)| offset < range.end);
        Some(HyperlinkSpan {
            row,
            start_col: cells.get(start)?.1,
            end_col: cells.get(end.checked_sub(1)?)?.2,
            uri: text[range].to_owned(),
        })
    }
}

fn web_link_range_at(text: &str, offset: usize) -> Option<std::ops::Range<usize>> {
    let delimiter = |ch: char| {
        ch.is_whitespace() || ch.is_control() || matches!(ch, '<' | '>' | '"' | '\'' | '`' | '|')
    };
    for (start, _) in text.match_indices("http") {
        if start > offset {
            break;
        }
        if text[..start].ends_with(|ch| !delimiter(ch) && !matches!(ch, '(' | '[' | '{' | '=')) {
            continue;
        }
        let candidate = &text[start..];
        let Some(rest) = candidate
            .strip_prefix("https://")
            .or_else(|| candidate.strip_prefix("http://"))
        else {
            continue;
        };
        let mut brackets = [0_usize; 3];
        let stop = candidate.find(|ch| {
            let (index, opening) = match ch {
                '(' => (0, true),
                '[' => (1, true),
                '{' => (2, true),
                ')' => (0, false),
                ']' => (1, false),
                '}' => (2, false),
                _ => return delimiter(ch),
            };
            if opening {
                brackets[index] += 1;
            } else if brackets[index] == 0 {
                return true;
            } else {
                brackets[index] -= 1;
            }
            false
        });
        let uri = candidate[..stop.unwrap_or(candidate.len())]
            .trim_end_matches(['.', ',', ';', ':', '!', '?']);
        let end = start + uri.len();
        let authority = uri
            .get(candidate.len() - rest.len()..)?
            .split(['/', '?', '#'])
            .next()?;
        if (start..end).contains(&offset)
            && !authority.is_empty()
            && !authority.starts_with(':')
            && !uri.contains('\\')
            && is_web_link(uri)
        {
            return Some(start..end);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_web_addresses_at_the_pointer_without_surrounding_punctuation() {
        let text = "(http://localhost), [docs](https://example.test/a_(b)?q=1#top).";
        for uri in ["http://localhost", "https://example.test/a_(b)?q=1#top"] {
            let start = text.find(uri).unwrap();
            let end = start + uri.len();
            assert_eq!(web_link_range_at(text, start), Some(start..end));
            assert_eq!(web_link_range_at(text, end - 1), Some(start..end));
            assert_eq!(web_link_range_at(text, end), None);
        }
        for text in [
            "http://",
            "http:///path",
            "abchttp://localhost",
            "file:///tmp",
        ] {
            assert_eq!(web_link_range_at(text, text.len() - 1), None);
        }
        let ipv6 = "https://[::1]:8080/path";
        assert_eq!(web_link_range_at(ipv6, 8), Some(0..ipv6.len()));
    }

    #[test]
    fn maps_web_addresses_to_live_and_scrollback_cells() {
        let size = Size::new(1, 40).unwrap();
        let mut parser = vt100::Parser::new(size.rows(), size.cols(), 0);
        let text = "界 http://localhost/界 ";
        let history = RenderedRow::from_basic_ansi(text, size.cols().get(), &mut parser);
        for row in [
            RowSource::Live(parser.screen(), 0),
            RowSource::Scrollback(Some(&history)),
        ] {
            let cols = size.cols().get();
            for col in [3, 20, 21] {
                let link = row.web_link_at(0, col, cols).unwrap();
                assert_eq!(link.uri, "http://localhost/界");
                assert_eq!((link.start_col, link.end_col), (3, 22));
            }
            assert!(row.web_link_at(0, 2, cols).is_none());
            assert!(row.web_link_at(0, 22, cols).is_none());
        }
    }

    #[test]
    fn rendered_row_parses_basic_sgr() {
        let mut parser = vt100::Parser::new(
            std::num::NonZeroU16::new(1).unwrap(),
            std::num::NonZeroU16::new(30).unwrap(),
            0,
        );
        let row = RenderedRow::from_basic_ansi("\x1b[1;3;31mhello\x1b[0m world", 30, &mut parser);
        assert_eq!(row.cells[0].contents, "h");
        assert!(row.cells[0].bold);
        assert!(row.cells[0].italic);
        assert_eq!(row.cells[0].fg, Color::Idx(1));
    }
}
