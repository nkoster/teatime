use std::{
    collections::BTreeMap,
    io,
    ops::{Range, RangeInclusive},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use eframe::egui::{
    self, Color32, Event, EventFilter, FontId, Key, Modifiers, MouseWheelUnit, PointerButton, Pos2,
    Rect, Response, Sense, Shape, Stroke, Ui, Vec2, emath::GuiRounding as _, pos2, text::LayoutJob,
    vec2,
};
use teatime_protocol::{
    ANSI_DISPLAY, ErrorCode, HISTORY, HISTORY_STREAM, HyperlinkSpan, MAX_COLS, MAX_HISTORY,
    MAX_INPUT, MAX_ROWS, MAX_SCROLLBACK_SLICE, MULTI_ATTACH, Message, Name, PaneTarget, SCROLLBACK,
    SCROLLBACK_PAGE, SCROLLBACK_WRAPS, SEARCH_CASE_SENSITIVE, SEARCH_REGEX, ScrollbackPage,
    ScrollbackPosition, SearchHit, Size, TERMINAL_META, WORKING_DIRECTORY, invalid,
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
const PRINTABLE_ASCII: usize = (b'~' - b' ' + 1) as usize;
const SCROLL_WHEEL_LINES: f32 = 3.0;
const MAX_SELECTED_ROWS: usize = 4096;
const DRAG_SCROLL_BASE_LINES_PER_SEC: f32 = 6.0;
const DRAG_SCROLL_OVERSHOOT_LINES_PER_SEC: f32 = 10.0;
const DRAG_SCROLL_MAX_LINES_PER_SEC: f32 = 60.0;
const INACTIVE_PANE_TINT: Color32 = Color32::from_rgba_unmultiplied_const(128, 128, 128, 40);
const TERMINAL_FOCUS_FILTER: EventFilter = EventFilter {
    tab: true,
    horizontal_arrows: true,
    vertical_arrows: true,
    escape: true,
};

fn lock_terminal_focus(ui: &Ui, response: &Response) {
    // Keep Tab, Shift+Tab, arrow keys, and Escape inside the terminal instead of
    // letting egui's built-in widget focus navigation move focus to chrome widgets.
    ui.memory_mut(|memory| memory.set_focus_lock_filter(response.id, TERMINAL_FOCUS_FILTER));
    // egui only applies `set_focus_lock_filter` once the widget also had focus on
    // the previous frame, so trigger one immediate pass right after gaining focus.
    if response.gained_focus() {
        ui.ctx().request_repaint();
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SearchMatch {
    /// Global line index: `0..total_scrollback` are scrollback rows,
    /// `total_scrollback..` are live screen rows.
    pub line: u32,
    pub col: u16,
    pub len: u16,
}

fn visible_matches(screen: &Screen, first_line: u32, query: &str) -> Vec<SearchMatch> {
    let rows = screen.rows(0, screen.size().1.get());
    teatimed::terminal::search_visible_rows(rows, first_line, query, 512)
        .into_iter()
        .map(|hit| SearchMatch {
            line: hit.line,
            col: hit.col,
            len: hit.len,
        })
        .collect()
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
    Failed {
        message: String,
        missing_on_attach: bool,
    },
}

// Even a newly spawned Terminal can reattach to the same numerical pane ID.
static NEXT_GENERATION: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Attachment {
    generation: u64,
    pane_id: Option<u32>,
}

impl Attachment {
    pub fn target(self, name: Name) -> PaneTarget {
        match self.pane_id {
            Some(id) => PaneTarget::Pane(id),
            None => PaneTarget::Session(name),
        }
    }
}

#[derive(Clone)]
struct Display {
    status: Status,
    generation: u64,
    screen: Option<Arc<Screen>>,
    pane_id: Option<u32>,
    title: String,
    hyperlinks: Vec<HyperlinkSpan>,
}

impl Display {
    fn attachment(&self) -> Option<Attachment> {
        matches!(self.status, Status::Attached).then_some(Attachment {
            generation: self.generation,
            pane_id: self.pane_id,
        })
    }
}

#[derive(Clone)]
pub struct Connection {
    pub target: Target,
    pub local_state: PathBuf,
    pub auto_start: bool,
    pub scrollback_lines: u32,
}

pub enum Launch {
    Attach,
    New { source: Option<PaneTarget> },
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

    pub async fn history(&self, target: PaneTarget, lines: u32) -> io::Result<String> {
        let mut client = Client::connect_negotiated(
            &self.target,
            ANSI_DISPLAY,
            SCROLLBACK | HISTORY | HISTORY_STREAM,
            IO_TIMEOUT,
        )
        .await?;
        if client.supports(SCROLLBACK) {
            let limit = u16::try_from(lines.min(u32::from(MAX_SCROLLBACK_SLICE))).unwrap_or(1);
            let (_, _, rows) = client
                .read_scrollback(&self.target, target, 0, limit.max(1))
                .await?;
            let mut out = String::new();
            for row in rows {
                out.push_str(&crate::strip_sgr(&row));
                out.push('\n');
            }
            Ok(out)
        } else if client.supports(HISTORY)
            && let PaneTarget::Session(name) = target
        {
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

    async fn scrollback_page(
        &self,
        name: Name,
        req: ScrollRequest,
    ) -> io::Result<(ScrollbackPage, bool)> {
        let mut client = Client::connect_negotiated(
            &self.target,
            ANSI_DISPLAY,
            SCROLLBACK | SCROLLBACK_PAGE | SCROLLBACK_WRAPS,
            IO_TIMEOUT,
        )
        .await?;
        let target = req.attachment.target(name);
        if client.supports(SCROLLBACK_PAGE) {
            client
                .send(Message::ScrollbackPageQuery {
                    target,
                    position: req.position,
                    before: req.before,
                    limit: req.limit,
                })
                .await?;
            return match client.receive().await? {
                Message::ScrollbackPage(page)
                    if page.wrap_cols.is_some() == client.supports(SCROLLBACK_WRAPS) =>
                {
                    Ok((page, true))
                }
                _ => Err(invalid("unexpected scrollback page response")),
            };
        }
        if !client.supports(SCROLLBACK) {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "daemon has no paginated scrollback",
            ));
        }
        let offset = req
            .legacy_offset
            .saturating_sub(u32::from(req.limit - req.before));
        let (total_lines, offset, rows) = client
            .read_scrollback(&self.target, target, offset, req.limit)
            .await?;
        Ok((
            ScrollbackPage {
                first: 0,
                live: u64::from(total_lines),
                start: u64::from(total_lines - offset - rows.len() as u32),
                rows,
                wrap_cols: None,
            },
            false,
        ))
    }

    pub async fn search(
        &self,
        target: PaneTarget,
        query: String,
        case_sensitive: bool,
        regex: bool,
        max_matches: u16,
    ) -> io::Result<ServerSearchResults> {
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
                target,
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
    wrapped: bool,
}

impl RenderedRow {
    fn from_screen_row(screen: &Screen, row: u16, cols: u16) -> Self {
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

    fn from_basic_ansi(ansi: &str, cols: u16, parser: &mut vt100::Parser) -> Self {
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

#[derive(Clone, Debug, Default)]
struct ScrollbackCache {
    first: u64,
    live: u64,
    start: u64,
    rows: Vec<Arc<RenderedRow>>,
    request: Option<ScrollRequest>,
    includes_live: bool,
    supported: bool,
}

impl ScrollbackCache {
    fn empty() -> Arc<Self> {
        static EMPTY: std::sync::LazyLock<Arc<ScrollbackCache>> = std::sync::LazyLock::new(|| {
            Arc::new(ScrollbackCache {
                supported: true,
                ..Default::default()
            })
        });
        Arc::clone(&EMPTY)
    }

    fn from_page(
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

    fn row(&self, line: u64) -> Option<&RenderedRow> {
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

    fn retained(&self) -> u32 {
        (self.live - self.first) as u32
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ScrollRequest {
    attachment: Attachment,
    position: ScrollbackPosition,
    legacy_offset: u32,
    before: u16,
    limit: u16,
    rows: u16,
    cols: u16,
    epoch: u64,
}

#[derive(Default)]
struct ScrollViewport {
    attachment: Attachment,
    // Keep painting the current top and page until the requested rows arrive.
    requested: Option<ScrollbackPosition>,
    top: Option<u64>,
    page: Arc<ScrollbackCache>,
    fraction: f32,
    epoch: u64,
}

impl ScrollViewport {
    fn follow_live(&mut self) {
        if self.requested.take().is_some() {
            self.epoch = self.epoch.wrapping_add(1);
        }
        self.top = None;
        self.fraction = 0.0;
    }

    fn wheel(&mut self, unit: MouseWheelUnit, delta: f32, cell_height: f32, rows: u16) {
        let lines = match unit {
            MouseWheelUnit::Point => delta / cell_height,
            MouseWheelUnit::Line => delta * SCROLL_WHEEL_LINES,
            MouseWheelUnit::Page => delta * f32::from(rows),
        };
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

    fn move_lines(&mut self, lines: i32) {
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

    fn request(&self, rows: u16, cols: u16) -> Option<ScrollRequest> {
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

    fn update(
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

    fn offset(&self) -> u32 {
        self.top.map_or(0, |top| (self.page.live - top) as u32)
    }

    fn is_pending(&self) -> bool {
        match self.requested {
            None => false,
            Some(ScrollbackPosition::BeforeLive(_)) => true,
            Some(ScrollbackPosition::Line(req)) => self.top != Some(req),
        }
    }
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
    scroll: ScrollViewport,
    focus_pending: bool,
    selection: Option<Selection>,
    drag_scroll_fraction: f32,
    paste: Option<Paste>,
    clipboard: Option<ClipboardRequest>,
    input_notice: Option<&'static str>,
    last_mouse: Option<(u16, u16)>,
}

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
struct Selection {
    span: SelectionSpan,
    dragging: bool,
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

    fn visible_line(&self, scroll_top: Option<u64>, vrow: u16) -> Option<u64> {
        match self.span {
            SelectionSpan::Live { .. } => scroll_top.is_none().then_some(u64::from(vrow)),
            SelectionSpan::Absolute { live, .. } => {
                Some(scroll_top.unwrap_or(live).saturating_add(u64::from(vrow)))
            }
        }
    }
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
        launch: Launch,
    ) -> Self {
        let (display_tx, display) = watch::channel(Display {
            status: Status::Connecting,
            generation: 0,
            screen: None,
            pane_id: None,
            title: String::new(),
            hyperlinks: Vec::new(),
        });
        let (size, sizes) = watch::channel(Size::DEFAULT);
        let (input, inbox) = mpsc::channel(INPUT_QUEUE);
        let (scroll_req, scroll_rx) = watch::channel(None);
        let (scroll_tx, scroll_cache) = watch::channel(ScrollbackCache::empty());

        let session_attach = session.clone();
        let conn_attach = connection.clone();
        let ctx_attach = ctx.clone();
        let worker = runtime.spawn(async move {
            let updates = Updates {
                display: &display_tx,
                ctx: &ctx_attach,
                viewport,
            };
            let result = drive(conn_attach, &session_attach, launch, sizes, inbox, &updates).await;
            let mut missing_on_attach = false;
            display_tx.send_modify(|display| {
                display.status = match result {
                    Ok(status) => Status::Exited(status),
                    Err(error) => {
                        missing_on_attach = display.screen.is_none()
                            && client::daemon_error_code(&error) == Some(ErrorCode::Missing);
                        Status::Failed {
                            message: error.to_string(),
                            missing_on_attach,
                        }
                    }
                };
            });
            ctx_attach.request_repaint_of(viewport);
            if missing_on_attach && viewport != egui::ViewportId::ROOT {
                ctx_attach.request_repaint_of(egui::ViewportId::ROOT);
            }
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
            scroll: ScrollViewport::default(),
            focus_pending: true,
            selection: None,
            drag_scroll_fraction: 0.0,
            paste: None,
            clipboard: None,
            input_notice: None,
            last_mouse: None,
        }
    }

    pub fn status(&self) -> Status {
        self.display.borrow().status.clone()
    }

    pub fn pane_id(&self) -> Option<u32> {
        self.display.borrow().pane_id
    }

    pub fn attachment(&self) -> Option<Attachment> {
        self.display.borrow().attachment()
    }

    fn sync_attachment(&mut self, display: &Display) {
        if self.generation != display.generation {
            self.generation = display.generation;
            self.clipboard = None;
            self.paste = None;
            self.clear_selection();
            self.scroll = ScrollViewport {
                attachment: display.attachment().unwrap_or_default(),
                ..Default::default()
            };
        }
    }

    fn cache_for(&self, display: &Display) -> Arc<ScrollbackCache> {
        let cache = self.scroll_cache.borrow();
        if let Some(req) = cache.request
            && Some(req.attachment) != display.attachment()
        {
            return ScrollbackCache::empty();
        }
        Arc::clone(&cache)
    }

    pub fn request_focus(&mut self) {
        self.focus_pending = true;
    }

    pub fn title(&self) -> Option<String> {
        let title = &self.display.borrow().title;
        (!title.is_empty()).then(|| title.clone())
    }

    pub fn send_raw(&mut self, bytes: Vec<u8>) {
        if bytes.is_empty() {
            return;
        }
        self.clear_selection();
        self.scroll.follow_live();
        self.send(bytes);
    }

    pub fn trigger_copy(&self, ui: &Ui) {
        if let Some(screen) = &self.display.borrow().screen {
            self.copy(ui, screen);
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

    pub fn search_matches(&self, query: &str) -> Vec<SearchMatch> {
        if query.is_empty() {
            return Vec::new();
        }
        let guard = self.display.borrow();
        let Some(screen) = &guard.screen else {
            return Vec::new();
        };
        let total_scrollback = self.cache_for(&guard).retained();
        visible_matches(screen, total_scrollback, query)
    }

    pub fn mouse_tracking_active(&self) -> bool {
        self.display
            .borrow()
            .screen
            .as_ref()
            .is_some_and(|s| s.mouse_protocol_mode() != MouseProtocolMode::None)
    }

    pub fn show(
        &mut self,
        ui: &mut Ui,
        region: Rect,
        style: &Presentation<'_>,
    ) -> (Response, Option<String>) {
        let response = ui.allocate_rect(region, Sense::click_and_drag());
        if style.accept_input
            && (response.clicked()
                || response.middle_clicked()
                || response.secondary_clicked()
                || response.drag_started()
                || (style.active
                    && (self.focus_pending || ui.memory(|memory| memory.focused().is_none()))))
        {
            response.request_focus();
            self.focus_pending = false;
        }
        let display = self.display.borrow().clone();
        self.sync_attachment(&display);
        let theme = style.theme;
        let chrome = style.chrome;
        let painter = ui.painter().with_clip_rect(region);
        let paint_inactive_tint = || {
            if !style.active || !style.accept_input || !response.has_focus() {
                painter.rect_filled(region, 0, INACTIVE_PANE_TINT);
            }
        };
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
                Status::Failed { .. } => "Terminal unavailable",
                Status::Attached => "Loading terminal…",
            };
            painter.text(
                region.center(),
                egui::Align2::CENTER_CENTER,
                label,
                FontId::proportional(13.5),
                rgb(theme.foreground).gamma_multiply(0.7),
            );
            paint_inactive_tint();
            if self.paste.is_none()
                && style.accept_input
                && ui.memory(|memory| memory.has_focus(response.id))
            {
                lock_terminal_focus(ui, &response);
            }
            return (response, None);
        };

        let font = FontId::monospace(style.config.terminal.font_size);
        let pad = f32::from(style.config.appearance.padding);
        let mut text = CellText::new(&font);
        #[cfg(target_os = "linux")]
        {
            text.batch = style.batch.clone();
        }
        let layout = text.grid(
            &painter,
            region.shrink(pad),
            style.config.terminal.line_height,
        );
        let grid = layout.bounds / layout.scale;
        let cell = layout.step / layout.scale;
        let desired = layout.size();
        self.size.send_if_modified(|previous| {
            if *previous == desired {
                false
            } else {
                *previous = desired;
                true
            }
        });
        let (rows, cols) = screen.size();
        let cache = self.cache_for(&display);

        if screen.alternate_screen() {
            self.scroll.follow_live();
        }
        self.scroll.update(&cache, rows.get(), cols.get());
        self.sync_selection(screen, cols.get());

        let pointer = if response.clicked() || response.secondary_clicked() {
            response.interact_pointer_pos()
        } else if response.hovered() {
            ui.input(|i| i.pointer.hover_pos())
        } else {
            None
        };
        let hover_link = pointer.filter(|&pos| grid.contains(pos)).and_then(|pos| {
            let (row, col) = layout.position(pos);
            if row >= rows.get() || col >= cols.get() {
                return None;
            }
            if self.scroll.top.is_none()
                && let Some(link) = display
                    .hyperlinks
                    .iter()
                    .find(|link| link.row == row && (link.start_col..link.end_col).contains(&col))
            {
                return Some(link.clone());
            }
            self.row_source(screen, row)
                .web_link_at(row, col, cols.get())
        });

        if response.hovered() {
            if style.accept_input
                && hover_link
                    .as_ref()
                    .is_some_and(|link| is_web_link(&link.uri))
            {
                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            } else {
                ui.ctx().set_cursor_icon(egui::CursorIcon::Text);
            }
        }

        if matches!(display.status, Status::Attached) {
            self.interact(ui, &response, screen, &cache, layout, style);
        }
        let request = self
            .scroll
            .update(&cache, rows.get(), cols.get())
            .filter(|req| Some(req.attachment) == display.attachment());
        self.sync_selection(screen, cols.get());
        if matches!(display.status, Status::Attached)
            && self.selection.as_ref().is_some_and(|s| s.dragging)
        {
            let pointer = response
                .interact_pointer_pos()
                .or_else(|| ui.input(|i| i.pointer.latest_pos()));
            if let Some(pointer) = pointer {
                let point = layout.clamped_position(pointer, screen);
                self.update_selection_end(screen, point, cols.get());
            }
        }
        self.scroll_req.send_if_modified(|pending| {
            if request.is_none() && self.scroll.requested.is_some() || *pending == request {
                return false;
            }
            *pending = request;
            true
        });

        let total_sb = style.search_total_scrollback.unwrap_or(cache.retained());
        let selection_range = self.range();
        let scroll_top = self.scroll.top;
        let scroll_offset = self.scroll.offset();
        let row_links: &[HyperlinkSpan] = if scroll_offset == 0 {
            &display.hyperlinks
        } else {
            &[]
        };
        let row_context = |vrow, source: &RowSource<'_>| RowRenderContext {
            vrow,
            global_line: total_sb
                .saturating_sub(scroll_offset)
                .saturating_add(u32::from(vrow)),
            theme,
            selection: selection_range.as_ref().and_then(|range| {
                let line = self.selection.as_ref()?.visible_line(scroll_top, vrow)?;
                source.selected_columns(line, cols.get(), range)
            }),
            selection_background: (!style.config.terminal.reverse_selection_colors)
                .then_some(theme.selection),
            search: style.search.and_then(|(attachment, hits, idx)| {
                (Some(attachment) == display.attachment()).then_some((hits, idx))
            }),
            row_links,
            hover_link: hover_link.as_ref(),
        };
        for vrow in 0..rows.get() {
            let row_rect = Rect::from_min_size(
                grid.min + vec2(0.0, f32::from(vrow) * cell.y),
                vec2(f32::from(cols.get()) * cell.x, cell.y),
            );
            if !row_rect.intersects(region) {
                continue;
            }
            let row_source = self.row_source(screen, vrow);
            render_row(
                &painter,
                grid.min,
                cell,
                cols.get(),
                &row_source,
                &row_context(vrow, &row_source),
                &mut text,
            );
        }

        if scroll_offset == 0 && matches!(display.status, Status::Attached) && !screen.hide_cursor()
        {
            let (cur_row, cur_col) = screen.cursor_position();
            if cur_row < rows.get() {
                let focused = response.has_focus() && ui.input(|input| input.focused);
                let visible = !focused
                    || !style.config.terminal.cursor_blink
                    || ui.input(|input| ((input.time * 2.0) as u64).is_multiple_of(2));
                if focused && style.config.terminal.cursor_blink {
                    ui.ctx().request_repaint_after(Duration::from_millis(240));
                }
                if visible {
                    let rect = cell_span_rect(grid.min, cell, cur_row, cur_col, cur_col + 1);
                    let color = rgb(style.config.terminal.cursor_color.resolve(theme));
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
                            render_block_cursor(
                                &painter,
                                grid.min,
                                cell,
                                screen,
                                &row_context(cur_row, &RowSource::Live(screen, cur_row)),
                                color,
                                &mut text,
                            );
                        }
                    }
                }
            }
        }

        paint_inactive_tint();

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
            let pill_text = format!("↑ {scroll_offset}/{}  ·  Live", self.scroll.page.retained());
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
                self.scroll.follow_live();
                if style.active && style.accept_input {
                    response.request_focus();
                }
                ui.ctx().request_repaint();
            }
        }

        if style.active
            && style.accept_input
            && self.paste.is_none()
            && matches!(display.status, Status::Attached)
        {
            let hovered_files = ui.input(|input| input.raw.hovered_files.len());
            if hovered_files > 0 {
                painter.rect_filled(region, 0, chrome.accent.gamma_multiply(0.08));
                painter.rect_stroke(
                    region,
                    0,
                    Stroke::new(2.0, chrome.accent),
                    egui::StrokeKind::Inside,
                );
                let label = if hovered_files == 1 {
                    "Drop file to paste path".to_owned()
                } else {
                    format!("Drop {hovered_files} files to paste paths")
                };
                let galley = painter.layout_no_wrap(label, FontId::proportional(13.0), chrome.text);
                let pill_size = galley.size() + vec2(24.0, 14.0);
                let pill_rect = Rect::from_center_size(region.center(), pill_size);
                painter.rect_filled(pill_rect, RADIUS_MD, chrome.surface_raised);
                painter.rect_stroke(
                    pill_rect,
                    RADIUS_MD,
                    Stroke::new(1.0, chrome.accent),
                    egui::StrokeKind::Inside,
                );
                painter.galley(
                    pos2(
                        pill_rect.left() + 12.0,
                        pill_rect.center().y - galley.size().y * 0.5,
                    ),
                    galley,
                    chrome.text,
                );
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
        if self.paste.is_none()
            && style.accept_input
            && ui.memory(|memory| memory.has_focus(response.id))
        {
            lock_terminal_focus(ui, &response);
        }
        (response, hover_link.map(|link| link.uri))
    }

    fn interact(
        &mut self,
        ui: &mut Ui,
        response: &Response,
        screen: &Screen,
        cache: &ScrollbackCache,
        layout: CellGrid,
        style: &Presentation<'_>,
    ) {
        let config = style.config;
        let (rows, cols) = screen.size();
        let grid = layout.bounds / layout.scale;
        let cell = layout.step / layout.scale;
        let position = |pointer| layout.clamped_position(pointer, screen);
        let events = ui.input(|input| input.events.clone());
        let tracking = config.terminal.mouse_reporting
            && screen.mouse_protocol_mode() != MouseProtocolMode::None;
        let report_right_click = config.terminal.mouse_reporting_right_click;
        let shift = ui.input(|input| input.modifiers.shift);
        let primary = PointerButton::Primary;
        let primary_down = ui.input(|input| input.pointer.primary_down());
        let allow_select = style.accept_input && self.paste.is_none() && (!tracking || shift);
        let active_drag = self.selection.as_ref().is_some_and(|s| s.dragging);
        let pointer = response.interact_pointer_pos().or_else(|| {
            active_drag
                .then(|| ui.input(|i| i.pointer.latest_pos()))
                .flatten()
        });
        if allow_select
            && response.double_clicked()
            && let Some(pointer) = pointer
            && grid.contains(pointer)
        {
            let (row, col) = position(pointer);
            self.select_word(screen, row, col);
            self.publish_selection(ui, screen, config.terminal.copy_on_select);
        } else if !active_drag
            && allow_select
            && response.drag_started_by(primary)
            && let Some(pointer) = pointer
        {
            let point = position(pointer);
            let origin = ui
                .input(|input| input.pointer.press_origin())
                .map_or(point, position);
            self.select_with_drag(origin, point, cols.get(), true);
            self.drag_scroll_fraction = 0.0;
            self.auto_scroll_selection(ui, screen, cache, grid, cell, pointer);
        } else if active_drag
            && (response.drag_stopped_by(primary)
                || !primary_down
                || !style.accept_input
                || self.paste.is_some())
        {
            if let Some(pointer) = pointer {
                self.update_selection_end(screen, position(pointer), cols.get());
            }
            if let Some(selection) = &mut self.selection {
                selection.dragging = false;
            }
            self.drag_scroll_fraction = 0.0;
            self.publish_selection(ui, screen, config.terminal.copy_on_select);
        } else if active_drag && (response.dragged_by(primary) || primary_down) {
            if let Some(pointer) = pointer {
                self.update_selection_end(screen, position(pointer), cols.get());
                self.auto_scroll_selection(ui, screen, cache, grid, cell, pointer);
            }
        } else if allow_select && response.clicked_by(primary) {
            self.clear_selection();
        }
        let mut middle_press = None;
        let mut alt_text = false;
        for event in events {
            let focused =
                style.active && response.has_focus() && self.paste.is_none() && style.accept_input;
            match event {
                Event::PointerButton {
                    pos,
                    button,
                    pressed,
                    modifiers,
                } if style.accept_input
                    && grid.contains(pos)
                    && ui.ctx().layer_id_at(pos) == Some(response.layer_id) =>
                {
                    if button == PointerButton::Middle {
                        middle_press = (pressed && (!tracking || modifiers.shift)).then_some(pos);
                    }
                    if !tracking || modifiers.shift || self.scroll.requested.is_some() {
                        continue;
                    }
                    let code = match button {
                        PointerButton::Primary => 0,
                        PointerButton::Middle => 1,
                        PointerButton::Secondary if report_right_click => 2,
                        _ => continue,
                    };
                    if pressed || screen.mouse_protocol_mode() != MouseProtocolMode::Press {
                        self.send(mouse_bytes(screen, code, position(pos), pressed, modifiers));
                    }
                }
                Event::MiddleClickPaste { pos, text }
                    if middle_press.take() == Some(pos)
                        && response.contains_pointer()
                        && style.accept_input
                        && self.paste.is_none() =>
                {
                    self.paste_text(screen, text, Vec::new(), config);
                }
                Event::PointerMoved(pos)
                    if style.accept_input
                        && tracking
                        && !shift
                        && self.scroll.requested.is_none()
                        && grid.contains(pos)
                        && ui.ctx().layer_id_at(pos) == Some(response.layer_id) =>
                {
                    let (held, modifiers) = ui.input(|input| {
                        let pointer = &input.pointer;
                        let held = pointer.primary_down()
                            || pointer.button_down(PointerButton::Middle)
                            || (report_right_click && pointer.secondary_down());
                        (held, input.modifiers)
                    });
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
                    delta,
                    unit,
                    modifiers,
                    ..
                } if style.accept_input
                    && (response.hovered()
                        || response.dragged_by(primary)
                        || self.selection.as_ref().is_some_and(|s| s.dragging))
                    && delta.y != 0.0 =>
                {
                    let drag_active = self.selection.as_ref().is_some_and(|s| s.dragging);
                    if tracking
                        && !modifiers.shift
                        && !drag_active
                        && self.scroll.requested.is_none()
                    {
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
                        if !drag_active
                            && allow_select
                            && response.is_pointer_button_down_on()
                            && primary_down
                            && let Some(origin_pos) = ui
                                .input(|input| input.pointer.press_origin())
                                .or_else(|| response.interact_pointer_pos())
                        {
                            let origin = position(origin_pos);
                            self.select_with_drag(origin, origin, cols.get(), true);
                        }
                        self.scroll.wheel(unit, delta.y, cell.y, rows.get());
                    }
                }
                Event::Text(text) if focused => {
                    let mut bytes = if alt_text { vec![0x1b] } else { Vec::new() };
                    bytes.extend(text.into_bytes());
                    self.send_raw(bytes);
                    alt_text = false;
                }
                Event::Ime(egui::ImeEvent::Commit(text)) if focused => {
                    self.send_raw(text.into_bytes());
                }
                Event::Paste(text) if focused => {
                    let after = self
                        .clipboard
                        .take()
                        .map_or_else(Vec::new, |request| request.after);
                    self.paste_text(screen, text, after, config);
                }
                Event::Copy if focused => self.copy(ui, screen),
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
                        let page = i32::from(rows.get().saturating_sub(1)).max(1);
                        self.scroll.fraction = 0.0;
                        match key {
                            Key::PageUp => self.scroll.move_lines(page),
                            Key::PageDown => self.scroll.move_lines(-page),
                            Key::Home => {
                                self.scroll.requested =
                                    Some(ScrollbackPosition::BeforeLive(u32::MAX));
                            }
                            Key::End => self.scroll.follow_live(),
                            _ => {}
                        }
                        continue;
                    }
                    if key == Key::Copy {
                        self.copy(ui, screen);
                    } else if key == Key::Paste {
                        self.trigger_paste(ui);
                    } else if let Some(bytes) = key_bytes(screen, key, modifiers) {
                        self.send_raw(bytes);
                    } else {
                        alt_text = modifiers.alt && !modifiers.ctrl && !modifiers.command;
                    }
                }
                _ => {}
            }
        }
        if style.active && style.accept_input && self.paste.is_none() {
            let dropped = ui.input_mut(|input| {
                if input.raw.dropped_files.is_empty() {
                    None
                } else {
                    let files = std::mem::take(&mut input.raw.dropped_files);
                    format_dropped_files(files.iter().map(|file| file.path()))
                }
            });
            if let Some(text) = dropped {
                self.paste_text(screen, text, Vec::new(), config);
                if self.paste.is_none() {
                    response.request_focus();
                }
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

    fn paste_text(&mut self, screen: &Screen, text: String, after: Vec<u8>, config: &Config) {
        self.scroll.follow_live();
        if text.len() > MAX_PASTE {
            self.input_notice = Some("Paste exceeds the 64 KiB limit");
        } else if config.terminal.confirm_multiline_paste && text.contains(['\n', '\r']) {
            self.paste = Some(Paste { text, after });
        } else {
            self.finish_paste(screen, Paste { text, after });
        }
    }

    fn finish_paste(&mut self, screen: &Screen, paste: Paste) {
        self.clear_selection();
        let mut bytes = paste_bytes(screen, &paste.text);
        bytes.extend(paste.after);
        self.send(bytes);
    }

    fn clear_selection(&mut self) {
        self.selection = None;
        self.drag_scroll_fraction = 0.0;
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

    #[cfg(test)]
    fn select(&mut self, anchor: (u16, u16), end: (u16, u16)) {
        let cols = self.scroll.page.request.map_or(0, |req| req.cols);
        self.select_with_drag(anchor, end, cols, false);
    }

    fn select_word(&mut self, screen: &Screen, row: u16, col: u16) {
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

    fn select_with_drag(&mut self, anchor: (u16, u16), end: (u16, u16), cols: u16, dragging: bool) {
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

    fn sync_selection(&mut self, screen: &Screen, cols: u16) {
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

    fn update_selection_end(&mut self, screen: &Screen, point: (u16, u16), cols: u16) {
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

    fn auto_scroll_selection(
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

    fn range(&self) -> Option<RangeInclusive<(u64, u16)>> {
        self.selection.as_ref().map(Selection::range)
    }

    fn row_source<'a>(&'a self, screen: &'a Screen, vrow: u16) -> RowSource<'a> {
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

    fn copy(&self, ui: &Ui, screen: &Screen) {
        if let Some(text) = self.selected_text(screen) {
            ui.ctx().copy_text(text);
        }
    }

    fn publish_selection(&self, ui: &Ui, screen: &Screen, copy_on_select: bool) {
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

impl Drop for Terminal {
    fn drop(&mut self) {
        self.worker.abort();
        self.scroll_worker.abort();
    }
}

pub struct Presentation<'a> {
    #[cfg(target_os = "linux")]
    pub(super) batch: Option<super::freetype::Batch>,
    pub config: &'a Config,
    pub theme: &'a Theme,
    pub chrome: Chrome,
    pub opacity: f32,
    pub active: bool,
    pub accept_input: bool,
    pub find_open: bool,
    pub pane_number: Option<usize>,
    pub search: Option<(Attachment, &'a [SearchMatch], usize)>,
    pub search_total_scrollback: Option<u32>,
}

enum RowSource<'a> {
    Live(&'a Screen, u16),
    Scrollback(Option<&'a RenderedRow>),
}

impl RowSource<'_> {
    fn text_cells(&self, columns: Range<u16>) -> impl DoubleEndedIterator<Item = (u16, &str, u16)> {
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

    fn wrapped(&self, cols: u16) -> bool {
        match self {
            Self::Live(screen, row) => screen.row_wrapped(*row),
            Self::Scrollback(row) => {
                row.is_some_and(|row| row.wrapped && row.cells.len() == usize::from(cols))
            }
        }
    }

    fn selected_columns(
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

    fn write_text(&self, out: &mut String, columns: Range<u16>) {
        for (_, contents, _) in self.text_cells(columns) {
            out.push_str(if contents.is_empty() { " " } else { contents });
        }
    }

    fn web_link_at(&self, row: u16, col: u16, cols: u16) -> Option<HyperlinkSpan> {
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

impl ResolvedCell<'_> {
    fn has_foreground(&self) -> bool {
        !self.wide_continuation
            && !self.contents.is_empty()
            && (self.contents != " " || self.underline)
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
#[derive(Clone, Copy)]
struct CellGrid {
    bounds: Rect,
    step: Vec2,
    scale: f32,
}

impl CellGrid {
    fn size(self) -> Size {
        let cells = self.bounds.size() / self.step;
        Size::new(
            cells.y.floor().clamp(1.0, f32::from(MAX_ROWS)) as u16,
            cells.x.floor().clamp(1.0, f32::from(MAX_COLS)) as u16,
        )
        .unwrap_or(Size::DEFAULT)
    }

    fn position(self, pointer: Pos2) -> (u16, u16) {
        let offset = (pointer * self.scale - self.bounds.min) / self.step;
        (offset.y as u16, offset.x as u16)
    }

    fn clamped_position(self, pointer: Pos2, screen: &Screen) -> (u16, u16) {
        let (row, col) = self.position(pointer);
        let (rows, cols) = screen.size();
        (row.min(rows.get() - 1), col.min(cols.get() - 1))
    }
}

struct CellText<'a> {
    #[cfg(target_os = "linux")]
    batch: Option<super::freetype::Batch>,
    font: &'a FontId,
    bold_font: FontId,
    ascii: [Option<CellGalley>; 4 * PRINTABLE_ASCII],
    shapes: Vec<Shape>,
}

impl<'a> CellText<'a> {
    fn new(font: &'a FontId) -> Self {
        Self {
            font,
            #[cfg(target_os = "linux")]
            batch: None,
            bold_font: super::fonts::bold_id(font.size),
            ascii: [const { None }; 4 * PRINTABLE_ASCII],
            shapes: Vec::new(),
        }
    }

    fn grid(&self, painter: &egui::Painter, bounds: Rect, line_height: f32) -> CellGrid {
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

    fn galley(&mut self, painter: &egui::Painter, cell: &ResolvedCell<'_>) -> CellGalley {
        let layout = || {
            layout_styled_text(
                painter,
                cell.contents,
                self.font,
                &self.bold_font,
                cell.bold,
                cell.italic,
            )
        };
        // Share layouts across cells and foreground colors in this pane's paint pass.
        if let [byte @ b' '..=b'~'] = cell.contents.as_bytes() {
            let style = 2 * usize::from(cell.bold) + usize::from(cell.italic);
            let index = 4 * usize::from(*byte - b' ') + style;
            return self.ascii[index].get_or_insert_with(layout).clone();
        }
        layout()
    }

    fn flush_shapes(&mut self, painter: &egui::Painter) {
        #[cfg(target_os = "linux")]
        if let Some(batch) = &mut self.batch {
            batch.flush(painter);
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

struct RowRenderContext<'a> {
    vrow: u16,
    global_line: u32,
    theme: &'a Theme,
    selection: Option<Range<u16>>,
    selection_background: Option<config::Rgb>,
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
        ref selection,
        selection_background,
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

    let selected = selection
        .as_ref()
        .is_some_and(|columns| columns.contains(&col));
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
    if dim {
        fg = fg.gamma_multiply(0.65);
    }
    if selected {
        if let Some(background) = selection_background {
            bg_color = rgb(background);
        } else {
            std::mem::swap(&mut fg, &mut bg_color);
        }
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
#[cfg(target_os = "linux")]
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
            || joined.len() + next.contents.len() > super::freetype::MAX_TEXT
            || (
                first.fg,
                first.bg,
                first.bold,
                first.italic,
                first.underline,
            ) != (next.fg, next.bg, next.bold, next.italic, next.underline)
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

fn render_row(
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
        #[cfg(target_os = "linux")]
        if text.batch.is_some() && cell.wide && cell.contents.ends_with('\u{200d}') {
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
    text.flush_shapes(painter);
}

fn render_block_cursor(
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
            if cell.underline {
                painter.hline(
                    rect.x_range(),
                    rect.bottom() - 1.0,
                    Stroke::new(1.0, cell.fg),
                );
            }
            return;
        }
    }
    #[cfg(target_os = "linux")]
    if let Some(batch) = &mut text.batch {
        let style = super::freetype::Style {
            color: cell.fg,
            bold: cell.bold,
            italic: cell.italic,
        };
        if batch.push(painter.ctx(), cell.contents, rect, style) {
            if cell.underline {
                text.shapes.push(Shape::hline(
                    rect.round_to_pixels(scale).x_range(),
                    rect.bottom() - 1.0,
                    Stroke::new(1.0, cell.fg),
                ));
            }
            return;
        }
        batch.flush(painter);
    }
    let layout = text.galley(painter, cell);
    #[cfg(target_os = "linux")]
    if text.batch.is_some() {
        // Bitmap emoji, variable weights, missing glyphs and oversized ink
        // use egui inside the exact same physical cell or wide-cell span.
        let bounds = rect.round_to_pixels(scale);
        let painter = painter.with_clip_rect(bounds);
        let mut layout = layout;
        let mut ink = layout.galley.mesh_bounds;
        if ink.is_positive() && (ink.width() > bounds.width() || ink.height() > bounds.height()) {
            let mut font = text.font.clone();
            font.size *= (bounds.size() / ink.size()).min_elem();
            layout = layout_styled_text(
                &painter,
                cell.contents,
                &font,
                &super::fonts::bold_id(font.size),
                cell.bold,
                cell.italic,
            );
            ink = layout.galley.mesh_bounds;
        }
        if ink.is_positive() {
            let origin = bounds.center() - ink.center().to_vec2();
            painter.extend(layout.shapes(origin.round_to_pixels(scale), cell.fg, scale));
        }
        if cell.underline {
            painter.hline(
                bounds.x_range(),
                bounds.bottom() - 1.,
                Stroke::new(1., cell.fg),
            );
        }
        return;
    }
    let galley = &layout.galley;
    let top = rect.top() + ((cell_height - galley.size().y) / 2.0).max(0.0);
    let pos = pos2(rect.left(), top);
    if cell.underline
        && let Some(row) = galley.rows.first()
        && let Some(glyph) = row.glyphs.first()
    {
        // End underlines at the same pixel boundary as the next cell.
        let y = top.round_to_pixels(scale) + row.pos.y + glyph.font_rect().bottom();
        text.shapes.push(Shape::hline(
            rect.round_to_pixels(scale).x_range(),
            y,
            Stroke::new(1.0, cell.fg),
        ));
    }
    if !galley.is_empty() {
        text.shapes.extend(layout.shapes(pos, cell.fg, scale));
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
    let synthetic_bold = bold
        && !native_bold
        && !galley
            .rows
            .iter()
            .any(|row| row.glyphs.iter().any(|glyph| glyph.is_color));
    CellGalley {
        galley,
        synthetic_bold,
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
                let bold_font = super::fonts::bold_id(font.size);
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
            return super::box_drawing::paint(painter, rect, text, font.size, color)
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

pub(super) fn is_web_link(uri: &str) -> bool {
    (uri.starts_with("https://") || uri.starts_with("http://")) && validate_hyperlink_uri(uri)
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
        let mut result = connection.scrollback_page(name.clone(), req).await;
        if let Ok((page, false)) = &result
            && requests
                .borrow()
                .is_some_and(|latest| latest.attachment == req.attachment)
            && req.legacy_offset > page.live as u32
            && page.live > 0
        {
            let retry = ScrollRequest {
                legacy_offset: page.live as u32,
                ..req
            };
            result = connection.scrollback_page(name.clone(), retry).await;
        }
        if requests
            .borrow()
            .is_none_or(|latest| latest.attachment != req.attachment)
        {
            continue;
        }
        match result {
            Ok((page, includes_live)) => {
                cache_tx.send_replace(Arc::new(ScrollbackCache::from_page(
                    page,
                    includes_live,
                    req,
                    &mut parser,
                )));
                ctx.request_repaint_of(viewport);
            }
            Err(error) if error.kind() == io::ErrorKind::Unsupported => {
                cache_tx.send_replace(Arc::new(ScrollbackCache {
                    request: Some(req),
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
    launch: Launch,
    mut sizes: watch::Receiver<Size>,
    mut input: mpsc::Receiver<(u64, Vec<u8>)>,
    updates: &Updates<'_>,
) -> io::Result<i32> {
    let name = session.name.parse::<Name>()?;
    connection.prepare().await?;
    if let Launch::New { source } = launch {
        let mut client = Client::connect_negotiated(
            &connection.target,
            ANSI_DISPLAY,
            WORKING_DIRECTORY,
            IO_TIMEOUT,
        )
        .await?;
        let request = match source {
            Some(source) if client.supports(WORKING_DIRECTORY) => Message::NewFrom {
                name: name.clone(),
                source,
            },
            _ => Message::New(name.clone()),
        };
        client.send(request).await?;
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
    let optional = MULTI_ATTACH | TERMINAL_META | WORKING_DIRECTORY;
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
    let generation = updates.publish_initial(&projection, initial.pane_id);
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

    fn publish_initial(&self, projection: &Projection, pane_id: Option<u32>) -> u64 {
        self.display.send_modify(|display| {
            display.status = Status::Attached;
            display.generation = NEXT_GENERATION.fetch_add(1, Ordering::Relaxed);
            display.screen = Some(Arc::new(projection.parser.screen().clone()));
            display.pane_id = pane_id;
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

fn cell_span_rect(origin: Pos2, cell: Vec2, row: u16, start_col: u16, end_col: u16) -> Rect {
    Rect::from_min_max(
        origin + vec2(f32::from(start_col) * cell.x, f32::from(row) * cell.y),
        origin + vec2(f32::from(end_col) * cell.x, (f32::from(row) + 1.0) * cell.y),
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

fn shell_quote_path(path: &Path) -> Option<String> {
    if path.as_os_str().is_empty() {
        return None;
    }
    let text = path.to_string_lossy();
    let safe = text.as_bytes().iter().all(|byte| {
        byte.is_ascii_alphanumeric()
            || matches!(
                byte,
                b'_' | b'@' | b'%' | b'+' | b':' | b',' | b'.' | b'/' | b'-'
            )
    });
    if safe {
        Some(text.into_owned())
    } else {
        let mut quoted = String::with_capacity(text.len() + 2);
        quoted.push('\'');
        for ch in text.chars() {
            if ch == '\'' {
                quoted.push_str("'\\''");
            } else {
                quoted.push(ch);
            }
        }
        quoted.push('\'');
        Some(quoted)
    }
}

fn format_dropped_files<'a>(paths: impl IntoIterator<Item = &'a Path>) -> Option<String> {
    let mut formatted = String::new();
    for path in paths {
        if let Some(quoted) = shell_quote_path(path) {
            formatted.push_str(&quoted);
            formatted.push(' ');
        }
    }
    (!formatted.is_empty()).then_some(formatted)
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
        // Use the legacy line feed and Meta+Return encodings for modified Enter.
        Key::Enter if modifiers == Modifiers::SHIFT => b"\n",
        Key::Enter if modifiers == Modifiers::ALT => b"\x1b\r",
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
mod attachment_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn find_preview_matches_both_accent_spellings_after_wide_characters() {
        let size = Size::new(1, 40).unwrap();
        let mut parser = vt100::Parser::new(size.rows(), size.cols(), 0);
        parser.process("界É 界e\u{301}".as_bytes());
        for query in ["é", "E\u{301}"] {
            assert_eq!(
                visible_matches(parser.screen(), 42, query),
                [
                    SearchMatch {
                        line: 42,
                        col: 2,
                        len: 1
                    },
                    SearchMatch {
                        line: 42,
                        col: 6,
                        len: 1
                    },
                ]
            );
        }
    }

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
    fn terminal_context_menu_works_with_mouse_reporting_enabled() {
        use crate::gui::{
            fonts, layout::Pane, panes::PaneView, shortcuts::build_shortcut_hints, theme,
        };
        use std::collections::BTreeMap;

        let ctx = egui::Context::default();
        let chrome = Chrome::new(true);
        let palette = config::fallback_theme(true);
        chrome.apply(&ctx, theme::terminal_text_transfer(palette));
        ctx.set_fonts(fonts::definitions(None));
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let session = Session {
            name: "links".into(),
            host: None,
        };
        let mut terminal = Terminal::spawn(
            runtime.handle(),
            &ctx,
            egui::ViewportId::ROOT,
            &session,
            Connection {
                target: Target::Local(PathBuf::new()),
                local_state: PathBuf::new(),
                auto_start: false,
                scrollback_lines: 0,
            },
            Launch::Attach,
        );
        let mut projection = Projection::new();
        projection
            .parser
            .process(b"\x1b[?1002h\x1b[?1006hhttp://localhost");
        let (_display_tx, display) = watch::channel(Display {
            status: Status::Attached,
            generation: 0,
            screen: Some(Arc::new(projection.parser.screen().clone())),
            pane_id: None,
            title: String::new(),
            hyperlinks: Vec::new(),
        });
        let (input, mut inbox) = mpsc::channel(INPUT_QUEUE);
        terminal.display = display;
        terminal.input = input;
        let mut terminals = BTreeMap::from([(session.clone(), terminal)]);
        let mut pane = Pane::Terminal(session.clone());
        let config = Config::default();
        let mut forward_right_click = config.clone();
        forward_right_click.terminal.mouse_reporting_right_click = true;
        let hints = build_shortcut_hints(&config);
        let padding = f32::from(config.appearance.padding);
        let region = Rect::from_min_size(Pos2::ZERO, vec2(800.0, 600.0));
        let mut view = PaneView {
            #[cfg(target_os = "linux")]
            renderer: None,
            config: &config,
            theme: palette,
            opacity: 1.0,
            active: Some(&session),
            focused: None,
            context_action: None,
            open_link: None,
            terminals: &mut terminals,
            shortcut_hints: &hints,
            chrome,
            accept_input: true,
            find_open: false,
            pane_numbers: &BTreeMap::new(),
            search: None,
            search_total_scrollback: None,
            zoomed: false,
            is_split: false,
        };
        let mut frame = |mut events: Vec<Event>, config, modifiers| {
            view.config = config;
            events.insert(0, Event::ModifiersChanged(modifiers));
            let mut output = ctx.run_ui(
                egui::RawInput {
                    focused: true,
                    events,
                    screen_rect: Some(region),
                    ..Default::default()
                },
                |ui| view.show(ui, &mut pane, region),
            );
            output.textures_delta.clear();
            output
        };
        let button_event = |pos, button, pressed, modifiers| Event::PointerButton {
            pos,
            button,
            pressed,
            modifiers,
        };
        let menu_text = |output: &egui::FullOutput, label| {
            output.shapes.iter().find_map(|shape| match &shape.shape {
                egui::Shape::Text(text) if text.galley.job.text == label => {
                    Some(Rect::from_min_size(text.pos, text.galley.size()))
                }
                _ => None,
            })
        };
        let mut show = |events| frame(events, &config, Modifiers::NONE);
        let button = |pos, button, pressed| button_event(pos, button, pressed, Modifiers::NONE);
        show(vec![]);
        let link = pos2(padding + 15.0, padding + 4.0);
        show(vec![
            Event::PointerMoved(link),
            button(link, PointerButton::Secondary, true),
        ]);
        show(vec![button(link, PointerButton::Secondary, false)]);
        let menu = show(vec![]);
        assert!(inbox.try_recv().is_err());
        assert!(menu_text(&menu, "Open link").is_some());
        let copy_label = menu_text(&menu, "Copy").unwrap();
        let copy_hint = menu_text(&menu, "Ctrl+Shift+C").unwrap();
        let find_hint = menu_text(&menu, "Ctrl+Shift+F").unwrap();
        let detach_label = menu_text(&menu, "Detach pane").unwrap();
        let detach_hint = menu_text(&menu, "Ctrl+Shift+W").unwrap();
        assert!(detach_hint.left() - detach_label.right() >= 28.0);
        assert!((copy_hint.right() - find_hint.right()).abs() < 0.5);
        assert!((207.0..240.0).contains(&(copy_hint.right() - copy_label.left())));
        let copy = menu_text(&menu, "Copy link address").unwrap().center();
        show(vec![
            Event::PointerMoved(copy),
            button(copy, PointerButton::Primary, true),
        ]);
        let output = show(vec![button(copy, PointerButton::Primary, false)]);
        assert!(output.platform_output.commands.iter().any(|command| {
            matches!(command, egui::OutputCommand::CopyText(text) if text == "http://localhost")
        }));
        assert!(inbox.try_recv().is_err());

        let blank = pos2(450.0, 50.0);
        show(vec![Event::PointerMoved(blank)]);
        show(vec![button(blank, PointerButton::Secondary, true)]);
        show(vec![button(blank, PointerButton::Secondary, false)]);
        let menu = show(vec![]);
        let copy = menu_text(&menu, "Copy").unwrap().center();
        assert!(menu_text(&menu, "Copy link address").is_none());
        show(vec![
            Event::PointerMoved(copy),
            button(copy, PointerButton::Primary, true),
        ]);
        show(vec![button(copy, PointerButton::Primary, false)]);
        assert!(inbox.try_recv().is_err());

        show(vec![Event::PointerMoved(blank)]);
        for (mouse_button, code, preferences) in [
            (PointerButton::Primary, 0, &config),
            (PointerButton::Secondary, 2, &forward_right_click),
        ] {
            for (pressed, suffix) in [(true, b'M'), (false, b'm')] {
                frame(
                    vec![button(blank, mouse_button, pressed)],
                    preferences,
                    Modifiers::NONE,
                );
                let (_, bytes) = inbox.try_recv().unwrap();
                assert!(bytes.starts_with(format!("\x1b[<{code};").as_bytes()));
                assert_eq!(bytes.last(), Some(&suffix));
            }
        }
        let closed = frame(vec![], &forward_right_click, Modifiers::NONE);
        assert!(menu_text(&closed, "Copy").is_none());

        for pressed in [true, false] {
            frame(
                vec![button_event(
                    blank,
                    PointerButton::Secondary,
                    pressed,
                    Modifiers::SHIFT,
                )],
                &forward_right_click,
                Modifiers::SHIFT,
            );
        }
        let menu = frame(vec![], &forward_right_click, Modifiers::NONE);
        assert!(menu_text(&menu, "Copy").is_some());
        assert!(inbox.try_recv().is_err());
    }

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
    fn enter_distinguishes_shift_and_alt_from_plain_enter() {
        let parser = vt100::Parser::new(Size::DEFAULT.rows(), Size::DEFAULT.cols(), 0);
        for (modifiers, expected) in [
            (Modifiers::NONE, b"\r".as_slice()),
            (Modifiers::SHIFT, b"\n".as_slice()),
            (Modifiers::ALT, b"\x1b\r".as_slice()),
            (Modifiers::CTRL, b"\r".as_slice()),
        ] {
            assert_eq!(
                key_bytes(parser.screen(), Key::Enter, modifiers).as_deref(),
                Some(expected),
                "{modifiers:?}"
            );
        }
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

    fn selection_terminal() -> (tokio::runtime::Runtime, Terminal) {
        let ctx = egui::Context::default();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let terminal = Terminal::spawn(
            runtime.handle(),
            &ctx,
            egui::ViewportId::ROOT,
            &Session {
                name: "selection".into(),
                host: None,
            },
            Connection {
                target: Target::Local(PathBuf::new()),
                local_state: PathBuf::new(),
                auto_start: false,
                scrollback_lines: 0,
            },
            Launch::Attach,
        );
        (runtime, terminal)
    }

    #[test]
    fn word_selection_uses_cell_boundaries_in_live_rows_and_scrollback() {
        let (_runtime, mut terminal) = selection_terminal();
        let text = "(~/cafe\u{301}-界.txt) x";
        let cols = Size::DEFAULT.cols().get();
        let mut parser = vt100::Parser::new(Size::DEFAULT.rows(), Size::DEFAULT.cols(), 0);
        parser.process(text.as_bytes());
        let screen = parser.screen();
        terminal.scroll.page = Arc::new(ScrollbackCache {
            rows: vec![Arc::new(RenderedRow::from_screen_row(screen, 0, cols))],
            includes_live: true,
            ..Default::default()
        });
        for top in [None, Some(0)] {
            terminal.scroll.top = top;
            terminal.select_word(screen, 0, 0);
            assert_eq!(terminal.selected_text(screen).as_deref(), Some("("));
            // Both columns of 界 belong to the same word as the rest of the path.
            for col in 1..=13 {
                terminal.select_word(screen, 0, col);
                assert_eq!(terminal.range(), Some((0, 1)..=(0, 13)), "column {col}");
            }
            terminal.select_word(screen, 0, 15);
            assert_eq!(terminal.range(), None);
            terminal.select_word(screen, 0, 16);
            assert_eq!(terminal.selected_text(screen).as_deref(), Some("x"));
            terminal.select_word(screen, 0, 17);
            assert_eq!(terminal.range(), None);
        }
    }

    #[test]
    fn word_selection_follows_only_soft_wraps_in_both_directions() {
        let (_runtime, mut terminal) = selection_terminal();
        let size = Size::new(5, 5).unwrap();
        let mut parser = vt100::Parser::new(size.rows(), size.cols(), 0);
        let mut server = teatimed::terminal::Terminal::new(size);
        server.advance(b"a per", false);
        parser.process(server.snapshot().as_bytes());
        let (_, ansi) = server.advance(b"formance x\r\nyyyyy\r\nzz", true).unwrap();
        parser.process(ansi.as_bytes());
        let screen = parser.screen();
        for (row, col) in [(0, 4), (1, 2), (2, 0)] {
            terminal.select_word(screen, row, col);
            assert_eq!(terminal.range(), Some((0, 2)..=(2, 2)));
            assert_eq!(
                terminal.selected_text(screen).as_deref(),
                Some("performance")
            );
        }
        terminal.select_word(screen, 3, 0);
        assert_eq!(terminal.selected_text(screen).as_deref(), Some("yyyyy"));
    }

    #[test]
    fn double_click_copies_a_wrapped_word_without_newlines() {
        let (_runtime, mut terminal) = selection_terminal();
        let size = Size::new(4, 3).unwrap();
        let mut parser = vt100::Parser::new(size.rows(), size.cols(), 0);
        parser.process(b"performance");
        let (_tx, display) = watch::channel(Display {
            status: Status::Attached,
            generation: 0,
            screen: Some(Arc::new(parser.screen().clone())),
            pane_id: None,
            title: String::new(),
            hyperlinks: Vec::new(),
        });
        terminal.display = display;
        let ctx = egui::Context::default();
        let mut config = Config::default();
        config.terminal.copy_on_select = true;
        let padding = f32::from(config.appearance.padding);
        let pos = pos2(padding + 2.0, padding + 2.0);
        let button = |pressed| Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        let mut frame = |events| selection_frame(&ctx, &mut terminal, &config, events);
        frame(vec![Event::PointerMoved(pos)]);
        frame(vec![button(true), button(false)]);
        let selected = frame(vec![button(true), button(false)]);
        assert_eq!(
            selected.platform_output.commands,
            [
                egui::OutputCommand::CopyText("performance".into()),
                egui::OutputCommand::TextSelectionSettled("performance".into()),
            ]
        );
    }

    #[test]
    fn word_selection_respects_separators_and_wide_cells_at_the_margin() {
        let (_runtime, mut terminal) = selection_terminal();
        let size = Size::new(2, 4).unwrap();
        for (text, left, right) in [
            ("ab界cd", "ab界cd", "ab界cd"),
            ("abc def", "abc", "def"),
            ("abcd ef", "abcd", "ef"),
            ("abc)def", "abc", "def"),
            ("abcd(ef", "abcd", "ef"),
        ] {
            let mut parser = vt100::Parser::new(size.rows(), size.cols(), 0);
            parser.process(text.as_bytes());
            let screen = parser.screen();
            assert!(screen.row_wrapped(0));
            for (row, col, expected) in [(0, 2, left), (1, 1, right)] {
                terminal.select_word(screen, row, col);
                assert_eq!(terminal.selected_text(screen).as_deref(), Some(expected));
            }
            terminal.select_word(screen, 0, 3);
            match text {
                "abc)def" => assert_eq!(terminal.selected_text(screen).as_deref(), Some(")")),
                "abc def" => assert_eq!(terminal.range(), None),
                _ => assert_eq!(terminal.selected_text(screen).as_deref(), Some(left)),
            }
        }
    }

    #[test]
    fn word_selection_crosses_the_history_boundary_only_with_matching_wraps() {
        let (_runtime, mut terminal) = selection_terminal();
        let size = Size::new(4, 5).unwrap();
        let mut server = teatimed::terminal::Terminal::new(size);
        server.advance(b"old\r\na performance x\r\nyyyyy\r\nzz", false);
        let mut parser = vt100::Parser::new(size.rows(), size.cols(), 0);
        parser.process(server.snapshot().as_bytes());
        let screen = parser.screen();
        terminal.scroll.move_lines(1);
        let req = terminal.scroll.request(4, 5).unwrap();
        let mut page = server.scrollback_page(req.position, req.before, req.limit);
        assert_eq!(page.wrap_cols.as_deref(), Some(&[0, 5, 5, 0, 0, 0][..]));
        let mut history_parser = vt100::Parser::new(std::num::NonZeroU16::MIN, size.cols(), 0);
        for (widths, expected) in [
            (page.wrap_cols.take(), "performance"),
            (Some(vec![0, 6, 6, 0, 0, 0]), "per"),
            (None, "per"),
        ] {
            page.wrap_cols = widths;
            let cache = Arc::new(ScrollbackCache::from_page(
                page.clone(),
                true,
                req,
                &mut history_parser,
            ));
            terminal.scroll.page = cache;
            terminal.scroll.top = Some(1);
            terminal.select_word(screen, 0, 4);
            assert_eq!(terminal.selected_text(screen).as_deref(), Some(expected));
            if expected == "performance" {
                terminal.select_word(screen, 2, 1);
                assert_eq!(terminal.range(), Some((1, 2)..=(3, 2)));
                assert_eq!(terminal.selected_text(screen).as_deref(), Some(expected));
            }
        }
    }

    #[test]
    fn selection_stops_at_text_in_live_rows_and_scrollback() {
        let size = Size::new(4, 12).unwrap();
        let cols = size.cols().get();
        let lines = ["\x1b[3Ga\x1b[6G界  ", "   ", "  end  "];
        let mut parser = vt100::Parser::new(size.rows(), size.cols(), 0);
        parser.process(lines.join("\r\n").as_bytes());
        let screen = parser.screen();
        let (_runtime, mut terminal) = selection_terminal();
        let mut history_parser = vt100::Parser::new(std::num::NonZeroU16::MIN, size.cols(), 0);
        let history = Arc::new(ScrollbackCache {
            rows: lines
                .iter()
                .map(|line| {
                    Arc::new(RenderedRow::from_basic_ansi(
                        line,
                        cols,
                        &mut history_parser,
                    ))
                })
                .collect(),
            includes_live: true,
            ..Default::default()
        });

        for top in [None, Some(0)] {
            terminal.scroll.top = top;
            terminal.scroll.page = Arc::clone(&history);

            terminal.select((0, 7), (1, 11));
            assert_eq!(terminal.selected_text(screen), None);

            terminal.select((2, 11), (0, 0));
            assert_eq!(
                terminal.selected_text(screen).as_deref(),
                Some("  a  界\n\n  end")
            );
            let range = terminal.range().unwrap();
            for (row, expected) in [(0, Some(0..7)), (1, None), (2, Some(0..5))] {
                assert_eq!(
                    terminal
                        .row_source(screen, row)
                        .selected_columns(u64::from(row), cols, &range),
                    expected
                );
            }

            for col in [5, 6] {
                terminal.select((0, col), (0, col));
                assert_eq!(terminal.selected_text(screen).as_deref(), Some("界"));
            }
        }

        let size = Size::new(2, 4).unwrap();
        let mut wrapped = vt100::Parser::new(size.rows(), size.cols(), 0);
        wrapped.process(b"ab  cd");
        terminal.scroll.follow_live();
        terminal.select((0, 0), (1, 3));
        assert_eq!(
            terminal.selected_text(wrapped.screen()).as_deref(),
            Some("ab  cd")
        );
    }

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
            "A\x1b[31;44mB\x1b[7m界\x1b[27;2mD\x1b[0;38;2;12;34;56;48;2;78;90;123mX\x1b[0mE"
                .as_bytes(),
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

    #[cfg(target_os = "linux")]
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
                    underline: false,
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
                    ctx.set_fonts(super::super::fonts::definitions(None));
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
                        super::super::fonts::bold_id(font.size)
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
            ctx.set_fonts(super::super::fonts::definitions(None));
            for (ansi, col, span) in &fixtures {
                let mut parser = vt100::Parser::new(NonZeroU16::MIN, cols, 0);
                parser.process(ansi.as_bytes());
                let screen = parser.screen();
                assert_eq!(screen.cursor_position(), (0, *col));
                let cursor_bounds = cell_span_rect(origin, cell_size, 0, span.start, span.end)
                    .round_to_pixels(scale);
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
                    .filter(|shape| {
                        matches!(shape.shape, Shape::Text(_) | Shape::LineSegment { .. })
                    })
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
    fn terminal_draws_missing_braille_glyphs_inside_their_cells() {
        use std::num::NonZeroU16;

        let rows = NonZeroU16::new(1).unwrap();
        let cols = NonZeroU16::new(5).unwrap();
        let mut parser = vt100::Parser::new(rows, cols, 0);
        parser.process("\u{2800}\u{2841}\u{2888}\u{28ff}A".as_bytes());

        let ctx = egui::Context::default();
        let mut fonts = egui::FontDefinitions::default();
        fonts
            .families
            .insert(egui::FontFamily::Monospace, vec!["Hack".into()]);
        ctx.set_fonts(fonts);
        let font = FontId::monospace(16.0);
        let theme = config::fallback_theme(true);
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            let painter = ui.painter();
            assert!(!painter.fonts_mut(|fonts| fonts.has_glyph(&font, '\u{28ff}')));
            render_row(
                painter,
                Pos2::ZERO,
                vec2(10.0, 20.0),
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
        let mut dots = Vec::new();
        let mut text = Vec::new();
        for shape in &output.shapes {
            match &shape.shape {
                egui::Shape::Circle(circle) => dots.push(circle.center),
                egui::Shape::Text(glyph) => text.push(glyph.galley.text()),
                _ => {}
            }
        }
        assert_eq!(
            dots,
            [
                pos2(12.5, 2.5),
                pos2(12.5, 17.5),
                pos2(27.5, 2.5),
                pos2(27.5, 17.5),
                pos2(32.5, 2.5),
                pos2(37.5, 2.5),
                pos2(32.5, 7.5),
                pos2(37.5, 7.5),
                pos2(32.5, 12.5),
                pos2(37.5, 12.5),
                pos2(32.5, 17.5),
                pos2(37.5, 17.5),
            ],
        );
        assert_eq!(text, ["A"]);
    }

    #[test]
    fn focus_lock_keeps_tab_arrows_and_escape_inside_terminal() {
        let ctx = egui::Context::default();
        let mut button_id = egui::Id::NULL;
        let mut term_id = egui::Id::NULL;

        let run_frame = |ctx: &egui::Context,
                         events: Vec<Event>,
                         request_focus: bool,
                         button_id: &mut egui::Id,
                         term_id: &mut egui::Id| {
            let input = egui::RawInput {
                focused: true,
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(400.0, 300.0))),
                events,
                ..Default::default()
            };
            let mut seen_keys = Vec::new();
            let mut output = ctx.run_ui(input, |ui| {
                egui::Panel::top("chrome").show(ui, |ui| {
                    *button_id = ui.button("Tab 1").id;
                });
                egui::CentralPanel::default().show(ui, |ui| {
                    let region = ui.available_rect_before_wrap();
                    let response = ui.allocate_rect(region, Sense::click_and_drag());
                    *term_id = response.id;
                    if request_focus || ui.memory(|memory| memory.focused().is_none()) {
                        response.request_focus();
                    }
                    if response.has_focus() {
                        ui.input(|input| {
                            for event in &input.events {
                                if let Event::Key {
                                    key,
                                    pressed: true,
                                    modifiers,
                                    ..
                                } = event
                                {
                                    seen_keys.push((*key, *modifiers));
                                }
                            }
                        });
                    }
                    if ui.memory(|memory| memory.has_focus(response.id)) {
                        lock_terminal_focus(ui, &response);
                    }
                });
            });
            output.textures_delta.clear();
            (output, seen_keys)
        };

        // Frame 1: terminal acquires initial focus and requests a repaint so the
        // focus lock filter can be installed on the next pass.
        let (out1, _) = run_frame(&ctx, Vec::new(), true, &mut button_id, &mut term_id);
        assert!(ctx.memory(|m| m.has_focus(term_id)));
        assert!(
            out1.viewport_output
                .values()
                .any(|vp| vp.repaint_delay.is_zero()),
            "gaining focus should schedule an immediate repaint to install the lock filter"
        );

        // Frame 2: repaint runs with no events and installs `TERMINAL_FOCUS_FILTER`.
        let _ = run_frame(&ctx, Vec::new(), false, &mut button_id, &mut term_id);
        assert!(ctx.memory(|m| m.has_focus(term_id)));

        // Re-requesting focus (as happens on a mouse click inside the focused terminal)
        // must preserve the lock filter on the same frame.
        let _ = run_frame(&ctx, Vec::new(), true, &mut button_id, &mut term_id);
        assert!(ctx.memory(|m| m.has_focus(term_id)));

        // Pressing Tab, Shift+Tab, arrows, and Escape must reach the terminal and never
        // move focus to the toolbar button.
        let keys = [
            (Key::Tab, Modifiers::NONE),
            (Key::Tab, Modifiers::SHIFT),
            (Key::ArrowUp, Modifiers::NONE),
            (Key::ArrowDown, Modifiers::NONE),
            (Key::ArrowLeft, Modifiers::NONE),
            (Key::ArrowRight, Modifiers::NONE),
            (Key::Escape, Modifiers::NONE),
        ];
        for (key, modifiers) in keys {
            let press = Event::Key {
                key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers,
            };
            let (_, seen) = run_frame(&ctx, vec![press], false, &mut button_id, &mut term_id);
            assert_eq!(seen, vec![(key, modifiers)]);
            assert!(
                ctx.memory(|m| m.has_focus(term_id)),
                "terminal lost focus immediately on {key:?} ({modifiers:?})"
            );
            assert!(
                !ctx.memory(|m| m.has_focus(button_id)),
                "toolbar button stole focus immediately on {key:?} ({modifiers:?})"
            );

            // Verify focus also survives the following frame (when `give_to_next` or
            // `widget_next_frame` would otherwise transfer focus to the toolbar button).
            let _ = run_frame(&ctx, Vec::new(), false, &mut button_id, &mut term_id);
            assert!(
                ctx.memory(|m| m.has_focus(term_id)),
                "terminal lost focus on the frame after {key:?} ({modifiers:?})"
            );
            assert!(
                !ctx.memory(|m| m.has_focus(button_id)),
                "toolbar button stole focus on the frame after {key:?} ({modifiers:?})"
            );
        }
    }
}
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

#[cfg(test)]
fn selection_frame(
    ctx: &egui::Context,
    terminal: &mut Terminal,
    config: &Config,
    events: Vec<Event>,
) -> egui::FullOutput {
    let style = Presentation {
        #[cfg(target_os = "linux")]
        batch: None,
        config,
        theme: config::fallback_theme(true),
        chrome: Chrome::new(true),
        opacity: 1.0,
        active: true,
        accept_input: true,
        find_open: false,
        pane_number: None,
        search: None,
        search_total_scrollback: None,
    };
    let region = Rect::from_min_size(Pos2::ZERO, vec2(400.0, 100.0));
    let mut output = ctx.run_ui(
        egui::RawInput {
            focused: true,
            screen_rect: Some(region),
            events,
            ..Default::default()
        },
        |ui| {
            terminal.show(ui, region, &style);
        },
    );
    output.textures_delta.clear();
    output
}

#[test]
fn middle_click_pastes_scrollback_selection_without_highlighting_live_text() {
    let ctx = egui::Context::default();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let mut terminal = Terminal::spawn(
        runtime.handle(),
        &ctx,
        egui::ViewportId::ROOT,
        &Session {
            name: "selection".into(),
            host: None,
        },
        Connection {
            target: Target::Local(PathBuf::new()),
            local_state: PathBuf::new(),
            auto_start: false,
            scrollback_lines: 100,
        },
        Launch::Attach,
    );
    let size = Size::new(4, 40).unwrap();
    let mut parser = vt100::Parser::new(size.rows(), size.cols(), 0);
    parser.process(b"another-line\r\n\x1b[?2004h\x1b[?25l");
    let screen = Arc::new(parser.screen().clone());
    let (_display_tx, display) = watch::channel(Display {
        status: Status::Attached,
        generation: 0,
        screen: Some(Arc::clone(&screen)),
        pane_id: None,
        title: String::new(),
        hyperlinks: Vec::new(),
    });
    let (input, mut inbox) = mpsc::channel(INPUT_QUEUE);
    terminal.display = display;
    terminal.input = input;

    let config = Config::default();
    let theme = config::fallback_theme(true);
    let frame = |terminal: &mut Terminal, events| selection_frame(&ctx, terminal, &config, events);

    let path = "dir/values.yaml";
    let mut history_parser = vt100::Parser::new(std::num::NonZeroU16::MIN, size.cols(), 0);
    terminal.scroll.move_lines(1);
    let request = terminal
        .scroll
        .request(size.rows().get(), size.cols().get());
    let (_scroll_tx, cache) = watch::channel(Arc::new(ScrollbackCache {
        live: 1,
        rows: vec![Arc::new(RenderedRow::from_basic_ansi(
            path,
            size.cols().get(),
            &mut history_parser,
        ))],
        request,
        supported: true,
        ..Default::default()
    }));
    terminal.scroll_cache = cache;
    frame(&mut terminal, vec![]);
    let cell_width = ctx
        .fonts_mut(|fonts| fonts.glyph_width(&FontId::monospace(config.terminal.font_size), 'M'));
    let padding = f32::from(config.appearance.padding);
    let start = pos2(padding + cell_width * 0.5, padding + 2.0);
    let end = start + vec2(cell_width * (path.len() - 1) as f32, 0.0);
    let button = |pos, button, pressed| Event::PointerButton {
        pos,
        button,
        pressed,
        modifiers: Modifiers::NONE,
    };
    frame(
        &mut terminal,
        vec![
            Event::PointerMoved(start),
            button(start, PointerButton::Primary, true),
        ],
    );
    frame(&mut terminal, vec![Event::PointerMoved(end)]);
    let selected = frame(
        &mut terminal,
        vec![button(end, PointerButton::Primary, false)],
    );
    assert_eq!(terminal.selected_text(&screen).as_deref(), Some(path));
    assert_eq!(
        selected.platform_output.commands,
        vec![egui::OutputCommand::TextSelectionSettled(path.into())]
    );
    assert!(selected.shapes.iter().any(|shape| matches!(
        &shape.shape, egui::Shape::Rect(rect) if rect.fill == rgb(theme.foreground)
    )));

    let pasted = frame(
        &mut terminal,
        vec![
            button(end, PointerButton::Middle, true),
            Event::MiddleClickPaste {
                pos: end,
                text: path.into(),
            },
        ],
    );
    assert_eq!(
        inbox.try_recv().unwrap().1,
        b"\x1b[200~dir/values.yaml\x1b[201~"
    );
    assert_eq!(terminal.scroll.offset(), 0);
    assert!(pasted.platform_output.commands.is_empty());
    assert_eq!(terminal.selected_text(&screen), None);
    assert!(!pasted.shapes.iter().any(|shape| matches!(
        &shape.shape, egui::Shape::Rect(rect) if rect.fill == rgb(theme.foreground)
    )));
}

#[test]
fn terminal_views_route_input_and_tint_unfocused_panes() {
    let ctx = egui::Context::default();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let mut projection = Projection::new();
    projection.parser.process(b"selected text");
    let screen = Arc::new(projection.parser.screen().clone());
    let mut panes: Vec<_> = (0..3)
        .map(|index| {
            let session = Session {
                name: format!("pane-{index}"),
                host: None,
            };
            // The runtime stays idle. Drive the display and observe input through the real channels.
            let mut terminal = Terminal::spawn(
                runtime.handle(),
                &ctx,
                egui::ViewportId::ROOT,
                &session,
                Connection {
                    target: Target::Local(PathBuf::new()),
                    local_state: PathBuf::new(),
                    auto_start: false,
                    scrollback_lines: 100,
                },
                Launch::Attach,
            );
            let (display_tx, display) = watch::channel(Display {
                status: Status::Connecting,
                generation: 0,
                screen: None,
                pane_id: None,
                title: String::new(),
                hyperlinks: Vec::new(),
            });
            let (input, inbox) = mpsc::channel(INPUT_QUEUE);
            terminal.display = display;
            terminal.input = input;
            (terminal, display_tx, inbox)
        })
        .collect();
    let config = Config::default();
    let theme = config::fallback_theme(true);
    let mut ids = [egui::Id::NULL; 3];
    let pane_rects =
        [0.0, 200.0, 400.0].map(|x| Rect::from_min_size(pos2(x, 0.0), vec2(200.0, 300.0)));
    let frame = |panes: &mut Vec<(Terminal, watch::Sender<Display>, mpsc::Receiver<_>)>,
                 ids: &mut [egui::Id; 3],
                 active,
                 window_focused,
                 events| {
        let input = egui::RawInput {
            focused: window_focused,
            events,
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(600.0, 300.0))),
            ..Default::default()
        };
        let mut output = ctx.run_ui(input, |ui| {
            for (i, (terminal, _, _)) in panes.iter_mut().enumerate() {
                let rect = pane_rects[i];
                let mut child = ui.new_child(egui::UiBuilder::new().id_salt(i).max_rect(rect));
                let style = Presentation {
                    #[cfg(target_os = "linux")]
                    batch: None,
                    config: &config,
                    theme,
                    chrome: Chrome::new(true),
                    opacity: 1.0,
                    active: i == active,
                    accept_input: true,
                    find_open: false,
                    pane_number: None,
                    search: None,
                    search_total_scrollback: None,
                };
                let (response, _) = terminal.show(&mut child, rect, &style);
                ids[i] = response.id;
            }
        });
        output.textures_delta.clear();
        if window_focused {
            assert!(ctx.memory(|memory| memory.has_focus(ids[active])));
        }
        let tinted: Vec<_> = output
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::Shape::Rect(rect) if rect.fill == INACTIVE_PANE_TINT => Some(rect.rect),
                _ => None,
            })
            .collect();
        let expected: Vec<_> = pane_rects
            .into_iter()
            .enumerate()
            .filter_map(|(i, rect)| (i != active || !window_focused).then_some(rect))
            .collect();
        assert_eq!(tinted, expected);
    };
    for (index, active) in [0, 1, 2, 0, 1, 2, 1, 0, 2].into_iter().enumerate() {
        panes[active].0.request_focus();
        if matches!(panes[active].0.status(), Status::Connecting) {
            frame(&mut panes, &mut ids, active, true, Vec::new());
            panes[active].1.send_modify(|display| {
                display.screen = Some(Arc::clone(&screen));
                display.status = Status::Attached;
            });
        }
        let (event, expected): (_, &[u8]) = match index % 3 {
            0 => (Event::Text("input".into()), b"input"),
            1 => (
                Event::Ime(egui::ImeEvent::Commit("é".into())),
                "é".as_bytes(),
            ),
            _ => (
                Event::Key {
                    key: Key::D,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: Modifiers::CTRL,
                },
                b"\x04",
            ),
        };
        for (terminal, _, _) in &mut panes {
            terminal.select_with_drag((0, 0), (0, 7), Size::DEFAULT.cols().get(), false);
        }
        frame(&mut panes, &mut ids, active, true, vec![event]);
        for (i, (terminal, _, receiver)) in panes.iter_mut().enumerate() {
            if i == active {
                assert_eq!(receiver.try_recv().unwrap().1, expected);
                assert!(terminal.selection.is_none());
            } else {
                assert!(terminal.selection.is_some());
            }
            assert!(receiver.try_recv().is_err());
        }
    }
    frame(&mut panes, &mut ids, 2, false, Vec::new());
    frame(&mut panes, &mut ids, 2, true, Vec::new());
}

#[test]
fn dropped_file_paths_are_shell_quoted_and_separated() {
    assert_eq!(format_dropped_files(std::iter::empty::<&Path>()), None);
    assert_eq!(format_dropped_files([Path::new("")]), None);
    assert_eq!(
        format_dropped_files([Path::new("/home/niels/Pictures/photo.png")]).as_deref(),
        Some("/home/niels/Pictures/photo.png ")
    );
    assert_eq!(
        format_dropped_files([Path::new("/home/niels/My Photos/img 1.png")]).as_deref(),
        Some("'/home/niels/My Photos/img 1.png' ")
    );
    assert_eq!(
        format_dropped_files([Path::new("/tmp/it's.png")]).as_deref(),
        Some("'/tmp/it'\\''s.png' ")
    );
    assert_eq!(
        format_dropped_files([Path::new("/tmp/$(id);rm&a.png")]).as_deref(),
        Some("'/tmp/$(id);rm&a.png' ")
    );
    assert_eq!(
        format_dropped_files([Path::new("/home/niels/café.png")]).as_deref(),
        Some("'/home/niels/café.png' ")
    );
    assert_eq!(
        format_dropped_files([
            Path::new("/tmp/a.png"),
            Path::new(""),
            Path::new("/tmp/b c.png"),
        ])
        .as_deref(),
        Some("/tmp/a.png '/tmp/b c.png' ")
    );

    let mut parser = vt100::Parser::new(Size::DEFAULT.rows(), Size::DEFAULT.cols(), 0);
    parser.process(b"\x1b[?2004h");
    let malicious = format_dropped_files([Path::new("/tmp/a\x1b[201~b.png")]).unwrap();
    assert_eq!(
        paste_bytes(parser.screen(), &malicious),
        b"\x1b[200~'/tmp/a[201~b.png' \x1b[201~"
    );
}

#[test]
fn terminal_file_drop_routes_to_active_pane_even_when_unfocused() {
    #[derive(Debug)]
    struct TestDroppedFile(PathBuf);

    impl egui::DroppedFile for TestDroppedFile {
        fn path(&self) -> &Path {
            &self.0
        }

        fn bytes(&self) -> Result<Vec<u8>, String> {
            Err("unused in test".into())
        }
    }

    let ctx = egui::Context::default();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let mut parser = vt100::Parser::new(Size::DEFAULT.rows(), Size::DEFAULT.cols(), 0);
    parser.process(b"\x1b[?2004h");
    let bracketed_screen = Arc::new(parser.screen().clone());

    let mut panes: Vec<_> = (0..2)
        .map(|index| {
            let session = Session {
                name: format!("drop-pane-{index}"),
                host: None,
            };
            let mut terminal = Terminal::spawn(
                runtime.handle(),
                &ctx,
                egui::ViewportId::ROOT,
                &session,
                Connection {
                    target: Target::Local(PathBuf::new()),
                    local_state: PathBuf::new(),
                    auto_start: false,
                    scrollback_lines: 100,
                },
                Launch::Attach,
            );
            let (_display_tx, display) = watch::channel(Display {
                status: Status::Attached,
                generation: 0,
                screen: Some(Arc::clone(&bracketed_screen)),
                pane_id: None,
                title: String::new(),
                hyperlinks: Vec::new(),
            });
            let (input, inbox) = mpsc::channel(INPUT_QUEUE);
            terminal.display = display;
            terminal.input = input;
            (terminal, inbox)
        })
        .collect();

    let config = Config::default();
    let theme = config::fallback_theme(true);
    let chrome = Chrome::new(true);
    let pane_rects = [0.0, 300.0].map(|x| Rect::from_min_size(pos2(x, 0.0), vec2(300.0, 300.0)));

    let run_frame = |panes: &mut Vec<(Terminal, mpsc::Receiver<_>)>,
                     active: usize,
                     accept_input: bool,
                     hovered_files: Vec<egui::HoveredFile>,
                     dropped_files: Vec<egui::DroppedFileHandle>| {
        let input = egui::RawInput {
            focused: false,
            hovered_files,
            dropped_files,
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(600.0, 300.0))),
            ..Default::default()
        };
        let mut output = ctx.run_ui(input, |ui| {
            for (i, (terminal, _)) in panes.iter_mut().enumerate() {
                let rect = pane_rects[i];
                let mut child = ui.new_child(egui::UiBuilder::new().id_salt(i).max_rect(rect));
                let style = Presentation {
                    #[cfg(target_os = "linux")]
                    batch: None,
                    config: &config,
                    theme,
                    chrome,
                    opacity: 1.0,
                    active: i == active,
                    accept_input,
                    find_open: false,
                    pane_number: None,
                    search: None,
                    search_total_scrollback: None,
                };
                terminal.show(&mut child, rect, &style);
            }
        });
        output.textures_delta.clear();
        output.shapes
    };

    // Hovering a file highlights only the active pane and sends no terminal input.
    let shapes = run_frame(
        &mut panes,
        1,
        true,
        vec![egui::HoveredFile {
            path: Some(PathBuf::from("/home/niels/screenshot.png")),
            ..Default::default()
        }],
        Vec::new(),
    );
    let drop_borders: Vec<_> = shapes
        .iter()
        .filter_map(|shape| match &shape.shape {
            egui::Shape::Rect(rect)
                if rect.stroke.width == 2.0 && rect.stroke.color == chrome.accent =>
            {
                Some(rect.rect)
            }
            _ => None,
        })
        .collect();
    assert_eq!(drop_borders, vec![pane_rects[1]]);
    assert!(panes[0].1.try_recv().is_err());
    assert!(panes[1].1.try_recv().is_err());

    // Dropping files while the window is unfocused pastes quoted paths to the active pane only.
    run_frame(
        &mut panes,
        1,
        true,
        Vec::new(),
        vec![Arc::new(TestDroppedFile(PathBuf::from(
            "/home/niels/my screenshot.png",
        )))],
    );
    assert!(panes[0].1.try_recv().is_err());
    assert_eq!(
        panes[1].1.try_recv().unwrap().1,
        b"\x1b[200~'/home/niels/my screenshot.png' \x1b[201~"
    );
    assert!(panes[1].1.try_recv().is_err());

    // Dropping while modals/overlays block terminal input is ignored.
    run_frame(
        &mut panes,
        1,
        false,
        Vec::new(),
        vec![Arc::new(TestDroppedFile(PathBuf::from("/tmp/ignored.png")))],
    );
    assert!(panes[0].1.try_recv().is_err());
    assert!(panes[1].1.try_recv().is_err());

    // A filename containing a newline respects multiline paste confirmation instead of sending immediately.
    run_frame(
        &mut panes,
        1,
        true,
        Vec::new(),
        vec![Arc::new(TestDroppedFile(PathBuf::from(
            "/tmp/line1\nline2.png",
        )))],
    );
    assert!(panes[1].1.try_recv().is_err());
    assert!(panes[1].0.paste.is_some());
}

#[test]
fn drag_selection_auto_scrolls_and_extends_until_mouse_release() {
    let ctx = egui::Context::default();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let mut terminal = Terminal::spawn(
        runtime.handle(),
        &ctx,
        egui::ViewportId::ROOT,
        &Session {
            name: "drag-autoscroll".into(),
            host: None,
        },
        Connection {
            target: Target::Local(PathBuf::new()),
            local_state: PathBuf::new(),
            auto_start: false,
            scrollback_lines: 100,
        },
        Launch::Attach,
    );
    let size = Size::new(4, 30).unwrap();
    let cols = size.cols().get();
    let mut parser = vt100::Parser::new(size.rows(), size.cols(), 0);
    parser.process(b"live-0\r\nlive-1\r\nlive-2\r\nlive-3");
    let screen = Arc::new(parser.screen().clone());
    let (_display_tx, display) = watch::channel(Display {
        status: Status::Attached,
        generation: 0,
        screen: Some(Arc::clone(&screen)),
        pane_id: None,
        title: String::new(),
        hyperlinks: Vec::new(),
    });
    terminal.display = display;

    let live_line: u64 = 12;
    let mut history_parser = vt100::Parser::new(std::num::NonZeroU16::MIN, size.cols(), 0);
    let all_rows: Vec<Arc<RenderedRow>> = (0..live_line)
        .map(|i| format!("sb-{i:02}"))
        .chain((0..4).map(|i| format!("live-{i}")))
        .map(|text| {
            Arc::new(RenderedRow::from_basic_ansi(
                &text,
                cols,
                &mut history_parser,
            ))
        })
        .collect();
    let (scroll_tx, scroll_cache) = watch::channel(Arc::new(ScrollbackCache {
        supported: true,
        ..Default::default()
    }));
    terminal.scroll_cache = scroll_cache;

    let config = Config::default();
    let theme = config::fallback_theme(true);
    let style = Presentation {
        #[cfg(target_os = "linux")]
        batch: None,
        config: &config,
        theme,
        chrome: Chrome::new(true),
        opacity: 1.0,
        active: true,
        accept_input: true,
        find_open: false,
        pane_number: None,
        search: None,
        search_total_scrollback: None,
    };
    let cell_height =
        (config.terminal.font_size * config.terminal.line_height).max(config.terminal.font_size);
    let padding = f32::from(config.appearance.padding);
    let region = Rect::from_min_size(Pos2::ZERO, vec2(300.0, padding * 2.0 + cell_height * 4.0));
    let mut now = 0.0_f64;
    let mut run = |terminal: &mut Terminal, events: Vec<Event>| {
        now += 0.05;
        let mut output = ctx.run_ui(
            egui::RawInput {
                focused: true,
                time: Some(now),
                predicted_dt: 0.05,
                screen_rect: Some(region),
                events,
                ..Default::default()
            },
            |ui| {
                terminal.show(ui, region, &style);
            },
        );
        output.textures_delta.clear();
        if let Some(req) = *terminal.scroll_req.borrow() {
            let _ = scroll_tx.send_replace(Arc::new(ScrollbackCache {
                first: 0,
                live: live_line,
                start: 0,
                rows: all_rows.clone(),
                request: Some(req),
                includes_live: true,
                supported: true,
            }));
        }
        output
    };

    run(&mut terminal, vec![]);
    let cell_width = ctx
        .fonts_mut(|fonts| fonts.glyph_width(&FontId::monospace(config.terminal.font_size), 'M'));
    let button = |pos, pressed| Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    };

    // Start dragging on live row 1 ("live-1") and drag above the top edge to auto-scroll into scrollback.
    let anchor = pos2(padding + cell_width * 5.5, padding + cell_height * 1.5);
    let above_top = pos2(padding + cell_width * 0.5, padding - cell_height * 2.0);
    run(
        &mut terminal,
        vec![Event::PointerMoved(anchor), button(anchor, true)],
    );
    run(&mut terminal, vec![Event::PointerMoved(above_top)]);
    for _ in 0..8 {
        run(&mut terminal, vec![]);
    }
    assert!(
        terminal.scroll.top.is_some(),
        "dragging above the top edge should scroll into scrollback"
    );
    let top_after_scroll = terminal.scroll.top.unwrap();
    assert!(
        top_after_scroll < live_line,
        "viewport top {top_after_scroll} should be above live line {live_line}"
    );
    assert!(
        terminal.selection.as_ref().is_some_and(|s| s.dragging),
        "selection must remain active while mouse button is held"
    );

    // Release mouse button; selection should settle with all scrolled lines through live-1.
    let settled = run(&mut terminal, vec![button(above_top, false)]);
    assert!(
        terminal.selection.as_ref().is_some_and(|s| !s.dragging),
        "selection should stop dragging on release"
    );
    let expected: String = (top_after_scroll..live_line)
        .map(|i| format!("sb-{i:02}"))
        .chain(["live-0".to_owned(), "live-1".to_owned()])
        .collect::<Vec<_>>()
        .join("\n");
    assert_eq!(
        terminal.selected_text(&screen).as_deref(),
        Some(expected.as_str())
    );
    assert_eq!(
        settled.platform_output.commands,
        vec![egui::OutputCommand::TextSelectionSettled(expected)]
    );

    // Now start dragging in scrollback and drag below the bottom edge to auto-scroll back to live.
    let sb_anchor = pos2(padding + cell_width * 0.5, padding + cell_height * 0.5);
    let below_bottom = pos2(
        padding + cell_width * 5.5,
        region.bottom() + cell_height * 2.0,
    );
    run(
        &mut terminal,
        vec![Event::PointerMoved(sb_anchor), button(sb_anchor, true)],
    );
    run(&mut terminal, vec![Event::PointerMoved(below_bottom)]);
    for _ in 0..16 {
        run(&mut terminal, vec![]);
    }
    assert_eq!(
        terminal.scroll.top, None,
        "dragging below the bottom edge should auto-scroll back to the live screen"
    );
    let settled_down = run(&mut terminal, vec![button(below_bottom, false)]);
    let expected_down: String = (top_after_scroll..live_line)
        .map(|i| format!("sb-{i:02}"))
        .chain((0..4).map(|i| format!("live-{i}")))
        .collect::<Vec<_>>()
        .join("\n");
    assert_eq!(
        terminal.selected_text(&screen).as_deref(),
        Some(expected_down.as_str())
    );
    assert_eq!(
        settled_down.platform_output.commands,
        vec![egui::OutputCommand::TextSelectionSettled(expected_down)]
    );
}

#[test]
fn drag_selection_persists_across_mouse_wheel_scrolling_and_pages() {
    let ctx = egui::Context::default();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let mut terminal = Terminal::spawn(
        runtime.handle(),
        &ctx,
        egui::ViewportId::ROOT,
        &Session {
            name: "wheel-select".into(),
            host: None,
        },
        Connection {
            target: Target::Local(PathBuf::new()),
            local_state: PathBuf::new(),
            auto_start: false,
            scrollback_lines: 300,
        },
        Launch::Attach,
    );
    let size = Size::new(4, 30).unwrap();
    let cols = size.cols().get();
    let mut parser = vt100::Parser::new(size.rows(), size.cols(), 0);
    parser.process(b"live-0\r\nlive-1\r\nlive-2\r\nlive-3\x1b[?25l");
    let screen = Arc::new(parser.screen().clone());
    let (_display_tx, display) = watch::channel(Display {
        status: Status::Attached,
        generation: 0,
        screen: Some(Arc::clone(&screen)),
        pane_id: None,
        title: String::new(),
        hyperlinks: Vec::new(),
    });
    terminal.display = display;

    let live_line: u64 = 180;
    let mut history_parser = vt100::Parser::new(std::num::NonZeroU16::MIN, size.cols(), 0);
    let all_rows: Vec<Arc<RenderedRow>> = (0..live_line)
        .map(|i| format!("row-{i:03}"))
        .chain((0..4).map(|i| format!("live-{i}")))
        .map(|text| {
            Arc::new(RenderedRow::from_basic_ansi(
                &text,
                cols,
                &mut history_parser,
            ))
        })
        .collect();
    let (scroll_tx, scroll_cache) = watch::channel(Arc::new(ScrollbackCache {
        supported: true,
        ..Default::default()
    }));
    terminal.scroll_cache = scroll_cache;

    let config = Config::default();
    let theme = config::fallback_theme(true);
    let style = Presentation {
        #[cfg(target_os = "linux")]
        batch: None,
        config: &config,
        theme,
        chrome: Chrome::new(true),
        opacity: 1.0,
        active: true,
        accept_input: true,
        find_open: false,
        pane_number: None,
        search: None,
        search_total_scrollback: None,
    };
    let cell_height =
        (config.terminal.font_size * config.terminal.line_height).max(config.terminal.font_size);
    let padding = f32::from(config.appearance.padding);
    let region = Rect::from_min_size(Pos2::ZERO, vec2(300.0, padding * 2.0 + cell_height * 4.0));
    let deliver_page = |req: ScrollRequest| {
        let target = match req.position {
            ScrollbackPosition::BeforeLive(offset) => live_line.saturating_sub(u64::from(offset)),
            ScrollbackPosition::Line(line) => line,
        }
        .clamp(0, live_line);
        let start = target.saturating_sub(u64::from(req.before));
        let end = start
            .saturating_add(u64::from(req.limit))
            .min(all_rows.len() as u64);
        let rows = all_rows[start as usize..end as usize].to_vec();
        let _ = scroll_tx.send_replace(Arc::new(ScrollbackCache {
            first: 0,
            live: live_line,
            start,
            rows,
            request: Some(req),
            includes_live: true,
            supported: true,
        }));
    };
    let mut now = 0.0_f64;
    let mut run = |terminal: &mut Terminal, events: Vec<Event>| {
        now += 0.02;
        let mut output = ctx.run_ui(
            egui::RawInput {
                focused: true,
                time: Some(now),
                predicted_dt: 0.02,
                screen_rect: Some(region),
                events,
                ..Default::default()
            },
            |ui| {
                terminal.show(ui, region, &style);
            },
        );
        output.textures_delta.clear();
        if let Some(req) = *terminal.scroll_req.borrow() {
            deliver_page(req);
        }
        output
    };

    run(&mut terminal, vec![]);
    let cell_width = ctx
        .fonts_mut(|fonts| fonts.glyph_width(&FontId::monospace(config.terminal.font_size), 'M'));
    let button = |pos, pressed| Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    };

    // Press without moving the pointer, then scroll up across multiple scrollback pages with the wheel.
    let start_pos = pos2(padding + cell_width * 5.5, padding + cell_height * 0.5);
    run(
        &mut terminal,
        vec![Event::PointerMoved(start_pos), button(start_pos, true)],
    );
    for _ in 0..55 {
        run(
            &mut terminal,
            vec![Event::MouseWheel {
                unit: MouseWheelUnit::Line,
                delta: vec2(0.0, 1.0),
                phase: egui::TouchPhase::Move,
                modifiers: Modifiers::NONE,
                source: egui::MouseWheelSource::Wheel,
            }],
        );
    }
    // Deliver any final in-flight page and release at column 0 of the top visible row.
    run(&mut terminal, vec![]);
    let top = terminal
        .scroll
        .top
        .expect("should be scrolled into history");
    assert!(
        top + 128 < live_line,
        "scrollback page ({top}..{}) should no longer include live line {live_line}",
        top + 128
    );

    let end_pos = pos2(padding + cell_width * 0.5, padding + cell_height * 0.5);
    let settled = run(
        &mut terminal,
        vec![Event::PointerMoved(end_pos), button(end_pos, false)],
    );
    let expected: String = (top..live_line)
        .map(|i| format!("row-{i:03}"))
        .chain(std::iter::once("live-0".to_owned()))
        .collect::<Vec<_>>()
        .join("\n");
    assert_eq!(
        terminal.selected_text(&screen).as_deref(),
        Some(expected.as_str())
    );
    assert_eq!(
        settled.platform_output.commands,
        vec![egui::OutputCommand::TextSelectionSettled(expected)]
    );

    // Scrolling back to live with a settled scrollback-only selection does not highlight live rows.
    terminal.select_with_drag((0, 0), (0, 6), cols, false);
    terminal.scroll.follow_live();
    let live_frame = run(&mut terminal, vec![]);
    assert!(!live_frame.shapes.iter().any(|shape| matches!(
        &shape.shape,
        egui::Shape::Rect(rect) if rect.fill == rgb(theme.foreground)
    )));
}
