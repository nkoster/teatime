//! Translate terminal events, clipboard requests and dropped files into queued input.

use std::{path::Path, time::Duration};

use eframe::egui::{self, Event, Key, Modifiers, PointerButton, Response, Ui};
use teatime_protocol::ScrollbackPosition;
use tokio::time::Instant;
use vt100::{MouseProtocolEncoding, MouseProtocolMode, Screen};

use super::{
    Presentation, ScrollbackCache, Status, Terminal, render::CellGrid, scrollback::wheel_rows,
};
use crate::{
    config::Config,
    keybind::{KeyCode, KeyStroke, ModMask},
};

const MAX_PASTE: usize = 64 * 1024;

pub(super) struct ClipboardRequest {
    started: Instant,
    after: Vec<u8>,
}

pub(super) struct Paste {
    pub(super) text: String,
    after: Vec<u8>,
}

impl Terminal {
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

    pub fn mouse_tracking_active(&self) -> bool {
        self.display
            .borrow()
            .screen
            .as_ref()
            .is_some_and(|s| s.mouse_protocol_mode() != MouseProtocolMode::None)
    }

    pub(super) fn interact(
        &mut self,
        ui: &mut Ui,
        response: &Response,
        screen: &Screen,
        cache: &ScrollbackCache,
        layout: CellGrid,
        style: &Presentation<'_>,
    ) {
        // Raw mouse reports bypass egui widget ownership. All panes must
        // ignore the reserved gesture, including the release frame.
        let pointer_input = style.accept_input && !style.pane_drag;
        let config = style.config;
        let (rows, cols) = screen.size();
        let grid = layout.bounds / layout.scale;
        let cell = layout.step / layout.scale;
        let position = |pointer| layout.clamped_position(pointer, screen);
        let events = ui.input(|input| input.events.clone());
        let tracking_requested = screen.mouse_protocol_mode() != MouseProtocolMode::None;
        let tracking = config.terminal.mouse_reporting && tracking_requested;
        let report_right_click = config.terminal.mouse_reporting_right_click;
        let shift = ui.input(|input| input.modifiers.shift);
        let primary = PointerButton::Primary;
        let primary_down = ui.input(|input| input.pointer.primary_down());
        let allow_select = pointer_input && self.paste.is_none() && (!tracking || shift);
        let active_drag = !style.pane_drag && self.selection.as_ref().is_some_and(|s| s.dragging);
        let alternate_scroll = screen.alternate_screen()
            && config.terminal.mouse_reporting
            && !tracking_requested
            && pointer_input
            && !primary_down
            && !active_drag;
        if !alternate_scroll || self.paste.is_some() || self.clipboard.is_some() {
            self.alternate_scroll_fraction = 0.0;
        }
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
        let mut events = events.into_iter().peekable();
        while let Some(event) = events.next() {
            let focused =
                style.active && response.has_focus() && self.paste.is_none() && style.accept_input;
            match event {
                Event::PointerButton {
                    pos,
                    button,
                    pressed,
                    modifiers,
                } if pointer_input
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
                        && pointer_input
                        && self.paste.is_none() =>
                {
                    self.paste_text(screen, text, Vec::new(), config);
                }
                Event::PointerMoved(pos)
                    if pointer_input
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
                } if pointer_input
                    && (response.hovered()
                        || response.dragged_by(primary)
                        || self.selection.as_ref().is_some_and(|s| s.dragging))
                    && delta.is_finite()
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
                    } else if alternate_scroll
                        && modifiers.is_none()
                        && !drag_active
                        && self.paste.is_none()
                        && self.clipboard.is_none()
                        && self.scroll.requested.is_none()
                        && response.hovered()
                        && ui.input(|i| i.pointer.hover_pos().is_some_and(|pos| grid.contains(pos)))
                    {
                        let lines = wheel_rows(unit, delta.y, cell.y, rows.get());
                        self.send_wheel_keys(screen, lines);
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
                Event::Paste(text) if focused && !style.pane_drag => {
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
                        if !style.pane_drag {
                            self.trigger_paste(ui);
                        }
                    } else if let Some(bytes) = key_bytes(screen, key, modifiers) {
                        if (modifiers.alt || modifiers.ctrl)
                            && (screen.disambiguate_keys() || screen.modify_other_keys() > 0)
                            && let Some(ascii) = ascii_key(key).filter(|a| (32..127).contains(a))
                            && let Some(Event::Text(text)) = events.peek()
                        {
                            // Preserve composed and AltGr text. Consume only the
                            // matching printable echo of the encoded chord.
                            if !text.as_bytes().eq_ignore_ascii_case(&[ascii]) {
                                alt_text = false;
                                continue;
                            }
                            events.next();
                        }
                        self.send_raw(bytes);
                        alt_text = false;
                    } else {
                        alt_text = modifiers.alt && !modifiers.ctrl && !modifiers.command;
                    }
                }
                _ => {}
            }
        }
        if style.active && pointer_input && self.paste.is_none() {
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

    fn send_wheel_keys(&mut self, screen: &Screen, lines: f32) {
        // Unlike primary scrollback, motion in either direction can start at the live edge.
        let limit = f32::from(screen.size().0.get());
        let accumulated = (self.alternate_scroll_fraction + lines).clamp(-limit, limit);
        self.alternate_scroll_fraction = accumulated.fract();
        let count = accumulated.abs() as usize;
        if count == 0 {
            return;
        }
        let key = if accumulated > 0.0 {
            Key::ArrowUp
        } else {
            Key::ArrowDown
        };
        if let Some(bytes) = key_bytes(screen, key, Modifiers::NONE) {
            self.send(bytes.repeat(count));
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

    pub(super) fn finish_paste(&mut self, screen: &Screen, paste: Paste) {
        self.clear_selection();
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

fn ascii_key(key: Key) -> Option<u8> {
    match egui_key_stroke(key, Modifiers::NONE)?.key {
        KeyCode::Enter => Some(13),
        KeyCode::Tab => Some(9),
        KeyCode::Backspace => Some(127),
        KeyCode::Escape => Some(27),
        KeyCode::Space => Some(b' '),
        KeyCode::Char(ch) if ch.is_ascii() => Some(ch.to_ascii_lowercase() as u8),
        _ => None,
    }
}

fn key_bytes(screen: &Screen, key: Key, modifiers: Modifiers) -> Option<Vec<u8>> {
    let code =
        1 + u8::from(modifiers.shift) + 2 * u8::from(modifiers.alt) + 4 * u8::from(modifiers.ctrl);
    let altered = code != 1;
    let kitty = screen.disambiguate_keys();
    let level = screen.modify_other_keys();
    if kitty || level != 0 {
        if let Some(ascii) = ascii_key(key)
            && let Some(sequence) =
                screen.enhanced_key(ascii, modifiers.shift, modifiers.alt, modifiers.ctrl)
        {
            return Some(sequence.into_bytes());
        }
        if altered {
            let number = match key {
                Key::Insert => Some(2),
                Key::Delete => Some(3),
                Key::PageUp => Some(5),
                Key::PageDown => Some(6),
                Key::F3 if kitty => Some(13),
                Key::F5 => Some(15),
                Key::F6 => Some(17),
                Key::F7 => Some(18),
                Key::F8 => Some(19),
                Key::F9 => Some(20),
                Key::F10 => Some(21),
                Key::F11 => Some(23),
                Key::F12 => Some(24),
                _ => None,
            };
            if let Some(number) = number {
                return Some(format!("\x1b[{number};{code}~").into_bytes());
            }
        }
    }
    let suffix = match key {
        Key::ArrowUp => Some('A'),
        Key::ArrowDown => Some('B'),
        Key::ArrowRight => Some('C'),
        Key::ArrowLeft => Some('D'),
        Key::Home => Some('H'),
        Key::End => Some('F'),
        Key::F1 if kitty || (level > 0 && altered) => Some('P'),
        Key::F2 if kitty || (level > 0 && altered) => Some('Q'),
        Key::F3 if level > 0 && altered => Some('R'),
        Key::F4 if kitty || (level > 0 && altered) => Some('S'),
        _ => None,
    };
    if let Some(suffix) = suffix {
        if altered {
            return Some(format!("\x1b[1;{code}{suffix}").into_bytes());
        }
        return Some(
            format!(
                "\x1b{}{suffix}",
                if screen.application_cursor() && !kitty {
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
        Key::F3 if kitty => b"\x1b[13~",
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
    use teatime_protocol::Size;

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
    fn enhanced_keys_respect_modes_precedence_and_reset() {
        let mut parser = vt100::Parser::new(Size::DEFAULT.rows(), Size::DEFAULT.cols(), 0);
        let check = |s: &Screen, k, m, expected: &[u8]| {
            assert_eq!(key_bytes(s, k, m).as_deref(), Some(expected))
        };
        parser.process(b"\x1b[>4;1m");
        check(parser.screen(), Key::Tab, Modifiers::ALT, b"\x1b[27;3;9~");
        check(parser.screen(), Key::C, Modifiers::CTRL, b"\x03");
        parser.process(b"\x1b[>4;2m");
        check(parser.screen(), Key::Tab, Modifiers::SHIFT, b"\x1b[27;2;9~");
        check(parser.screen(), Key::C, Modifiers::CTRL, b"\x1b[27;5;99~");
        parser.process(b"\x1b[>1u");
        check(parser.screen(), Key::C, Modifiers::CTRL, b"\x1b[99;5u");
        check(
            parser.screen(),
            Key::OpenBracket,
            Modifiers::ALT,
            b"\x1b[91;3u",
        );
        check(parser.screen(), Key::Escape, Modifiers::NONE, b"\x1b[27;1u");
        check(parser.screen(), Key::Enter, Modifiers::NONE, b"\r");
        check(parser.screen(), Key::Enter, Modifiers::SHIFT, b"\x1b[13;2u");
        check(parser.screen(), Key::F3, Modifiers::ALT, b"\x1b[13;3~");
        assert_eq!(key_bytes(parser.screen(), Key::A, Modifiers::SHIFT), None);
        parser.process(b"\x1b[<u");
        check(parser.screen(), Key::C, Modifiers::CTRL, b"\x1b[27;5;99~");
        parser.process(b"\x1b[>4m");
        check(parser.screen(), Key::C, Modifiers::CTRL, b"\x03");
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
}
