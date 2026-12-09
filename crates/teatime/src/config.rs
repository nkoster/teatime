use std::{
    io,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use teatime_protocol::invalid;

use crate::storage::{self, Paths};

const VERSION: u64 = 1;
const MAX_THEMES: usize = 32;

macro_rules! options {
    ($name:ident { $default:ident $(, $other:ident)* $(,)? }) => {
        #[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
        #[serde(rename_all = "snake_case")]
        pub enum $name { #[default] $default $(, $other)* }
    };
}
options!(Scheme {
    Automatic,
    Light,
    Dark
});
options!(Interface { Classic, Glass });
options!(Toolbar {
    Above,
    Below,
    Left,
    Right
});
options!(Cursor {
    Block,
    Beam,
    Underline
});

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Appearance {
    pub scheme: Scheme,
    pub terminal_scheme: Scheme,
    pub interface: Interface,
    pub toolbar: Toolbar,
    pub light_theme: String,
    pub dark_theme: String,
    pub opacity: f32,
}

impl Default for Appearance {
    fn default() -> Self {
        Self {
            scheme: Scheme::Automatic,
            terminal_scheme: Scheme::Automatic,
            interface: Interface::Classic,
            toolbar: Toolbar::Above,
            light_theme: "Porcelain".into(),
            dark_theme: "Juniper".into(),
            opacity: 0.88,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Window {
    pub decorations: bool,
    pub restore_layout: bool,
    pub fullscreen: bool,
}

impl Default for Window {
    fn default() -> Self {
        Self {
            decorations: true,
            restore_layout: true,
            fullscreen: false,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Terminal {
    pub font_file: Option<PathBuf>,
    pub font_size: f32,
    pub line_height: f32,
    pub cursor: Cursor,
    pub cursor_blink: bool,
    pub confirm_multiline_paste: bool,
    pub copy_on_select: bool,
    pub notify_on_exit: bool,
    pub scrollback_lines: u16,
}

impl Default for Terminal {
    fn default() -> Self {
        Self {
            font_file: None,
            font_size: 15.0,
            line_height: 1.24,
            cursor: Cursor::Block,
            cursor_blink: true,
            confirm_multiline_paste: true,
            copy_on_select: false,
            notify_on_exit: true,
            scrollback_lines: 128,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Shortcuts {
    pub settings: String,
    pub new_tab: String,
    pub new_window: String,
    pub close_window: String,
    pub copy: String,
    pub paste: String,
    pub fullscreen: String,
}

impl Default for Shortcuts {
    fn default() -> Self {
        Self {
            settings: "Ctrl+,".into(),
            new_tab: "Ctrl+Shift+T".into(),
            new_window: "Ctrl+Shift+N".into(),
            close_window: "Ctrl+Shift+W".into(),
            copy: "Ctrl+Shift+C".into(),
            paste: "Ctrl+Shift+V".into(),
            fullscreen: "F11".into(),
        }
    }
}

// Keep shortcut validation available in headless builds.
pub fn shortcut(text: &str) -> Option<(u8, &str)> {
    let (modifiers, key) = text.rsplit_once('+').unwrap_or(("", text));
    if text.starts_with('+') {
        return None;
    }
    let mut mask = 0;
    for modifier in modifiers.split('+').filter(|_| !modifiers.is_empty()) {
        let bit = match modifier {
            "Ctrl" => 1,
            "Shift" => 2,
            "Alt" => 4,
            _ => return None,
        };
        if mask & bit != 0 {
            return None;
        }
        mask |= bit;
    }
    let function = matches!(
        key,
        "F1" | "F2" | "F3" | "F4" | "F5" | "F6" | "F7" | "F8" | "F9" | "F10" | "F11" | "F12"
    );
    let character = key.len() == 1
        && key
            .bytes()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == b',');
    (function || (mask != 0 && character)).then_some((mask, key))
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Server {
    pub auto_start: bool,
    pub socket: Option<PathBuf>,
}

impl Default for Server {
    fn default() -> Self {
        Self {
            auto_start: true,
            socket: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Remote {
    pub label: String,
    pub host: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub version: u64,
    pub onboarding_complete: bool,
    pub appearance: Appearance,
    pub window: Window,
    pub terminal: Terminal,
    pub shortcuts: Shortcuts,
    pub server: Server,
    pub custom_themes: Vec<Theme>,
    pub remote_hosts: Vec<Remote>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            version: VERSION,
            onboarding_complete: false,
            appearance: Appearance::default(),
            window: Window::default(),
            terminal: Terminal::default(),
            shortcuts: Shortcuts::default(),
            server: Server::default(),
            custom_themes: Vec::new(),
            remote_hosts: Vec::new(),
        }
    }
}

impl Config {
    pub fn load(paths: &Paths) -> io::Result<Self> {
        let Some(mut value) = storage::read::<Value>(&paths.config_file())? else {
            return Ok(Self::default());
        };
        let object = value
            .as_object_mut()
            .ok_or_else(|| invalid("configuration must be a JSON object"))?;
        match object.get("version") {
            None => {
                object.insert("version".into(), VERSION.into());
            }
            Some(version) if version.as_u64() == Some(0) => {
                if let Some(theme) = object.remove("theme") {
                    let appearance = object
                        .entry("appearance")
                        .or_insert_with(|| serde_json::json!({}));
                    appearance
                        .as_object_mut()
                        .ok_or_else(|| invalid("invalid version 0 appearance"))?
                        .entry("dark_theme")
                        .or_insert(theme);
                }
                object.insert("version".into(), VERSION.into());
            }
            Some(version) if version.as_u64() == Some(VERSION) => {}
            _ => return Err(invalid("unsupported configuration version")),
        }
        let config: Self = serde_json::from_value(value)?;
        config.validate()?;
        Ok(config)
    }

    pub fn save(&self, paths: &Paths, expected: &Self) -> io::Result<()> {
        self.validate()?;
        let path = paths.config_file();
        let _lock = storage::lock(&path)?;
        if &Self::load(paths)? != expected {
            return Err(io::Error::other(
                "configuration changed on disk; reload before saving",
            ));
        }
        storage::write(&path, self)
    }

    pub fn validate(&self) -> io::Result<()> {
        if self.version != VERSION {
            return Err(invalid("unsupported configuration version"));
        }
        if !(0.55..=1.0).contains(&self.appearance.opacity)
            || !(8.0..=36.0).contains(&self.terminal.font_size)
            || !(1.0..=1.8).contains(&self.terminal.line_height)
            || self.terminal.scrollback_lines > teatime_protocol::MAX_HISTORY
        {
            return Err(invalid(
                "opacity, typography, or scrollback is out of range",
            ));
        }
        if self
            .server
            .socket
            .as_ref()
            .is_some_and(|path| !path.is_absolute())
        {
            return Err(invalid("the server socket must be an absolute path"));
        }
        if self
            .terminal
            .font_file
            .as_ref()
            .is_some_and(|path| !path.is_absolute())
        {
            return Err(invalid("the terminal font file must be an absolute path"));
        }
        let mut bindings = std::collections::BTreeSet::new();
        for binding in [
            &self.shortcuts.settings,
            &self.shortcuts.new_tab,
            &self.shortcuts.new_window,
            &self.shortcuts.close_window,
            &self.shortcuts.copy,
            &self.shortcuts.paste,
            &self.shortcuts.fullscreen,
        ] {
            if !shortcut(binding).is_some_and(|parts| bindings.insert(parts)) {
                return Err(invalid(
                    "shortcuts must be valid and distinct, for example Ctrl+Shift+T or F11",
                ));
            }
        }
        if self.remote_hosts.len() > 16 {
            return Err(invalid("at most 16 remote hosts can be configured"));
        }
        let mut hosts = std::collections::BTreeSet::new();
        for remote in &self.remote_hosts {
            let host = &remote.host;
            if !valid_label(&remote.label) || !valid_host(host) || !hosts.insert(host) {
                return Err(invalid("invalid or duplicate SSH destination"));
            }
        }
        let mut names = BUILTINS
            .iter()
            .map(|theme| theme.name.as_str())
            .collect::<std::collections::BTreeSet<_>>();
        if self.custom_themes.len() > MAX_THEMES {
            return Err(invalid("at most 32 custom themes can be configured"));
        }
        for theme in &self.custom_themes {
            theme.validate()?;
            if !names.insert(&theme.name) {
                return Err(invalid("theme names must be unique"));
            }
        }
        if !names.contains(self.appearance.light_theme.as_str())
            || !names.contains(self.appearance.dark_theme.as_str())
        {
            return Err(invalid("selected terminal theme is missing"));
        }
        Ok(())
    }

    pub fn themes(&self) -> impl Iterator<Item = &Theme> {
        BUILTINS.iter().chain(&self.custom_themes)
    }

    pub fn theme(&self, name: &str) -> Option<&Theme> {
        self.themes().find(|theme| theme.name == name)
    }
}

#[cfg(feature = "gui")]
pub fn fallback_theme(dark: bool) -> &'static Theme {
    let [juniper, porcelain, _] = &*BUILTINS;
    if dark { juniper } else { porcelain }
}

fn valid_label(name: &str) -> bool {
    !name.trim().is_empty() && name.len() <= 64 && !name.chars().any(char::is_control)
}

pub fn valid_host(host: &str) -> bool {
    !host.is_empty()
        && host.len() <= 253
        && !host.starts_with('-')
        && host
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b".-_:[]@".contains(&c))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Rgb(pub [u8; 3]);

impl Rgb {
    const fn hex(value: u32) -> Self {
        Self([(value >> 16) as u8, (value >> 8) as u8, value as u8])
    }
}

impl TryFrom<String> for Rgb {
    type Error = &'static str;
    fn try_from(value: String) -> Result<Self, Self::Error> {
        let hex = value
            .strip_prefix('#')
            .filter(|digits| {
                digits.len() == 6 && digits.bytes().all(|byte| byte.is_ascii_hexdigit())
            })
            .ok_or("colors must look like #3A846E")?;
        u32::from_str_radix(hex, 16)
            .map(Self::hex)
            .map_err(|_| "invalid color")
    }
}

impl From<Rgb> for String {
    fn from(Rgb([red, green, blue]): Rgb) -> Self {
        format!("#{red:02X}{green:02X}{blue:02X}")
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Theme {
    pub name: String,
    pub foreground: Rgb,
    pub background: Rgb,
    pub cursor: Rgb,
    pub selection: Rgb,
    pub palette: [Rgb; 16],
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ThemeFile {
    version: u64,
    theme: Theme,
}

impl Theme {
    fn validate(&self) -> io::Result<()> {
        if valid_label(&self.name) {
            Ok(())
        } else {
            Err(invalid("invalid theme name"))
        }
    }

    pub fn import(path: &Path) -> io::Result<Self> {
        let file: ThemeFile = storage::read(path)?
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "theme file not found"))?;
        if file.version != VERSION {
            return Err(invalid("unsupported theme version"));
        }
        file.theme.validate()?;
        Ok(file.theme)
    }

    pub fn export(&self, path: &Path) -> io::Result<()> {
        self.validate()?;
        storage::write(
            path,
            &ThemeFile {
                version: VERSION,
                theme: self.clone(),
            },
        )
    }
}

const JUNIPER: [u32; 16] = [
    0x263130, 0xF47E83, 0x83C7AA, 0xE2B779, 0x8FAFEA, 0xBFA2E5, 0x7CCCD1, 0xBECAC5, 0x657871,
    0xFFA0A8, 0xA8E3C9, 0xF7CE96, 0xADCBFF, 0xDAC1F4, 0xA7E5E7, 0xF0F6F1,
];
const PORCELAIN: [u32; 16] = [
    0x23312E, 0xA72D47, 0x236452, 0x84500B, 0x335C9C, 0x745194, 0x13676F, 0xD6DFD8, 0x50635A,
    0xBA3650, 0x276C53, 0x875B13, 0x396BAE, 0x855AA6, 0x227580, 0x45584E,
];
const EMBER: [u32; 16] = [
    0x352A27, 0xF48775, 0xB6CF85, 0xE0AE78, 0x9FB6E7, 0xDBA5C6, 0x94C6BE, 0xD9C9B9, 0x7C6860,
    0xFCA58E, 0xC6E39D, 0xF5C399, 0xB8CEF2, 0xEDBCE0, 0xAEDBD2, 0xF6E8D8,
];

static BUILTINS: std::sync::LazyLock<[Theme; 3]> = std::sync::LazyLock::new(|| {
    [
        builtin("Juniper", [0xDCE9E1, 0x101918, 0xA0E4C6, 0x35574D], JUNIPER),
        builtin(
            "Porcelain",
            [0x27342D, 0xF4F5EE, 0x236452, 0xC8DFD2],
            PORCELAIN,
        ),
        builtin("Ember", [0xF6E1CC, 0x1D1716, 0xF6BA89, 0x603E34], EMBER),
    ]
});

fn builtin(name: &str, colors: [u32; 4], palette: [u32; 16]) -> Theme {
    let [foreground, background, cursor, selection] = colors.map(Rgb::hex);
    Theme {
        name: name.into(),
        foreground,
        background,
        cursor,
        selection,
        palette: palette.map(Rgb::hex),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::tests::Temp;

    #[test]
    fn defaults_migration_and_conflict() {
        let temp = Temp::new();
        let paths = temp.paths();
        let defaults = Config::load(&paths).unwrap();
        assert_eq!(defaults, Config::default());
        storage::write(
            &paths.config_file(),
            &serde_json::json!({"version": 0, "theme": "Ember"}),
        )
        .unwrap();
        let old = Config::load(&paths).unwrap();
        assert_eq!(old.version, 1);
        assert_eq!(old.appearance.dark_theme, "Ember");
        assert!(defaults.save(&paths, &defaults).is_err());
        defaults.save(&paths, &old).unwrap();
        assert_eq!(Config::load(&paths).unwrap(), defaults);
    }

    #[test]
    fn themes_round_trip_and_bad_colors_fail() {
        let temp = Temp::new();
        let path = temp.0.join("theme.json");
        BUILTINS[0].export(&path).unwrap();
        assert_eq!(Theme::import(&path).unwrap(), BUILTINS[0]);
        let mut json = serde_json::to_value(ThemeFile {
            version: 1,
            theme: BUILTINS[0].clone(),
        })
        .unwrap();
        json["theme"]["palette"][1] = "red".into();
        storage::write(&path, &json).unwrap();
        assert!(Theme::import(&path).is_err());
    }
}
