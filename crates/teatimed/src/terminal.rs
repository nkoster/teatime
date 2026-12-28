use std::{collections::VecDeque, fmt::Write as _, num::NonZeroU16, time::Instant};

use regex::RegexBuilder;
use teatime_protocol::{
    ALTERNATE_SCREEN_PREFIX, DEFAULT_SCROLLBACK_LINES, HyperlinkSpan, MAX_CAPTURE_BYTES,
    MAX_HISTORY_ROW_BYTES, MAX_HYPERLINKS, MAX_RESPONSE, MAX_SCROLLBACK_LINES,
    MAX_SCROLLBACK_SLICE, MAX_SEARCH_PREVIEW, MAX_TITLE, RESET_ANSI_MODES,
    SCROLLBACK_PAGE_HEADER_BYTES, SCROLLBACK_ROW_PREFIX_BYTES, SCROLLBACK_SLICE_HEADER_BYTES,
    SEARCH_CASE_SENSITIVE, SEARCH_REGEX, ScrollbackPage, ScrollbackPosition, SearchHit, Size,
    validate_hyperlink_uri,
};
use unicode_normalization::{UnicodeNormalization, char::canonical_combining_class};
use unicode_width::{UnicodeWidthChar as _, UnicodeWidthStr as _};
use vt100::{MouseProtocolEncoding, MouseProtocolMode, capture};

pub const DEFAULT_SCROLLBACK_BYTES: usize = 16 * 1024 * 1024;
const MAX_REPLY_BYTES: usize = 4096;
const MAX_SNAPSHOT_ANSI: usize = MAX_RESPONSE - 64;
const REGEX_SIZE_LIMIT: usize = 256 * 1024;

pub struct SearchOutcome {
    pub total_scrollback: u32,
    pub screen_rows: u16,
    pub truncated: bool,
    pub hits: Vec<SearchHit>,
}

pub struct Terminal(vt100::Parser<State>);

impl Terminal {
    pub fn new(size: Size) -> Self {
        Self::with_scrollback(size, DEFAULT_SCROLLBACK_LINES as usize)
    }

    pub fn with_scrollback(size: Size, max_lines: usize) -> Self {
        Self::with_scrollback_limits(size, max_lines, DEFAULT_SCROLLBACK_BYTES)
    }

    pub fn with_scrollback_limits(size: Size, max_lines: usize, max_bytes: usize) -> Self {
        let capped_lines = max_lines.min(MAX_SCROLLBACK_LINES as usize);
        Self(vt100::Parser::new_with_callbacks(
            size.rows(),
            size.cols(),
            0,
            State::new(capped_lines, max_bytes),
        ))
    }

    pub fn resize(&mut self, size: Size) {
        // The resize snapshot establishes a new display baseline for every client.
        self.0.callbacks_mut().finish_synchronized_output();
        self.0.resize_reflow(size.rows(), size.cols());
        self.0.callbacks_mut().clear_hyperlinks();
    }

    pub fn snapshot(&self) -> String {
        let screen = self.display_screen();
        let formatted = screen.state_formatted();
        let prefix = if screen.alternate_screen() {
            ALTERNATE_SCREEN_PREFIX
        } else {
            ""
        };
        let needed = (prefix.len() + RESET_ANSI_MODES.len()).saturating_add(formatted.len());
        let mut ansi = String::with_capacity(needed.min(MAX_SNAPSHOT_ANSI));
        ansi.push_str(prefix);
        ansi.push_str(RESET_ANSI_MODES);
        if needed <= MAX_SNAPSHOT_ANSI {
            ansi.push_str(&formatted);
            return ansi;
        }
        Self::plain_fallback_snapshot(screen, ansi)
    }

    fn plain_fallback_snapshot(screen: &vt100::Screen, mut ansi: String) -> String {
        let (rows, cols) = screen.size();
        ansi.push_str("\x1b[2J\x1b[H");
        let suffix = format!(
            "{}{}",
            screen.cursor_state_formatted(),
            screen.input_mode_formatted()
        );
        let budget = MAX_SNAPSHOT_ANSI.saturating_sub(suffix.len() + 16);
        for (idx, line) in screen
            .rows(0, cols.get())
            .take(usize::from(rows.get()))
            .enumerate()
        {
            if idx > 0 {
                if ansi.len() + 2 > budget {
                    break;
                }
                ansi.push_str("\r\n");
            }
            let remaining = budget.saturating_sub(ansi.len());
            if line.len() <= remaining {
                ansi.push_str(&line);
            } else {
                ansi.push_str(truncate_utf8(&line, remaining));
                break;
            }
        }
        ansi.push_str(&suffix);
        ansi
    }

    /// The boolean indicates a full redraw after a buffer switch or oversized diff.
    pub fn advance(&mut self, bytes: &[u8], attached: bool) -> Option<(bool, String)> {
        let previous_alt = self.0.screen().alternate_screen();
        let previous_frame = self.0.callbacks_mut().frozen_display.take();
        let previous = (attached && previous_frame.is_none()).then(|| self.0.screen().clone());
        self.0.process(bytes);
        let (current, state) = self.0.screen_and_callbacks_mut();
        let current_alt = current.alternate_screen();
        if previous_alt != current_alt {
            state.clear_hyperlinks();
        } else {
            state.prune_changed_hyperlinks(current);
        }
        if state.sync_output && state.frozen_display.is_none() {
            state.frozen_display = previous_frame;
            return None;
        }
        let previous = previous_frame
            .map(|frame| {
                *state.display_meta_dirty() |= frame.meta_dirty;
                frame.screen
            })
            .or(previous);
        if !state.sync_output {
            state.finish_synchronized_output();
        }
        if !attached {
            return None;
        }
        self.display_update(&previous?)
    }

    pub fn synchronized_output_started(&self) -> Option<Instant> {
        self.0
            .callbacks()
            .frozen_display
            .as_ref()
            .map(|frame| frame.started)
    }

    pub fn flush_synchronized_output(&mut self, attached: bool) -> Option<(bool, String)> {
        let frozen = self.0.callbacks_mut().finish_synchronized_output()?;
        if attached {
            self.display_update(&frozen.screen)
        } else {
            None
        }
    }

    fn display_screen(&self) -> &vt100::Screen {
        self.0
            .callbacks()
            .frozen_display
            .as_ref()
            .map_or_else(|| self.0.screen(), |frame| &frame.screen)
    }

    fn display_update(&self, previous: &vt100::Screen) -> Option<(bool, String)> {
        let current = self.display_screen();
        if previous.alternate_screen() != current.alternate_screen() {
            return Some((true, self.snapshot()));
        }
        let diff = current.state_diff(previous);
        if diff.is_empty() {
            None
        } else if diff.len() > MAX_SNAPSHOT_ANSI {
            Some((true, self.snapshot()))
        } else {
            Some((false, diff))
        }
    }

    pub fn replies(&mut self) -> String {
        std::mem::take(&mut self.0.callbacks_mut().replies)
    }

    pub fn meta(&self) -> (String, Vec<HyperlinkSpan>) {
        let state = self.0.callbacks();
        state
            .frozen_display
            .as_ref()
            .map_or_else(|| state.meta(), |frame| frame.meta.clone())
    }

    pub fn take_meta_if_dirty(&mut self) -> Option<(String, Vec<HyperlinkSpan>)> {
        std::mem::take(self.0.callbacks_mut().display_meta_dirty()).then(|| self.meta())
    }

    pub fn scrollback_len(&self) -> usize {
        self.0.callbacks().scrollback.len()
    }

    pub fn scrollback_bytes(&self) -> usize {
        self.0.callbacks().scrollback.total_bytes
    }

    pub fn history(&self, lines: u16) -> String {
        let scrollback = &self.0.callbacks().scrollback;
        let count = usize::from(lines).min(scrollback.len());
        let start = scrollback.len().saturating_sub(count);
        let mut text = String::new();
        for row in scrollback.rows.iter().skip(start) {
            for piece in capture::basic_formatted_to_plain(&row.formatted) {
                text.push_str(piece);
            }
            text.push('\n');
        }
        text
    }

    pub fn scrollback_slice(&self, offset: u32, limit: u16) -> (u32, u32, Vec<String>) {
        self.0.callbacks().scrollback.slice(offset, limit)
    }

    pub(crate) fn read_history(&self, request: HistoryRequest) -> Option<HistoryChunk> {
        self.0.callbacks().scrollback.read(request)
    }

    pub fn scrollback_page(
        &self,
        position: ScrollbackPosition,
        before: u16,
        limit: u16,
    ) -> ScrollbackPage {
        let screen = self.display_screen();
        let state = self.0.callbacks();
        let history = &state.scrollback;
        let live = state
            .frozen_display
            .as_ref()
            .map_or(history.next_line, |frame| frame.live_line);
        if screen.alternate_screen() {
            return ScrollbackPage {
                first: live,
                live,
                start: live,
                rows: Vec::new(),
                wrap_cols: Some(Vec::new()),
            };
        }
        let history_first = history.next_line - history.len() as u64;
        let first = history_first.min(live);
        let line = match position {
            ScrollbackPosition::BeforeLive(offset) => live.saturating_sub(u64::from(offset)),
            ScrollbackPosition::Line(line) => line,
        }
        .clamp(first, live);
        let start = line.saturating_sub(u64::from(before)).max(first);
        let (height, width) = screen.size();
        let end = start
            .saturating_add(u64::from(limit))
            .min(live.saturating_add(u64::from(height.get())));
        let from = start.saturating_sub(history_first) as usize;
        let to = end.min(live).saturating_sub(history_first) as usize;
        let retained = history
            .rows
            .range(from..to)
            .map(|row| (row.formatted.clone(), row.wrap_cols));
        let history_rows = retained.len();
        let live_rows = (0..end.saturating_sub(live) as u16)
            .zip(screen.rows_formatted(0, width.get()))
            .map(|(row, text)| {
                let wrap = if screen.row_wrapped(row) {
                    width.get()
                } else {
                    0
                };
                (text, wrap)
            });
        let (mut rows, mut wrap_cols): (Vec<_>, Vec<_>) = retained.chain(live_rows).unzip();

        // Budget both the length prefix and the wrap width for every returned row.
        let budget = MAX_RESPONSE
            - SCROLLBACK_PAGE_HEADER_BYTES
            - rows.len() * (SCROLLBACK_ROW_PREFIX_BYTES + size_of::<u16>());
        if rows.iter().map(String::len).sum::<usize>() > budget
            || rows.iter().any(|row| row.len() > usize::from(u16::MAX))
        {
            let budget = (budget / rows.len()).min(usize::from(u16::MAX));
            // History uses basic SGR. Live rows need the screen's plain text
            // because their display streams can also contain cursor movements.
            let plain_rows = std::iter::repeat_n(None, history_rows)
                .chain(screen.rows(0, width.get()).map(Some));
            for ((row, wrap), plain) in rows.iter_mut().zip(&mut wrap_cols).zip(plain_rows) {
                if row.len() > budget {
                    let plain =
                        plain.unwrap_or_else(|| capture::basic_formatted_to_plain(row).collect());
                    if plain.len() > budget {
                        *wrap = 0;
                    }
                    *row = truncate_utf8(&plain, budget).to_owned();
                }
            }
        }
        ScrollbackPage {
            first,
            live,
            start,
            rows,
            wrap_cols: Some(wrap_cols),
        }
    }

