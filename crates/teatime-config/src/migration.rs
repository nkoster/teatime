use std::{
    fmt, io,
    path::{Path, PathBuf},
    str::FromStr,
};

use serde::Serialize;
use teatime_protocol::invalid;
use teatime_unix::paths::absolute_env;
use toml_edit::{Document, Item, TableLike, Value};

use crate::{
    action::{Action, Direction, SplitDirection, TabMoveDirection},
    config::{Config, Interface, Rgb, Theme},
    keybind::{BindingEntry, KeyStroke, parse_sequence},
    storage::read_bytes,
};

#[derive(Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Source {
    Tmux,
    Ghostty,
    Herd,
}

impl FromStr for Source {
    type Err = io::Error;

    fn from_str(value: &str) -> io::Result<Self> {
        match value {
            "tmux" => Ok(Self::Tmux),
            "ghostty" => Ok(Self::Ghostty),
            "herd" | "herdr" => Ok(Self::Herd),
            _ => Err(invalid("expected tmux, ghostty, or herd")),
        }
    }
}

impl fmt::Display for Source {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.write_str(match self {
            Self::Tmux => "tmux",
            Self::Ghostty => "Ghostty",
            Self::Herd => "Herdr",
        })
    }
}

impl Source {
    pub fn discover(self) -> Option<PathBuf> {
        let home = absolute_env("HOME");
        let xdg = absolute_env("XDG_CONFIG_HOME")
            .or_else(|| home.as_ref().map(|home| home.join(".config")));
        let paths = match self {
            Self::Tmux => vec![
                home.as_ref().map(|home| home.join(".tmux.conf")),
                xdg.map(|base| base.join("tmux/tmux.conf")),
            ],
            Self::Ghostty => vec![
                xdg.as_ref().map(|base| base.join("ghostty/config.ghostty")),
                xdg.map(|base| base.join("ghostty/config")),
                home.map(|home| {
                    home.join("Library/Application Support/com.mitchellh.ghostty/config")
                }),
            ],
            Self::Herd => vec![xdg.map(|base| base.join("herdr/config.toml"))],
        };
        paths.into_iter().flatten().find(|path| path.is_file())
    }
}

#[derive(Serialize)]
pub struct Entry {
    pub line: usize,
    pub directive: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Serialize)]
pub struct Migration {
    pub source: Source,
    pub path: PathBuf,
    pub entries: Vec<Entry>,
    pub config: Config,
}

