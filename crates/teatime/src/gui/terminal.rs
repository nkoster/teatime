use std::{io, path::PathBuf, sync::Arc, time::Duration};

use eframe::egui::{
    self, Color32, Event, FontId, Key, Modifiers, PointerButton, Pos2, Rect, Response, Sense,
    Stroke, Ui, Vec2, pos2, vec2,
};
use teatime_protocol::{
    ANSI_DISPLAY, ErrorCode, HISTORY, MAX_INPUT, MULTI_ATTACH, Message, Name, Size, invalid,
};
use tokio::{
    runtime::Handle,
    sync::{mpsc, watch},
    task::JoinHandle,
    time::{Instant, timeout_at},
};
use vt100::{Color, MouseProtocolEncoding, MouseProtocolMode, Screen};

use super::layout::Session;
use crate::{
    client::{self, Client, IO_TIMEOUT, Target, require_response},
    config::{self, Config, Theme},
    keybind::{KeyCode, KeyStroke, ModMask},
};

const INPUT_QUEUE: usize = 32;
const MAX_PASTE: usize = 64 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SearchMatch {
    pub row: u16,
    pub col: u16,
    pub len: u16,
}

#[derive(Clone, Debug)]
pub enum Status {
    Connecting,
    Attached,
    Exited(i32),
    Failed(String),
}

#[derive(Clone)]
struct Display {
    status: Status,
    screen: Option<Arc<Screen>>,
}

#[derive(Clone)]
pub struct Connection {
    pub target: Target,
    pub local_state: PathBuf,
    pub auto_start: bool,
}

impl Connection {
    pub async fn prepare(&self) -> io::Result<()> {
        if let Target::Local(path) = &self.target {
            client::start_local(path, &self.local_state, self.auto_start).await?;
        }
        Ok(())
    }

    pub async fn history(&self, name: Name, lines: u16) -> io::Result<String> {
        self.prepare().await?;
        let mut client = Client::connect_with(&self.target, ANSI_DISPLAY | HISTORY).await?;
        client.send(Message::History { name, lines }).await?;
        match client.receive().await? {
            Message::HistoryText(text) => Ok(text),
            _ => Err(invalid("unexpected scrollback response")),
        }
    }
}

