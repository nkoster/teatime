use std::{io, path::PathBuf, process::Stdio, sync::Arc, time::Duration};

use eframe::egui::{
    self, Color32, Event, FontId, Key, Modifiers, PointerButton, Pos2, Rect, Response, Sense,
    Stroke, Ui, Vec2, pos2, text::LayoutJob, vec2,
};
use teatime_protocol::{
    ANSI_DISPLAY, ErrorCode, HISTORY, HyperlinkSpan, MAX_COLS, MAX_HISTORY, MAX_INPUT, MAX_ROWS,
    MAX_SCROLLBACK_SLICE, MULTI_ATTACH, Message, Name, PaneTarget, SCROLLBACK,
    SEARCH_CASE_SENSITIVE, SEARCH_REGEX, SearchHit, Size, TERMINAL_META, invalid,
    validate_hyperlink_uri,
};
use tokio::{
    runtime::Handle,
    sync::{mpsc, watch},
    task::JoinHandle,
    time::{Instant, timeout_at},
};
use vt100::{Color, MouseProtocolEncoding, MouseProtocolMode, Screen};

use super::{
    layout::Session,
    theme::{self, Chrome, RADIUS_MD},
};
use crate::{
    client::{
        self, AttachTarget, Client, IO_TIMEOUT, Reconnect, Snapshot, Target, require_response,
    },
    config::{self, Config, Theme},
    keybind::{KeyCode, KeyStroke, ModMask},
};