impl Migration {
    pub fn read(source: Source, path: &Path, base: &Config) -> io::Result<Self> {
        let input = read_bytes(path)?.ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                format!("{} does not exist", path.display()),
            )
        })?;
        let input = std::str::from_utf8(&input)
            .map_err(|error| invalid(format!("{}: {error}", path.display())))?;
        let mut report = Self {
            source,
            path: path.into(),
            entries: Vec::new(),
            config: base.clone(),
        };
        match source {
            Source::Tmux => report.tmux(input)?,
            Source::Ghostty => report.ghostty(input)?,
            Source::Herd => report.herd(input)?,
        }
        report.entries.sort_by_key(|row| row.line);
        Ok(report)
    }

    fn record(
        &mut self,
        line: usize,
        directive: &str,
        change: impl FnOnce(&mut Config) -> Result<(), String>,
    ) -> io::Result<()> {
        if self.entries.len() >= 4096 {
            return Err(invalid("migration source exceeds 4096 directives"));
        }
        let mut candidate = self.config.clone();
        let result = change(&mut candidate).and_then(|()| candidate.validate().map_err(reason));
        let failure = match result {
            Ok(()) => {
                self.config = candidate;
                None
            }
            Err(error) => Some(error),
        };
        self.entries.push(Entry {
            line,
            directive: directive.chars().take(240).collect(),
            reason: failure,
        });
        Ok(())
    }

    fn tmux(&mut self, input: &str) -> io::Result<()> {
        let mut continued = false;
        for (index, line) in input.lines().enumerate() {
            let line = line.trim();
            let from_previous = std::mem::replace(&mut continued, line.ends_with('\\'));
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            self.record(index + 1, line, |config| {
                if from_previous || continued {
                    return unsupported("line continuations");
                }
                let words = shlex::split(line).ok_or("invalid quoting")?;
                let words: Vec<_> = words.iter().map(String::as_str).collect();
                match words.as_slice() {
                    ["set" | "set-option", "-g", "prefix", key] => {
                        config.keybindings.prefix = tmux_key(key)?;
                    }
                    ["set" | "set-option", "-g", "history-limit", value] => {
                        config.terminal.scrollback_lines = value.parse().map_err(reason)?;
                    }
                    ["set" | "set-option", "-g", "mouse", value] => {
                        config.terminal.mouse_reporting = match *value {
                            "on" => true,
                            "off" => false,
                            _ => return unsupported("expected on or off"),
                        };
                    }
                    ["bind" | "bind-key", rest @ ..] => bind_tmux(config, rest, true)?,
                    ["unbind" | "unbind-key", rest @ ..] => bind_tmux(config, rest, false)?,
                    _ => return unsupported("tmux command or option"),
                }
                Ok(())
            })?;
        }
        Ok(())
    }

    fn ghostty(&mut self, input: &str) -> io::Result<()> {
        let directives = ghostty_directives(input);
        // Ghostty applies explicit colors over the named theme regardless of file order.
        for (line, key, value) in directives
            .iter()
            .copied()
            .filter(|(_, key, _)| *key == "theme")
        {
            let theme = ghostty_theme(&self.path, value);
            self.record(line, key, |config| select_theme(config, theme?, "Ghostty"))?;
        }
        for (line, key, value) in directives.into_iter().filter(|(_, key, _)| *key != "theme") {
            self.record(line, key, |config| {
                match key {
                    "font-family" if !value.is_empty() => {
                        config.terminal.font_family = Some(value.into());
                        config.terminal.font_file = None;
                    }
                    "font-size" => config.terminal.font_size = value.parse().map_err(reason)?,
                    "background-opacity" => {
                        let opacity: f32 = value.parse().map_err(reason)?;
                        config.appearance.opacity = opacity;
                        config.appearance.interface = if opacity < 1.0 {
                            Interface::Glass
                        } else {
                            Interface::Classic
                        };
                    }
                    "keybind" => {
                        let (key, action) =
                            value.split_once('=').ok_or("expected trigger=action")?;
                        let keys = key
                            .split('>')
                            .map(modified_key)
                            .collect::<Result<Vec<_>, _>>()?
                            .join(" ");
                        let action = ghostty_action(action)?;
                        bind(config, keys, action, true)?;
                    }
                    "foreground"
                    | "background"
                    | "cursor-color"
                    | "selection-background"
                    | "palette" => {
                        let mut theme = config
                            .theme(&config.appearance.dark_theme)
                            .ok_or("selected theme is missing")?
                            .clone();
                        color(&mut theme, key, value)?;
                        select_theme(config, theme, "Ghostty")?;
                    }
                    _ => return unsupported("Ghostty option"),
                }
                Ok(())
            })?;
        }
        Ok(())
    }

    fn herd(&mut self, input: &str) -> io::Result<()> {
        let document = Document::parse(input)
            .map_err(|error| invalid(format!("{}: {error}", self.path.display())))?;
        let mut fields = Vec::new();
        for (table, item) in document.iter() {
            match item.as_table_like() {
                Some(section) => fields.extend(herd_fields(table, section)),
                None => fields.push((table.into(), item)),
            }
        }
        // Prefix must be known before interpreting any binding aliases.
        fields
            .sort_by_key(|(key, item)| (key != "keys.prefix", item.span().map(|span| span.start)));
        let line_breaks: Vec<_> = input.match_indices('\n').map(|(index, _)| index).collect();
        for (key, item) in fields {
            let line = item.span().map_or(1, |span| {
                line_breaks.partition_point(|&index| index < span.start) + 1
            });
            self.record(line, &key, |config| {
                match key.as_str() {
                    "keys.prefix" => {
                        config.keybindings.prefix =
                            modified_key(item.as_str().ok_or("expected a single prefix key")?)?;
                    }
                    "ui.copy_on_select" => {
                        config.terminal.copy_on_select = item.as_bool().ok_or("expected boolean")?
                    }
                    "ui.mouse_capture" => {
                        config.terminal.mouse_reporting =
                            item.as_bool().ok_or("expected boolean")?
                    }
                    _ => {
                        let action = herd_action(key.strip_prefix("keys.").unwrap_or(&key))?;
                        let triggers = if let Some(array) = item.as_array() {
                            array
                                .iter()
                                .map(Value::as_str)
                                .collect::<Option<Vec<_>>>()
                                .ok_or("expected an array of key strings")?
                        } else {
                            vec![item.as_str().ok_or("expected a key string")?]
                        };
                        if triggers.is_empty() {
                            return unsupported("empty binding arrays");
                        }
                        for trigger in triggers {
                            let key = if let Some(key) = trigger.strip_prefix("prefix+") {
                                format!("Prefix {}", modified_key(key)?)
                            } else {
                                modified_key(trigger)?
                            };
                            bind(config, key, action.clone(), true)?;
                        }
                    }
                }
                Ok(())
            })?;
        }
        Ok(())
    }
}

