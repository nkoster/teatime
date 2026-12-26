//! One pane's ordered FreeType draws. Retain neither old screens and textures
//! nor egui galleys, whose font atlas coordinates can change between frames.

use std::{
    ops::RangeInclusive,
    sync::{Arc, Weak},
};

use super::{CellGrid, CellText, paint_cell_graphic};
use crate::{
    config::Theme,
    gui::{
        freetype::Style,
        terminal::{ScrollbackCache, SearchMatch},
    },
};
use eframe::egui::{self, Color32, Rect, Shape};
use vt100::Screen;

const MAX_INSTANCE_BYTES: usize = 2 * 1024 * 1024;
const MAX_COMMANDS: usize = 4096;

#[derive(PartialEq)]
pub(in crate::gui::terminal) struct View {
    pub atlas: egui::TextureId,
    pub layout: CellGrid,
    pub region: Rect,
    pub theme: Theme,
    pub reverse_selection: bool,
    pub selection: Option<RangeInclusive<(u64, u16)>>,
    pub selection_origin: Option<u64>,
    pub top: Option<u64>,
    pub search: Option<(u32, Vec<SearchMatch>, usize)>,
    pub links: Vec<(u16, u16, u16)>,
}

pub(in crate::gui::terminal) struct Cache {
    screen: Weak<Screen>,
    page: Weak<ScrollbackCache>,
    view: View,
    commands: Vec<Draw>,
    bytes: usize,
}

pub(super) enum Draw {
    Background(Rect, Color32),
    Glyphs(Arc<Vec<u8>>),
    Decoration(Shape),
    // Resolve egui layouts afresh, with the original cell's clip.
    Special(Rect, String, Style),
}

impl Cache {
    pub(in crate::gui::terminal) fn new(
        screen: &Arc<Screen>,
        page: &Arc<ScrollbackCache>,
        view: View,
    ) -> Self {
        Self {
            screen: Arc::downgrade(screen),
            page: Arc::downgrade(page),
            view,
            commands: Vec::new(),
            bytes: 0,
        }
    }

    pub(in crate::gui::terminal) fn matches(
        &self,
        screen: &Arc<Screen>,
        page: &Arc<ScrollbackCache>,
        view: &View,
    ) -> bool {
        self.screen.as_ptr() == Arc::as_ptr(screen)
            && self.page.as_ptr() == Arc::as_ptr(page)
            && &self.view == view
    }

    pub(in crate::gui::terminal) fn replay(
        &self,
        painter: &egui::Painter,
        text: &mut CellText<'_>,
    ) {
        for command in &self.commands {
            match command {
                Draw::Background(rect, color) => {
                    painter.rect_filled(*rect, 0, *color);
                }
                Draw::Glyphs(bytes) => {
                    if let Some(batch) = &text.batch {
                        batch.paint(painter, bytes.clone());
                    }
                }
                Draw::Decoration(shape) => {
                    painter.add(shape.clone());
                }
                Draw::Special(rect, contents, style) => {
                    if !paint_cell_graphic(
                        painter,
                        *rect,
                        contents,
                        text.font,
                        style.color,
                        style.bold,
                        style.italic,
                    ) {
                        text.paint_fallback(painter, *rect, contents, *style);
                    }
                }
            }
        }
    }
}

impl CellText<'_> {
    pub(super) fn record(&mut self, draw: impl FnOnce() -> Draw) {
        let Some(cache) = &mut self.recording else {
            return;
        };
        let draw = draw();
        if let Draw::Glyphs(bytes) = &draw {
            cache.bytes += bytes.capacity();
        }
        if cache.bytes > MAX_INSTANCE_BYTES || cache.commands.len() == MAX_COMMANDS {
            // Continue drawing the entire frame, discarding the partial recording.
            self.recording = None;
        } else {
            cache.commands.push(draw);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::{FontId, TextureId, vec2};

    fn view() -> View {
        View {
            atlas: TextureId::Managed(1),
            layout: CellGrid {
                bounds: Rect::EVERYTHING,
                step: vec2(9., 18.),
                scale: 1.,
            },
            region: Rect::EVERYTHING,
            theme: crate::config::fallback_theme(true).clone(),
            reverse_selection: false,
            selection: None,
            selection_origin: None,
            top: None,
            search: None,
            links: vec![],
        }
    }

    #[test]
    fn only_identical_screen_page_and_view_can_replay() {
        let screen = Arc::new(vt100::Parser::default().screen().clone());
        let page = Arc::new(ScrollbackCache::default());
        let cache = Cache::new(&screen, &page, view());
        assert!(cache.matches(&screen, &page, &view()));
        assert!(!cache.matches(&Arc::new((*screen).clone()), &page, &view()));
        assert!(!cache.matches(&screen, &Arc::new((*page).clone()), &view()));
        let changes: &[fn(&mut View)] = &[
            |v| v.atlas = TextureId::Managed(2),
            |v| v.layout.scale = 1.25,
            |v| v.layout.bounds.min.x = 2.,
            |v| v.region.max.y = 640.,
            |v| v.top = Some(3),
            |v| v.selection = Some((1, 2)..=(2, 4)),
            |v| v.selection_origin = Some(0),
            |v| v.reverse_selection = true,
            |v| v.links.push((2, 3, 5)),
            |v| {
                v.search = Some((
                    20,
                    vec![SearchMatch {
                        line: 21,
                        col: 0,
                        len: 5,
                    }],
                    0,
                ))
            },
            |v| v.theme.palette.swap(1, 2),
        ];
        for change in changes {
            let mut changed = view();
            change(&mut changed);
            assert!(!cache.matches(&screen, &page, &changed));
        }
    }

    #[test]
    fn cache_drops_the_entire_recording_on_either_limit() {
        let screen = Arc::new(vt100::Parser::default().screen().clone());
        let page = ScrollbackCache::empty();
        let font = FontId::monospace(14.);
        let mut text = CellText::new(&font);
        text.recording = Some(Cache::new(&screen, &page, view()));
        let bytes = Arc::new(Vec::with_capacity(MAX_INSTANCE_BYTES));
        text.record(|| Draw::Glyphs(bytes.clone()));
        assert_eq!(Arc::strong_count(&bytes), 2);
        text.record(|| Draw::Glyphs(Arc::new(vec![0; 28])));
        assert!(text.recording.is_none());
        assert_eq!(Arc::strong_count(&bytes), 1);

        text.recording = Some(Cache::new(&screen, &page, view()));
        for _ in 0..MAX_COMMANDS {
            text.record(|| Draw::Background(Rect::ZERO, Color32::WHITE));
        }
        assert!(text.recording.is_some());
        text.record(|| Draw::Decoration(Shape::Noop));
        assert!(text.recording.is_none());
    }
}