const INPUT_QUEUE: usize = 32;
const MAX_PASTE: usize = 64 * 1024;
const SCROLL_WHEEL_LINES: u32 = 3;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SearchMatch {
    /// Global line index: `0..total_scrollback` are scrollback rows,
    /// `total_scrollback..` are live screen rows.
    pub line: u32,
    pub col: u16,
    pub len: u16,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServerSearchResults {
    pub total_scrollback: u32,
    pub screen_rows: u16,
    pub truncated: bool,
    pub hits: Vec<SearchHit>,
}

#[derive(Clone, Debug)]
pub enum Status {
    Connecting,
    Reconnecting,
    Attached,
    Exited(i32),
    Failed(String),
}

#[derive(Clone)]
struct Display {
    status: Status,
    generation: u64,
    screen: Option<Arc<Screen>>,
    title: String,
    hyperlinks: Vec<HyperlinkSpan>,
}

#[derive(Clone)]
pub struct Connection {
    pub target: Target,
    pub local_state: PathBuf,
    pub auto_start: bool,
    pub scrollback_lines: u32,
}

impl Connection {
    pub async fn prepare(&self) -> io::Result<()> {
        if let Target::Local(path) = &self.target {
            client::start_local_configured(
                path,
                &self.local_state,
                self.auto_start,
                IO_TIMEOUT,
                Some(self.scrollback_lines),
            )
            .await?;
        }
        Ok(())
    }

    pub async fn history(&self, name: Name, lines: u32) -> io::Result<String> {
        self.prepare().await?;
        let mut client = Client::connect_negotiated(
            &self.target,
            ANSI_DISPLAY,
            SCROLLBACK | HISTORY,
            IO_TIMEOUT,
        )
        .await?;
        if client.supports(SCROLLBACK) {
            let limit = u16::try_from(lines.min(u32::from(MAX_SCROLLBACK_SLICE))).unwrap_or(1);
            client
                .send(Message::ScrollbackQuery {
                    target: PaneTarget::Session(name),
                    offset: 0,
                    limit: limit.max(1),
                })
                .await?;
            match client.receive().await? {
                Message::ScrollbackSlice { rows, .. } => {
                    let mut out = String::new();
                    for row in rows {
                        out.push_str(&crate::strip_sgr(&row));
                        out.push('\n');
                    }
                    Ok(out)
                }
                _ => Err(invalid("unexpected scrollback response")),
            }
        } else if client.supports(HISTORY) {
            let limit = u16::try_from(lines.min(u32::from(MAX_HISTORY)))
                .unwrap_or(MAX_HISTORY)
                .max(1);
            client.send(Message::History { name, lines: limit }).await?;
            match client.receive().await? {
                Message::HistoryText(text) => Ok(text),
                _ => Err(invalid("unexpected scrollback response")),
            }
        } else {
            Err(invalid("daemon does not support scrollback retrieval"))
        }
    }

    pub async fn scrollback_slice(
        &self,
        name: Name,
        offset: u32,
        limit: u16,
    ) -> io::Result<(u32, u32, Vec<String>)> {
        self.prepare().await?;
        let mut client =
            Client::connect_with_timeout(&self.target, ANSI_DISPLAY | SCROLLBACK, IO_TIMEOUT)
                .await?;
        client
            .send(Message::ScrollbackQuery {
                target: PaneTarget::Session(name),
                offset,
                limit: limit.clamp(1, MAX_SCROLLBACK_SLICE),
            })
            .await?;
        match client.receive().await? {
            Message::ScrollbackSlice {
                total_lines,
                offset,
                rows,
            } => Ok((total_lines, offset, rows)),
            _ => Err(invalid("unexpected scrollback slice response")),
        }
    }

    pub async fn search(
        &self,
        name: Name,
        query: String,
        case_sensitive: bool,
        regex: bool,
        max_matches: u16,
    ) -> io::Result<ServerSearchResults> {
        self.prepare().await?;
        let mut client =
            Client::connect_with_timeout(&self.target, ANSI_DISPLAY | SCROLLBACK, IO_TIMEOUT)
                .await?;
        let mut flags = 0u8;
        if case_sensitive {
            flags |= SEARCH_CASE_SENSITIVE;
        }
        if regex {
            flags |= SEARCH_REGEX;
        }
        client
            .send(Message::SearchQuery {
                target: PaneTarget::Session(name),
                query,
                flags,
                max_matches,
            })
            .await?;
        match client.receive().await? {
            Message::SearchResults {
                total_scrollback,
                screen_rows,
                truncated,
                hits,
            } => Ok(ServerSearchResults {
                total_scrollback,
                screen_rows,
                truncated,
                hits,
            }),
            _ => Err(invalid("unexpected search results response")),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct StyledCell {
    contents: String,
    fg: Color,
    bg: Color,
    bold: bool,
    dim: bool,
    italic: bool,
    underline: bool,
    inverse: bool,
    wide: bool,
    wide_continuation: bool,
}

#[derive(Clone, Debug, Default)]
struct RenderedRow {
    cells: Vec<StyledCell>,
}

impl RenderedRow {
    fn from_basic_ansi(ansi: &str, cols: u16, parser: &mut vt100::Parser) -> Self {
        let cols_nz = std::num::NonZeroU16::new(cols.max(1)).unwrap_or(Size::DEFAULT.cols());
        if parser.screen().size().1 != cols_nz {
            *parser = vt100::Parser::new(std::num::NonZeroU16::new(1).unwrap(), cols_nz, 0);
        }
        parser.process(b"\x1b[0m\x1b[2J\x1b[H");
        parser.process(ansi.as_bytes());
        let screen = parser.screen();
        let mut cells = Vec::with_capacity(usize::from(cols));
        for col in 0..cols {
            if let Some(cell) = screen.cell(0, col) {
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
        Self { cells }
    }

    fn plain_text_range(&self, start_col: u16, end_col_excl: u16) -> String {
        let mut out = String::new();
        let end = usize::from(end_col_excl).min(self.cells.len());
        let start = usize::from(start_col).min(end);
        for cell in &self.cells[start..end] {
            if cell.wide_continuation {
                continue;
            }
            if cell.contents.is_empty() {
                out.push(' ');
            } else {
                out.push_str(&cell.contents);
            }
        }
        out.trim_end().to_owned()
    }
}

#[derive(Clone, Debug, Default)]
struct ScrollbackCache {
    total_lines: u32,
    /// Global line index of `rows[0]`.
    start_line: u32,
    rows: Vec<Arc<RenderedRow>>,
    cols: u16,
    supported: bool,
}

impl ScrollbackCache {
    fn get_global(&self, global_line: u32) -> Option<&RenderedRow> {
        let idx = global_line.checked_sub(self.start_line)? as usize;
        self.rows.get(idx).map(Arc::as_ref)
    }

    fn covers(&self, start_line: u32, end_line: u32, cols: u16) -> bool {
        if self.cols != cols {
            return false;
        }
        let cached_end = self.start_line.saturating_add(self.rows.len() as u32);
        start_line >= self.start_line && end_line <= cached_end
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ScrollRequest {
    offset: u32,
    limit: u16,
    cols: u16,
    serial: u64,
}

pub struct Terminal {
    display: watch::Receiver<Display>,
    size: watch::Sender<Size>,
    input: mpsc::Sender<(u64, Vec<u8>)>,
    generation: u64,
    worker: JoinHandle<()>,
    scroll_worker: JoinHandle<()>,
    scroll_req: watch::Sender<Option<ScrollRequest>>,
    scroll_cache: watch::Receiver<Arc<ScrollbackCache>>,
    scroll_offset: u32,
    scroll_serial: u64,
    focus_pending: bool,
    selection: Option<((u16, u16), (u16, u16))>,
    paste: Option<Paste>,
    clipboard: Option<ClipboardRequest>,
    input_notice: Option<&'static str>,
    last_mouse: Option<(u16, u16)>,
}

struct Projection {
    parser: vt100::Parser,
    sequence: Option<u64>,
}

struct ClipboardRequest {
    started: Instant,
    after: Vec<u8>,
}

struct Paste {
    text: String,
    after: Vec<u8>,
}

impl Projection {
    fn new() -> Self {
        Self {
            parser: vt100::Parser::new(Size::DEFAULT.rows(), Size::DEFAULT.cols(), 0),
            sequence: None,
        }
    }

    fn apply(&mut self, message: Message) -> io::Result<()> {
        let expected = match self.sequence {
            None => 0,
            Some(sequence) => sequence
                .checked_add(1)
                .ok_or_else(|| invalid("display sequence exhausted"))?,
        };
        let (seq, ansi) = match message {
            Message::Snapshot { seq, size, ansi } if seq == expected => {
                self.parser = vt100::Parser::new(size.rows(), size.cols(), 0);
                (seq, ansi)
            }
            Message::Update { seq, ansi } if seq == expected && self.sequence.is_some() => {
                (seq, ansi)
            }
            _ => return Err(invalid("display sequence changed; reconnect to refresh")),
        };
        self.parser.process(ansi.as_bytes());
        self.sequence = Some(seq);
        Ok(())
    }
}

impl Terminal {
    pub fn spawn(
        runtime: &Handle,
        ctx: &egui::Context,
        viewport: egui::ViewportId,
        session: &Session,
        connection: Connection,
        create: bool,
    ) -> Self {
        let (display_tx, display) = watch::channel(Display {
            status: Status::Connecting,
            generation: 0,
            screen: None,
            title: String::new(),
            hyperlinks: Vec::new(),
        });
        let (size, sizes) = watch::channel(Size::DEFAULT);
        let (input, inbox) = mpsc::channel(INPUT_QUEUE);
        let (scroll_req, scroll_rx) = watch::channel(None);
        let (scroll_tx, scroll_cache) = watch::channel(Arc::new(ScrollbackCache {
            supported: true,
            ..ScrollbackCache::default()
        }));

        let session_attach = session.clone();
        let conn_attach = connection.clone();
        let ctx_attach = ctx.clone();
        let worker = runtime.spawn(async move {
            let updates = Updates {
                display: &display_tx,
                ctx: &ctx_attach,
                viewport,
            };
            let result = drive(conn_attach, &session_attach, create, sizes, inbox, &updates).await;
            display_tx.send_modify(|display| {
                display.status = match result {
                    Ok(status) => Status::Exited(status),
                    Err(error) => Status::Failed(error.to_string()),
                };
            });
            ctx_attach.request_repaint_of(viewport);
        });

        let session_scroll = session.clone();
        let ctx_scroll = ctx.clone();
        let scroll_worker = runtime.spawn(async move {
            drive_scrollback(
                connection,
                session_scroll,
                scroll_rx,
                scroll_tx,
                ctx_scroll,
                viewport,
            )
            .await;
        });

        Self {
            display,
            size,
            input,
            generation: 0,
            worker,
            scroll_worker,
            scroll_req,
            scroll_cache,
            scroll_offset: 0,
            scroll_serial: 0,
            focus_pending: true,
            selection: None,
            paste: None,
            clipboard: None,
            input_notice: None,
            last_mouse: None,
        }
    }

    pub fn status(&self) -> Status {
        self.display.borrow().status.clone()
    }

    pub fn title(&self) -> Option<String> {
        let title = &self.display.borrow().title;
        (!title.is_empty()).then(|| title.clone())
    }

    pub fn send_raw(&mut self, bytes: Vec<u8>) {
        self.scroll_offset = 0;
        self.send(bytes);
    }

    pub fn trigger_copy(&self, ui: &Ui) {
        if let Some(screen) = &self.display.borrow().screen {
            let cache = self.scroll_cache.borrow().clone();
            self.copy(ui, screen, &cache);
        }
    }

    pub fn trigger_paste(&mut self, ui: &Ui) {
        if self.clipboard.is_none() {
            self.clipboard = Some(ClipboardRequest {
                started: Instant::now(),
                after: Vec::new(),
            });
            ui.ctx()
                .send_viewport_cmd(egui::ViewportCommand::RequestPaste);
        }
    }

    pub fn scroll_to_line(&mut self, global_line: u32, total_scrollback: u32) {
        let guard = self.display.borrow();
        let rows = guard
            .screen
            .as_ref()
            .map_or(24u32, |s| u32::from(s.size().0.get()));
        let cols = guard.screen.as_ref().map_or(80u16, |s| s.size().1.get());
        drop(guard);

        if global_line >= total_scrollback {
            self.scroll_offset = 0;
            return;
        }
        let dist_above_live = total_scrollback.saturating_sub(global_line);
        let desired = dist_above_live
            .saturating_add(rows / 2)
            .min(total_scrollback);
        self.scroll_offset = desired;
        self.request_scrollback_window(desired, rows as u16, cols);
    }

    pub fn search_matches(&self, query: &str) -> Vec<SearchMatch> {
        if query.is_empty() {
            return Vec::new();
        }
        let guard = self.display.borrow();
        let Some(screen) = &guard.screen else {
            return Vec::new();
        };
        let total_scrollback = self.scroll_cache.borrow().total_lines;
        let (rows, cols) = screen.size();
        let needle: Vec<char> = query.to_lowercase().chars().collect();
        if needle.is_empty() {
            return Vec::new();
        }
        let mut matches = Vec::new();
        const MAX_MATCHES: usize = 512;
        for row in 0..rows.get() {
            let mut row_chars: Vec<(u16, char)> = Vec::new();
            for col in 0..cols.get() {
                if let Some(cell) = screen.cell(row, col)
                    && !cell.is_wide_continuation()
                {
                    let ch = cell.contents().chars().next().unwrap_or(' ');
                    for lower in ch.to_lowercase() {
                        row_chars.push((col, lower));
                    }
                }
            }
            if row_chars.len() < needle.len() {
                continue;
            }
            let mut idx = 0usize;
            while idx + needle.len() <= row_chars.len() {
                if row_chars[idx..idx + needle.len()]
                    .iter()
                    .zip(&needle)
                    .all(|((_, a), b)| a == b)
                {
                    let start_col = row_chars[idx].0;
                    let end_col = row_chars[idx + needle.len() - 1].0;
                    matches.push(SearchMatch {
                        line: total_scrollback.saturating_add(u32::from(row)),
                        col: start_col,
                        len: end_col.saturating_sub(start_col) + 1,
                    });
                    if matches.len() >= MAX_MATCHES {
                        return matches;
                    }
                    idx += needle.len();
                } else {
                    idx += 1;
                }
            }
        }
        matches
    }

    pub fn mouse_tracking_active(&self) -> bool {
        self.display
            .borrow()
            .screen
            .as_ref()
            .is_some_and(|s| s.mouse_protocol_mode() != MouseProtocolMode::None)
    }

    fn request_scrollback_window(&mut self, offset: u32, rows: u16, cols: u16) {
        let rows_u32 = u32::from(rows).max(1);
        let limit = (rows.saturating_mul(4)).clamp(128, MAX_SCROLLBACK_SLICE);
        let query_offset = offset.saturating_sub(rows_u32.saturating_mul(2));
        self.scroll_serial = self.scroll_serial.wrapping_add(1);
        let _ = self.scroll_req.send(Some(ScrollRequest {
            offset: query_offset,
            limit,
            cols,
            serial: self.scroll_serial,
        }));
    }

    fn ensure_scrollback_cached(&mut self, rows: u16, cols: u16, cache: &ScrollbackCache) {
        if self.scroll_offset == 0 || !cache.supported {
            return;
        }
        if cache.total_lines > 0 && self.scroll_offset > cache.total_lines {
            self.scroll_offset = cache.total_lines;
        }
        let visible_sb = self.scroll_offset.min(u32::from(rows));
        let start_line = cache.total_lines.saturating_sub(self.scroll_offset);
        let end_line = start_line.saturating_add(visible_sb);
        if cache.total_lines == 0 || !cache.covers(start_line, end_line, cols) {
            let pending = *self.scroll_req.borrow();
            let already_requested = pending.is_some_and(|req| {
                req.cols == cols
                    && req.offset <= self.scroll_offset
                    && self.scroll_offset <= req.offset.saturating_add(u32::from(req.limit))
            });
            if !already_requested {
                self.request_scrollback_window(self.scroll_offset, rows, cols);
            }
        }
    }

    pub fn show(&mut self, ui: &mut Ui, region: Rect, style: &Presentation<'_>) -> Response {
        let response = ui.allocate_rect(region, Sense::click_and_drag());
        let display = self.display.borrow().clone();
        if self.generation != display.generation {
            self.generation = display.generation;
            self.clipboard = None;
            self.paste = None;
            self.selection = None;
        }
        let theme = style.theme;
        let chrome = style.chrome;
        let painter = ui.painter().with_clip_rect(region);
        painter.rect_filled(
            region,
            0,
            with_opacity(rgb(theme.background), style.opacity),
        );
        let Some(screen) = &display.screen else {
            let label = match &display.status {
                Status::Connecting => "Connecting to Teatime…",
                Status::Reconnecting => "Reconnecting to Teatime…",
                Status::Exited(_) => "Shell exited",
                Status::Failed(_) => "Terminal unavailable",
                Status::Attached => "Loading terminal…",
            };
            painter.text(
                region.center(),
                egui::Align2::CENTER_CENTER,
                label,
                FontId::proportional(13.5),
                rgb(theme.foreground).gamma_multiply(0.7),
            );
            return response;
        };

        let font = FontId::monospace(style.config.terminal.font_size);
        let width = painter
            .layout_no_wrap("M".into(), font.clone(), Color32::WHITE)
            .size()
            .x
            .max(1.0);
        let height =
            (style.config.terminal.font_size * style.config.terminal.line_height).max(font.size);
        let cell = vec2(width, height);
        let pad = f32::from(style.config.appearance.padding);
        let grid = region.shrink(pad);
        let desired = Size::new(
            (grid.height() / height)
                .floor()
                .clamp(1.0, f32::from(MAX_ROWS)) as u16,
            (grid.width() / width)
                .floor()
                .clamp(1.0, f32::from(MAX_COLS)) as u16,
        )
        .unwrap_or(Size::DEFAULT);
        self.size.send_if_modified(|previous| {
            if *previous == desired {
                false
            } else {
                *previous = desired;
                true
            }
        });
        let (rows, cols) = screen.size();
        let cache = self.scroll_cache.borrow().clone();

        if screen.alternate_screen() {
            self.scroll_offset = 0;
        } else if self.scroll_offset > 0 && cache.total_lines > 0 {
            self.scroll_offset = self.scroll_offset.min(cache.total_lines);
        }

        if response.clicked()
            || response.drag_started()
            || (style.active
                && (self.focus_pending || ui.memory(|memory| memory.focused().is_none())))
        {
            response.request_focus();
            self.focus_pending = false;
        }

        let hover_link = if self.scroll_offset == 0 && response.hovered() {
            ui.input(|i| i.pointer.hover_pos()).and_then(|pos| {
                if !grid.contains(pos) {
                    return None;
                }
                let r = ((pos.y - grid.top()) / cell.y)
                    .floor()
                    .clamp(0.0, f32::from(rows.get() - 1)) as u16;
                let c = ((pos.x - grid.left()) / cell.x)
                    .floor()
                    .clamp(0.0, f32::from(cols.get() - 1)) as u16;
                display
                    .hyperlinks
                    .iter()
                    .find(|link| link.row == r && c >= link.start_col && c < link.end_col)
                    .cloned()
            })
        } else {
            None
        };

        if response.hovered() {
            let ctrl = ui.input(|i| i.modifiers.ctrl || i.modifiers.mac_cmd);
            if hover_link.is_some() && ctrl {
                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            } else {
                ui.ctx().set_cursor_icon(egui::CursorIcon::Text);
            }
        }

        if let Some(link) = &hover_link {
            let ctrl_click =
                response.clicked() && ui.input(|i| i.modifiers.ctrl || i.modifiers.mac_cmd);
            if ctrl_click {
                open_hyperlink(&link.uri);
            }
            egui::Tooltip::always_open(
                ui.ctx().clone(),
                ui.layer_id(),
                response.id.with("osc8-link"),
                egui::PopupAnchor::Pointer,
            )
            .show(|ui| {
                ui.label(format!("Ctrl+Click to open: {}", link.uri));
            });
        }

        if matches!(display.status, Status::Attached) {
            self.interact(ui, &response, screen, &cache, grid, cell, style);
        }
        self.ensure_scrollback_cached(rows.get(), cols.get(), &cache);

        let total_sb = style.search_total_scrollback.unwrap_or(cache.total_lines);
        let selection = self.range();
        let scroll_offset = self.scroll_offset;

        for vrow in 0..rows.get() {
            let row_rect = Rect::from_min_size(
                grid.min + vec2(0.0, f32::from(vrow) * cell.y),
                vec2(f32::from(cols.get()) * cell.x, cell.y),
            );
            if !row_rect.intersects(region) {
                continue;
            }
            let global_line = total_sb
                .saturating_sub(scroll_offset)
                .saturating_add(u32::from(vrow));
            let row_source = if u32::from(vrow) < scroll_offset {
                let sb_line = cache
                    .total_lines
                    .saturating_sub(scroll_offset)
                    .saturating_add(u32::from(vrow));
                RowSource::Scrollback(cache.get_global(sb_line))
            } else {
                let live_row = (u32::from(vrow) - scroll_offset) as u16;
                RowSource::Live(screen, live_row)
            };

            let row_links: &[HyperlinkSpan] = if scroll_offset == 0 {
                &display.hyperlinks
            } else {
                &[]
            };
            let row_ctx = RowRenderContext {
                vrow,
                global_line,
                theme,
                selection,
                search: style.search,
                row_links,
                hover_link: hover_link.as_ref(),
            };
            render_row_batched(
                &painter,
                grid.min,
                cell,
                cols.get(),
                &row_source,
                &row_ctx,
                &font,
                height,
            );
        }

        if matches!(display.status, Status::Attached) && !screen.hide_cursor() {
            let (cur_row, cur_col) = screen.cursor_position();
            let shifted_row = u32::from(cur_row).saturating_add(scroll_offset);
            if shifted_row < u32::from(rows.get()) {
                let draw_row = shifted_row as u16;
                let focused = response.has_focus() && ui.input(|input| input.focused);
                let visible = !focused
                    || !style.config.terminal.cursor_blink
                    || ui.input(|input| ((input.time * 2.0) as u64).is_multiple_of(2));
                if focused && style.config.terminal.cursor_blink {
                    ui.ctx().request_repaint_after(Duration::from_millis(240));
                }
                if visible {
                    let rect = cell_rect(grid.min, cell, draw_row, cur_col, false);
                    let color = rgb(theme.cursor);
                    match (style.config.terminal.cursor, focused) {
                        (_, false) => {
                            painter.rect_stroke(
                                rect,
                                0,
                                Stroke::new(1.0_f32, color),
                                egui::StrokeKind::Inside,
                            );
                        }
                        (config::Cursor::Beam, true) => {
                            painter.vline(rect.left(), rect.y_range(), Stroke::new(2.0_f32, color));
                        }
                        (config::Cursor::Underline, true) => {
                            painter.hline(
                                rect.x_range(),
                                rect.bottom() - 1.0,
                                Stroke::new(2.0_f32, color),
                            );
                        }
                        (config::Cursor::Block, true) => {
                            painter.rect_filled(rect, 0, color);
                            if let Some(content) = screen
                                .cell(cur_row, cur_col)
                                .filter(|content| content.has_contents())
                            {
                                painter.text(
                                    rect.left_center(),
                                    egui::Align2::LEFT_CENTER,
                                    content.contents(),
                                    font,
                                    rgb(theme.background),
                                );
                            }
                        }
                    }
                }
            }
        }

        if matches!(display.status, Status::Reconnecting) {
            let badge = painter.layout_no_wrap(
                "Reconnecting…".into(),
                FontId::proportional(12.0),
                chrome.text,
            );
            let pill_size = badge.size() + vec2(26.0, 10.0);
            let pill_rect = Rect::from_min_size(
                region.left_bottom() + vec2(10.0, -pill_size.y - 10.0),
                pill_size,
            );
            painter.rect_filled(pill_rect, RADIUS_MD, chrome.surface_raised);
            painter.rect_stroke(
                pill_rect,
                RADIUS_MD,
                Stroke::new(1.0, chrome.edge_strong),
                egui::StrokeKind::Inside,
            );
            painter.circle_filled(
                pos2(pill_rect.left() + 10.0, pill_rect.center().y),
                3.5,
                chrome.status_warn,
            );
            painter.galley(
                pos2(
                    pill_rect.left() + 19.0,
                    pill_rect.center().y - badge.size().y * 0.5,
                ),
                badge,
                chrome.text,
            );
        }

        if scroll_offset > 0 {
            let pill_text = if cache.total_lines > 0 {
                format!("↑ {scroll_offset}/{}  ·  Live", cache.total_lines)
            } else {
                format!("↑ {scroll_offset}  ·  Live")
            };
            let top_offset = if style.find_open { 56.0 } else { 10.0 };
            let pill_pos = region.right_top() + vec2(-10.0, top_offset);
            let galley = painter.layout_no_wrap(pill_text, FontId::proportional(11.5), chrome.text);
            let pill_size = galley.size() + vec2(18.0, 8.0);
            let pill_rect =
                Rect::from_min_size(pos2(pill_pos.x - pill_size.x, pill_pos.y), pill_size);
            painter.rect_filled(pill_rect, RADIUS_MD, chrome.surface_raised);
            painter.rect_stroke(
                pill_rect,
                RADIUS_MD,
                Stroke::new(1.0, chrome.accent),
                egui::StrokeKind::Inside,
            );
            painter.galley(
                pos2(
                    pill_rect.left() + 9.0,
                    pill_rect.center().y - galley.size().y * 0.5,
                ),
                galley,
                chrome.text,
            );
            if ui
                .interact(pill_rect, response.id.with("jump-live"), Sense::click())
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .clicked()
            {
                self.scroll_offset = 0;
            }
        }

        if let Some(number) = style.pane_number {
            let badge = Rect::from_center_size(region.center(), vec2(48.0, 48.0));
            painter.rect_filled(badge, 10, chrome.surface_raised);
            painter.rect_stroke(
                badge,
                10,
                Stroke::new(2.0, chrome.accent),
                egui::StrokeKind::Inside,
            );
            painter.text(
                badge.center(),
                egui::Align2::CENTER_CENTER,
                number.to_string(),
                FontId::monospace(22.0),
                chrome.text,
            );
        }
        if let Some(message) = self.input_notice {
            let galley =
                painter.layout_no_wrap(message.into(), FontId::proportional(11.5), chrome.text);
            let pill_size = galley.size() + vec2(16.0, 8.0);
            let pill_rect = Rect::from_min_size(
                region.right_bottom() - vec2(pill_size.x + 10.0, pill_size.y + 10.0),
                pill_size,
            );
            painter.rect_filled(pill_rect, RADIUS_MD, chrome.surface_raised);
            painter.rect_stroke(
                pill_rect,
                RADIUS_MD,
                Stroke::new(1.0, chrome.status_warn),
                egui::StrokeKind::Inside,
            );
            painter.galley(
                pos2(
                    pill_rect.left() + 8.0,
                    pill_rect.center().y - galley.size().y * 0.5,
                ),
                galley,
                chrome.text,
            );
        }
        if let Some(paste_preview) = self
            .paste
            .as_ref()
            .filter(|_| style.active)
            .map(|p| p.text.clone())
        {
            let line_count = paste_preview.lines().count().max(1);
            let subtitle = format!(
                "{line_count} lines ready to paste. The shell may execute pasted commands immediately."
            );
            let snippet: String = paste_preview.lines().take(4).collect::<Vec<_>>().join("\n");
            let mut confirm = ui.ctx().input(|i| i.key_pressed(Key::Enter));
            let mut cancel = false;
            let outcome = theme::modal_shell(
                ui.ctx(),
                "multiline-paste",
                chrome,
                "Paste multiple lines?",
                Some(&subtitle),
                420.0,
                |ui| {
                    chrome.input_frame().show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.label(
                            egui::RichText::new(&snippet)
                                .monospace()
                                .size(12.0)
                                .color(chrome.text_muted),
                        );
                        if line_count > 4 {
                            ui.label(
                                egui::RichText::new(format!("… and {} more lines", line_count - 4))
                                    .size(11.5)
                                    .color(chrome.text_faint),
                            );
                        }
                    });
                    ui.add_space(16.0);
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui
                            .add(theme::primary_button(chrome, "Paste").min_size(vec2(82.0, 30.0)))
                            .clicked()
                        {
                            confirm = true;
                        }
                        if ui
                            .add(
                                theme::secondary_button(chrome, "Cancel")
                                    .min_size(vec2(82.0, 30.0)),
                            )
                            .clicked()
                        {
                            cancel = true;
                        }
                    });
                },
            );
            if outcome.dismissed || cancel {
                self.paste = None;
                response.request_focus();
            } else if confirm && let Some(paste) = self.paste.take() {
                self.finish_paste(screen, paste);
                response.request_focus();
            }
        }
        response
    }

    #[allow(clippy::too_many_arguments)]
    fn interact(
        &mut self,
        ui: &mut Ui,
        response: &Response,
        screen: &Screen,
        cache: &ScrollbackCache,
        grid: Rect,
        cell: Vec2,
        style: &Presentation<'_>,
    ) {
        let config = style.config;
        let (rows, cols) = screen.size();
        let position = |pointer: Pos2| {
            (
                ((pointer.y - grid.top()) / cell.y)
                    .floor()
                    .clamp(0.0, f32::from(rows.get() - 1)) as u16,
                ((pointer.x - grid.left()) / cell.x)
                    .floor()
                    .clamp(0.0, f32::from(cols.get() - 1)) as u16,
            )
        };
        let events = ui.input(|input| input.events.clone());
        let tracking = config.terminal.mouse_reporting
            && screen.mouse_protocol_mode() != MouseProtocolMode::None;
        let shift = ui.input(|input| input.modifiers.shift);
        if (!tracking || shift)
            && let Some(pointer) = response.interact_pointer_pos()
        {
            let point = position(pointer);
            if response.drag_started() {
                let origin = ui
                    .input(|input| input.pointer.press_origin())
                    .map_or(point, position);
                self.selection = Some((origin, point));
            } else if response.dragged() {
                self.selection = self.selection.map(|(first, _)| (first, point));
            } else if response.clicked() {
                self.selection = None;
            }
        }
        if response.drag_stopped() && config.terminal.copy_on_select && (!tracking || shift) {
            self.copy(ui, screen, cache);
        }
        let focused = response.has_focus() && self.paste.is_none() && style.accept_input;
        let mut alt_text = false;
        let max_scroll = if cache.total_lines > 0 {
            cache.total_lines
        } else {
            config.terminal.scrollback_lines
        };

        for event in events {
            match event {
                Event::PointerButton {
                    pos,
                    button,
                    pressed,
                    modifiers,
                } if tracking
                    && !modifiers.shift
                    && self.scroll_offset == 0
                    && grid.contains(pos) =>
                {
                    let code = match button {
                        PointerButton::Primary => 0,
                        PointerButton::Middle => 1,
                        PointerButton::Secondary => 2,
                        _ => continue,
                    };
                    if pressed || screen.mouse_protocol_mode() != MouseProtocolMode::Press {
                        self.send(mouse_bytes(screen, code, position(pos), pressed, modifiers));
                    }
                }
                Event::PointerMoved(pos)
                    if tracking && !shift && self.scroll_offset == 0 && grid.contains(pos) =>
                {
                    let (held, modifiers) =
                        ui.input(|input| (input.pointer.any_down(), input.modifiers));
                    let mode = screen.mouse_protocol_mode();
                    let point = position(pos);
                    if self.last_mouse != Some(point)
                        && (mode == MouseProtocolMode::AnyMotion
                            || (held && mode == MouseProtocolMode::ButtonMotion))
                    {
                        self.send(mouse_bytes(
                            screen,
                            if held { 32 } else { 35 },
                            point,
                            true,
                            modifiers,
                        ));
                    }
                    self.last_mouse = Some(point);
                }
                Event::MouseWheel {
                    delta, modifiers, ..
                } if response.hovered() && delta.y != 0.0 => {
                    if tracking && !modifiers.shift && self.scroll_offset == 0 {
                        if let Some(pos) = ui.input(|input| input.pointer.hover_pos()) {
                            self.send(mouse_bytes(
                                screen,
                                if delta.y > 0.0 { 64 } else { 65 },
                                position(pos),
                                true,
                                modifiers,
                            ));
                        }
                    } else if !screen.alternate_screen() && cache.supported {
                        let lines = ((delta.y.abs() / 24.0).ceil() as u32)
                            .saturating_mul(SCROLL_WHEEL_LINES)
                            .max(1);
                        if delta.y > 0.0 {
                            self.scroll_offset =
                                self.scroll_offset.saturating_add(lines).min(max_scroll);
                        } else {
                            self.scroll_offset = self.scroll_offset.saturating_sub(lines);
                        }
                    }
                }
                Event::Text(text) if focused => {
                    self.scroll_offset = 0;
                    let mut bytes = if alt_text { vec![0x1b] } else { Vec::new() };
                    bytes.extend(text.into_bytes());
                    self.send(bytes);
                    alt_text = false;
                }
                Event::Ime(egui::ImeEvent::Commit(text)) if focused => {
                    self.scroll_offset = 0;
                    self.send(text.into_bytes());
                }
                Event::Paste(text) if focused => {
                    self.scroll_offset = 0;
                    let after = self
                        .clipboard
                        .take()
                        .map_or_else(Vec::new, |request| request.after);
                    if text.len() > MAX_PASTE {
                        self.input_notice = Some("Paste exceeds the 64 KiB limit");
                    } else if config.terminal.confirm_multiline_paste && text.contains(['\n', '\r'])
                    {
                        self.paste = Some(Paste { text, after });
                    } else {
                        self.finish_paste(screen, Paste { text, after });
                    }
                }
                Event::Copy if focused => self.copy(ui, screen, cache),
                Event::Key {
                    key,
                    pressed: true,
                    modifiers,
                    ..
                } if focused => {
                    if modifiers.shift
                        && !modifiers.ctrl
                        && !modifiers.alt
                        && !screen.alternate_screen()
                        && cache.supported
                        && matches!(key, Key::PageUp | Key::PageDown | Key::Home | Key::End)
                    {
                        let page = u32::from(rows.get().saturating_sub(1)).max(1);
                        match key {
                            Key::PageUp => {
                                self.scroll_offset =
                                    self.scroll_offset.saturating_add(page).min(max_scroll);
                            }
                            Key::PageDown => {
                                self.scroll_offset = self.scroll_offset.saturating_sub(page);
                            }
                            Key::Home => {
                                self.scroll_offset = max_scroll;
                            }
                            Key::End => {
                                self.scroll_offset = 0;
                            }
                            _ => {}
                        }
                        continue;
                    }
                    if key == Key::Copy {
                        self.copy(ui, screen, cache);
                    } else if key == Key::Paste {
                        self.trigger_paste(ui);
                    } else if let Some(bytes) = key_bytes(screen, key, modifiers) {
                        self.scroll_offset = 0;
                        self.send(bytes);
                    } else {
                        alt_text = modifiers.alt && !modifiers.ctrl && !modifiers.command;
                    }
                }
                _ => {}
            }
        }
        if let Some(request) = &self.clipboard {
            if request.started.elapsed() < Duration::from_millis(750) {
                ui.ctx().request_repaint_after(Duration::from_millis(24));
            } else if let Some(request) = self.clipboard.take() {
                self.send(request.after);
            }
        }
    }

    fn finish_paste(&mut self, screen: &Screen, paste: Paste) {
        let mut bytes = paste_bytes(screen, &paste.text);
        bytes.extend(paste.after);
        self.send(bytes);
    }

    fn send(&mut self, bytes: Vec<u8>) {
        let current = self.display.borrow();
        if bytes.is_empty()
            || current.generation != self.generation
            || !matches!(current.status, Status::Attached)
        {
            return;
        }
        drop(current);
        if let Some(request) = &mut self.clipboard {
            if request.after.len() + bytes.len() <= MAX_PASTE {
                request.after.extend(bytes);
            } else {
                self.input_notice = Some("Terminal input queue is busy");
            }
            return;
        }
        self.input_notice = if self.input.try_send((self.generation, bytes)).is_err() {
            Some("Terminal input queue is busy")
        } else {
            None
        };
    }

    fn range(&self) -> Option<((u16, u16), (u16, u16))> {
        self.selection
            .map(|(anchor, end)| (anchor.min(end), anchor.max(end)))
    }

    fn copy(&self, ui: &Ui, screen: &Screen, cache: &ScrollbackCache) {
        let Some(((r1, c1), (r2, c2))) = self.range() else {
            return;
        };
        if self.scroll_offset == 0 {
            ui.ctx()
                .copy_text(screen.contents_between(r1, c1, r2, c2 + 1));
            return;
        }
        let cols = screen.size().1.get();
        let mut lines = Vec::new();
        for vrow in r1..=r2 {
            let start_col = if vrow == r1 { c1 } else { 0 };
            let end_col_excl = if vrow == r2 { c2 + 1 } else { cols };
            if u32::from(vrow) < self.scroll_offset {
                let sb_line = cache
                    .total_lines
                    .saturating_sub(self.scroll_offset)
                    .saturating_add(u32::from(vrow));
                let text = cache
                    .get_global(sb_line)
                    .map(|row| row.plain_text_range(start_col, end_col_excl))
                    .unwrap_or_default();
                lines.push(text);
            } else {
                let live_row = (u32::from(vrow) - self.scroll_offset) as u16;
                lines.push(screen.contents_between(live_row, start_col, live_row, end_col_excl));
            }
        }
        ui.ctx().copy_text(lines.join("\n"));
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        self.worker.abort();
        self.scroll_worker.abort();
    }
}

pub struct Presentation<'a> {
    pub config: &'a Config,
    pub theme: &'a Theme,
    pub chrome: Chrome,
    pub opacity: f32,
    pub active: bool,
    pub accept_input: bool,
    pub find_open: bool,
    pub pane_number: Option<usize>,
    pub search: Option<(&'a [SearchMatch], usize)>,
    pub search_total_scrollback: Option<u32>,
}

enum RowSource<'a> {
    Live(&'a Screen, u16),
    Scrollback(Option<&'a RenderedRow>),
}

#[derive(Clone, Copy)]
struct ResolvedCell<'a> {
    contents: &'a str,
    fg: Color32,
    bg: Option<Color32>,
    bold: bool,
    italic: bool,
    underline: bool,
    wide: bool,
    wide_continuation: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct BgRun {
    start_col: u16,
    end_col: u16,
    color: Color32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct TextRun {
    start_col: u16,
    text: String,
    fg: Color32,
    bold: bool,
    italic: bool,
    underline: bool,
}

struct RowRenderContext<'a> {
    vrow: u16,
    global_line: u32,
    theme: &'a Theme,
    selection: Option<((u16, u16), (u16, u16))>,
    search: Option<(&'a [SearchMatch], usize)>,
    row_links: &'a [HyperlinkSpan],
    hover_link: Option<&'a HyperlinkSpan>,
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
        selection,
        search,
        row_links,
        hover_link,
    } = *ctx;
    let (contents, fg_raw, bg_raw, bold, dim, italic, mut underline, inverse, wide, wide_cont) =
        match source {
            RowSource::Live(screen, row) => {
                let c = screen.cell(*row, col)?;
                (
                    c.contents(),
                    c.fgcolor(),
                    c.bgcolor(),
                    c.bold(),
                    c.dim(),
                    c.italic(),
                    c.underline(),
                    c.inverse(),
                    c.is_wide(),
                    c.is_wide_continuation(),
                )
            }
            RowSource::Scrollback(Some(row)) => {
                let c = row.cells.get(usize::from(col))?;
                (
                    c.contents.as_str(),
                    c.fg,
                    c.bg,
                    c.bold,
                    c.dim,
                    c.italic,
                    c.underline,
                    c.inverse,
                    c.wide,
                    c.wide_continuation,
                )
            }
            RowSource::Scrollback(None) => return None,
        };

    let selected = selection.is_some_and(|(first, last)| (first..=last).contains(&(vrow, col)));
    let search_hit = search.and_then(|(matches, active_idx)| {
        matches.iter().enumerate().find_map(|(i, hit)| {
            (hit.line == global_line && col >= hit.col && col < hit.col.saturating_add(hit.len))
                .then_some(i == active_idx)
        })
    });

    let mut fg = terminal_color(fg_raw, theme.foreground, theme);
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
    if selected {
        bg_color = rgb(theme.selection);
    }
    if dim {
        fg = fg.gamma_multiply(0.65);
    }
    if hover_link
        .is_some_and(|link| link.row == vrow && col >= link.start_col && col < link.end_col)
        || row_links
            .iter()
            .any(|link| link.row == vrow && col >= link.start_col && col < link.end_col)
    {
        underline = true;
    }

    let bg = (selected || search_hit.is_some() || inverse || bg_raw != Color::Default)
        .then_some(bg_color);

    Some(ResolvedCell {
        contents,
        fg,
        bg,
        bold,
        italic,
        underline,
        wide,
        wide_continuation: wide_cont,
    })
}

fn build_row_runs<'a>(cells: &[Option<ResolvedCell<'a>>]) -> (Vec<BgRun>, Vec<TextRun>) {
    let mut bg_runs: Vec<BgRun> = Vec::new();
    let mut text_runs: Vec<TextRun> = Vec::new();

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

        if cell.contents.is_empty() {
            continue;
        }

        let is_simple_ascii = !cell.wide
            && cell.contents.len() == 1
            && cell.contents.as_bytes()[0].is_ascii_graphic()
            || (!cell.wide && cell.contents == " ");
        if is_simple_ascii {
            if let Some(last) = text_runs.last_mut()
                && last.fg == cell.fg
                && last.bold == cell.bold
                && last.italic == cell.italic
                && last.underline == cell.underline
                && last.text.is_ascii()
                && last.start_col.saturating_add(last.text.len() as u16) == col
            {
                last.text.push_str(cell.contents);
                continue;
            }
            text_runs.push(TextRun {
                start_col: col,
                text: cell.contents.to_owned(),
                fg: cell.fg,
                bold: cell.bold,
                italic: cell.italic,
                underline: cell.underline,
            });
        } else {
            // Position wide / non-ASCII / combining characters individually so
            // font fallback or grapheme widths never shift subsequent columns.
            text_runs.push(TextRun {
                start_col: col,
                text: cell.contents.to_owned(),
                fg: cell.fg,
                bold: cell.bold,
                italic: cell.italic,
                underline: cell.underline,
            });
        }
    }
    (bg_runs, text_runs)
}

#[allow(clippy::too_many_arguments)]
fn render_row_batched(
    painter: &egui::Painter,
    origin: Pos2,
    cell: Vec2,
    cols: u16,
    source: &RowSource<'_>,
    ctx: &RowRenderContext<'_>,
    font: &FontId,
    height: f32,
) {
    let mut resolved = Vec::with_capacity(usize::from(cols));
    for col in 0..cols {
        resolved.push(resolve_cell(source, col, ctx));
    }
    let (bg_runs, text_runs) = build_row_runs(&resolved);
    let y = origin.y + f32::from(ctx.vrow) * cell.y;

    for bg in bg_runs {
        let rect = Rect::from_min_size(
            pos2(origin.x + f32::from(bg.start_col) * cell.x, y),
            vec2(
                f32::from(bg.end_col.saturating_sub(bg.start_col)) * cell.x,
                cell.y,
            ),
        );
        painter.rect_filled(rect, 0, bg.color);
    }

    for run in text_runs {
        let left = origin.x + f32::from(run.start_col) * cell.x;
        let galley = if run.italic || run.underline {
            let format = egui::TextFormat {
                font_id: font.clone(),
                color: run.fg,
                italics: run.italic,
                underline: if run.underline {
                    Stroke::new(1.0_f32, run.fg)
                } else {
                    Stroke::NONE
                },
                ..Default::default()
            };
            painter.layout_job(LayoutJob::single_section(run.text, format))
        } else {
            painter.layout_no_wrap(run.text, font.clone(), run.fg)
        };
        let top = y + ((height - galley.size().y) / 2.0).max(0.0);
        painter.galley(pos2(left, top), galley.clone(), run.fg);
        if run.bold {
            painter.galley(pos2(left + 0.45, top), galley, run.fg);
        }
    }
}

fn open_hyperlink(uri: &str) {
    if !validate_hyperlink_uri(uri) || !(uri.starts_with("https://") || uri.starts_with("http://"))
    {
        return;
    }
    #[cfg(target_os = "macos")]
    let program = "open";
    #[cfg(not(target_os = "macos"))]
    let program = "xdg-open";
    let _ = std::process::Command::new(program)
        .arg("--")
        .arg(uri)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
}

async fn drive_scrollback(
    connection: Connection,
    session: Session,
    mut requests: watch::Receiver<Option<ScrollRequest>>,
    cache_tx: watch::Sender<Arc<ScrollbackCache>>,
    ctx: egui::Context,
    viewport: egui::ViewportId,
) {
    let Ok(name) = session.name.parse::<Name>() else {
        return;
    };
    let mut parser = vt100::Parser::new(
        std::num::NonZeroU16::new(1).unwrap(),
        Size::DEFAULT.cols(),
        0,
    );
    while requests.changed().await.is_ok() {
        let Some(req) = *requests.borrow_and_update() else {
            continue;
        };
        match connection
            .scrollback_slice(name.clone(), req.offset, req.limit)
            .await
        {
            Ok((total_lines, actual_offset, raw_rows)) => {
                let end_line = total_lines.saturating_sub(actual_offset);
                let start_line = end_line.saturating_sub(raw_rows.len() as u32);
                let parsed: Vec<Arc<RenderedRow>> = raw_rows
                    .iter()
                    .map(|raw| Arc::new(RenderedRow::from_basic_ansi(raw, req.cols, &mut parser)))
                    .collect();
                cache_tx.send_replace(Arc::new(ScrollbackCache {
                    total_lines,
                    start_line,
                    rows: parsed,
                    cols: req.cols,
                    supported: true,
                }));
                ctx.request_repaint_of(viewport);
            }
            Err(error) if error.kind() == io::ErrorKind::InvalidData => {
                cache_tx.send_replace(Arc::new(ScrollbackCache {
                    supported: false,
                    ..ScrollbackCache::default()
                }));
                ctx.request_repaint_of(viewport);
            }
            Err(_) => {}
        }
    }
}

async fn drive(
    connection: Connection,
    session: &Session,
    create: bool,
    mut sizes: watch::Receiver<Size>,
    mut input: mpsc::Receiver<(u64, Vec<u8>)>,
    updates: &Updates<'_>,
) -> io::Result<i32> {
    let name = session.name.parse::<Name>()?;
    connection.prepare().await?;
    if create {
        let mut client = Client::connect(&connection.target).await?;
        client.send(Message::New(name.clone())).await?;
        match client.reply().await? {
            Some(
                Message::Ok
                | Message::Error {
                    code: ErrorCode::Exists,
                    ..
                },
            ) => {}
            response => {
                require_response(response)?;
                return Err(invalid("unexpected new-session response"));
            }
        }
    }
    let attachment = AttachTarget::Session(name);
    let optional = MULTI_ATTACH | TERMINAL_META;
    let mut client =
        Client::connect_negotiated(&connection.target, ANSI_DISPLAY, optional, IO_TIMEOUT).await?;
    let size = *sizes.borrow_and_update();
    let mut initial = client.attach(&attachment, size).await?;
    loop {
        let result = drive_attached(&mut client, &mut sizes, &mut input, updates, initial).await;
        if !result.as_ref().is_err_and(Reconnect::transport_lost)
            || connection.target.local_path().is_some()
        {
            return result;
        }
        drop(client);
        updates.reconnecting();
        while input.try_recv().is_ok() {}
        (client, initial) = Reconnect::new()
            .attach(
                &connection.target,
                &attachment,
                || Ok(*sizes.borrow()),
                ANSI_DISPLAY,
                optional,
                IO_TIMEOUT,
            )
            .await?;
        while input.try_recv().is_ok() {}
    }
}

async fn drive_attached(
    client: &mut Client,
    sizes: &mut watch::Receiver<Size>,
    input: &mut mpsc::Receiver<(u64, Vec<u8>)>,
    updates: &Updates<'_>,
    initial: Snapshot,
) -> io::Result<i32> {
    let mut projection = Projection::new();
    projection.apply(Message::Snapshot {
        seq: 0,
        size: initial.size,
        ansi: initial.ansi,
    })?;
    let generation = updates.publish_initial(&projection);
    let latest = *sizes.borrow_and_update();
    if latest != initial.requested {
        client.send(Message::Resize(latest)).await?;
    }
    let mut deadline = None;
    loop {
        tokio::select! {
            changed = sizes.changed() => {
                if changed.is_err() { return Ok(0); }
                let size = *sizes.borrow_and_update();
                client.send(Message::Resize(size)).await?;
            }
            bytes = input.recv() => {
                let Some((epoch, bytes)) = bytes else { return Ok(0); };
                if epoch != generation { continue; }
                for chunk in bytes.chunks(MAX_INPUT) {
                    client.send(Message::Input(chunk.to_vec())).await?;
                }
            }
            message = async {
                if deadline.is_none() && !client.reader.start().await? { return require_response(None); }
                let end = *deadline.get_or_insert_with(|| Instant::now() + IO_TIMEOUT);
                timeout_at(end, client.reader.read()).await?.and_then(require_response)
            } => {
                deadline = None;
                match message? {
                    Message::Exit(status) => return Ok(status),
                    Message::TerminalMeta { title, hyperlinks } => {
                        updates.publish_meta(title, hyperlinks);
                    }
                    frame => {
                        projection.apply(frame)?;
                        updates.publish(&projection);
                    }
                }
            }
        }
    }
}

struct Updates<'a> {
    display: &'a watch::Sender<Display>,
    ctx: &'a egui::Context,
    viewport: egui::ViewportId,
}

impl Updates<'_> {
    fn reconnecting(&self) {
        self.display
            .send_modify(|display| display.status = Status::Reconnecting);
        self.ctx.request_repaint_of(self.viewport);
    }

    fn publish_initial(&self, projection: &Projection) -> u64 {
        self.display.send_modify(|display| {
            display.status = Status::Attached;
            display.generation = display.generation.wrapping_add(1);
            display.screen = Some(Arc::new(projection.parser.screen().clone()));
            display.title.clear();
            display.hyperlinks.clear();
        });
        self.ctx.request_repaint_of(self.viewport);
        self.display.borrow().generation
    }

    fn publish(&self, projection: &Projection) {
        let screen = Arc::new(projection.parser.screen().clone());
        self.display.send_modify(|display| {
            display.status = Status::Attached;
            display.screen = Some(screen);
        });
        self.ctx.request_repaint_of(self.viewport);
    }

    fn publish_meta(&self, title: String, hyperlinks: Vec<HyperlinkSpan>) {
        self.display.send_modify(|display| {
            display.title = title;
            display.hyperlinks = hyperlinks;
        });
        self.ctx.request_repaint_of(self.viewport);
    }
}

