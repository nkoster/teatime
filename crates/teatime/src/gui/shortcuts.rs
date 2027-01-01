//! Resolve shortcut hints and consume bound keys before terminal input and widget focus traversal.

use std::{
    collections::BTreeMap,
    time::{Duration, Instant},
};

use eframe::egui::{self, Event, Key};

use super::{App, terminal::egui_key_stroke};
use crate::{
    action::Action,
    config::Config,
    keybind::{BindingSource, DispatchResult, KeyCode, KeyDispatcher, KeyStroke, ModMask},
};

pub(super) fn build_dispatcher(config: &Config) -> KeyDispatcher {
    let active = config.active_bindings(None).unwrap_or_default();
    KeyDispatcher::new(
        active,
        Duration::from_millis(config.keybindings.prefix_timeout_ms),
    )
}

fn dispatch_egui_events(
    dispatcher: &mut KeyDispatcher,
    events: &mut Vec<Event>,
    now: Instant,
) -> (Vec<Action>, bool) {
    let mut matched = Vec::new();
    let mut swallow_text = false;
    let mut request_repaint = false;
    let mut remaining = Vec::with_capacity(events.len());
    for event in std::mem::take(events) {
        if matched
            .last()
            .is_some_and(|action| !updates_pane_focus(action))
        {
            if swallow_text && matches!(event, Event::Text(_)) {
                swallow_text = false;
                continue;
            }
            swallow_text = false;
            remaining.push(event);
            continue;
        }
        match &event {
            Event::Text(text) if dispatcher.is_prefix_active(now) && text.chars().count() == 1 => {
                if let Some(ch) = text.chars().next()
                    && !ch.is_control()
                    && !ch.is_whitespace()
                {
                    let normalized = if ch.is_ascii_lowercase() {
                        ch.to_ascii_uppercase()
                    } else {
                        ch
                    };
                    let stroke = KeyStroke {
                        mods: ModMask::NONE,
                        key: KeyCode::Char(normalized),
                    };
                    match dispatcher.handle(stroke, now) {
                        DispatchResult::Action(action) => {
                            matched.push(action);
                            continue;
                        }
                        DispatchResult::Cancelled => continue,
                        DispatchResult::PendingPrefix(_) => {
                            request_repaint = true;
                            continue;
                        }
                        DispatchResult::Passthrough => {}
                    }
                }
                remaining.push(event);
            }
            Event::Key {
                key,
                pressed: true,
                modifiers,
                ..
            } => {
                swallow_text = false;
                let is_prefix = dispatcher.is_prefix_active(now);
                // In prefix mode, let bare printable characters be matched via Event::Text
                // so shifted punctuation like %, ", !, & works across keyboard layouts.
                let defer_to_text = is_prefix
                    && !modifiers.ctrl
                    && !modifiers.mac_cmd
                    && !modifiers.alt
                    && matches!(
                        egui_key_stroke(*key, *modifiers).map(|s| s.key),
                        Some(KeyCode::Char(_))
                    );
                if defer_to_text {
                    continue;
                }
                if let Some(stroke) = egui_key_stroke(*key, *modifiers) {
                    let printable = matches!(stroke.key, KeyCode::Char(_));
                    match dispatcher.handle(stroke, now) {
                        DispatchResult::Action(action) => {
                            matched.push(action);
                            swallow_text = printable;
                            continue;
                        }
                        DispatchResult::PendingPrefix(_) => {
                            swallow_text = printable;
                            request_repaint = true;
                            continue;
                        }
                        DispatchResult::Cancelled => {
                            swallow_text = printable;
                            continue;
                        }
                        DispatchResult::Passthrough => {}
                    }
                }
                remaining.push(event);
            }
            Event::Text(_) if swallow_text => {
                swallow_text = false;
            }
            _ => {
                swallow_text = false;
                remaining.push(event);
            }
        }
    }
    *events = remaining;
    (matched, request_repaint)
}