fn herd_fields<'a>(table: &str, section: &'a dyn TableLike) -> Vec<(String, &'a Item)> {
    section
        .iter()
        .map(|(key, item)| (format!("{table}.{key}"), item))
        .collect()
}

fn reason(error: impl fmt::Display) -> String {
    error.to_string()
}

fn unsupported<T>(detail: &str) -> Result<T, String> {
    Err(format!("unsupported {detail}"))
}

fn bind(config: &mut Config, keys: String, action: Action, enabled: bool) -> Result<(), String> {
    let prefix = config.keybindings.prefix_stroke().map_err(reason)?;
    let sequence = parse_sequence(&keys, prefix).map_err(reason)?;
    config
        .keybindings
        .bindings
        .retain(|entry| parse_sequence(&entry.keys, prefix).is_ok_and(|old| old != sequence));
    config.keybindings.bindings.push(BindingEntry {
        keys,
        action,
        enabled,
    });
    Ok(())
}

fn tmux_key(key: &str) -> Result<String, String> {
    let mut parts = key.split('-').peekable();
    let mut modifiers = String::new();
    while parts
        .peek()
        .is_some_and(|part| matches!(*part, "C" | "S" | "M"))
    {
        modifiers.push_str(match parts.next() {
            Some("C") => "Ctrl+",
            Some("S") => "Shift+",
            _ => "Alt+",
        });
    }
    let key = parts.collect::<Vec<_>>().join("-");
    modified_key(&format!("{modifiers}{key}"))
}

fn modified_key(key: &str) -> Result<String, String> {
    let key = key.trim().to_ascii_lowercase();
    let mut output = String::new();
    let mut remainder = key.as_str();
    while let Some((modifier, tail)) = remainder.split_once('+') {
        output.push_str(match modifier {
            "ctrl" | "control" => "Ctrl+",
            "shift" => "Shift+",
            "alt" | "meta" | "opt" => "Alt+",
            "" if remainder == "+" => break,
            _ => return unsupported("key modifier"),
        });
        remainder = tail;
    }
    output.push_str(match remainder {
        "up" | "arrow_up" | "up_arrow" => "Up",
        "right" | "arrow_right" | "right_arrow" => "Right",
        "down" | "arrow_down" | "down_arrow" => "Down",
        "left" | "arrow_left" | "left_arrow" => "Left",
        "esc" | "escape" => "Escape",
        "enter" | "return" => "Enter",
        "tab" => "Tab",
        "backspace" | "bspace" => "Backspace",
        "space" => "Space",
        "home" => "Home",
        "end" => "End",
        "page_up" | "pageup" | "ppage" => "PageUp",
        "page_down" | "pagedown" | "npage" => "PageDown",
        "delete" => "Delete",
        "insert" => "Insert",
        "comma" => ",",
        "period" => ".",
        "minus" => "-",
        "equal" => "=",
        "plus" => "+",
        "slash" => "/",
        "backslash" => "\\",
        "ampersand" => "&",
        "backtick" | "grave_accent" => "`",
        "left_bracket" => "[",
        "right_bracket" => "]",
        _ => {
            output.push_str(&remainder.to_ascii_uppercase());
            return KeyStroke::parse(&output)
                .map(|key| key.to_string())
                .map_err(reason);
        }
    });
    KeyStroke::parse(&output)
        .map(|key| key.to_string())
        .map_err(reason)
}