pub fn rgb(color: config::Rgb) -> Color32 {
    let [r, g, b] = color.0;
    Color32::from_rgb(r, g, b)
}

pub fn with_opacity(color: Color32, opacity: f32) -> Color32 {
    Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), (opacity * 255.0) as u8)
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

fn cell_rect(origin: Pos2, cell: Vec2, row: u16, col: u16, wide: bool) -> Rect {
    Rect::from_min_size(
        origin + vec2(f32::from(col) * cell.x, f32::from(row) * cell.y),
        vec2(if wide { cell.x * 2.0 } else { cell.x }, cell.y),
    )
}

pub fn egui_key_stroke(key: Key, mods: Modifiers) -> Option<KeyStroke> {
    let code = match key {
        Key::Enter => KeyCode::Enter,
        Key::Tab => KeyCode::Tab,
        Key::Backspace => KeyCode::Backspace,
        Key::Escape => KeyCode::Escape,
        Key::Space => KeyCode::Space,
        Key::ArrowUp => KeyCode::Up,
        Key::ArrowDown => KeyCode::Down,
        Key::ArrowLeft => KeyCode::Left,
        Key::ArrowRight => KeyCode::Right,
        Key::Home => KeyCode::Home,
        Key::End => KeyCode::End,
        Key::PageUp => KeyCode::PageUp,
        Key::PageDown => KeyCode::PageDown,
        Key::Insert => KeyCode::Insert,
        Key::Delete => KeyCode::Delete,
        Key::F1 => KeyCode::F(1),
        Key::F2 => KeyCode::F(2),
        Key::F3 => KeyCode::F(3),
        Key::F4 => KeyCode::F(4),
        Key::F5 => KeyCode::F(5),
        Key::F6 => KeyCode::F(6),
        Key::F7 => KeyCode::F(7),
        Key::F8 => KeyCode::F(8),
        Key::F9 => KeyCode::F(9),
        Key::F10 => KeyCode::F(10),
        Key::F11 => KeyCode::F(11),
        Key::F12 => KeyCode::F(12),
        Key::Comma => KeyCode::Char(','),
        Key::Period => KeyCode::Char('.'),
        Key::Slash => KeyCode::Char('/'),
        Key::Minus => KeyCode::Char('-'),
        Key::Plus => KeyCode::Char('+'),
        Key::Equals => KeyCode::Char('='),
        Key::Semicolon => KeyCode::Char(';'),
        Key::Quote => KeyCode::Char('\''),
        Key::OpenBracket => KeyCode::Char('['),
        Key::CloseBracket => KeyCode::Char(']'),
        Key::Backslash => KeyCode::Char('\\'),
        Key::Backtick => KeyCode::Char('`'),
        other => {
            let name = other.name();
            if name.len() == 1 {
                KeyCode::Char(name.chars().next()?)
            } else {
                return None;
            }
        }
    };
    Some(KeyStroke {
        mods: ModMask::from_flags(mods.ctrl || mods.mac_cmd, mods.shift, mods.alt),
        key: code,
    })
}

