use std::time::{Duration, Instant};
use std::{fmt, io, path::PathBuf};

use serde::{Deserialize, Serialize};
use teatime_protocol::invalid;

use crate::action::{Action, Direction, SplitDirection, TabMoveDirection};

pub const MAX_USER_BINDINGS: usize = 128;
pub const DEFAULT_PREFIX: &str = "Ctrl+B";
pub const DEFAULT_PREFIX_TIMEOUT_MS: u64 = 1200;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ModMask(pub u8);

impl ModMask {
    pub const NONE: Self = Self(0);
    pub const CTRL: Self = Self(1);
    pub const SHIFT: Self = Self(2);
    pub const ALT: Self = Self(4);

    pub const fn from_flags(ctrl: bool, shift: bool, alt: bool) -> Self {
        Self((ctrl as u8) | ((shift as u8) << 1) | ((alt as u8) << 2))
    }

    pub const fn contains(self, other: Self) -> bool {
        (self.0 & other.0) == other.0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum KeyCode {
    Char(char),
    Enter,
    Tab,
    Backspace,
    Escape,
    Space,
    Up,
    Down,
    Left,
    Right,
    Home,
    End,
    PageUp,
    PageDown,
    Insert,
    Delete,
    F(u8),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct KeyStroke {
    pub mods: ModMask,
    pub key: KeyCode,
}

impl KeyStroke {
    pub fn parse(text: &str) -> io::Result<Self> {
        let text = text.trim();
        if text.is_empty() {
            return Err(invalid("empty key stroke"));
        }
        // Handle literal '+' key like "Ctrl++" or "+" safely.
        let (mods_str, key_str) = if text == "+" {
            ("", "+")
        } else if let Some(prefix) = text.strip_suffix("++") {
            (prefix, "+")
        } else {
            text.rsplit_once('+').unwrap_or(("", text))
        };
        let mut mask = 0u8;
        if !mods_str.is_empty() {
            for part in mods_str.split('+') {
                let bit = match part {
                    "Ctrl" | "Control" => ModMask::CTRL.0,
                    "Shift" => ModMask::SHIFT.0,
                    "Alt" | "Meta" => ModMask::ALT.0,
                    _ => return Err(invalid(format!("unknown key modifier '{part}'"))),
                };
                if mask & bit != 0 {
                    return Err(invalid(format!("duplicate modifier '{part}'")));
                }
                mask |= bit;
            }
        }
        let key = parse_key_code(key_str)?;
        Ok(Self {
            mods: ModMask(mask),
            key,
        })
    }
}

impl fmt::Display for KeyStroke {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.mods.contains(ModMask::CTRL) {
            f.write_str("Ctrl+")?;
        }
        if self.mods.contains(ModMask::SHIFT) {
            f.write_str("Shift+")?;
        }
        if self.mods.contains(ModMask::ALT) {
            f.write_str("Alt+")?;
        }
        match self.key {
            KeyCode::Char(c) => write!(f, "{c}"),
            KeyCode::Enter => f.write_str("Enter"),
            KeyCode::Tab => f.write_str("Tab"),
            KeyCode::Backspace => f.write_str("Backspace"),
            KeyCode::Escape => f.write_str("Escape"),
            KeyCode::Space => f.write_str("Space"),
            KeyCode::Up => f.write_str("Up"),
            KeyCode::Down => f.write_str("Down"),
            KeyCode::Left => f.write_str("Left"),
            KeyCode::Right => f.write_str("Right"),
            KeyCode::Home => f.write_str("Home"),
            KeyCode::End => f.write_str("End"),
            KeyCode::PageUp => f.write_str("PageUp"),
            KeyCode::PageDown => f.write_str("PageDown"),
            KeyCode::Insert => f.write_str("Insert"),
            KeyCode::Delete => f.write_str("Delete"),
            KeyCode::F(n) => write!(f, "F{n}"),
        }
    }
}

fn parse_key_code(text: &str) -> io::Result<KeyCode> {
    match text {
        "Enter" | "Return" => Ok(KeyCode::Enter),
        "Tab" => Ok(KeyCode::Tab),
        "Backspace" => Ok(KeyCode::Backspace),
        "Escape" | "Esc" => Ok(KeyCode::Escape),
        "Space" => Ok(KeyCode::Space),
        "Up" | "ArrowUp" => Ok(KeyCode::Up),
        "Down" | "ArrowDown" => Ok(KeyCode::Down),
        "Left" | "ArrowLeft" => Ok(KeyCode::Left),
        "Right" | "ArrowRight" => Ok(KeyCode::Right),
        "Home" => Ok(KeyCode::Home),
        "End" => Ok(KeyCode::End),
        "PageUp" => Ok(KeyCode::PageUp),
        "PageDown" => Ok(KeyCode::PageDown),
        "Insert" => Ok(KeyCode::Insert),
        "Delete" => Ok(KeyCode::Delete),
        "F1" => Ok(KeyCode::F(1)),
        "F2" => Ok(KeyCode::F(2)),
        "F3" => Ok(KeyCode::F(3)),
        "F4" => Ok(KeyCode::F(4)),
        "F5" => Ok(KeyCode::F(5)),
        "F6" => Ok(KeyCode::F(6)),
        "F7" => Ok(KeyCode::F(7)),
        "F8" => Ok(KeyCode::F(8)),
        "F9" => Ok(KeyCode::F(9)),
        "F10" => Ok(KeyCode::F(10)),
        "F11" => Ok(KeyCode::F(11)),
        "F12" => Ok(KeyCode::F(12)),
        single => {
            let mut chars = single.chars();
            let Some(ch) = chars.next() else {
                return Err(invalid("empty key name"));
            };
            if chars.next().is_some() || ch.is_control() || ch.is_whitespace() {
                return Err(invalid(format!("invalid key name '{single}'")));
            }
            let normalized = if ch.is_ascii_lowercase() {
                ch.to_ascii_uppercase()
            } else {
                ch
            };
            Ok(KeyCode::Char(normalized))
        }
    }
}

/// Parses a 1-chord or 2-chord key sequence such as `"Ctrl+Shift+T"` or `"Prefix Left"`.
/// The token `"Prefix"` expands to the configured `prefix` stroke.
pub fn parse_sequence(text: &str, prefix: KeyStroke) -> io::Result<Vec<KeyStroke>> {
    let tokens: Vec<&str> = text.split_whitespace().collect();
    if !(1..=2).contains(&tokens.len()) {
        return Err(invalid(
            "keybinding must contain 1 stroke (e.g. Ctrl+Shift+T) or 2 strokes (e.g. Prefix Left)",
        ));
    }
    let mut seq = Vec::with_capacity(tokens.len());
    for token in tokens {
        let stroke = if token == "Prefix" {
            prefix
        } else {
            KeyStroke::parse(token)?
        };
        seq.push(stroke);
    }
    // Disallow bare printable single-chord bindings without modifiers so normal typing works.
    if seq.len() == 1 {
        let first = seq[0];
        let is_function = matches!(first.key, KeyCode::F(_));
        if first.mods == ModMask::NONE && !is_function {
            return Err(invalid(
                "single-key bindings require a modifier (Ctrl/Alt/Shift) or a function key",
            ));
        }
    }
    Ok(seq)
}

/// Encodes a key specification string (used by `pane.send_key`) into raw terminal input bytes.
pub fn encode_key_spec(spec: &str) -> io::Result<Vec<u8>> {
    let stroke = KeyStroke::parse(spec)?;
    let mut out = Vec::new();
    if stroke.mods.contains(ModMask::ALT) && !stroke.mods.contains(ModMask::CTRL) {
        out.push(0x1b);
    }
    match stroke.key {
        KeyCode::Enter => out.push(b'\r'),
        KeyCode::Tab if stroke.mods.contains(ModMask::SHIFT) => out.extend_from_slice(b"\x1b[Z"),
        KeyCode::Tab => out.push(b'\t'),
        KeyCode::Backspace => out.push(0x7f),
        KeyCode::Escape => out.push(0x1b),
        KeyCode::Space if stroke.mods.contains(ModMask::CTRL) => out.push(0),
        KeyCode::Space => out.push(b' '),
        KeyCode::Up => out.extend_from_slice(b"\x1b[A"),
        KeyCode::Down => out.extend_from_slice(b"\x1b[B"),
        KeyCode::Right => out.extend_from_slice(b"\x1b[C"),
        KeyCode::Left => out.extend_from_slice(b"\x1b[D"),
        KeyCode::Home => out.extend_from_slice(b"\x1b[H"),
        KeyCode::End => out.extend_from_slice(b"\x1b[F"),
        KeyCode::Insert => out.extend_from_slice(b"\x1b[2~"),
        KeyCode::Delete => out.extend_from_slice(b"\x1b[3~"),
        KeyCode::PageUp => out.extend_from_slice(b"\x1b[5~"),
        KeyCode::PageDown => out.extend_from_slice(b"\x1b[6~"),
        KeyCode::F(1) => out.extend_from_slice(b"\x1bOP"),
        KeyCode::F(2) => out.extend_from_slice(b"\x1bOQ"),
        KeyCode::F(3) => out.extend_from_slice(b"\x1bOR"),
        KeyCode::F(4) => out.extend_from_slice(b"\x1bOS"),
        KeyCode::F(5) => out.extend_from_slice(b"\x1b[15~"),
        KeyCode::F(6) => out.extend_from_slice(b"\x1b[17~"),
        KeyCode::F(7) => out.extend_from_slice(b"\x1b[18~"),
        KeyCode::F(8) => out.extend_from_slice(b"\x1b[19~"),
        KeyCode::F(9) => out.extend_from_slice(b"\x1b[20~"),
        KeyCode::F(10) => out.extend_from_slice(b"\x1b[21~"),
        KeyCode::F(11) => out.extend_from_slice(b"\x1b[23~"),
        KeyCode::F(12) => out.extend_from_slice(b"\x1b[24~"),
        KeyCode::F(_) => return Err(invalid("unsupported function key")),
        KeyCode::Char(ch) if stroke.mods.contains(ModMask::CTRL) => {
            if !ch.is_ascii() {
                return Err(invalid("Ctrl key must be ASCII"));
            }
            let b = (ch as u8).to_ascii_uppercase();
            if (b'@'..=b'_').contains(&b) {
                if stroke.mods.contains(ModMask::ALT) {
                    out.push(0x1b);
                }
                out.push(b & 0x1f);
            } else {
                return Err(invalid("unsupported Ctrl key character"));
            }
        }
        KeyCode::Char(ch) => {
            let emitted = if !stroke.mods.contains(ModMask::SHIFT) && ch.is_ascii_uppercase() {
                ch.to_ascii_lowercase()
            } else {
                ch
            };
            let mut buf = [0u8; 4];
            out.extend_from_slice(emitted.encode_utf8(&mut buf).as_bytes());
        }
    }
    Ok(out)
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BindingEntry {
    pub keys: String,
    #[serde(flatten)]
    pub action: Action,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

fn default_true() -> bool {
    true
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct KeybindingsConfig {
    pub prefix: String,
    pub prefix_timeout_ms: u64,
    pub bindings: Vec<BindingEntry>,
}

impl Default for KeybindingsConfig {
    fn default() -> Self {
        Self {
            prefix: DEFAULT_PREFIX.to_owned(),
            prefix_timeout_ms: DEFAULT_PREFIX_TIMEOUT_MS,
            bindings: Vec::new(),
        }
    }
}

impl KeybindingsConfig {
    pub fn prefix_stroke(&self) -> io::Result<KeyStroke> {
        let stroke = KeyStroke::parse(&self.prefix)?;
        if stroke.mods == ModMask::NONE && !matches!(stroke.key, KeyCode::F(_)) {
            return Err(invalid(
                "prefix key must include a modifier (e.g. Ctrl+B) or be a function key",
            ));
        }
        Ok(stroke)
    }

    pub fn validate(&self) -> io::Result<()> {
        let prefix = self.prefix_stroke()?;
        if !(200..=10_000).contains(&self.prefix_timeout_ms) {
            return Err(invalid("prefix_timeout_ms must be between 200 and 10000"));
        }
        if self.bindings.len() > MAX_USER_BINDINGS {
            return Err(invalid(format!(
                "at most {MAX_USER_BINDINGS} custom keybindings can be configured"
            )));
        }
        let mut seen = std::collections::BTreeSet::new();
        for entry in &self.bindings {
            let seq = parse_sequence(&entry.keys, prefix)?;
            entry.action.validate()?;
            if !seen.insert(seq) {
                return Err(invalid(format!(
                    "duplicate keybinding sequence '{}'",
                    entry.keys
                )));
            }
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum BindingSource {
    Builtin,
    File { path: PathBuf, line: Option<usize> },
}

impl fmt::Display for BindingSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Builtin => f.write_str("builtin"),
            Self::File {
                path,
                line: Some(line),
            } => write!(f, "{}:{line}", path.display()),
            Self::File { path, line: None } => write!(f, "{}", path.display()),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActiveBinding {
    pub keys: String,
    pub sequence: Vec<KeyStroke>,
    pub action: Action,
    pub source: BindingSource,
}

impl ActiveBinding {
    pub fn expanded_keys(&self) -> String {
        self.sequence
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join(" ")
    }
}

/// Built-in default bindings covering Terminator-compatible direct desktop shortcuts
/// alongside tmux-style two-chord `Prefix` sequences.
pub fn builtin_bindings(prefix: &str) -> Vec<BindingEntry> {
    let mut entries = vec![
        // Direct Terminator-compatible window, tab, clipboard, and desktop shortcuts
        entry("Ctrl+,", Action::SettingsOpen),
        entry("Ctrl+Shift+T", Action::TabNew { host: None }),
        entry("Ctrl+Shift+I", Action::WindowNew),
        entry("Ctrl+Shift+Q", Action::WindowClose),
        entry("Ctrl+Shift+C", Action::ClipboardCopy),
        entry("Ctrl+Shift+V", Action::ClipboardPaste),
        entry("Ctrl+Shift+F", Action::FindOpen),
        entry("Ctrl+Shift+B", Action::SidebarToggle),
        entry("Ctrl+Shift+R", Action::ConfigReload),
        entry("F11", Action::WindowFullscreen),
        // Terminator-compatible split screen and pane management
        entry(
            "Ctrl+Shift+O",
            Action::PaneSplit {
                direction: SplitDirection::Down,
                host: None,
            },
        ),
        entry(
            "Ctrl+Shift+E",
            Action::PaneSplit {
                direction: SplitDirection::Right,
                host: None,
            },
        ),
        entry(
            "Ctrl+Shift+A",
            Action::PaneSplit {
                direction: SplitDirection::Auto,
                host: None,
            },
        ),
        entry(
            "Alt+Left",
            Action::PaneFocus {
                direction: Direction::Left,
            },
        ),
        entry(
            "Alt+Right",
            Action::PaneFocus {
                direction: Direction::Right,
            },
        ),
        entry(
            "Alt+Up",
            Action::PaneFocus {
                direction: Direction::Up,
            },
        ),
        entry(
            "Alt+Down",
            Action::PaneFocus {
                direction: Direction::Down,
            },
        ),
        entry("Ctrl+Tab", Action::PaneFocusNext),
        entry("Ctrl+Shift+Tab", Action::PaneFocusPrevious),
        entry("Ctrl+Shift+N", Action::PaneFocusNext),
        entry("Ctrl+Shift+P", Action::PaneFocusPrevious),
        entry(
            "Ctrl+Shift+Left",
            Action::PaneResize {
                direction: Direction::Left,
            },
        ),
        entry(
            "Ctrl+Shift+Right",
            Action::PaneResize {
                direction: Direction::Right,
            },
        ),
        entry(
            "Ctrl+Shift+Up",
            Action::PaneResize {
                direction: Direction::Up,
            },
        ),
        entry(
            "Ctrl+Shift+Down",
            Action::PaneResize {
                direction: Direction::Down,
            },
        ),
        entry("Ctrl+Shift+X", Action::PaneZoom),
        entry("Ctrl+Shift+W", Action::PaneClose { kill: false }),
        // Terminator-compatible tab navigation and organization
        entry("Ctrl+PageDown", Action::TabNext),
        entry("Ctrl+PageUp", Action::TabPrevious),
        entry(
            "Ctrl+Shift+PageDown",
            Action::TabMove {
                direction: TabMoveDirection::Right,
            },
        ),
        entry(
            "Ctrl+Shift+PageUp",
            Action::TabMove {
                direction: TabMoveDirection::Left,
            },
        ),
        entry("Ctrl+Alt+A", Action::TabRename { title: None }),
        // Prefix pass-through (e.g. Ctrl+B Ctrl+B sends Ctrl+B to the terminal).
        entry(
            "Prefix Prefix",
            Action::PaneSendKey {
                key: prefix.to_owned(),
            },
        ),
        // Pane operations under Prefix
        entry(
            "Prefix Left",
            Action::PaneFocus {
                direction: Direction::Left,
            },
        ),
        entry(
            "Prefix Right",
            Action::PaneFocus {
                direction: Direction::Right,
            },
        ),
        entry(
            "Prefix Up",
            Action::PaneFocus {
                direction: Direction::Up,
            },
        ),
        entry(
            "Prefix Down",
            Action::PaneFocus {
                direction: Direction::Down,
            },
        ),
        entry(
            "Prefix Ctrl+Left",
            Action::PaneResize {
                direction: Direction::Left,
            },
        ),
        entry(
            "Prefix Ctrl+Right",
            Action::PaneResize {
                direction: Direction::Right,
            },
        ),
        entry(
            "Prefix Ctrl+Up",
            Action::PaneResize {
                direction: Direction::Up,
            },
        ),
        entry(
            "Prefix Ctrl+Down",
            Action::PaneResize {
                direction: Direction::Down,
            },
        ),
        entry(
            "Prefix Shift+Left",
            Action::PaneMove {
                direction: Direction::Left,
            },
        ),
        entry(
            "Prefix Shift+Right",
            Action::PaneMove {
                direction: Direction::Right,
            },
        ),
        entry(
            "Prefix Shift+Up",
            Action::PaneMove {
                direction: Direction::Up,
            },
        ),
        entry(
            "Prefix Shift+Down",
            Action::PaneMove {
                direction: Direction::Down,
            },
        ),
        entry("Prefix O", Action::PaneFocusNext),
        entry("Prefix E", Action::PaneBalance),
        entry("Prefix Z", Action::PaneZoom),
        entry("Prefix X", Action::PaneClose { kill: false }),
        entry("Prefix Q", Action::PaneGoTo { index: None }),
        entry("Prefix !", Action::PaneMoveToNewTab),
        entry(
            "Prefix %",
            Action::PaneSplit {
                direction: SplitDirection::Right,
                host: None,
            },
        ),
        entry(
            "Prefix \"",
            Action::PaneSplit {
                direction: SplitDirection::Down,
                host: None,
            },
        ),
        // Tab & client operations under Prefix
        entry("Prefix C", Action::TabNew { host: None }),
        entry("Prefix N", Action::TabNext),
        entry("Prefix P", Action::TabPrevious),
        entry("Prefix L", Action::TabLast),
        entry("Prefix ,", Action::TabRename { title: None }),
        entry("Prefix &", Action::TabClose),
        entry("Prefix /", Action::FindOpen),
        entry("Prefix S", Action::SidebarToggle),
        entry("Prefix R", Action::ConfigReload),
    ];
    for idx in 1..=9 {
        entries.push(entry(
            &format!("Prefix {idx}"),
            Action::TabGoto { index: idx },
        ));
    }
    entries
}

fn entry(keys: &str, action: Action) -> BindingEntry {
    BindingEntry {
        keys: keys.to_owned(),
        action,
        enabled: true,
    }
}

/// Resolves effective bindings by layering validated user bindings over built-in defaults,
/// preserving exact source file and 1-based line numbers when available.
pub fn resolve_bindings(
    config: &KeybindingsConfig,
    source_path: Option<&std::path::Path>,
    user_lines: &[Option<usize>],
) -> io::Result<Vec<ActiveBinding>> {
    let prefix = config.prefix_stroke()?;
    let mut table: Vec<ActiveBinding> = Vec::new();

    for builtin in builtin_bindings(&config.prefix) {
        let sequence = parse_sequence(&builtin.keys, prefix)?;
        // A custom prefix can also be the second stroke of another built-in.
        // Keep the double-prefix binding available for terminal pass-through.
        if sequence == [prefix, prefix] && builtin.keys != "Prefix Prefix" {
            continue;
        }
        table.push(ActiveBinding {
            keys: builtin.keys,
            sequence,
            action: builtin.action,
            source: BindingSource::Builtin,
        });
    }

    for (idx, user) in config.bindings.iter().enumerate() {
        let sequence = parse_sequence(&user.keys, prefix)?;
        table.retain(|existing| existing.sequence != sequence);
        if user.enabled {
            let source = match source_path {
                Some(path) => BindingSource::File {
                    path: path.to_path_buf(),
                    line: user_lines.get(idx).copied().flatten(),
                },
                None => BindingSource::Builtin,
            };
            table.push(ActiveBinding {
                keys: user.keys.clone(),
                sequence,
                action: user.action.clone(),
                source,
            });
        }
    }
    Ok(table)
}

/// Best-effort line locator for `"keys": "..."` entries inside a JSON config file,
/// providing 1-based line numbers for `teatime config bindings`.
pub fn locate_json_binding_lines(content: &str, bindings: &[BindingEntry]) -> Vec<Option<usize>> {
    let mut results = Vec::with_capacity(bindings.len());
    let mut search_from = 0usize;
    let lines: Vec<&str> = content.lines().collect();
    for entry in bindings {
        let needle = serde_json::to_string(&entry.keys).unwrap_or_default();
        let found = lines[search_from..]
            .iter()
            .enumerate()
            .find_map(|(offset, line)| {
                (line.contains("\"keys\"") && line.contains(&needle))
                    .then_some(search_from + offset)
            });
        if let Some(idx) = found {
            results.push(Some(idx + 1));
            search_from = idx + 1;
        } else {
            results.push(None);
        }
    }
    results
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DispatchResult {
    Action(Action),
    PendingPrefix(KeyStroke),
    Cancelled,
    Passthrough,
}

/// Stateful keybinding matcher supporting single-chord bindings, two-chord prefix
/// sequences with timeout, and prefix pass-through via `pane.send_key`.
pub struct KeyDispatcher {
    bindings: Vec<ActiveBinding>,
    prefix_timeout: Duration,
    pending: Option<(KeyStroke, Instant)>,
}

impl KeyDispatcher {
    pub fn new(bindings: Vec<ActiveBinding>, prefix_timeout: Duration) -> Self {
        Self {
            bindings,
            prefix_timeout,
            pending: None,
        }
    }

    pub fn is_prefix_active(&mut self, now: Instant) -> bool {
        if let Some((_, started)) = self.pending
            && now.saturating_duration_since(started) >= self.prefix_timeout
        {
            self.pending = None;
        }
        self.pending.is_some()
    }

    pub fn pending_prefix(&mut self, now: Instant) -> Option<KeyStroke> {
        if self.is_prefix_active(now) {
            self.pending.map(|(stroke, _)| stroke)
        } else {
            None
        }
    }

    pub fn clear_pending(&mut self) {
        self.pending = None;
    }

    pub fn handle(&mut self, stroke: KeyStroke, now: Instant) -> DispatchResult {
        if let Some((first, started)) = self.pending.take()
            && now.saturating_duration_since(started) < self.prefix_timeout
        {
            if let Some(binding) = self.bindings.iter().find(|b| {
                b.sequence.len() == 2 && b.sequence[0] == first && b.sequence[1] == stroke
            }) {
                return DispatchResult::Action(binding.action.clone());
            }
            return DispatchResult::Cancelled;
        }

        if self
            .bindings
            .iter()
            .any(|b| b.sequence.len() == 2 && b.sequence[0] == stroke)
        {
            self.pending = Some((stroke, now));
            return DispatchResult::PendingPrefix(stroke);
        }

        if let Some(binding) = self
            .bindings
            .iter()
            .find(|b| b.sequence.len() == 1 && b.sequence[0] == stroke)
        {
            return DispatchResult::Action(binding.action.clone());
        }

        DispatchResult::Passthrough
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefix_sequence_passthrough_and_timeout_work() {
        let cfg = KeybindingsConfig::default();
        cfg.validate().unwrap();
        let active = resolve_bindings(&cfg, None, &[]).unwrap();
        let mut dispatcher = KeyDispatcher::new(active, Duration::from_millis(1000));
        let t0 = Instant::now();

        let ctrl_b = KeyStroke::parse("Ctrl+B").unwrap();
        let left = KeyStroke::parse("Left").unwrap();

        // Prefix enters pending mode, then Left dispatches pane.focus left.
        assert_eq!(
            dispatcher.handle(ctrl_b, t0),
            DispatchResult::PendingPrefix(ctrl_b)
        );
        assert_eq!(
            dispatcher.handle(left, t0 + Duration::from_millis(100)),
            DispatchResult::Action(Action::PaneFocus {
                direction: Direction::Left
            })
        );

        // Prefix followed by Prefix dispatches pane.send_key Ctrl+B (pass-through).
        assert_eq!(
            dispatcher.handle(ctrl_b, t0),
            DispatchResult::PendingPrefix(ctrl_b)
        );
        assert_eq!(
            dispatcher.handle(ctrl_b, t0 + Duration::from_millis(50)),
            DispatchResult::Action(Action::PaneSendKey {
                key: "Ctrl+B".into()
            })
        );
        assert_eq!(encode_key_spec("Ctrl+B").unwrap(), vec![0x02]);

        // Expired prefix falls back to normal passthrough.
        assert_eq!(
            dispatcher.handle(ctrl_b, t0),
            DispatchResult::PendingPrefix(ctrl_b)
        );
        assert!(dispatcher.is_prefix_active(t0 + Duration::from_millis(10)));
        assert_eq!(
            dispatcher.pending_prefix(t0 + Duration::from_millis(10)),
            Some(ctrl_b)
        );
        dispatcher.clear_pending();
        assert!(!dispatcher.is_prefix_active(t0 + Duration::from_millis(10)));
        assert_eq!(
            dispatcher.handle(ctrl_b, t0),
            DispatchResult::PendingPrefix(ctrl_b)
        );
        assert_eq!(
            dispatcher.handle(
                KeyStroke::parse("A").unwrap(),
                t0 + Duration::from_millis(1500)
            ),
            DispatchResult::Passthrough
        );
        assert_eq!(
            ModMask::from_flags(true, false, true),
            ModMask(ModMask::CTRL.0 | ModMask::ALT.0)
        );
    }

    #[test]
    fn custom_arrow_prefix_keeps_double_prefix_passthrough() {
        let config = KeybindingsConfig {
            prefix: "Control+Left".into(),
            ..KeybindingsConfig::default()
        };
        let prefix = config.prefix_stroke().unwrap();
        let bindings = resolve_bindings(&config, None, &[]).unwrap();
        let mut double_prefix = bindings
            .iter()
            .filter(|binding| binding.sequence == [prefix, prefix]);
        assert_eq!(
            double_prefix.next().unwrap().action,
            Action::PaneSendKey { key: config.prefix }
        );
        assert!(double_prefix.next().is_none());
    }

    #[test]
    fn user_override_replaces_builtin_and_records_source_line() {
        let cfg = KeybindingsConfig {
            prefix: "Ctrl+A".into(),
            prefix_timeout_ms: 800,
            bindings: vec![
                BindingEntry {
                    keys: "Ctrl+Shift+T".into(),
                    action: Action::SidebarToggle,
                    enabled: true,
                },
                BindingEntry {
                    keys: "F11".into(),
                    action: Action::WindowFullscreen,
                    enabled: false,
                },
            ],
        };
        cfg.validate().unwrap();
        let path = PathBuf::from("/tmp/config.json");
        let active = resolve_bindings(&cfg, Some(&path), &[Some(12), Some(20)]).unwrap();
        let overridden = active
            .iter()
            .find(|b| b.keys == "Ctrl+Shift+T")
            .expect("override present");
        assert_eq!(overridden.action, Action::SidebarToggle);
        assert_eq!(
            overridden.source,
            BindingSource::File {
                path,
                line: Some(12)
            }
        );
        assert!(active.iter().all(|b| b.keys != "F11"));
    }

    #[test]
    fn builtin_terminator_defaults_are_unique_and_dispatch_directly() {
        let cfg = KeybindingsConfig::default();
        cfg.validate().unwrap();
        let active = resolve_bindings(&cfg, None, &[]).unwrap();

        let mut seen = std::collections::BTreeSet::new();
        for binding in &active {
            assert!(
                seen.insert(binding.sequence.clone()),
                "duplicate built-in keybinding sequence '{}'",
                binding.keys
            );
        }

        let mut dispatcher = KeyDispatcher::new(active, Duration::from_millis(1000));
        let now = Instant::now();
        let cases: &[(&str, Action)] = &[
            (
                "Ctrl+Shift+O",
                Action::PaneSplit {
                    direction: SplitDirection::Down,
                    host: None,
                },
            ),
            (
                "Ctrl+Shift+E",
                Action::PaneSplit {
                    direction: SplitDirection::Right,
                    host: None,
                },
            ),
            (
                "Ctrl+Shift+A",
                Action::PaneSplit {
                    direction: SplitDirection::Auto,
                    host: None,
                },
            ),
            (
                "Alt+Up",
                Action::PaneFocus {
                    direction: Direction::Up,
                },
            ),
            (
                "Alt+Down",
                Action::PaneFocus {
                    direction: Direction::Down,
                },
            ),
            (
                "Alt+Left",
                Action::PaneFocus {
                    direction: Direction::Left,
                },
            ),
            (
                "Alt+Right",
                Action::PaneFocus {
                    direction: Direction::Right,
                },
            ),
            ("Ctrl+Tab", Action::PaneFocusNext),
            ("Ctrl+Shift+Tab", Action::PaneFocusPrevious),
            ("Ctrl+Shift+N", Action::PaneFocusNext),
            ("Ctrl+Shift+P", Action::PaneFocusPrevious),
            (
                "Ctrl+Shift+Up",
                Action::PaneResize {
                    direction: Direction::Up,
                },
            ),
            (
                "Ctrl+Shift+Down",
                Action::PaneResize {
                    direction: Direction::Down,
                },
            ),
            (
                "Ctrl+Shift+Left",
                Action::PaneResize {
                    direction: Direction::Left,
                },
            ),
            (
                "Ctrl+Shift+Right",
                Action::PaneResize {
                    direction: Direction::Right,
                },
            ),
            ("Ctrl+Shift+X", Action::PaneZoom),
            ("Ctrl+Shift+W", Action::PaneClose { kill: false }),
            ("Ctrl+Shift+Q", Action::WindowClose),
            ("Ctrl+Shift+I", Action::WindowNew),
            ("Ctrl+Shift+T", Action::TabNew { host: None }),
            ("Ctrl+PageDown", Action::TabNext),
            ("Ctrl+PageUp", Action::TabPrevious),
            (
                "Ctrl+Shift+PageDown",
                Action::TabMove {
                    direction: TabMoveDirection::Right,
                },
            ),
            (
                "Ctrl+Shift+PageUp",
                Action::TabMove {
                    direction: TabMoveDirection::Left,
                },
            ),
            ("Ctrl+Alt+A", Action::TabRename { title: None }),
            ("F11", Action::WindowFullscreen),
        ];

        for (keys, expected) in cases {
            let stroke = KeyStroke::parse(keys).unwrap();
            assert_eq!(
                dispatcher.handle(stroke, now),
                DispatchResult::Action(expected.clone()),
                "unexpected dispatch for {keys}"
            );
        }
    }
}
