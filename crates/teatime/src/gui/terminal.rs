//! Per-pane terminal state, attachment identity and the client projection of server updates.

mod connection;
mod input;
mod render;
mod rows;
mod scrollback;
mod selection;
mod view;

use std::{
    io,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

use eframe::egui::{self, Color32};
use teatime_protocol::{
    HyperlinkSpan, Message, PaneTarget, SearchHit, Size, invalid, validate_hyperlink_uri,
};
use tokio::{
    sync::{mpsc, watch},
    task::JoinHandle,
};
use vt100::Screen;

use super::theme::Chrome;
use crate::config::{self, Config, Theme};
use input::{ClipboardRequest, Paste};
use scrollback::{ScrollRequest, ScrollViewport, ScrollbackCache};
use selection::Selection;

pub use connection::{Connection, Launch};
pub use input::egui_key_stroke;

pub(super) fn fits_cell(
    painter: &egui::Painter,
    region: egui::Rect,
    config: &Config,
    #[cfg(target_os = "linux")] batch: Option<&super::freetype::Batch>,
) -> bool {
    let grid = render::CellGrid::new(
        painter,
        region,
        config,
        #[cfg(target_os = "linux")]
        batch,
    );
    grid.bounds.width() >= grid.step.x && grid.bounds.height() >= grid.step.y
}

const INPUT_QUEUE: usize = 32;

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
    pane_id: u32,
}

impl Attachment {
    pub fn target(self) -> PaneTarget {
        PaneTarget::Pane(self.pane_id)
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
            pane_id: self.pane_id?,
        })
    }
}

struct Projection {
    parser: vt100::Parser,
    sequence: Option<u64>,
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

    fn publish_initial(&self, projection: &Projection, pane_id: u32) -> u64 {
        self.display.send_modify(|display| {
            display.status = Status::Attached;
            display.generation = NEXT_GENERATION.fetch_add(1, Ordering::Relaxed);
            display.screen = Some(Arc::new(projection.parser.screen().clone()));
            display.pane_id = Some(pane_id);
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

pub struct Terminal {
    #[cfg(target_os = "linux")]
    glyph_cache: Option<Box<render::cache::Cache>>,
    display: watch::Receiver<Display>,
    resolved_name: watch::Receiver<Option<String>>,
    size: watch::Sender<Size>,
    input: mpsc::Sender<(u64, Vec<u8>)>,
    generation: u64,
    worker: JoinHandle<()>,
    scroll_worker: JoinHandle<()>,
    scroll_req: watch::Sender<Option<ScrollRequest>>,
    scroll_cache: watch::Receiver<Arc<ScrollbackCache>>,
    scroll: ScrollViewport,
    scroll_hint_seen: bool,
    focus_pending: bool,
    selection: Option<Selection>,
    drag_scroll_fraction: f32,
    alternate_scroll_fraction: f32,
    paste: Option<Paste>,
    clipboard: Option<ClipboardRequest>,
    input_notice: Option<&'static str>,
    last_mouse: Option<(u16, u16)>,
}

impl Terminal {
    pub fn status(&self) -> Status {
        self.display.borrow().status.clone()
    }

    pub fn pane_id(&self) -> Option<u32> {
        self.display.borrow().pane_id
    }

    pub fn resolved_name(&self) -> Option<String> {
        self.resolved_name.borrow().clone()
    }

    pub fn attachment(&self) -> Option<Attachment> {
        self.display.borrow().attachment()
    }

    fn sync_attachment(&mut self, display: &Display) {
        if self.generation != display.generation {
            self.generation = display.generation;
            self.alternate_scroll_fraction = 0.0;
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
    pub pane_drag: bool,
    pub is_split: bool,
    pub find_open: bool,
    pub pane_number: Option<usize>,
    pub search: Option<(Attachment, &'a [SearchMatch], usize)>,
    pub search_total_scrollback: Option<u32>,
}

pub(super) fn is_web_link(uri: &str) -> bool {
    (uri.starts_with("https://") || uri.starts_with("http://")) && validate_hyperlink_uri(uri)
}

pub fn rgb(color: config::Rgb) -> Color32 {
    let [r, g, b] = color.0;
    Color32::from_rgb(r, g, b)
}

pub fn with_opacity(color: Color32, opacity: f32) -> Color32 {
    Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), (opacity * 255.0) as u8)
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
    fn daemon_snapshots_preserve_the_displayed_buffer() {
        let size = Size::new(4, 20).unwrap();
        let mut daemon = teatimed::terminal::Terminal::new(size);
        let mut projection = Projection::new();
        daemon.advance(b"shell\r\nprompt", false);
        for (seq, input, contents, alternate) in [
            (0, "", "shell\nprompt", false),
            (1, "\x1b[?1049h\x1b[?1hpage\r\ntwo", "page\ntwo", true),
            (2, "\x1b[?1l\x1b[?1049l", "shell\nprompt", false),
        ] {
            let ansi = if seq == 0 {
                daemon.snapshot()
            } else {
                let (full, ansi) = daemon.advance(input.as_bytes(), true).unwrap();
                assert!(full);
                ansi
            };
            let frame = Message::Snapshot { seq, size, ansi }.encode().unwrap();
            let message = Message::decode_with_capabilities(
                &frame[4..],
                teatime_protocol::Incoming::Responses,
                teatime_protocol::ALTERNATE_SCREEN,
            )
            .unwrap();
            projection.apply(message).unwrap();
            let screen = projection.parser.screen();
            assert_eq!(screen.contents(), contents);
            assert_eq!(screen.application_cursor(), alternate);
            assert_eq!(screen.alternate_screen(), alternate);
        }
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
}