    pub fn capture(&self, offset: u32, limit: u16, history: bool) -> (u32, u32, Vec<String>) {
        let screen = self.0.screen();
        let screen_rows = screen.retained_rows();
        let scrollback = &self.0.callbacks().scrollback.rows;
        let history_rows = if history { scrollback.len() } else { 0 };
        let total = history_rows + screen_rows.len();
        let offset = (offset as usize).min(total);
        let end = total - offset;
        let start = end.saturating_sub(usize::from(limit));
        let mut rows = VecDeque::<String>::with_capacity(end - start);
        let mut bytes = SCROLLBACK_SLICE_HEADER_BYTES;
        let mut add = |mut row: String| {
            row.retain(|ch| !ch.is_control());
            let row_bytes = SCROLLBACK_ROW_PREFIX_BYTES + row.len();
            while bytes + row_bytes > MAX_CAPTURE_BYTES
                && let Some(old) = rows.pop_front()
            {
                bytes -= SCROLLBACK_ROW_PREFIX_BYTES + old.len();
            }
            bytes += row_bytes;
            rows.push_back(row);
        };
        for row in scrollback.range(start.min(history_rows)..end.min(history_rows)) {
            add(capture::basic_formatted_to_plain(&row.formatted).collect());
        }
        let first = start.saturating_sub(history_rows);
        let last = end.saturating_sub(history_rows);
        for row in screen_rows.skip(first).take(last - first) {
            add(row);
        }
        (total as u32, offset as u32, rows.into())
    }

    pub fn application_cursor(&self) -> bool {
        self.0.screen().application_cursor()
    }

    pub(crate) fn pane_key(&self, key: &str) -> Option<std::borrow::Cow<'static, [u8]>> {
        let screen = self.0.screen();
        let cursor = self.application_cursor() && !screen.disambiguate_keys();
        let legacy = teatime_protocol::pane_key_bytes(key, cursor)?;
        let enhanced = match key {
            "escape" => screen.enhanced_key(27, false, false, false),
            _ => key.strip_prefix("ctrl-").and_then(|letter| {
                screen.enhanced_key(*letter.as_bytes().first()?, false, false, true)
            }),
        };
        Some(match enhanced {
            Some(sequence) => sequence.into_bytes().into(),
            None => legacy.into(),
        })
    }

    pub fn bracketed_paste(&self) -> bool {
        self.0.screen().bracketed_paste()
    }

    pub fn search(
        &self,
        query: &str,
        flags: u8,
        max_matches: u16,
    ) -> Result<SearchOutcome, &'static str> {
        let case_sensitive = flags & SEARCH_CASE_SENSITIVE != 0;
        let is_regex = flags & SEARCH_REGEX != 0;
        let matcher = if is_regex {
            let compiled = RegexBuilder::new(query)
                .case_insensitive(!case_sensitive)
                .size_limit(REGEX_SIZE_LIMIT)
                .dfa_size_limit(REGEX_SIZE_LIMIT)
                .build()
                .map_err(|_| "invalid or overly complex search regex")?;
            Matcher::Regex(compiled)
        } else if case_sensitive {
            Matcher::Exact(query.to_owned())
        } else {
            Matcher::case_insensitive(query)
        };

        let scrollback = &self.0.callbacks().scrollback;
        let total_scrollback = u32::try_from(scrollback.len()).unwrap_or(u32::MAX);
        let screen = self.0.screen();
        let (rows, cols) = screen.size();
        let screen_rows = rows.get();
        let limit = usize::from(max_matches);
        let mut hits = Vec::new();
        let mut truncated = false;
        let mut plain_buf = String::new();

        for (idx, row) in scrollback.rows.iter().enumerate() {
            plain_buf.clear();
            for piece in capture::basic_formatted_to_plain(&row.formatted) {
                plain_buf.push_str(piece);
            }
            if collect_line_matches(
                &matcher,
                &plain_buf,
                u32::try_from(idx).unwrap_or(u32::MAX),
                limit,
                &mut hits,
            ) {
                truncated = true;
                break;
            }
        }

        if !truncated {
            truncated = matcher.collect_rows(
                screen.rows(0, cols.get()),
                total_scrollback,
                limit,
                &mut hits,
            );
        }

        Ok(SearchOutcome {
            total_scrollback,
            screen_rows,
            truncated,
            hits,
        })
    }
}

enum Matcher {
    Exact(String),
    CaseInsensitive { needle: String, marks_only: bool },
    Regex(regex::Regex),
}

impl Matcher {
    fn case_insensitive(query: &str) -> Self {
        // A standalone combining mark would disappear into its base in NFC.
        let marks_only = query.chars().all(|ch| canonical_combining_class(ch) != 0);
        Self::CaseInsensitive {
            needle: search_key(query, marks_only),
            marks_only,
        }
    }

    fn collect_rows(
        &self,
        rows: impl Iterator<Item = String>,
        first_line: u32,
        limit: usize,
        hits: &mut Vec<SearchHit>,
    ) -> bool {
        rows.enumerate().any(|(index, line)| {
            let line_num = first_line.saturating_add(index as u32);
            collect_line_matches(self, &line, line_num, limit, hits)
        })
    }
}

/// Preview case-insensitive literal hits on the client's visible rows while
/// the daemon is searching the complete history and screen.
pub fn search_visible_rows(
    rows: impl Iterator<Item = String>,
    first_line: u32,
    query: &str,
    limit: u16,
) -> Vec<SearchHit> {
    let mut hits = Vec::new();
    Matcher::case_insensitive(query).collect_rows(rows, first_line, usize::from(limit), &mut hits);
    hits
}

// Lowercase both sides per character so a substring never depends on the
// surrounding word. Treat final sigma like the other two forms of sigma.
fn search_lowercase(ch: char) -> std::char::ToLowercase {
    match ch {
        'ς' => 'σ',
        other => other,
    }
    .to_lowercase()
}

fn search_key(text: &str, marks_only: bool) -> String {
    if text.is_ascii() {
        return text.to_ascii_lowercase();
    }
    if marks_only {
        return text.chars().flat_map(search_lowercase).nfd().collect();
    }
    // An ASCII starter always begins a new normalization segment. Include
    // the last such starter before each Unicode run (e + acute, for example).
    let mut key = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(index) = rest.find(|ch: char| !ch.is_ascii()) {
        let start = index.saturating_sub(1);
        let end = rest[index..]
            .find(|ch: char| ch.is_ascii())
            .map_or(rest.len(), |n| index + n);
        key.extend(rest[..start].chars().map(|ch| ch.to_ascii_lowercase()));
        key.extend(rest[start..end].chars().flat_map(search_lowercase).nfc());
        rest = &rest[end..];
    }
    key.extend(rest.chars().map(|ch| ch.to_ascii_lowercase()));
    key
}

/// Returns `true` if `limit` was reached and at least one additional match was skipped.
fn collect_line_matches(
    matcher: &Matcher,
    plain: &str,
    line_num: u32,
    limit: usize,
    hits: &mut Vec<SearchHit>,
) -> bool {
    if plain.is_empty() {
        return false;
    }
    match matcher {
        Matcher::Exact(needle) => {
            if needle.is_empty() {
                return false;
            }
            for (start, matched) in plain.match_indices(needle.as_str()) {
                if hits.len() >= limit {
                    return true;
                }
                push_hit(plain, line_num, start, start + matched.len(), hits);
            }
            false
        }
        Matcher::CaseInsensitive { needle, marks_only } => {
            if needle.is_empty() {
                return false;
            }
            let folded = search_key(plain, *marks_only);
            // Align through canonical decomposition only on rows with hits.
            // Each decomposed character keeps the byte span of its source,
            // including expansions such as İ. Reordered accents share a cell.
            let mut origins = plain.char_indices().flat_map(|(start, ch)| {
                search_lowercase(ch)
                    .nfd()
                    .map(move |_| (start, start + ch.len_utf8()))
            });
            let ascii = plain.is_ascii();
            let mut previous_end = 0;
            for (start, matched) in folded.match_indices(needle.as_str()) {
                if hits.len() >= limit {
                    return true;
                }
                let end = start + matched.len();
                if ascii {
                    push_hit(plain, line_num, start, end, hits);
                    continue;
                }
                let skip = folded[previous_end..start].nfd().count();
                let mut span = origins.by_ref().skip(skip).take(matched.nfd().count());
                if let Some((first, last)) = span.next() {
                    let last = span.last().map_or(last, |(_, end)| end);
                    push_hit(plain, line_num, first, last, hits);
                }
                previous_end = end;
            }
            false
        }
        Matcher::Regex(re) => {
            for m in re.find_iter(plain) {
                if m.is_empty() {
                    continue;
                }
                if hits.len() >= limit {
                    return true;
                }
                push_hit(plain, line_num, m.start(), m.end(), hits);
            }
            false
        }
    }
}

fn push_hit(plain: &str, line: u32, byte_start: usize, byte_end: usize, hits: &mut Vec<SearchHit>) {
    let (col, len) = match_cells(plain, byte_start, byte_end);
    let preview = build_preview(plain, byte_start, byte_end);
    hits.push(SearchHit {
        line,
        col,
        len,
        preview,
    });
}