pub(super) fn updates_pane_focus(action: &Action) -> bool {
    matches!(
        action,
        Action::PaneSplit { .. }
            | Action::PaneFocus { .. }
            | Action::PaneFocusNext
            | Action::PaneFocusPrevious
            | Action::PaneGoTo { index: Some(_) }
            | Action::TabLast
    )
}

fn action_hint_key(action: &Action) -> String {
    match action {
        Action::PaneSplit {
            direction,
            host: None,
        } => format!("pane.split:{direction:?}"),
        Action::PaneFocus { direction } => format!("pane.focus:{direction:?}"),
        Action::PaneMove { direction } => format!("pane.move:{direction:?}"),
        Action::PaneResize { direction } => format!("pane.resize:{direction:?}"),
        Action::PaneClose { kill } => format!("pane.close:{kill}"),
        Action::TabMove { direction } => format!("client.tab.move:{direction:?}"),
        other => other.name().to_owned(),
    }
}

pub(super) fn build_shortcut_hints(config: &Config) -> BTreeMap<String, String> {
    let mut ranked: BTreeMap<String, ((bool, bool), String)> = BTreeMap::new();
    for binding in config.active_bindings(None).unwrap_or_default() {
        let key = action_hint_key(&binding.action);
        let is_user = matches!(binding.source, BindingSource::File { .. })
            || config
                .keybindings
                .bindings
                .iter()
                .any(|entry| entry.enabled && entry.keys == binding.keys);
        let rank = (is_user, binding.sequence.len() == 1);
        match ranked.get(&key) {
            Some((existing_rank, _)) if *existing_rank >= rank => {}
            _ => {
                ranked.insert(key, (rank, binding.expanded_keys()));
            }
        }
    }
    ranked.into_iter().map(|(k, (_, v))| (k, v)).collect()
}

pub(super) fn hint_for<'a>(
    hints: &'a BTreeMap<String, String>,
    action: &Action,
) -> Option<&'a str> {
    hints.get(&action_hint_key(action)).map(String::as_str)
}