fn paste_bytes(screen: &Screen, text: &str) -> Vec<u8> {
    let mut paste = Vec::new();
    if screen.bracketed_paste() {
        paste.extend_from_slice(b"\x1b[200~");
    }
    paste.extend(
        text.as_bytes()
            .iter()
            .copied()
            .filter(|byte| !matches!(byte, 0 | 0x1b)),
    );
    if screen.bracketed_paste() {
        paste.extend_from_slice(b"\x1b[201~");
    }
    paste
}

fn key_bytes(screen: &Screen, key: Key, modifiers: Modifiers) -> Option<Vec<u8>> {
    let altered = modifiers.shift || modifiers.alt || modifiers.ctrl;
    let suffix = match key {
        Key::ArrowUp => Some('A'),
        Key::ArrowDown => Some('B'),
        Key::ArrowRight => Some('C'),
        Key::ArrowLeft => Some('D'),
        Key::Home => Some('H'),
        Key::End => Some('F'),
        _ => None,
    };
    if let Some(suffix) = suffix {
        if altered {
            let code = 1
                + u8::from(modifiers.shift)
                + 2 * u8::from(modifiers.alt)
                + 4 * u8::from(modifiers.ctrl);
            return Some(format!("\x1b[1;{code}{suffix}").into_bytes());
        }
        return Some(
            format!(
                "\x1b{}{suffix}",
                if screen.application_cursor() {
                    'O'
                } else {
                    '['
                }
            )
            .into_bytes(),
        );
    }
    let base: &[u8] = match key {
        Key::Enter => b"\r",
        Key::Backspace => b"\x7f",
        Key::Tab if modifiers.shift => b"\x1b[Z",
        Key::Tab => b"\t",
        Key::Escape => b"\x1b",
        Key::Delete => b"\x1b[3~",
        Key::Insert => b"\x1b[2~",
        Key::PageUp => b"\x1b[5~",
        Key::PageDown => b"\x1b[6~",
        Key::F1 => b"\x1bOP",
        Key::F2 => b"\x1bOQ",
        Key::F3 => b"\x1bOR",
        Key::F4 => b"\x1bOS",
        Key::F5 => b"\x1b[15~",
        Key::F6 => b"\x1b[17~",
        Key::F7 => b"\x1b[18~",
        Key::F8 => b"\x1b[19~",
        Key::F9 => b"\x1b[20~",
        Key::F10 => b"\x1b[21~",
        Key::F11 => b"\x1b[23~",
        Key::F12 => b"\x1b[24~",
        _ if modifiers.ctrl => {
            let name = key.name().as_bytes();
            if name.len() == 1 && (b'@'..=b'_').contains(&name[0]) {
                return Some(vec![name[0] & 0x1f]);
            }
            if key == Key::Space {
                return Some(vec![0]);
            }
            return None;
        }
        _ => return None,
    };
    Some(base.to_vec())
}