fn match_cells(plain: &str, byte_start: usize, byte_end: usize) -> (u16, u16) {
    // vt100 appends zero-width characters to the preceding cell. Include
    // that entire cell even if the match starts or ends inside it.
    let mut chars = plain.char_indices().peekable();
    let mut col = 0u16;
    let mut len = 0u16;
    while let Some((start, base)) = chars.next() {
        if start >= byte_end {
            break;
        }
        let mut end = start + base.len_utf8();
        let mut width = base.width().unwrap_or(1).min(2) as u16;
        while let Some((idx, mark)) = chars.next_if(|(_, ch)| ch.width() == Some(0)) {
            end = idx + mark.len_utf8();
            // vt100 only recalculates cell width for emoji presentation.
            if mark == '\u{fe0f}' {
                width = plain[start..end].width().clamp(1, 2) as u16;
            }
        }
        if end <= byte_start {
            col = col.saturating_add(width);
        } else {
            len = len.saturating_add(width);
        }
    }
    (col, len.max(1))
}

fn build_preview(plain: &str, byte_start: usize, byte_end: usize) -> String {
    let trimmed = plain.trim_end();
    if trimmed.is_empty() {
        return String::new();
    }
    let slice = if trimmed.len() <= MAX_SEARCH_PREVIEW {
        trimmed
    } else {
        // Center preview window around the match while staying on UTF-8 boundaries.
        let half = MAX_SEARCH_PREVIEW / 2;
        let center = (byte_start + byte_end) / 2;
        let mut start = center.saturating_sub(half);
        while start > 0 && !trimmed.is_char_boundary(start) {
            start -= 1;
        }
        let max_start = trimmed.len().saturating_sub(MAX_SEARCH_PREVIEW);
        if start > max_start {
            start = max_start;
            while start < trimmed.len() && !trimmed.is_char_boundary(start) {
                start += 1;
            }
        }
        let mut end = (start + MAX_SEARCH_PREVIEW).min(trimmed.len());
        while end > start && !trimmed.is_char_boundary(end) {
            end -= 1;
        }
        &trimmed[start..end]
    };
    sanitize_single_line(slice, MAX_SEARCH_PREVIEW)
}

fn sanitize_single_line(raw: &str, max_bytes: usize) -> String {
    let mut out = String::with_capacity(raw.len().min(max_bytes));
    for ch in raw.chars() {
        if ch.is_control() {
            continue;
        }
        if out.len() + ch.len_utf8() > max_bytes {
            break;
        }
        out.push(ch);
    }
    out
}