impl App {
    pub(super) fn consume_keyboard(&mut self, ctx: &egui::Context, window_id: u64) -> Vec<Action> {
        let now = Instant::now();
        // If pane-go-to overlay is open in this window, intercept 1..9 or Escape.
        if self.pane_overlay == Some(window_id) {
            let mut chosen = None;
            let mut cancel = false;
            ctx.input_mut(|input| {
                input.events.retain(|event| match event {
                    Event::Key {
                        key: Key::Escape,
                        pressed: true,
                        ..
                    } => {
                        cancel = true;
                        false
                    }
                    Event::Text(text) if text.len() == 1 => {
                        if let Some(d) = text.chars().next().and_then(|c| c.to_digit(10))
                            && (1..=9).contains(&d)
                        {
                            chosen = Some(d as usize);
                            return false;
                        }
                        true
                    }
                    Event::Key { pressed: true, .. } => false,
                    _ => true,
                });
            });
            if cancel {
                self.pane_overlay = None;
                return Vec::new();
            }
            if let Some(idx) = chosen {
                self.pane_overlay = None;
                return vec![Action::PaneGoTo { index: Some(idx) }];
            }
            return Vec::new();
        }

        // Do not hijack typing inside modals or the find bar.
        if self.popup.is_some()
            || self
                .find
                .as_ref()
                .is_some_and(|find| find.window_id == window_id)
        {
            return Vec::new();
        }

        let prefix_active = self.dispatcher.is_prefix_active(now);
        if prefix_active {
            ctx.request_repaint_after(Duration::from_millis(80));
        }

        let (matched, request_repaint) = ctx
            .input_mut(|input| dispatch_egui_events(&mut self.dispatcher, &mut input.events, now));
        if request_repaint {
            ctx.request_repaint_after(Duration::from_millis(80));
        }
        matched
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::action::SplitDirection;

    #[test]
    fn shortcut_hints_resolve_active_bindings() {
        let mut config = Config::default();
        let hints = build_shortcut_hints(&config);
        assert_eq!(
            hint_for(&hints, &Action::ClipboardCopy),
            Some("Ctrl+Shift+C")
        );
        assert_eq!(hint_for(&hints, &Action::FindOpen), Some("Ctrl+Shift+F"));
        assert_eq!(
            hint_for(&hints, &Action::SidebarToggle),
            Some("Ctrl+Shift+B")
        );
        // Direct Terminator single-chord shortcuts take priority over Prefix chords.
        assert_eq!(
            hint_for(
                &hints,
                &Action::PaneSplit {
                    direction: SplitDirection::Right,
                    host: None,
                }
            ),
            Some("Ctrl+Shift+E")
        );
        assert_eq!(
            hint_for(
                &hints,
                &Action::PaneSplit {
                    direction: SplitDirection::Down,
                    host: None,
                }
            ),
            Some("Ctrl+Shift+O")
        );
        assert_eq!(
            hint_for(
                &hints,
                &Action::PaneSplit {
                    direction: SplitDirection::Auto,
                    host: None,
                }
            ),
            Some("Ctrl+Shift+A")
        );
        assert_eq!(hint_for(&hints, &Action::PaneZoom), Some("Ctrl+Shift+X"));
        assert_eq!(
            hint_for(&hints, &Action::PaneClose { kill: false }),
            Some("Ctrl+Shift+W")
        );
        assert_eq!(hint_for(&hints, &Action::WindowClose), Some("Ctrl+Shift+Q"));
        assert_eq!(hint_for(&hints, &Action::WindowNew), Some("Ctrl+Shift+I"));
        assert_eq!(
            hint_for(&hints, &Action::TabRename { title: None }),
            Some("Ctrl+Alt+A")
        );
        assert_eq!(hint_for(&hints, &Action::PaneBalance), Some("Ctrl+B E"));

        // User custom binding overrides built-in menu hint.
        config
            .keybindings
            .bindings
            .push(crate::keybind::BindingEntry {
                keys: "Alt+Z".into(),
                action: Action::PaneZoom,
                enabled: true,
            });
        let custom_hints = build_shortcut_hints(&config);
        assert_eq!(hint_for(&custom_hints, &Action::PaneZoom), Some("Alt+Z"));
    }

    #[test]
    fn gui_keyboard_interception_dispatches_tmux_resize_and_last_tab() {
        use crate::action::Direction;

        let mut dispatcher = build_dispatcher(&Config::default());
        let now = Instant::now();
        let ctrl = egui::Modifiers {
            ctrl: true,
            ..egui::Modifiers::NONE
        };
        let key_press = |key, modifiers| Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        };

        for (key, direction) in [
            (Key::ArrowLeft, Direction::Left),
            (Key::ArrowRight, Direction::Right),
            (Key::ArrowUp, Direction::Up),
            (Key::ArrowDown, Direction::Down),
        ] {
            let mut events = vec![key_press(key, ctrl)];
            assert!(
                dispatch_egui_events(&mut dispatcher, &mut events, now)
                    .0
                    .is_empty()
            );
            assert_eq!(events, vec![key_press(key, ctrl)]);

            events.insert(0, key_press(Key::B, ctrl));
            let (actions, _) = dispatch_egui_events(&mut dispatcher, &mut events, now);
            assert_eq!(actions, vec![Action::PaneResize { direction }]);
            assert!(events.is_empty());
        }

        let mut events = vec![
            key_press(Key::B, ctrl),
            key_press(Key::L, egui::Modifiers::NONE),
            Event::Text("l".into()),
        ];
        let (actions, _) = dispatch_egui_events(&mut dispatcher, &mut events, now);
        assert_eq!(actions, vec![Action::TabLast]);
        assert!(events.is_empty());
    }

