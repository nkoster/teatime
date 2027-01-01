//! Coordinate focus, grid size, input, selection and painting within one terminal frame.

use std::time::Duration;

use eframe::egui::{
    self, Color32, EventFilter, FontId, Key, Rect, Response, Sense, Stroke, Ui, pos2, vec2,
};
use teatime_protocol::HyperlinkSpan;

use super::{
    Presentation, Status, Terminal, is_web_link,
    render::{
        CellGrid, CellText, RowRenderContext, cell_span_rect, render_block_cursor, render_row,
    },
    rgb,
    rows::RowSource,
    with_opacity,
};
use crate::{
    config,
    gui::theme::{self, RADIUS_MD},
};

const INACTIVE_PANE_TINT: Color32 = Color32::from_rgba_unmultiplied_const(128, 128, 128, 40);
const SCROLL_ICON_WIDTH: f32 = 26.0;
const SCROLL_LABEL_PADDING: f32 = 9.0;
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

fn cursor_visible(ctx: &egui::Context, blinking: bool) -> bool {
    if !blinking {
        return true;
    }
    // Keep the 500 ms edges fixed even when input or output repaints mid-blink.
    let phase = ctx.input(|input| input.time.fract());
    let visible = phase < 0.5;
    let next = if visible { 0.5 } else { 1.0 };
    ctx.request_repaint_after(Duration::from_secs_f64(next - phase));
    visible
}

fn paint_scroll_icon(painter: &egui::Painter, rect: Rect, chrome: theme::Chrome) {
    let divider = rect.right() - SCROLL_ICON_WIDTH;
    let y = rect.center().y;
    painter.vline(
        divider,
        y - 6.0..=y + 6.0,
        Stroke::new(1.0, chrome.edge_strong),
    );

    let x = divider + SCROLL_ICON_WIDTH * 0.5;
    let stroke = Stroke::new(1.4, chrome.text);
    let tip = pos2(x, y + 2.0);
    painter.line_segment([pos2(x, y - 5.0), tip], stroke);
    for dx in [-3.5, 3.5] {
        painter.line_segment([tip, tip + vec2(dx, -3.5)], stroke);
    }
    painter.hline(x - 4.5..=x + 4.5, y + 5.0, stroke);
}

impl Terminal {
    pub(in crate::gui) fn confirming_paste(&self) -> bool {
        self.paste.is_some()
    }

    fn scroll_button_layout(
        &self,
        painter: &egui::Painter,
    ) -> (std::sync::Arc<egui::Galley>, egui::Vec2) {
        let label = painter.layout_no_wrap(
            format!("↑ {}/{}", self.scroll.offset(), self.scroll.page.retained()),
            FontId::proportional(11.5),
            Color32::PLACEHOLDER,
        );
        let size = label.size() + vec2(2.0 * SCROLL_LABEL_PADDING + SCROLL_ICON_WIDTH, 8.0);
        (label, size)
    }

    pub(in crate::gui) fn grip_rect(&self, painter: &egui::Painter, region: Rect) -> Option<Rect> {
        let inset = region.shrink(6.);
        let grip = Rect::from_min_size(inset.right_top() - vec2(24., 0.), vec2(24., 24.));
        if !inset.contains_rect(grip)
            || (self.scroll.offset() > 0
                && grip.left() - 6. - self.scroll_button_layout(painter).1.x < inset.left())
        {
            return None;
        }
        Some(grip)
    }