fn truncate_utf8(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

pub(crate) enum HistoryRequest {
    Recent {
        offset: u32,
        limit: u16,
    },
    // The unread interval uses pane-local line numbers. Wire offsets stay
    // relative to the live edge at the time of the first read.
    Remaining {
        start: u64,
        end: u64,
        live: u64,
        total: u32,
        revision: u64,
    },
}

pub(crate) struct HistoryChunk {
    pub total: u32,
    pub offset: u32,
    pub rows: Vec<String>,
    pub next: Option<HistoryRequest>,
}

struct HistoryRow {
    formatted: String,
    wrap_cols: u16,
}

struct ScrollbackBuffer {
    rows: VecDeque<HistoryRow>,
    next_line: u64,
    revision: u64,
    total_bytes: usize,
    max_lines: usize,
    max_bytes: usize,
}

impl ScrollbackBuffer {
    fn new(max_lines: usize, max_bytes: usize) -> Self {
        Self {
            rows: VecDeque::new(),
            next_line: 0,
            revision: 0,
            total_bytes: 0,
            max_lines,
            max_bytes,
        }
    }

    fn len(&self) -> usize {
        self.rows.len()
    }

    fn push(&mut self, mut formatted: String, mut wrap_cols: u16) {
        if self.max_lines == 0 || self.max_bytes == 0 {
            return;
        }
        if formatted.len() > MAX_HISTORY_ROW_BYTES {
            let mut plain = String::new();
            for piece in capture::basic_formatted_to_plain(&formatted) {
                plain.push_str(piece);
                if plain.len() > MAX_HISTORY_ROW_BYTES {
                    break;
                }
            }
            if plain.len() > MAX_HISTORY_ROW_BYTES {
                wrap_cols = 0;
            }
            formatted = truncate_utf8(&plain, MAX_HISTORY_ROW_BYTES).to_owned();
        }
        if formatted.len() > self.max_bytes {
            wrap_cols = 0;
            formatted = truncate_utf8(&formatted, self.max_bytes).to_owned();
            if formatted.contains('\x1b') {
                // Strip escapes if truncation could have cut an SGR code.
                let plain: String = capture::basic_formatted_to_plain(&formatted).collect();
                formatted = truncate_utf8(&plain, self.max_bytes).to_owned();
            }
        }
        let add_len = formatted.len();
        while !self.rows.is_empty()
            && (self.rows.len() >= self.max_lines
                || self.total_bytes.saturating_add(add_len) > self.max_bytes)
        {
            if let Some(old) = self.rows.pop_front() {
                self.total_bytes = self.total_bytes.saturating_sub(old.formatted.len());
            }
        }
        self.total_bytes = self.total_bytes.saturating_add(add_len);
        self.rows.push_back(HistoryRow {
            formatted,
            wrap_cols,
        });
        self.next_line = self.next_line.saturating_add(1);
    }

    fn read(&self, request: HistoryRequest) -> Option<HistoryChunk> {
        let first = self.next_line - self.len() as u64;
        let (start, end, live, total) = match request {
            HistoryRequest::Recent { offset, limit } => {
                let end = self.next_line.saturating_sub(u64::from(offset)).max(first);
                let start = end.saturating_sub(u64::from(limit)).max(first);
                (start, end, self.next_line, self.len() as u32)
            }
            HistoryRequest::Remaining {
                start,
                end,
                live,
                total,
                revision,
            } => {
                if revision != self.revision {
                    return None;
                }
                (start, end, live, total)
            }
        };
        // Clamping here would silently substitute newer rows after eviction.
        if start < first || end > self.next_line {
            return None;
        }
        let current_offset = u32::try_from(self.next_line - end).ok()?;
        let limit = u16::try_from(end.checked_sub(start)?).ok()?;
        let (_, _, rows) = self.slice(current_offset, limit);
        if limit > 0 && rows.is_empty() {
            return None;
        }
        let unread_end = end - rows.len() as u64;
        let next = (start < unread_end).then_some(HistoryRequest::Remaining {
            start,
            end: unread_end,
            live,
            total,
            revision: self.revision,
        });
        Some(HistoryChunk {
            total,
            offset: u32::try_from(live.checked_sub(end)?).ok()?,
            rows,
            next,
        })
    }

    fn slice(&self, offset: u32, limit: u16) -> (u32, u32, Vec<String>) {
        let total = self.rows.len();
        let clamped_offset = (offset as usize).min(total);
        let end = total.saturating_sub(clamped_offset);
        // The offset fixes the newest edge. Stop at the first row that won't
        // fit so the next query can resume at offset + returned row count.
        let limit = usize::from(limit.min(MAX_SCROLLBACK_SLICE));
        let mut remaining = MAX_RESPONSE - SCROLLBACK_SLICE_HEADER_BYTES;
        let mut start = end;
        for row in self.rows.range(..end).rev().take(limit) {
            let Some(left) =
                remaining.checked_sub(SCROLLBACK_ROW_PREFIX_BYTES + row.formatted.len())
            else {
                break;
            };
            remaining = left;
            start -= 1;
        }
        (
            u32::try_from(total).unwrap_or(u32::MAX),
            u32::try_from(clamped_offset).unwrap_or(u32::MAX),
            self.rows
                .range(start..end)
                .map(|row| row.formatted.clone())
                .collect(),
        )
    }
}

struct TrackedHyperlink {
    span: HyperlinkSpan,
    cells: Box<[vt100::Cell]>,
}

struct FrozenDisplay {
    screen: vt100::Screen,
    started: Instant,
    live_line: u64,
    meta: (String, Vec<HyperlinkSpan>),
    meta_dirty: bool,
}

struct State {
    replies: String,
    cursor_commands: vt100::Parser,
    scrollback: ScrollbackBuffer,
    title: String,
    hyperlinks: Vec<TrackedHyperlink>,
    active_link: Option<(u16, u16, String)>,
    meta_dirty: bool,
    sync_output: bool,
    frozen_display: Option<FrozenDisplay>,
    focus_events: bool,
}

impl State {
    fn new(max_lines: usize, max_bytes: usize) -> Self {
        Self {
            replies: String::new(),
            cursor_commands: vt100::Parser::new(NonZeroU16::MIN, NonZeroU16::MIN, 0),
            scrollback: ScrollbackBuffer::new(max_lines, max_bytes),
            title: String::new(),
            hyperlinks: Vec::new(),
            active_link: None,
            meta_dirty: false,
            sync_output: false,
            frozen_display: None,
            focus_events: false,
        }
    }

    fn backward_tab(&mut self, screen: &mut vt100::Screen, count: u16) {
        // Match vt100's fixed tab stops, with the first stop at column 9.
        const TAB_WIDTH: u16 = 8;
        let col = screen.cursor_position().1.min(screen.size().1.get() - 1);
        let previous_stop = col.saturating_sub(1) / TAB_WIDTH;
        let stop = previous_stop.saturating_sub(count.max(1) - 1);
        let command = format!("\x1b[{}G", stop * TAB_WIDTH + 1);

        // The callback has a Screen but vt100 exposes cursor movement through
        // its parser. Apply CHA to the live screen using a separate parser.
        std::mem::swap(self.cursor_commands.screen_mut(), screen);
        self.cursor_commands.process(command.as_bytes());
        std::mem::swap(self.cursor_commands.screen_mut(), screen);
    }

    fn meta(&self) -> (String, Vec<HyperlinkSpan>) {
        (
            self.title.clone(),
            self.hyperlinks
                .iter()
                .map(|link| link.span.clone())
                .collect(),
        )
    }

    fn display_meta_dirty(&mut self) -> &mut bool {
        self.frozen_display
            .as_mut()
            .map_or(&mut self.meta_dirty, |frame| &mut frame.meta_dirty)
    }

    fn begin_synchronized_output(&mut self, screen: &vt100::Screen) {
        // Keep one frozen screen even when a PTY read contains several start/end pairs.
        if !self.sync_output && self.frozen_display.is_none() {
            self.prune_changed_hyperlinks(screen);
            self.frozen_display = Some(FrozenDisplay {
                screen: screen.clone(),
                started: Instant::now(),
                live_line: self.scrollback.next_line,
                meta: self.meta(),
                meta_dirty: std::mem::take(&mut self.meta_dirty),
            });
        }
        self.sync_output = true;
    }

    fn finish_synchronized_output(&mut self) -> Option<FrozenDisplay> {
        self.sync_output = false;
        let frame = self.frozen_display.take()?;
        self.meta_dirty |= frame.meta_dirty;
        Some(frame)
    }

    fn clear_hyperlinks(&mut self) {
        self.active_link = None;
        if !self.hyperlinks.is_empty() {
            self.hyperlinks.clear();
            self.meta_dirty = true;
        }
    }

    fn prune_changed_hyperlinks(&mut self, screen: &vt100::Screen) {
        // vt100 reports OSC and scroll events but does not attach links to cells.
        // Keep a span only while its recorded cells still match the live grid.
        let before = self.hyperlinks.len();
        self.hyperlinks.retain(|link| {
            (link.span.start_col..link.span.end_col)
                .zip(&link.cells)
                .all(|(col, cell)| screen.cell(link.span.row, col) == Some(cell))
        });
        self.meta_dirty |= self.hyperlinks.len() != before;
    }

    fn push_reply(&mut self, text: &str) {
        if self.replies.len().saturating_add(text.len()) <= MAX_REPLY_BYTES {
            self.replies.push_str(text);
        }
    }
}

impl vt100::Callbacks for State {
    fn set_window_title(&mut self, _: &mut vt100::Screen, title: &[u8]) {
        let decoded = String::from_utf8_lossy(title);
        let sanitized = sanitize_single_line(&decoded, MAX_TITLE);
        if sanitized != self.title {
            self.title = sanitized;
            self.meta_dirty = true;
        }
    }

    fn pop_scrollback(&mut self, wrapped_only: bool) -> Option<(String, NonZeroU16)> {
        let history = &mut self.scrollback;
        if wrapped_only && history.rows.back()?.wrap_cols == 0 {
            return None;
        }
        let row = history.rows.pop_back()?;
        history.total_bytes -= row.formatted.len();
        history.next_line -= 1;
        // A subsequent scroll can reuse this coordinate for different text.
        history.revision = history.revision.wrapping_add(1);
        let width = row
            .formatted
            .len()
            .clamp(1, usize::from(teatime_protocol::MAX_COLS));
        Some((row.formatted, NonZeroU16::new(width as u16)?))
    }

    fn on_scroll(&mut self, contents: capture::RowContents<'_>, alternate_screen: bool) {
        if !alternate_screen && self.scrollback.max_lines > 0 && self.scrollback.max_bytes > 0 {
            let mut row = String::with_capacity(96);
            let mut capture_state = capture::BasicFormattedCaptureState::new();
            let _ = contents.write_formatted_basic(&mut row, &mut capture_state);
            if row.contains('\x1b') && !row.ends_with("\x1b[0m") {
                row.push_str("\x1b[0m");
            }
            self.scrollback
                .push(row, contents.wrap_width().unwrap_or(0));
        }
        if !self.hyperlinks.is_empty() {
            self.hyperlinks.retain_mut(|link| {
                if link.span.row == 0 {
                    false
                } else {
                    link.span.row -= 1;
                    true
                }
            });
            self.meta_dirty = true;
        }
        if let Some((row, _, _)) = &mut self.active_link {
            if *row == 0 {
                self.active_link = None;
            } else {
                *row -= 1;
            }
        }
    }

    fn unhandled_osc(&mut self, screen: &mut vt100::Screen, params: &[&[u8]]) {
        match params {
            [b"8", _, uri_bytes] => {
                if uri_bytes.is_empty() {
                    if let Some((start_row, start_col, uri)) = self.active_link.take() {
                        let (cur_row, cur_col) = screen.cursor_position();
                        if cur_row == start_row
                            && cur_col > start_col
                            && let Some(cells) = (start_col..cur_col)
                                .map(|col| screen.cell(start_row, col).cloned())
                                .collect::<Option<Box<[_]>>>()
                        {
                            self.hyperlinks.retain(|existing| {
                                existing.span.row != start_row
                                    || existing.span.end_col <= start_col
                                    || existing.span.start_col >= cur_col
                            });
                            if self.hyperlinks.len() >= MAX_HYPERLINKS {
                                self.hyperlinks.remove(0);
                            }
                            self.hyperlinks.push(TrackedHyperlink {
                                span: HyperlinkSpan {
                                    row: start_row,
                                    start_col,
                                    end_col: cur_col,
                                    uri,
                                },
                                cells,
                            });
                            self.meta_dirty = true;
                        }
                    }
                } else if let Ok(uri) = std::str::from_utf8(uri_bytes)
                    && validate_hyperlink_uri(uri)
                {
                    let (row, col) = screen.cursor_position();
                    self.active_link = Some((row, col, uri.to_owned()));
                } else {
                    self.active_link = None;
                }
            }
            // OSC 10/11 foreground/background color queries (used by nvim/vim/delta/bat).
            // Reply with deterministic neutral dark sRGB so apps don't stall on startup.
            [b"10", b"?"] => self.push_reply("\x1b]10;rgb:dcdc/e9e9/e1e1\x1b\\"),
            [b"11", b"?"] => self.push_reply("\x1b]11;rgb:1010/1919/1818\x1b\\"),
            _ => {}
        }
    }

    fn unhandled_csi(
        &mut self,
        screen: &mut vt100::Screen,
        first: Option<u8>,
        second: Option<u8>,
        params: &[&[u16]],
        command: char,
    ) {
        match (first, second, params, command) {
            (Some(b'?'), None, list, 'h' | 'l') => {
                let enabled = command == 'h';
                for item in list {
                    match item.first().copied() {
                        Some(1004) => self.focus_events = enabled,
                        Some(2026) if enabled => self.begin_synchronized_output(screen),
                        Some(2026) => self.sync_output = false,
                        _ => {}
                    }
                }
            }
            (None, None, [], 'Z') => self.backward_tab(screen, 1),
            (None, None, [[count]], 'Z') => self.backward_tab(screen, *count),
            _ if self.replies.len() > MAX_REPLY_BYTES - 48 => {}
            (None, None, [[5]], 'n') => self.replies.push_str("\x1b[0n"),
            (None, None, [[6]], 'n') => {
                let (row, col) = screen.cursor_position();
                let _ = write!(
                    self.replies,
                    "\x1b[{};{}R",
                    row.saturating_add(1),
                    col.saturating_add(1)
                );
            }
            (Some(b'?'), None, [[6]], 'n') => {
                let (row, col) = screen.cursor_position();
                let _ = write!(
                    self.replies,
                    "\x1b[?{};{}R",
                    row.saturating_add(1),
                    col.saturating_add(1)
                );
            }
            (None, None, [] | [[0]], 'c') => self.replies.push_str("\x1b[?1;2c"),
            (Some(b'>'), None, [] | [[0]], 'c') => self.replies.push_str("\x1b[>0;0;0c"),
            (None, None, [[18]], 't') => {
                let (rows, cols) = screen.size();
                let _ = write!(self.replies, "\x1b[8;{};{}t", rows.get(), cols.get());
            }
            (Some(b'?'), None, [] | [[0]], 'u') => {
                let _ = write!(
                    self.replies,
                    "\x1b[?{}u",
                    u8::from(screen.disambiguate_keys())
                );
            }
            (Some(b'?'), None, [[4]], 'm') => {
                let _ = write!(self.replies, "\x1b[>4;{}m", screen.modify_other_keys());
            }
            // DECRQM: request DEC private mode status.
            (Some(b'?'), Some(b'$'), [[mode]], 'p') => {
                let status = match *mode {
                    1 => {
                        if screen.application_cursor() {
                            1
                        } else {
                            2
                        }
                    }
                    25 => {
                        if !screen.hide_cursor() {
                            1
                        } else {
                            2
                        }
                    }
                    1000 => {
                        if screen.mouse_protocol_mode() == MouseProtocolMode::PressRelease {
                            1
                        } else {
                            2
                        }
                    }
                    1002 => {
                        if screen.mouse_protocol_mode() == MouseProtocolMode::ButtonMotion {
                            1
                        } else {
                            2
                        }
                    }
                    1003 => {
                        if screen.mouse_protocol_mode() == MouseProtocolMode::AnyMotion {
                            1
                        } else {
                            2
                        }
                    }
                    1004 => {
                        if self.focus_events {
                            1
                        } else {
                            2
                        }
                    }
                    1006 => {
                        if screen.mouse_protocol_encoding() == MouseProtocolEncoding::Sgr {
                            1
                        } else {
                            2
                        }
                    }
                    1049 => {
                        if screen.alternate_screen() {
                            1
                        } else {
                            2
                        }
                    }
                    2004 => {
                        if screen.bracketed_paste() {
                            1
                        } else {
                            2
                        }
                    }
                    2026 => {
                        if self.sync_output {
                            1
                        } else {
                            2
                        }
                    }
                    _ => 0,
                };
                let _ = write!(self.replies, "\x1b[?{mode};{status}$y");
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use teatime_protocol::Message;

    #[test]
    fn projection_restores_unicode_cursor_and_modes_without_forwarding_osc() {
        let size = Size::DEFAULT;
        let mut terminal = Terminal::new(size);
        terminal.advance(
            "\x1b[38;2;1;2;3m界e\u{301}\x1b[?25l\x1b[?2004h".as_bytes(),
            false,
        );
        terminal.advance(b"\x1b]52;c;dG9rZW4=", false);
        terminal.advance(b"\x07\x1b]2;not-on-the-wire\x1b\\", false);
        let ansi = terminal.snapshot();
        assert!(!ansi.contains("dG9rZW4=") && !ansi.contains("not-on-the-wire"));
        let mut projection = vt100::Parser::new(size.rows(), size.cols(), 0);
        projection.process(ansi.as_bytes());
        let screen = projection.screen();
        assert_eq!(screen.contents(), "界e\u{301}");
        assert_eq!(screen.cursor_position(), (0, 3));
        assert!(screen.hide_cursor());
        assert!(screen.bracketed_paste());
        assert_eq!(
            screen.cell(0, 0).unwrap().fgcolor(),
            vt100::Color::Rgb(1, 2, 3)
        );

        let (full, diff) = terminal.advance(b"\x1b[?25hq", true).unwrap();
        assert!(!full);
        projection.process(diff.as_bytes());
        assert_eq!(projection.screen().contents(), "界e\u{301}q");
        assert!(!projection.screen().hide_cursor());
        // OSC 2 title is captured cleanly in structured metadata, not on the raw ANSI stream.
        assert_eq!(terminal.meta().0, "not-on-the-wire");
    }

    #[test]
    fn backward_tab_keeps_a_redrawn_prompt_suffix_at_the_cursor() {
        let size = Size::DEFAULT;
        let mut terminal = Terminal::new(size);
        terminal.advance(b"> er be integratie\x1b[11D", false);
        let mut projection = vt100::Parser::new(size.rows(), size.cols(), 0);
        projection.process(terminal.snapshot().as_bytes());

        assert!(
            terminal
                .advance(b"\x1b[?2026hs integratie\x1b[2", true)
                .is_none()
        );
        let (full, diff) = terminal
            .advance(b"Z\x1b[?2026lt integratie\x1b[11D", true)
            .unwrap();
        assert!(!full);
        projection.process(diff.as_bytes());
        assert_eq!(terminal.display_screen().contents(), "> er best integratie");
        assert_eq!(projection.screen().contents(), "> er best integratie");
        assert_eq!(projection.screen().cursor_position(), (0, 9));
    }

    #[test]
    fn backward_tab_uses_default_stops_and_respects_the_margins() {
        let mut terminal = Terminal::new(Size::new(4, 17).unwrap());
        for (input, expected) in [
            (&b"\x1b[2;14H\x1b[Z"[..], (1, 8)),
            (b"\x1b[0Z", (1, 0)),
            (b"\x1b[65535Z", (1, 0)),
            (b"\x1b[2;17HX\x1b[Z", (1, 8)),
        ] {
            terminal.advance(input, false);
            assert_eq!(terminal.display_screen().cursor_position(), expected);
        }
    }

    #[test]
    fn keyboard_settings_are_bounded_and_scoped_to_the_active_screen() {
        let mut t = Terminal::new(Size::DEFAULT);
        t.advance(b"\x1b[>31u\x1b[?u\x1b[>4;2m\x1b[?4m", false);
        assert_eq!(t.replies(), "\x1b[?1u\x1b[>4;2m");
        t.advance(
            b"\x1b[?1049h\x1b[?u\x1b[?4m\x1b[>0u\x1b[?1049l\x1b[?u",
            false,
        );
        assert_eq!(t.replies(), "\x1b[?0u\x1b[>4;0m\x1b[?1u");
        let mut projection = vt100::Parser::default();
        projection.process(t.snapshot().as_bytes());
        assert!(projection.screen().disambiguate_keys());
        assert_eq!(&*t.pane_key("ctrl-c").unwrap(), b"\x1b[99;5u");
        assert_eq!(&*t.pane_key("escape").unwrap(), b"\x1b[27;1u");
        assert_eq!(projection.screen().modify_other_keys(), 2);
        let (full, diff) = t.advance(b"\x1b[=1;3u\x1b[>4n", true).unwrap();
        assert!(!full);
        projection.process(diff.as_bytes());
        assert!(!projection.screen().disambiguate_keys());
        assert_eq!(&*t.pane_key("ctrl-c").unwrap(), b"\x03");
        assert_eq!(projection.screen().modify_other_keys(), 0);
        t.advance(b"\x1b[=1;2u\x1b[=2;2u\x1b[?u", false);
        assert_eq!(t.replies(), "\x1b[?1u");
        for _ in 0..40 {
            t.advance(b"\x1b[>1u", false);
        }
        t.advance(b"\x1b[<32u\x1b[?u\x1b[<u\x1b[?u", false);
        assert_eq!(t.replies(), "\x1b[?1u\x1b[?0u");
        t.advance(b"\x1b[>1u\x1b[>4;1m\x1bc\x1b[?u\x1b[?4m", false);
        assert_eq!(t.replies(), "\x1b[?0u\x1b[>4;0m");
    }

    #[test]
    fn decorated_cells_survive_diffs_reflow_and_history() {
        use vt100::{Color, Underline};
        let size = Size::new(2, 12).unwrap();
        let mut t = Terminal::new(size);
        t.advance(b"\x1b[9;4:3;58:2::9:50:200mabc", false);
        let mut projection = vt100::Parser::new(size.rows(), size.cols(), 0);
        let check = |cell: &vt100::Cell| {
            assert_eq!(cell.contents(), "a");
            assert!(cell.strikethrough());
            assert_eq!(cell.underline_style(), Underline::Curly);
            assert_eq!(cell.underline_color(), Color::Rgb(9, 50, 200));
        };
        projection.process(t.snapshot().as_bytes());
        check(projection.screen().cell(0, 0).unwrap());
        let (full, diff) = t
            .advance(b"\x1b[29;4:2;58;5;123md\x1b[59;24me", true)
            .unwrap();
        assert!(!full);
        projection.process(diff.as_bytes());
        let double = projection.screen().cell(0, 3).unwrap();
        assert_eq!(double.underline_color(), Color::Idx(123));
        assert_eq!(double.underline_style(), Underline::Double);
        assert!(!double.strikethrough());
        let reset = projection.screen().cell(0, 4).unwrap();
        assert!(!reset.underline());
        assert_eq!(reset.underline_color(), Color::Default);
        t.advance(b"\r\nprompt\r\n", false);
        assert_eq!(t.history(1), "abcde\n");
        let page = t.scrollback_page(ScrollbackPosition::BeforeLive(1), 0, 1);
        let mut history = vt100::Parser::default();
        history.process(page.rows[0].as_bytes());
        check(history.screen().cell(0, 0).unwrap());
        t.resize(Size::new(6, 4).unwrap());
        check(t.display_screen().cell(0, 0).unwrap());
    }

    #[test]
    fn replies_to_device_queries_inside_the_model() {
        let mut terminal = Terminal::new(Size::DEFAULT);
        terminal.advance(b"abc\x1b[5n\x1b[6n\x1b[c\x1b[>c", false);
        assert_eq!(terminal.replies(), "\x1b[0n\x1b[1;4R\x1b[?1;2c\x1b[>0;0;0c");
        assert!(terminal.replies().is_empty());

        terminal.advance(
            b"\x1b[?2004h\x1b[?2026h\x1b[?6n\x1b[18t\x1b[?u\x1b[?2004$p\x1b[?2026$p\x1b[?9999$p",
            false,
        );
        assert_eq!(
            terminal.replies(),
            "\x1b[?1;4R\x1b[8;24;80t\x1b[?0u\x1b[?2004;1$y\x1b[?2026;1$y\x1b[?9999;0$y"
        );

        terminal.advance(b"\x1b]10;?\x07\x1b]11;?\x1b\\", false);
        assert_eq!(
            terminal.replies(),
            "\x1b]10;rgb:dcdc/e9e9/e1e1\x1b\\\x1b]11;rgb:1010/1919/1818\x1b\\"
        );
    }

    #[test]
    fn snapshots_follow_the_visible_buffer_during_synchronized_redraws() {
        let mut terminal = Terminal::new(Size::DEFAULT);
        terminal.advance(b"shell", false);
        assert!(
            terminal
                .advance(b"\x1b[?2026h\x1b[?1049hpage", true)
                .is_none()
        );
        let frozen = terminal.snapshot();
        assert!(frozen.starts_with(RESET_ANSI_MODES) && frozen.contains("shell"));
        let (full, page) = terminal.advance(b"\x1b[?2026l", true).unwrap();
        assert!(full && page.starts_with(ALTERNATE_SCREEN_PREFIX) && page.contains("page"));
        assert!(terminal.advance(b"\x1b[?2026h\x1b[?1049l", true).is_none());
        assert_eq!(terminal.snapshot(), page);
        let (full, shell) = terminal.flush_synchronized_output(true).unwrap();
        assert!(full && shell.starts_with(RESET_ANSI_MODES) && shell.contains("shell"));
    }

    #[test]
    fn synchronized_redraw_keeps_text_and_links_at_the_last_visible_state() {
        let size = Size::DEFAULT;
        let mut terminal = Terminal::new(size);
        terminal.advance(
            b"\x1b]2;Old title\x07See \x1b]8;;file:///old\x07old.txt\x1b]8;;\x07 here",
            false,
        );
        let old_meta = terminal.take_meta_if_dirty().unwrap();
        let mut client = vt100::Parser::new(size.rows(), size.cols(), 0);
        client.process(terminal.snapshot().as_bytes());

        assert!(terminal.advance(b"\x1b[?20", true).is_none());
        assert!(
            terminal
                .advance(b"26h\x1b[5G\x1b[7X\x1b[5n", true)
                .is_none()
        );
        assert_eq!(terminal.replies(), "\x1b[0n");
        let began = terminal.synchronized_output_started().unwrap();
        assert!(
            terminal
                .advance(b"\x1b[?2026h\x1b]2;New title\x07", true)
                .is_none()
        );
        assert_eq!(terminal.synchronized_output_started(), Some(began));
        assert_eq!(terminal.meta(), old_meta);
        assert!(terminal.take_meta_if_dirty().is_none());
        let mut late_client = vt100::Parser::new(size.rows(), size.cols(), 0);
        late_client.process(terminal.snapshot().as_bytes());
        assert_eq!(late_client.screen().contents(), "See old.txt here");

        assert!(
            terminal
                .advance(
                    b"\x1b]8;;file:///new\x07new.txt\x1b]8;;\x07\x1b[?2026",
                    true
                )
                .is_none()
        );
        let (full, update) = terminal.advance(b"l", true).unwrap();
        assert!(!full);
        for projection in [&mut client, &mut late_client] {
            projection.process(update.as_bytes());
            assert_eq!(projection.screen().contents(), "See new.txt here");
        }
        assert!(terminal.synchronized_output_started().is_none());
        let (title, links) = terminal.take_meta_if_dirty().unwrap();
        assert_eq!(title, "New title");
        assert_eq!(links.len(), 1);
        assert_eq!(links[0].uri, "file:///new");
    }

    #[test]
    fn synchronized_redraw_publishes_completed_output_before_the_next_batch() {
        let size = Size::DEFAULT;
        let mut terminal = Terminal::new(size);
        let mut client = vt100::Parser::new(size.rows(), size.cols(), 0);
        let (_, update) = terminal
            .advance(b"before\x1b[?2026h\rfirst!", true)
            .unwrap();
        client.process(update.as_bytes());
        assert_eq!(client.screen().contents(), "before");

        let (_, update) = terminal
            .advance(b"\x1b[?2026l\x1b[?2026h\rsecond", true)
            .unwrap();
        client.process(update.as_bytes());
        assert_eq!(client.screen().contents(), "first!");

        let (_, update) = terminal.flush_synchronized_output(true).unwrap();
        client.process(update.as_bytes());
        assert_eq!(client.screen().contents(), "second");
        assert!(terminal.synchronized_output_started().is_none());
    }

    #[test]
    fn resize_retains_both_parts_of_a_wrapped_line() {
        let wide = Size::new(4, 10).unwrap();
        let narrow = Size::new(4, 8).unwrap();
        let mut terminal = Terminal::new(wide);
        terminal.advance(b"abcdefghijkl\r\nnext", false);

        terminal.resize(narrow);
        assert_eq!(
            terminal.capture(0, 4, false).2,
            ["abcdefgh", "ijkl", "next", ""]
        );
        let mut client = vt100::Parser::new(narrow.rows(), narrow.cols(), 0);
        client.process(terminal.snapshot().as_bytes());
        assert_eq!(client.screen().contents(), "abcdefghijkl\nnext");
        assert!(client.screen().row_wrapped(0));
        assert!(!client.screen().row_wrapped(1));

        terminal.resize(wide);
        let mut client = vt100::Parser::new(wide.rows(), wide.cols(), 0);
        client.process(terminal.snapshot().as_bytes());
        assert_eq!(client.screen().contents(), "abcdefghijkl\nnext");
    }

    #[test]
    fn resize_reflows_wide_glyphs_across_the_history_boundary() {
        let mut terminal = Terminal::new(Size::new(2, 12).unwrap());
        terminal.advance(
            "abc\x1b[31m界\u{301}\x1b[m suffix\r\nnext".as_bytes(),
            false,
        );
        terminal.resize(Size::new(2, 4).unwrap());
        assert_eq!(terminal.history(3), "abc\n界\u{301} s\nuffi\n");
        assert_eq!(terminal.0.screen().contents(), "x\nnext");
        terminal.resize(Size::new(2, 12).unwrap());
        assert_eq!(terminal.scrollback_len(), 0);
        assert_eq!(terminal.scrollback_bytes(), 0);
        let screen = terminal.0.screen();
        assert_eq!(screen.contents(), "abc界\u{301} suffix\nnext");
        assert_eq!(screen.cell(0, 3).unwrap().fgcolor(), vt100::Color::Idx(1));
        assert_eq!(screen.cursor_position(), (1, 4));
    }

    #[test]
    fn resize_reflows_listing_before_prompt_and_preserves_explicit_breaks() {
        let wide = Size::new(5, 20).unwrap();
        let mut terminal = Terminal::new(wide);
        terminal.advance(
            b"ls -l\r\n12345678\r\nfile-long-name\r\nother-file\r\n$ ",
            false,
        );
        for width in [8, 6, 9, 7, 20] {
            let size = Size::new(5, width).unwrap();
            terminal.resize(size);
            let mut client = vt100::Parser::new(size.rows(), size.cols(), 0);
            client.process(terminal.snapshot().as_bytes());
            assert_eq!(client.screen().contents(), terminal.0.screen().contents());
            assert_eq!(client.screen().cursor_position(), (4, 2));
            if width == 8 {
                assert_eq!(terminal.history(5), "ls -l\n12345678\n");
                assert_eq!(client.screen().contents(), "file-long-name\nother-file\n$ ");
                assert!(client.screen().row_wrapped(0));
            }
        }
        assert_eq!(terminal.scrollback_len(), 0);
        terminal.advance(b"ok", false);
        assert_eq!(
            terminal.0.screen().contents(),
            "ls -l\n12345678\nfile-long-name\nother-file\n$ ok"
        );
    }

    #[test]
    fn resize_preserves_tabs_and_wide_cells_at_the_new_margin_in_snapshots() {
        let mut terminal = Terminal::new(Size::new(9, 16).unwrap());
        terminal.advance("a\tb\r\nabc界z\r\n$ ".as_bytes(), false);
        for width in [4, 3, 5, 16] {
            let size = Size::new(9, width).unwrap();
            terminal.resize(size);
            let mut client = vt100::Parser::new(size.rows(), size.cols(), 0);
            client.process(terminal.snapshot().as_bytes());
            assert_eq!(
                client.screen().contents(),
                "a       b\nabc界z\n$ ",
                "width {width}"
            );
            assert_eq!(
                client.screen().cursor_position(),
                terminal.0.screen().cursor_position()
            );
        }
    }

    #[test]
    fn resize_restores_output_when_height_grows() {
        let mut terminal = Terminal::new(Size::new(4, 12).unwrap());
        terminal.advance(b"first\r\nsecond\r\nthird\r\n$ ", false);
        terminal.resize(Size::new(2, 12).unwrap());
        assert_eq!(terminal.history(2), "first\nsecond\n");
        let continuation = HistoryRequest::Remaining {
            start: 0,
            end: 1,
            live: 2,
            total: 2,
            revision: terminal.0.callbacks().scrollback.revision,
        };
        terminal.resize(Size::new(4, 12).unwrap());
        assert_eq!(terminal.0.screen().contents(), "first\nsecond\nthird\n$ ");
        assert_eq!(terminal.scrollback_len(), 0);
        terminal.advance(b"\x1b[Hnewer", false);
        terminal.advance(b"\x1b[4;1H\r\n\r\n", false);
        assert!(terminal.history(2).starts_with("newer"));
        assert!(
            terminal
                .0
                .callbacks()
                .scrollback
                .read(continuation)
                .is_none()
        );
    }

    #[test]
    fn resize_round_trip_preserves_wide_styled_cells_and_cursor() {
        let wide = Size::new(4, 12).unwrap();
        let mut terminal = Terminal::new(wide);
        terminal.advance("abc\x1b[31m界\u{301}\x1b[0msuffix".as_bytes(), false);
        for width in [4, 1, 8, 3, 12] {
            terminal.resize(Size::new(4, width).unwrap());
            assert_eq!(terminal.capture(0, 1, false).2, [""]);
            assert_eq!(terminal.capture(3, 1, false).2, ["abc界\u{301}suffix"]);
        }
        terminal.advance(b"!", false);
        let mut client = vt100::Parser::new(wide.rows(), wide.cols(), 0);
        client.process(terminal.snapshot().as_bytes());
        assert_eq!(client.screen().contents(), "abc界\u{301}suffix!");
        assert_eq!(
            client.screen().cell(0, 3).unwrap().fgcolor(),
            vt100::Color::Idx(1)
        );
        assert!(client.screen().cell(0, 4).unwrap().is_wide_continuation());
    }

    #[test]
    fn resize_preserves_rows_below_the_cursor_and_respects_clear_screen() {
        let tall = Size::new(4, 12).unwrap();
        let small = Size::new(2, 4).unwrap();
        let mut terminal = Terminal::new(tall);
        terminal.advance(b"primary-top\r\nprimary-low\x1b[H\x1b[?1049h", false);
        terminal.advance(b"alternate\x1b[4;1Hbottom-row", false);

        terminal.resize(small);
        assert_eq!(
            terminal.capture(0, 4, false).2,
            ["alternate", "", "", "bottom-row"]
        );
        terminal.resize(tall);
        assert_eq!(terminal.0.screen().contents(), "alternate\n\n\nbottom-row");

        terminal.resize(small);
        terminal.advance(b"\x1b[2J", false);
        terminal.resize(tall);
        assert_eq!(terminal.0.screen().contents(), "");
        terminal.advance(b"\x1b[?1049l", false);
        assert_eq!(terminal.0.screen().contents(), "primary-top\nprimary-low");
        assert_eq!(terminal.scrollback_len(), 0);
    }

    #[test]
    fn synchronized_redraw_holds_live_scrollback_rows_when_history_advances() {
        let mut terminal = Terminal::with_scrollback(Size::new(2, 20).unwrap(), 1);
        terminal.advance(b"old\r\nvisible", false);
        terminal.advance(b"\x1b[?2026h\r\npartial\r\nmore\r\nlast", false);
        let page = terminal.scrollback_page(ScrollbackPosition::BeforeLive(0), 1, 4);
        assert_eq!((page.first, page.live, page.start), (0, 0, 0));
        assert_eq!(page.rows, ["old", "visible"]);

        terminal.resize(Size::new(2, 30).unwrap());
        assert!(terminal.synchronized_output_started().is_none());
        let page = terminal.scrollback_page(ScrollbackPosition::BeforeLive(0), 1, 4);
        assert_eq!((page.first, page.live, page.start), (2, 3, 2));
        assert_eq!(page.rows, ["partial", "more", "last"]);
    }

    #[test]
    fn captures_osc2_titles_and_validated_osc8_hyperlinks() {
        let mut terminal = Terminal::new(Size::DEFAULT);
        terminal.advance(
            b"\x1b]2;editor \x07\x1b]8;;https://example.com/docs\x1b\\docs\x1b]8;;\x1b\\ \x1b]8;;javascript:alert(1)\x1b\\bad\x1b]8;;\x1b\\",
            false,
        );
        let (title, links) = terminal.take_meta_if_dirty().unwrap();
        assert_eq!(title, "editor ");
        assert_eq!(links.len(), 1);
        assert_eq!(
            links[0],
            HyperlinkSpan {
                row: 0,
                start_col: 0,
                end_col: 4,
                uri: "https://example.com/docs".into(),
            }
        );
        assert!(terminal.take_meta_if_dirty().is_none());
    }

    #[test]
    fn drops_hyperlinks_when_their_cells_change() {
        for rewrite in [
            &b"\rplain!"[..],
            b"\r      ",
            b"\r\x1b[2K",
            b"\r\x1b[31mlinked\x1b[0m",
        ] {
            let mut terminal = Terminal::new(Size::DEFAULT);
            terminal.advance(
                b"\x1b]8;;https://example.com/first\x07linked\x1b]8;;\x07\r\n\x1b]8;;https://example.com/second\x07other\x1b]8;;\x07",
                false,
            );
            assert_eq!(terminal.take_meta_if_dirty().unwrap().1.len(), 2);

            terminal.advance(b"\x1b[1;1H", false);
            assert!(terminal.take_meta_if_dirty().is_none());
            terminal.advance(rewrite, false);
            let (_, links) = terminal.take_meta_if_dirty().expect("link removal");
            assert_eq!(links.len(), 1);
            assert_eq!(links[0].uri, "https://example.com/second");
        }
    }

    #[test]
    fn validates_links_written_and_replaced_in_the_same_read() {
        let mut terminal = Terminal::new(Size::DEFAULT);
        terminal.advance(
            b"\x1b]8;;https://example.com/old\x07linked\x1b]8;;\x07\rplain!\x1b[10G\x1b]8;;https://example.com/new\x07new\x1b]8;;\x07",
            true,
        );
        let (_, links) = terminal.take_meta_if_dirty().unwrap();
        assert_eq!(links.len(), 1);
        assert_eq!(links[0].uri, "https://example.com/new");

        terminal.advance(b"\x1b[2J", true);
        assert!(terminal.take_meta_if_dirty().unwrap().1.is_empty());
    }

    #[test]
    fn scrollback_page_keeps_row_identity_after_eviction() {
        let size = Size::new(4, 20).unwrap();
        let mut terminal = Terminal::with_scrollback(size, 6);
        for line in 0..10 {
            terminal.advance(format!("row-{line}\r\n").as_bytes(), false);
        }
        let first = terminal.scrollback_page(ScrollbackPosition::BeforeLive(3), 0, 7);
        let anchor = first.start;
        assert_eq!(first.rows[0], "row-4");
        assert_eq!(first.rows[3], "row-7");
        terminal.advance(b"row-10\r\nrow-11", false);
        let second = terminal.scrollback_page(ScrollbackPosition::Line(anchor), 0, 7);
        assert_eq!(second.start, anchor);
        assert_eq!(second.rows[0], "row-4");
        assert!(second.live > first.live);
        assert!(second.first > first.first);
        let oldest = terminal.scrollback_page(ScrollbackPosition::Line(0), 2, 4);
        assert_eq!(oldest.start, second.first);

        terminal.advance(b"\x1b[3;4H\x1b[31mred\x1b[m", false);
        let live_page = terminal.scrollback_page(ScrollbackPosition::BeforeLive(0), 0, 4);
        let one = Size::new(1, 20).unwrap();
        let mut row = vt100::Parser::new(one.rows(), one.cols(), 0);
        row.process(live_page.rows[2].as_bytes());
        let cell = row.screen().cell(0, 3).unwrap();
        assert_eq!(cell.contents(), "r");
        assert_eq!(cell.fgcolor(), vt100::Color::Idx(1));

        terminal.advance(b"\x1b[?1049h", false);
        let alternate = terminal.scrollback_page(ScrollbackPosition::Line(anchor), 0, 7);
        assert_eq!(alternate.first, alternate.live);
        assert!(alternate.rows.is_empty());
    }

    #[test]
    fn history_stream_stays_on_the_first_range_during_growth_and_eviction() {
        for capacity in [600, 520, 512] {
            let mut history = ScrollbackBuffer::new(capacity, DEFAULT_SCROLLBACK_BYTES);
            let mut expected = Vec::new();
            for id in 0..capacity.min(520) {
                let row = format!(
                    "\x1b[32m{id:04}{}\x1b[0m",
                    "x".repeat(MAX_HISTORY_ROW_BYTES - 13)
                );
                expected.push(row.clone());
                history.push(row, 0);
            }
            let total = history.len();
            let first = history
                .read(HistoryRequest::Recent {
                    offset: 2,
                    limit: 512,
                })
                .unwrap();
            assert_eq!(first.total as usize, total);
            assert_eq!(first.offset, 2);
            assert_eq!(first.rows.len(), 255);
            for _ in 0..3 {
                history.push("new output".into(), 0);
            }
            let second = history.read(first.next.unwrap());
            if capacity == 512 {
                assert!(second.is_none(), "oldest requested row was evicted");
                continue;
            }
            let second = second.unwrap();
            assert_eq!((second.total, second.offset), (520, 257));
            history.push("more output".into(), 0);
            let last = history.read(second.next.unwrap()).unwrap();
            assert_eq!((last.total, last.offset), (520, 512));
            assert!(last.next.is_none());
            assert!(
                last.rows
                    .iter()
                    .chain(&second.rows)
                    .chain(&first.rows)
                    .eq(&expected[6..518])
            );
        }
    }

    #[test]
    fn history_stream_clamps_the_initial_offset_and_rejects_byte_eviction() {
        let mut history = ScrollbackBuffer::new(1000, 256 * MAX_HISTORY_ROW_BYTES);
        for _ in 0..256 {
            history.push("x".repeat(MAX_HISTORY_ROW_BYTES), 0);
        }
        let empty = history
            .read(HistoryRequest::Recent {
                offset: u32::MAX,
                limit: 512,
            })
            .unwrap();
        assert_eq!((empty.total, empty.offset), (256, 256));
        assert!(empty.rows.is_empty() && empty.next.is_none());
        let first = history
            .read(HistoryRequest::Recent {
                offset: 0,
                limit: 512,
            })
            .unwrap();
        history.push("new".into(), 0);
        assert!(history.read(first.next.unwrap()).is_none());
    }

    #[test]
    fn scrollback_page_budgets_wrap_widths_and_clears_them_on_truncation() {
        let mut terminal = Terminal::new(Size::DEFAULT);
        let count = usize::from(MAX_SCROLLBACK_SLICE);
        let bytes =
            (MAX_RESPONSE - SCROLLBACK_PAGE_HEADER_BYTES) / count - SCROLLBACK_ROW_PREFIX_BYTES;
        let history = &mut terminal.0.callbacks_mut().scrollback;
        for _ in 0..count {
            history.push("x".repeat(bytes), 80);
        }
        let page = terminal.scrollback_page(ScrollbackPosition::Line(0), 0, MAX_SCROLLBACK_SLICE);
        assert_eq!(page.wrap_cols, Some(vec![0; count]));
        assert!(Message::ScrollbackPage(page).encode().is_ok());
    }

    #[test]
    fn scrollback_slice_respects_the_exact_frame_boundary() {
        // 256 length-prefixed rows of 16 KiB, less the tag and fixed fields.
        for extra in 0..=2 {
            let mut history = ScrollbackBuffer::new(512, DEFAULT_SCROLLBACK_BYTES);
            for _ in 0..255 {
                history.push("x".repeat(16 * 1024 - 2), 0);
            }
            history.push("y".repeat(16 * 1024 - 2 - 11 - 1 + extra), 0);
            let (total_lines, offset, rows) = history.slice(0, 512);
            assert_eq!(rows.len(), if extra == 2 { 255 } else { 256 });
            let frame = Message::ScrollbackSlice {
                total_lines,
                offset,
                rows,
            }
            .encode()
            .unwrap();
            if extra < 2 {
                assert_eq!(frame.len() - 4, MAX_RESPONSE - 1 + extra);
            } else {
                assert_eq!(
                    history.slice(255, 512).2,
                    [history.rows[0].formatted.clone()]
                );
            }
        }
    }

    #[test]
    fn scrollback_slice_pages_preserve_complete_styled_rows() {
        let mut terminal = Terminal::new(Size::new(24, 1000).unwrap());
        let colors = "\x1b[38;2;100;200;100mA\x1b[38;2;200;100;200mB".repeat(300);
        for i in 0..540 {
            let row = if i % 51 == 0 {
                "\r\n".to_owned()
            } else {
                format!("{i}界e\u{301}{colors}\x1b[0m\r\n")
            };
            terminal.advance(row.as_bytes(), false);
        }
        let history = &terminal.0.callbacks().scrollback.rows;
        assert!(history.len() > 512);
        assert!(history.iter().any(|row| row.formatted.is_empty()));
        assert!(
            history
                .iter()
                .any(|row| row.formatted.contains("\x1b[38;2;"))
        );
        let mut offset = 0;
        while offset < history.len() {
            let (total_lines, actual, rows) = terminal.scrollback_slice(offset as u32, 512);
            assert_eq!(total_lines as usize, history.len());
            assert_eq!(actual as usize, offset);
            let end = history.len() - offset;
            assert!(!rows.is_empty());
            assert!(
                rows.iter().eq(history
                    .range(end - rows.len()..end)
                    .map(|row| &row.formatted))
            );
            offset += rows.len();
            let slice = Message::ScrollbackSlice {
                total_lines,
                offset: actual,
                rows,
            };
            let frame = slice.encode().unwrap();
            assert_eq!(
                Message::decode(&frame[4..], teatime_protocol::Incoming::Responses).unwrap(),
                slice
            );
        }
        let (total, clamped, rows) = terminal.scrollback_slice(u32::MAX, 1);
        assert_eq!(total, clamped);
        assert!(rows.is_empty());
    }

    #[test]
    fn search_finds_identical_sigma_on_screen_and_in_scrollback() {
        let mut terminal = Terminal::new(Size::new(2, 40).unwrap());
        terminal.advance("\x1b[31mΟΣ\x1b[0m\r\n\r\n界e\u{301}ΟΣ".as_bytes(), false);
        for flags in [SEARCH_CASE_SENSITIVE, 0] {
            let result = terminal.search("ΟΣ", flags, 2).unwrap();
            assert_eq!(result.total_scrollback, 1);
            assert!(!result.truncated);
            assert_eq!(
                result.hits,
                [
                    SearchHit {
                        line: 0,
                        col: 0,
                        len: 2,
                        preview: "ΟΣ".into(),
                    },
                    SearchHit {
                        line: 2,
                        col: 3,
                        len: 2,
                        preview: "界e\u{301}ΟΣ".into(),
                    },
                ],
                "flags={flags}"
            );
        }
    }

    #[test]
    fn search_equates_all_sigma_forms_only_when_ignoring_case() {
        let mut terminal = Terminal::new(Size::DEFAULT);
        terminal.advance("Σ σ ς".as_bytes(), false);
        for (query, col) in [("Σ", 0), ("σ", 2), ("ς", 4)] {
            let exact = terminal.search(query, SEARCH_CASE_SENSITIVE, 3).unwrap();
            assert_eq!(exact.hits.len(), 1);
            assert_eq!(exact.hits[0].col, col);
            let folded = terminal.search(query, 0, 3).unwrap();
            assert_eq!(
                folded
                    .hits
                    .iter()
                    .map(|h| (h.col, h.len))
                    .collect::<Vec<_>>(),
                [(0, 1), (2, 1), (4, 1)],
                "query={query}"
            );
        }
    }

    #[test]
    fn search_normalizes_accents_on_screen_and_in_history_only_for_insensitive_literals() {
        let mut terminal = Terminal::new(Size::new(2, 60).unwrap());
        let text = "界café 界cafe\u{301} Z";
        terminal.advance(format!("{text}\r\n\r\n{text}").as_bytes(), false);
        for query in ["CAFÉ", "CAFE\u{301}", "café", "cafe\u{301}"] {
            let result = terminal.search(query, 0, 4).unwrap();
            assert!(!result.truncated);
            assert_eq!(result.total_scrollback, 1);
            assert_eq!(
                result
                    .hits
                    .iter()
                    .map(|h| (h.line, h.col, h.len))
                    .collect::<Vec<_>>(),
                [(0, 2, 4), (0, 9, 4), (2, 2, 4), (2, 9, 4)]
            );
            assert!(result.hits.iter().all(|h| h.preview == text));
            assert!(terminal.search(query, 0, 3).unwrap().truncated);
        }
        for flags in [
            SEARCH_CASE_SENSITIVE,
            SEARCH_REGEX,
            SEARCH_REGEX | SEARCH_CASE_SENSITIVE,
        ] {
            for (query, col) in [("café", 2), ("cafe\u{301}", 9)] {
                let result = terminal.search(query, flags, 4).unwrap();
                assert_eq!(result.hits.len(), 2);
                assert!(result.hits.iter().all(|h| (h.col, h.len) == (col, 4)));
            }
        }
        for (query, col, len) in [("é z", 12, 3), ("z", 14, 1)] {
            let result = terminal.search(query, 0, 4).unwrap();
            assert_eq!(result.hits.len(), 2);
            assert!(result.hits.iter().all(|h| (h.col, h.len) == (col, len)));
        }
        assert!(terminal.search("cafe", 0, 4).unwrap().hits.is_empty());
    }

    #[test]
    fn search_preserves_cells_across_reordered_marks_and_lowercase_expansions() {
        let mut terminal = Terminal::new(Size::new(2, 60).unwrap());
        let text = "İ界A\u{315}\u{300} İ界À\u{315}!";
        terminal.advance(text.as_bytes(), false);
        for query in ["à\u{315}", "A\u{300}\u{315}", "A\u{315}\u{300}"] {
            let result = terminal.search(query, 0, 3).unwrap();
            assert_eq!(
                result
                    .hits
                    .iter()
                    .map(|h| (h.col, h.len))
                    .collect::<Vec<_>>(),
                [(3, 1), (8, 1)]
            );
            assert!(result.hits.iter().all(|h| h.preview == text));
        }
        for text in [
            "A\u{30a}ÉABC界",
            "İΣς",
            "각",
            "\u{301}a\u{300}x",
            "J\u{30c}",
        ] {
            assert_eq!(
                search_key(text, false),
                text.chars()
                    .flat_map(search_lowercase)
                    .nfc()
                    .collect::<String>()
            );
        }
    }

    #[test]
    fn search_highlights_original_cells_for_unicode_matches() {
        let mut terminal = Terminal::new(Size::new(2, 40).unwrap());
        let text = "İ界e\u{301}ΟΣ❤\u{fe0f}界\u{300}!♈\u{fe0e}";
        terminal.advance(format!("{text}\r\n\r\n{text}").as_bytes(), false);
        assert_eq!(terminal.0.screen().cursor_position(), (1, 13));
        for (query, col, len) in [
            ("i\u{307}界", 0, 3),
            ("界E\u{301}ος", 1, 5),
            ("\u{301}", 3, 1),
            ("οσ", 4, 2),
            ("❤", 6, 2),
            ("\u{300}!", 8, 3),
            ("♈", 11, 2),
        ] {
            let result = terminal.search(query, 0, 2).unwrap();
            assert!(!result.truncated);
            assert_eq!(result.hits.len(), 2, "query={query}");
            for hit in result.hits {
                assert_eq!((hit.col, hit.len), (col, len), "query={query}");
                assert_eq!(hit.preview, text);
            }
        }
    }

    #[test]
    fn deep_scrollback_pagination_memory_cap_and_search() {
        let mut terminal = Terminal::with_scrollback(Size::new(4, 40).unwrap(), 500);
        for i in 0..300 {
            let line = if i == 42 {
                format!("\x1b[31mERROR line-{i:03} target\x1b[0m\r\n")
            } else {
                format!("info line-{i:03}\r\n")
            };
            terminal.advance(line.as_bytes(), false);
        }
        assert!(terminal.scrollback_len() >= 290);
        assert!(terminal.scrollback_len() <= 500);

        let (total, offset, slice) = terminal.scrollback_slice(0, 5);
        assert_eq!(offset, 0);
        assert_eq!(slice.len(), 5);
        assert!(total >= 290);

        // Case-insensitive plain search finds the styled scrollback line.
        let outcome = terminal.search("error line-042", 0, 50).unwrap();
        assert_eq!(outcome.total_scrollback, total);
        assert_eq!(outcome.screen_rows, 4);
        assert!(!outcome.truncated);
        assert_eq!(outcome.hits.len(), 1);
        assert_eq!(outcome.hits[0].col, 0);
        assert_eq!(outcome.hits[0].len, "error line-042".len() as u16);
        assert!(outcome.hits[0].preview.contains("ERROR line-042 target"));

        // Case-sensitive search does not match lowercase.
        let cs = terminal
            .search("error line-042", SEARCH_CASE_SENSITIVE, 50)
            .unwrap();
        assert!(cs.hits.is_empty());

        // Regex search finds matching lines and respects max_matches truncation.
        let re = terminal
            .search(r"line-0[0-9]{2}", SEARCH_REGEX, 10)
            .unwrap();
        assert!(re.truncated);
        assert_eq!(re.hits.len(), 10);

        // Invalid regex returns an explicit error.
        assert!(terminal.search("[unclosed", SEARCH_REGEX, 10).is_err());

        // Memory-capped buffer evicts oldest rows cleanly.
        let mut capped = Terminal::with_scrollback_limits(Size::new(2, 40).unwrap(), 10_000, 1024);
        for i in 0..200 {
            capped.advance(
                format!("payload-{i:04}-0123456789abcdef\r\n").as_bytes(),
                false,
            );
        }
        assert!(capped.scrollback_bytes() <= 1024);
        assert!(capped.scrollback_len() > 0);
    }

    #[test]
    fn capture_keeps_the_newest_complete_rows_within_the_byte_budget() {
        let mut terminal = Terminal::new(Size::new(500, 1000).unwrap());
        let content = "𝕋".repeat(900);
        for index in 0..500 {
            let row = format!("{index:03} {content}");
            terminal.advance(row.as_bytes(), false);
            if index < 499 {
                terminal.advance(b"\r\n", false);
            }
        }
        let (total, offset, rows) = terminal.capture(2, 500, false);
        assert_eq!((total, offset), (500, 2));
        assert!(rows.len() < 498);
        assert!(rows.last().unwrap().starts_with("497 "));
        let encoded_bytes = 11 + rows.iter().map(|row| 2 + row.len()).sum::<usize>();
        assert!(encoded_bytes <= MAX_CAPTURE_BYTES);
        assert!(encoded_bytes + 2 + rows[0].len() > MAX_CAPTURE_BYTES);
    }

    #[test]
    fn maximum_busy_screen_fits_one_frame() {
        use std::fmt::Write as _;
        let size = Size::new(120, 300).unwrap();
        let mut terminal = Terminal::new(size);
        let mut input = String::new();
        for row in 0..size.rows().get() {
            for col in 0..size.cols().get() {
                let v = (row + col) % 2 + 253;
                write!(input, "\x1b[38;2;{v};{v};{v};48;2;{v};{v};{v}me\u{301}").unwrap();
            }
        }
        terminal.advance(input.as_bytes(), false);
        assert!(
            Message::Snapshot {
                seq: 0,
                size,
                ansi: terminal.snapshot()
            }
            .encode()
            .is_ok()
        );

        // Even an extreme 500x1000 colorful grid falls back cleanly within MAX_RESPONSE.
        let huge = Size::new(500, 1000).unwrap();
        let mut huge_term = Terminal::new(huge);
        huge_term.advance(b"\x1b[?1049h\x1b[?1h", false);
        // Change style at every cell so the formatter cannot coalesce runs.
        let row_payload = "\x1b[38;2;10;20;30mX\x1b[38;2;40;50;60mY".repeat(500);
        for _ in 0..500 {
            huge_term.advance(row_payload.as_bytes(), false);
        }
        let ansi = huge_term.snapshot();
        assert!(ansi.len() <= MAX_SNAPSHOT_ANSI);
        assert!(ansi.starts_with(ALTERNATE_SCREEN_PREFIX));
        assert!(ansi.contains("XYXY") && ansi.contains("\x1b[?1h"));
        assert!(
            Message::Snapshot {
                seq: 0,
                size: huge,
                ansi
            }
            .encode()
            .is_ok()
        );
    }

    #[test]
    fn terminal_retains_bounded_history_and_recovers_after_long_sequences() {
        let mut terminal = Terminal::with_scrollback(Size::DEFAULT, 256);
        for i in 0..256 {
            let size = Size::new(1 + i % 120, 1 + i % 300).unwrap();
            terminal.resize(size);
            terminal.advance(b"\x1b[?1049h\x1b[65535;65535H", false);
            terminal.advance("界\u{301}\x1b[65535P\x1b[65535L".as_bytes(), false);
            terminal.advance(b"\x1b[?1049l", false);
            terminal.advance(&b"history\r\n".repeat(256), false);
            terminal.advance(b"\x1b]2;", false);
            for _ in 0..16 {
                terminal.advance(&[b'x'; 8192], false);
            }
            terminal.advance(b"\x07", false);
            assert!(terminal.scrollback_len() <= 256);
            assert!(terminal.snapshot().len() < teatime_protocol::MAX_RESPONSE);
        }
        terminal.resize(Size::DEFAULT);
        terminal.advance(b"\x1b[2J\x1b[Hstill-rendering\x1b[5n", false);
        let mut display = vt100::Parser::new(Size::DEFAULT.rows(), Size::DEFAULT.cols(), 0);
        display.process(terminal.snapshot().as_bytes());
        assert_eq!(display.screen().contents(), "still-rendering");
        assert_eq!(terminal.replies(), "\x1b[0n");
    }
}