    #[test]
    fn gui_keyboard_interception_consumes_terminator_shortcuts_without_leaking() {
        use crate::action::{Direction, TabMoveDirection};

        let config = Config::default();
        let mut dispatcher = build_dispatcher(&config);
        let now = Instant::now();

        let ctrl_shift = egui::Modifiers {
            ctrl: true,
            shift: true,
            ..egui::Modifiers::NONE
        };
        let ctrl = egui::Modifiers {
            ctrl: true,
            ..egui::Modifiers::NONE
        };
        let alt = egui::Modifiers {
            alt: true,
            ..egui::Modifiers::NONE
        };
        let ctrl_alt = egui::Modifiers {
            ctrl: true,
            alt: true,
            ..egui::Modifiers::NONE
        };

        let cases: &[(Key, egui::Modifiers, Option<&str>, Action)] = &[
            (
                Key::O,
                ctrl_shift,
                Some("O"),
                Action::PaneSplit {
                    direction: SplitDirection::Down,
                    host: None,
                },
            ),
            (
                Key::E,
                ctrl_shift,
                Some("E"),
                Action::PaneSplit {
                    direction: SplitDirection::Right,
                    host: None,
                },
            ),
            (
                Key::A,
                ctrl_shift,
                Some("A"),
                Action::PaneSplit {
                    direction: SplitDirection::Auto,
                    host: None,
                },
            ),
            (
                Key::ArrowUp,
                alt,
                None,
                Action::PaneFocus {
                    direction: Direction::Up,
                },
            ),
            (Key::Tab, ctrl, None, Action::PaneFocusNext),
            (Key::Tab, ctrl_shift, None, Action::PaneFocusPrevious),
            (
                Key::ArrowRight,
                ctrl_shift,
                None,
                Action::PaneResize {
                    direction: Direction::Right,
                },
            ),
            (Key::X, ctrl_shift, Some("X"), Action::PaneZoom),
            (
                Key::W,
                ctrl_shift,
                Some("W"),
                Action::PaneClose { kill: false },
            ),
            (Key::Q, ctrl_shift, Some("Q"), Action::WindowClose),
            (Key::I, ctrl_shift, Some("I"), Action::WindowNew),
            (Key::PageDown, ctrl, None, Action::TabNext),
            (Key::PageUp, ctrl, None, Action::TabPrevious),
            (
                Key::PageDown,
                ctrl_shift,
                None,
                Action::TabMove {
                    direction: TabMoveDirection::Right,
                },
            ),
            (
                Key::PageUp,
                ctrl_shift,
                None,
                Action::TabMove {
                    direction: TabMoveDirection::Left,
                },
            ),
            (
                Key::A,
                ctrl_alt,
                Some("a"),
                Action::TabRename { title: None },
            ),
        ];

        for (key, modifiers, text, expected) in cases {
            let mut events = vec![Event::Key {
                key: *key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: *modifiers,
            }];
            if let Some(ch) = text {
                events.push(Event::Text((*ch).into()));
            }
            let (action, repaint) = dispatch_egui_events(&mut dispatcher, &mut events, now);
            assert_eq!(
                action.as_slice(),
                std::slice::from_ref(expected),
                "failed for {key:?}"
            );
            assert!(!repaint);
            assert!(
                events.is_empty(),
                "bound stroke {key:?} leaked events to terminal: {events:?}"
            );
        }

        // Unbound plain Tab passes through untouched to the terminal.
        let mut plain_tab = vec![Event::Key {
            key: Key::Tab,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }];
        let (action, _) = dispatch_egui_events(&mut dispatcher, &mut plain_tab, now);
        assert!(action.is_empty());
        assert_eq!(plain_tab.len(), 1);
    }

    #[test]
    fn pane_cycling_consumes_every_bound_press_in_a_frame() {
        let mut dispatcher = build_dispatcher(&Config::default());
        let tab = |shift| Event::Key {
            key: Key::Tab,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers {
                ctrl: true,
                shift,
                ..egui::Modifiers::NONE
            },
        };
        let mut events = vec![tab(false), tab(false), tab(true), Event::Text("x".into())];
        let (actions, _) = dispatch_egui_events(&mut dispatcher, &mut events, Instant::now());
        assert_eq!(
            actions,
            [
                Action::PaneFocusNext,
                Action::PaneFocusNext,
                Action::PaneFocusPrevious
            ]
        );
        assert_eq!(events, vec![Event::Text("x".into())]);
    }
}