fn bind_tmux(config: &mut Config, words: &[&str], enabled: bool) -> Result<(), String> {
    let (prefix, words) = match words {
        ["-n", rest @ ..] | ["-T", "root", rest @ ..] => ("", rest),
        ["-T", "prefix", rest @ ..] => ("Prefix ", rest),
        rest => ("Prefix ", rest),
    };
    let (key, args) = words.split_first().ok_or("missing binding key")?;
    let key = tmux_key(key)?;
    let action = match args {
        [] if !enabled => Action::FindOpen,
        ["split-window" | "splitw", "-h"] => split(SplitDirection::Right),
        ["split-window" | "splitw", "-v"] | ["split-window" | "splitw"] => {
            split(SplitDirection::Down)
        }
        ["select-pane" | "selectp", "-L"] => focus(Direction::Left),
        ["select-pane" | "selectp", "-D"] => focus(Direction::Down),
        ["select-pane" | "selectp", "-U"] => focus(Direction::Up),
        ["select-pane" | "selectp", "-R"] => focus(Direction::Right),
        ["select-pane" | "selectp", "-t", ":.+"] => Action::PaneFocusNext,
        ["select-pane" | "selectp", "-t", ":.-"] => Action::PaneFocusPrevious,
        ["resize-pane" | "resizep", "-L"] => Action::PaneResize {
            direction: Direction::Left,
        },
        ["resize-pane" | "resizep", "-R"] => Action::PaneResize {
            direction: Direction::Right,
        },
        ["resize-pane" | "resizep", "-U"] => Action::PaneResize {
            direction: Direction::Up,
        },
        ["resize-pane" | "resizep", "-D"] => Action::PaneResize {
            direction: Direction::Down,
        },
        ["resize-pane" | "resizep", "-Z"] => Action::PaneZoom,
        ["kill-pane" | "killp"] => Action::PaneClose { kill: true },
        ["break-pane" | "breakp"] => Action::PaneMoveToNewTab,
        ["new-window" | "neww"] => new_tab(),
        ["next-window" | "next"] => Action::TabNext,
        ["previous-window" | "prev"] => Action::TabPrevious,
        ["send-prefix"] => Action::PaneSendKey {
            key: config.keybindings.prefix.clone(),
        },
        _ => return unsupported("tmux binding command, table, or arguments"),
    };
    bind(config, format!("{prefix}{key}"), action, enabled)
}

fn split(direction: SplitDirection) -> Action {
    Action::PaneSplit {
        direction,
        host: None,
    }
}

fn focus(direction: Direction) -> Action {
    Action::PaneFocus { direction }
}

fn new_tab() -> Action {
    Action::TabNew { host: None }
}

fn ghostty_action(name: &str) -> Result<Action, String> {
    Ok(match name {
        "new_split:right" => split(SplitDirection::Right),
        "new_split:down" => split(SplitDirection::Down),
        "new_split:auto" => split(SplitDirection::Auto),
        "goto_split:left" => focus(Direction::Left),
        "goto_split:right" => focus(Direction::Right),
        "goto_split:up" => focus(Direction::Up),
        "goto_split:down" => focus(Direction::Down),
        "goto_split:next" => Action::PaneFocusNext,
        "goto_split:previous" => Action::PaneFocusPrevious,
        "toggle_split_zoom" => Action::PaneZoom,
        "equalize_splits" => Action::PaneBalance,
        "close_surface" => Action::PaneClose { kill: false },
        "new_tab" => new_tab(),
        "previous_tab" => Action::TabPrevious,
        "next_tab" => Action::TabNext,
        "move_tab:-1" => Action::TabMove {
            direction: TabMoveDirection::Left,
        },
        "move_tab:1" => Action::TabMove {
            direction: TabMoveDirection::Right,
        },
        "close_tab" | "close_tab:this" => Action::TabClose,
        "new_window" => Action::WindowNew,
        "close_window" => Action::WindowClose,
        "toggle_fullscreen" => Action::WindowFullscreen,
        "copy_to_clipboard" => Action::ClipboardCopy,
        "paste_from_clipboard" => Action::ClipboardPaste,
        "reload_config" => Action::ConfigReload,
        name if name.starts_with("goto_tab:") => Action::TabGoto {
            index: name["goto_tab:".len()..].parse().map_err(reason)?,
        },
        _ => return unsupported("Ghostty binding action"),
    })
}