fn mouse_bytes(
    screen: &Screen,
    code: u8,
    (row, col): (u16, u16),
    pressed: bool,
    modifiers: Modifiers,
) -> Vec<u8> {
    let modifiers =
        4 * u8::from(modifiers.shift) + 8 * u8::from(modifiers.alt) + 16 * u8::from(modifiers.ctrl);
    match screen.mouse_protocol_encoding() {
        MouseProtocolEncoding::Sgr => format!(
            "\x1b[<{};{};{}{}",
            code + modifiers,
            col + 1,
            row + 1,
            if pressed { 'M' } else { 'm' }
        )
        .into_bytes(),
        MouseProtocolEncoding::Utf8 => {
            let scalar = |value| char::from_u32(u32::from(value)).unwrap_or('\u{fffd}');
            format!(
                "\x1b[M{}{}{}",
                scalar(u16::from(if pressed { code } else { 3 } + modifiers) + 32),
                scalar(col + 33),
                scalar(row + 33)
            )
            .into_bytes()
        }
        MouseProtocolEncoding::Default if col < 223 && row < 223 => vec![
            27,
            b'[',
            b'M',
            32 + (if pressed { code } else { 3 }) + modifiers,
            col as u8 + 33,
            row as u8 + 33,
        ],
        _ => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn projection_applies_ordered_screen_changes_and_rejects_gaps() {
        let size = Size::new(4, 20).unwrap();
        let mut model = Projection::new();
        model
            .apply(Message::Snapshot {
                seq: 0,
                size,
                ansi: "one".into(),
            })
            .unwrap();
        model
            .apply(Message::Update {
                seq: 1,
                ansi: " two".into(),
            })
            .unwrap();
        assert_eq!(model.parser.screen().contents(), "one two");
        assert!(
            model
                .apply(Message::Update {
                    seq: 3,
                    ansi: "wrong".into()
                })
                .is_err()
        );
        assert_eq!(model.parser.screen().contents(), "one two");
        model
            .apply(Message::Snapshot {
                seq: 2,
                size,
                ansi: "replacement".into(),
            })
            .unwrap();
        assert_eq!(model.parser.screen().contents(), "replacement");
    }

    #[test]
    fn keys_and_paste_follow_terminal_modes() {
        let mut parser = vt100::Parser::new(Size::DEFAULT.rows(), Size::DEFAULT.cols(), 0);
        assert_eq!(
            key_bytes(parser.screen(), Key::ArrowUp, Modifiers::NONE).unwrap(),
            b"\x1b[A"
        );
        parser.process(b"\x1b[?1h\x1b[?2004h");
        assert_eq!(
            key_bytes(parser.screen(), Key::ArrowUp, Modifiers::NONE).unwrap(),
            b"\x1bOA"
        );
        assert_eq!(
            paste_bytes(parser.screen(), "a\x1b\nb"),
            b"\x1b[200~a\nb\x1b[201~"
        );
    }

    #[test]
    fn row_batching_merges_ascii_runs_and_isolates_wide_and_styled_cells() {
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
            search: None,
            row_links: &[],
            hover_link: None,
        };
        let resolved: Vec<_> = (0..20)
            .map(|col| resolve_cell(&source, col, &ctx))
            .collect();
        let (bg_runs, text_runs) = build_row_runs(&resolved);

        // Background color 44 spans columns 0..9 continuously (5 + 2 wide + 2).
        assert_eq!(bg_runs.len(), 1);
        assert_eq!(bg_runs[0].start_col, 0);
        assert_eq!(bg_runs[0].end_col, 9);

        // Text runs: "hello" batched, "界" isolated at col 5, "ok" batched italic at col 7.
        assert_eq!(text_runs.len(), 3);
        assert_eq!(text_runs[0].start_col, 0);
        assert_eq!(text_runs[0].text, "hello");
        assert!(!text_runs[0].italic);
        assert_eq!(text_runs[1].start_col, 5);
        assert_eq!(text_runs[1].text, "界");
        assert!(text_runs[1].italic);
        assert_eq!(text_runs[2].start_col, 7);
        assert_eq!(text_runs[2].text, "ok");
        assert!(text_runs[2].italic);
    }

    #[test]
    fn rendered_row_parses_basic_sgr_and_copies_ranges() {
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
        assert_eq!(row.plain_text_range(0, 11), "hello world");
        assert_eq!(row.plain_text_range(6, 11), "world");
    }
}