pub struct Terminal {
    display: watch::Receiver<Display>,
    size: watch::Sender<Size>,
    input: mpsc::Sender<Vec<u8>>,
    worker: JoinHandle<()>,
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
            screen: None,
        });
        let (size, sizes) = watch::channel(Size::DEFAULT);
        let (input, inbox) = mpsc::channel(INPUT_QUEUE);
        let session = session.clone();
        let ctx = ctx.clone();
        let worker = runtime.spawn(async move {
            let updates = Updates {
                display: &display_tx,
                ctx: &ctx,
                viewport,
            };
            let result = drive(connection, &session, create, sizes, inbox, &updates).await;
            display_tx.send_modify(|display| {
                display.status = match result {
                    Ok(status) => Status::Exited(status),
                    Err(error) => Status::Failed(error.to_string()),
                };
            });
            ctx.request_repaint_of(viewport);
        });
        Self {
            display,
            size,
            input,
            worker,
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

    pub fn send_raw(&mut self, bytes: Vec<u8>) {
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

    pub fn search_matches(&self, query: &str) -> Vec<SearchMatch> {
        if query.is_empty() {
            return Vec::new();
        }
        let guard = self.display.borrow();
        let Some(screen) = &guard.screen else {
            return Vec::new();
        };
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
                        row,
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

    pub fn show(&mut self, ui: &mut Ui, region: Rect, style: &Presentation<'_>) -> Response {
        let response = ui.allocate_rect(region, Sense::click_and_drag());
        let display = self.display.borrow().clone();
        let theme = style.theme;
        let painter = ui.painter().with_clip_rect(region);
        painter.rect_filled(
            region,
            5,
            with_opacity(rgb(theme.background), style.opacity),
        );
        let Some(screen) = &display.screen else {
            painter.text(
                region.center(),
                egui::Align2::CENTER_CENTER,
                if matches!(display.status, Status::Connecting) {
                    "Connecting to Teatime…"
                } else {
                    "Terminal unavailable"
                },
                FontId::proportional(14.0),
                rgb(theme.foreground),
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
        let grid = region.shrink(12.0);
        let desired = Size::new(
            (grid.height() / height).floor().clamp(1.0, 120.0) as u16,
            (grid.width() / width).floor().clamp(1.0, 300.0) as u16,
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

        if response.clicked()
            || response.drag_started()
            || (style.active
                && (self.focus_pending || ui.memory(|memory| memory.focused().is_none())))
        {
            response.request_focus();
            self.focus_pending = false;
        }
        if response.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Text);
        }
        if matches!(display.status, Status::Attached) {
            self.interact(ui, &response, screen, grid, cell, style);
        }
        for row in 0..rows.get() {
            for col in 0..cols.get() {
                let Some(content) = screen.cell(row, col) else {
                    continue;
                };
                if content.is_wide_continuation() {
                    continue;
                }
                let rect = cell_rect(grid.min, cell, row, col, content.is_wide());
                if !rect.intersects(region) {
                    continue;
                }
                let selected = self
                    .range()
                    .is_some_and(|(first, last)| (first..=last).contains(&(row, col)));
                let search_hit = style.search.and_then(|(matches, active_idx)| {
                    matches.iter().enumerate().find_map(|(i, hit)| {
                        (hit.row == row && col >= hit.col && col < hit.col.saturating_add(hit.len))
                            .then_some(i == active_idx)
                    })
                });
                let mut fg = terminal_color(content.fgcolor(), theme.foreground, theme);
                let mut bg = terminal_color(content.bgcolor(), theme.background, theme);
                if content.inverse() {
                    std::mem::swap(&mut fg, &mut bg);
                }
                if let Some(is_current) = search_hit {
                    bg = if is_current {
                        rgb(theme.palette[3])
                    } else {
                        rgb(theme.palette[3]).gamma_multiply(0.45)
                    };
                    if is_current {
                        fg = rgb(theme.background);
                    }
                }
                if selected {
                    bg = rgb(theme.selection);
                }
                if selected
                    || search_hit.is_some()
                    || content.inverse()
                    || content.bgcolor() != Color::Default
                {
                    painter.rect_filled(rect, 0, bg);
                }
                if content.dim() {
                    fg = fg.gamma_multiply(0.65);
                }
                if content.has_contents() {
                    let text = painter.layout_no_wrap(content.contents().into(), font.clone(), fg);
                    let top = rect.top() + ((height - text.size().y) / 2.0).max(0.0);
                    painter.galley(pos2(rect.left(), top), text.clone(), fg);
                    if content.bold() {
                        painter.galley(pos2(rect.left() + 0.45, top), text, fg);
                    }
                    if content.underline() {
                        painter.hline(
                            rect.x_range(),
                            rect.bottom() - 2.0,
                            Stroke::new(1.0_f32, fg),
                        );
                    }
                }
            }
        }
        if matches!(display.status, Status::Attached) && !screen.hide_cursor() {
            let focused = response.has_focus() && ui.input(|input| input.focused);
            let visible = !focused
                || !style.config.terminal.cursor_blink
                || ui.input(|input| ((input.time * 2.0) as u64).is_multiple_of(2));
            if focused && style.config.terminal.cursor_blink {
                ui.ctx().request_repaint_after(Duration::from_millis(240));
            }
            if visible {
                let (row, col) = screen.cursor_position();
                let rect = cell_rect(grid.min, cell, row, col, false);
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
                            .cell(row, col)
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
        if let Some(number) = style.pane_number {
            let badge = Rect::from_center_size(region.center(), vec2(52., 52.));
            painter.rect_filled(badge, 10, rgb(theme.cursor));
            painter.text(
                badge.center(),
                egui::Align2::CENTER_CENTER,
                number.to_string(),
                FontId::monospace(26.0),
                rgb(theme.background),
            );
        }
        if let Some(message) = self.input_notice {
            painter.text(
                region.right_bottom() - vec2(12., 10.),
                egui::Align2::RIGHT_BOTTOM,
                message,
                FontId::proportional(12.),
                rgb(theme.palette[3]),
            );
        }
        if self.paste.is_some() && style.active {
            egui::Window::new("Paste multiple lines?")
                .id(response.id.with("paste"))
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
                .show(ui.ctx(), |ui| {
                    ui.label("The shell may execute pasted commands.");
                    ui.horizontal(|ui| {
                        if ui.button("Cancel").clicked() {
                            self.paste = None;
                        }
                        if ui.button("Paste").clicked()
                            && let Some(paste) = self.paste.take()
                        {
                            self.finish_paste(screen, paste);
                            response.request_focus();
                        }
                    });
                });
        }
        response
    }

    fn interact(
        &mut self,
        ui: &mut Ui,
        response: &Response,
        screen: &Screen,
        grid: Rect,
        cell: Vec2,
        style: &Presentation<'_>,
    ) {
        let config = style.config;
        let position = |pointer: Pos2| {
            let (rows, cols) = screen.size();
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
        let tracking = screen.mouse_protocol_mode() != MouseProtocolMode::None;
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
            self.copy(ui, screen);
        }
        let focused = response.has_focus() && self.paste.is_none() && style.accept_input;
        let mut alt_text = false;
        for event in events {
            match event {
                Event::PointerButton {
                    pos,
                    button,
                    pressed,
                    modifiers,
                } if tracking && !modifiers.shift && grid.contains(pos) => {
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
                Event::PointerMoved(pos) if tracking && !shift && grid.contains(pos) => {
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
                } if tracking && !modifiers.shift && response.hovered() && delta.y != 0.0 => {
                    if let Some(pos) = ui.input(|input| input.pointer.hover_pos()) {
                        self.send(mouse_bytes(
                            screen,
                            if delta.y > 0.0 { 64 } else { 65 },
                            position(pos),
                            true,
                            modifiers,
                        ));
                    }
                }
                Event::Text(text) if focused => {
                    let mut bytes = if alt_text { vec![0x1b] } else { Vec::new() };
                    bytes.extend(text.into_bytes());
                    self.send(bytes);
                    alt_text = false;
                }
                Event::Ime(egui::ImeEvent::Commit(text)) if focused => self.send(text.into_bytes()),
                Event::Paste(text) if focused => {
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
                Event::Copy if focused => self.copy(ui, screen),
                Event::Key {
                    key,
                    pressed: true,
                    modifiers,
                    ..
                } if focused => {
                    if key == Key::Copy {
                        self.copy(ui, screen);
                    } else if key == Key::Paste {
                        self.trigger_paste(ui);
                    } else if let Some(bytes) = key_bytes(screen, key, modifiers) {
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
        if bytes.is_empty() {
            return;
        }
        if let Some(request) = &mut self.clipboard {
            if request.after.len() + bytes.len() <= MAX_PASTE {
                request.after.extend(bytes);
            } else {
                self.input_notice = Some("Terminal input queue is busy");
            }
            return;
        }
        self.input_notice = if self.input.try_send(bytes).is_err() {
            Some("Terminal input queue is busy")
        } else {
            None
        };
    }

    fn range(&self) -> Option<((u16, u16), (u16, u16))> {
        self.selection
            .map(|(anchor, end)| (anchor.min(end), anchor.max(end)))
    }

    fn copy(&self, ui: &Ui, screen: &Screen) {
        if let Some(((r1, c1), (r2, c2))) = self.range() {
            ui.ctx()
                .copy_text(screen.contents_between(r1, c1, r2, c2 + 1));
        }
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        self.worker.abort();
    }
}

pub struct Presentation<'a> {
    pub config: &'a Config,
    pub theme: &'a Theme,
    pub opacity: f32,
    pub active: bool,
    pub accept_input: bool,
    pub pane_number: Option<usize>,
    pub search: Option<(&'a [SearchMatch], usize)>,
}

async fn drive(
    connection: Connection,
    session: &Session,
    create: bool,
    mut sizes: watch::Receiver<Size>,
    mut input: mpsc::Receiver<Vec<u8>>,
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
    let mut client =
        Client::connect_negotiated(&connection.target, ANSI_DISPLAY, MULTI_ATTACH, IO_TIMEOUT)
            .await?;
    let size = *sizes.borrow_and_update();
    client.send(Message::Attach { name, size }).await?;
    let initial = client.receive().await?;
    let valid_size = match &initial {
        Message::Snapshot {
            seq: 0,
            size: actual,
            ..
        } if client.supports(MULTI_ATTACH) => {
            actual.rows() <= size.rows() && actual.cols() <= size.cols()
        }
        Message::Snapshot {
            seq: 0,
            size: actual,
            ..
        } => *actual == size,
        _ => false,
    };
    if !valid_size {
        return Err(invalid(
            "expected an initial snapshot at the requested size",
        ));
    }
    let mut projection = Projection::new();
    projection.apply(initial)?;
    updates.publish(&projection);
    let mut deadline = None;
    loop {
        tokio::select! {
            changed = sizes.changed() => {
                if changed.is_err() { return Ok(0); }
                let size = *sizes.borrow_and_update();
                client.send(Message::Resize(size)).await?;
            }
            bytes = input.recv() => {
                let Some(bytes) = bytes else { return Ok(0); };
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
                    frame => { projection.apply(frame)?; updates.publish(&projection); }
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
    fn publish(&self, projection: &Projection) {
        self.display.send_replace(Display {
            status: Status::Attached,
            screen: Some(Arc::new(projection.parser.screen().clone())),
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
}