    pub fn show(
        &mut self,
        ui: &mut Ui,
        region: Rect,
        style: &Presentation<'_>,
    ) -> (Response, Option<String>) {
        let response = ui.allocate_rect(region, Sense::click_and_drag());
        if style.accept_input
            && ((!style.pane_drag
                && (response.clicked()
                    || response.middle_clicked()
                    || response.secondary_clicked()
                    || response.drag_started()))
                || (style.active
                    && (style.pane_drag
                        || self.focus_pending
                        || ui.memory(|memory| memory.focused().is_none()))))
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
        let mut text = CellText::new(&font);
        #[cfg(target_os = "linux")]
        {
            text.batch = style.batch.clone();
        }
        let mut layout = CellGrid::new(
            &painter,
            region,
            style.config,
            #[cfg(target_os = "linux")]
            style.batch.as_ref(),
        );
        let desired = layout.size();
        layout.center_rows(desired, painter.pixels_per_point());
        let grid = layout.bounds / layout.scale;
        let cell = layout.step / layout.scale;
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

        let pointer = if style.pane_drag {
            None
        } else if response.clicked() || response.secondary_clicked() {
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

        if !style.pane_drag && response.hovered() {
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
            && !style.pane_drag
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
        let search = style.search.and_then(|(attachment, hits, idx)| {
            (Some(attachment) == display.attachment()).then_some((hits, idx))
        });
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
            search,
            row_links,
            hover_link: hover_link.as_ref(),
        };
        #[cfg(target_os = "linux")]
        let replayed = if let Some(batch) = &text.batch {
            use super::render::cache::{Cache, View};
            let view = View {
                atlas: batch.texture_id(),
                layout,
                region,
                theme: theme.clone(),
                reverse_selection: style.config.terminal.reverse_selection_colors,
                selection: selection_range.clone(),
                selection_origin: self
                    .selection
                    .as_ref()
                    .and_then(|s| s.visible_line(scroll_top, 0)),
                top: scroll_top,
                search: search.map(|(hits, idx)| (total_sb, hits.to_vec(), idx)),
                links: row_links
                    .iter()
                    .chain(hover_link.iter())
                    .map(|link| (link.row, link.start_col, link.end_col))
                    .collect(),
            };
            if let Some(cache) = &self.glyph_cache
                && cache.matches(screen, &self.scroll.page, &view)
            {
                cache.replay(&painter, &mut text);
                true
            } else {
                self.glyph_cache = None;
                text.recording = Some(Cache::new(screen, &self.scroll.page, view));
                false
            }
        } else {
            self.glyph_cache = None;
            false
        };
        #[cfg(not(target_os = "linux"))]
        let replayed = false;

        if !replayed {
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

            text.flush_shapes(&painter);
            #[cfg(target_os = "linux")]
            {
                self.glyph_cache = text.recording.take().map(Box::new);
            }
        }

        if scroll_offset == 0 && matches!(display.status, Status::Attached) && !screen.hide_cursor()
        {
            let (cur_row, cur_col) = screen.cursor_position();
            if cur_row < rows.get() {
                let focused = response.has_focus() && ui.input(|input| input.focused);
                if cursor_visible(ui.ctx(), focused && style.config.terminal.cursor_blink) {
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
            let top_offset = if style.find_open { 56.0 } else { 10.0 };
            let mut pill_pos = region.right_top() + vec2(-10.0, top_offset);
            if style.is_split
                && !style.find_open
                && let Some(grip) = self.grip_rect(&painter, region)
            {
                pill_pos.x = grip.left() - 6.;
            }
            let (galley, pill_size) = self.scroll_button_layout(&painter);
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
                    pill_rect.left() + SCROLL_LABEL_PADDING,
                    pill_rect.center().y - galley.size().y * 0.5,
                ),
                galley,
                chrome.text,
            );
            paint_scroll_icon(&painter, pill_rect, chrome);
            if !style.pane_drag {
                let button = ui
                    .interact(pill_rect, response.id.with("jump-live"), Sense::click())
                    .on_hover_cursor(egui::CursorIcon::PointingHand);
                if !self.scroll_hint_seen || button.is_tooltip_open() {
                    egui::Tooltip::for_enabled(&button).show(|ui| {
                        ui.label("Scroll to bottom");
                        self.scroll_hint_seen |= ui.is_visible();
                    });
                }
                if button.clicked() {
                    self.scroll.follow_live();
                    if style.active && style.accept_input {
                        response.request_focus();
                    }
                    ui.ctx().request_repaint();
                }
            }
        }

        if style.active
            && !style.pane_drag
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
}

#[cfg(test)]
mod tests;