fn herd_action(name: &str) -> Result<Action, String> {
    Ok(match name {
        "split_vertical" => split(SplitDirection::Right),
        "split_horizontal" => split(SplitDirection::Down),
        "focus_pane_left" => focus(Direction::Left),
        "focus_pane_right" => focus(Direction::Right),
        "focus_pane_up" => focus(Direction::Up),
        "focus_pane_down" => focus(Direction::Down),
        "cycle_pane_next" => Action::PaneFocusNext,
        "cycle_pane_prev" | "cycle_pane_previous" => Action::PaneFocusPrevious,
        "close_pane" => Action::PaneClose { kill: false },
        "zoom" | "fullscreen" => Action::PaneZoom,
        "new_tab" => new_tab(),
        "rename_tab" => Action::TabRename { title: None },
        "close_tab" => Action::TabClose,
        "next_tab" => Action::TabNext,
        "previous_tab" => Action::TabPrevious,
        "toggle_sidebar" => Action::SidebarToggle,
        "reload_config" => Action::ConfigReload,
        "settings" => Action::SettingsOpen,
        _ => return unsupported("Herdr option or action"),
    })
}

fn ghostty_directives(input: &str) -> Vec<(usize, &str, &str)> {
    input
        .lines()
        .enumerate()
        .filter_map(|(index, line)| {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                return None;
            }
            let (key, value) = line.split_once('=').unwrap_or((line, ""));
            let value = value.trim();
            let value = value
                .strip_prefix('"')
                .and_then(|text| text.strip_suffix('"'))
                .unwrap_or(value);
            Some((index + 1, key.trim(), value))
        })
        .collect()
}

fn ghostty_theme(source: &Path, name: &str) -> Result<Theme, String> {
    if name.is_empty() || name.contains(['/', ':', ',']) || matches!(name, "." | "..") {
        return unsupported("theme name (expected a single installed theme)");
    }
    let roots = [
        source.parent().map(Path::to_path_buf),
        absolute_env("XDG_CONFIG_HOME").map(|path| path.join("ghostty")),
        absolute_env("HOME").map(|path| path.join(".config/ghostty")),
        absolute_env("GHOSTTY_RESOURCES_DIR"),
        Some("/usr/share/ghostty".into()),
        Some("/usr/local/share/ghostty".into()),
    ];
    let path = roots
        .into_iter()
        .flatten()
        .map(|root| root.join("themes").join(name))
        .find(|path| path.is_file())
        .ok_or("Ghostty theme file was not found")?;
    let contents = read_bytes(&path)
        .map_err(reason)?
        .ok_or("Ghostty theme disappeared")?;
    let contents = std::str::from_utf8(&contents).map_err(reason)?;
    let mut theme = Config::default()
        .theme("Juniper")
        .ok_or("missing default theme")?
        .clone();
    let mut found = false;
    for (_, key, value) in ghostty_directives(contents) {
        if matches!(
            key,
            "foreground" | "background" | "cursor-color" | "selection-background" | "palette"
        ) {
            match color(&mut theme, key, value) {
                Ok(()) => found = true,
                Err(_)
                    if key == "palette"
                        && value
                            .split_once('=')
                            .and_then(|(i, _)| i.parse::<u8>().ok())
                            .is_some_and(|i| i >= 16) => {}
                Err(error) => return Err(error),
            }
        }
    }
    if !found {
        return unsupported("theme without compatible colors");
    }
    Ok(theme)
}

fn select_theme(config: &mut Config, mut theme: Theme, name: &str) -> Result<(), String> {
    theme.name = name.into();
    config.custom_themes.retain(|old| old.name != name);
    config.custom_themes.push(theme);
    config.appearance.dark_theme = name.into();
    config.appearance.light_theme = name.into();
    Ok(())
}

fn color(theme: &mut Theme, key: &str, value: &str) -> Result<(), String> {
    let parse = |value: &str| {
        Rgb::try_from(format!("#{}", value.trim().trim_start_matches('#'))).map_err(reason)
    };
    match key {
        "foreground" => theme.foreground = parse(value)?,
        "background" => theme.background = parse(value)?,
        "cursor-color" => theme.cursor = parse(value)?,
        "selection-background" => theme.selection = parse(value)?,
        "palette" => {
            let (index, value) = value.split_once('=').ok_or("expected index=color")?;
            let index: usize = index.trim().parse().map_err(reason)?;
            *theme
                .palette
                .get_mut(index)
                .ok_or("only ANSI palette indices 0 through 15 are supported")? = parse(value)?;
        }
        _ => return unsupported("theme option"),
    }
    Ok(())
}
