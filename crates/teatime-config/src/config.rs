use std::{
    io,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use teatime_protocol::invalid;

use crate::{
    action::Action,
    keybind::{
        ActiveBinding, BindingEntry, BindingSource, KeybindingsConfig, locate_json_binding_lines,
        resolve_bindings,
    },
    storage::{self, Paths},
};

const VERSION: u64 = 3;
const THEME_VERSION: u64 = 2;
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

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CursorColor {
    #[default]
    Foreground,
    Theme,
    #[serde(untagged)]
    Custom(Rgb),
}

impl CursorColor {
    pub fn resolve(self, theme: &Theme) -> Rgb {
        match self {
            Self::Foreground => theme.foreground,
            Self::Theme => theme.cursor,
            Self::Custom(color) => color,
        }
    }
}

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
    pub padding: u16,
    pub auto_hide_tab_bar: bool,
}

impl Default for Appearance {
    fn default() -> Self {
        Self {
            scheme: Scheme::Dark,
            terminal_scheme: Scheme::Automatic,
            interface: Interface::Classic,
            toolbar: Toolbar::Above,
            light_theme: "Paper".into(),
            dark_theme: "Teatime".into(),
            opacity: 0.88,
            padding: 4,
            auto_hide_tab_bar: false,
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
    pub font_family: Option<String>,
    pub mouse_reporting: bool,
    pub mouse_reporting_right_click: bool,
    pub font_size: f32,
    pub line_height: f32,
    pub cursor: Cursor,
    pub cursor_color: CursorColor,
    pub cursor_blink: bool,
    pub confirm_multiline_paste: bool,
    pub copy_on_select: bool,
    pub reverse_selection_colors: bool,
    pub notify_on_exit: bool,
    pub scrollback_lines: u32,
}

impl Default for Terminal {
    fn default() -> Self {
        Self {
            font_file: None,
            font_family: None,
            mouse_reporting: true,
            mouse_reporting_right_click: false,
            font_size: 16.0,
            line_height: 1.3,
            cursor: Cursor::Block,
            cursor_color: CursorColor::default(),
            cursor_blink: true,
            confirm_multiline_paste: true,
            copy_on_select: false,
            reverse_selection_colors: true,
            notify_on_exit: true,
            scrollback_lines: teatime_protocol::DEFAULT_SCROLLBACK_LINES,
        }
    }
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
    pub appearance: Appearance,
    pub window: Window,
    pub terminal: Terminal,
    pub keybindings: KeybindingsConfig,
    pub server: Server,
    pub custom_themes: Vec<Theme>,
    pub remote_hosts: Vec<Remote>,
    #[serde(skip)]
    pub(crate) binding_sources: std::collections::BTreeMap<String, BindingSource>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            version: VERSION,
            appearance: Appearance::default(),
            window: Window::default(),
            terminal: Terminal::default(),
            keybindings: KeybindingsConfig::default(),
            server: Server::default(),
            custom_themes: Vec::new(),
            remote_hosts: Vec::new(),
            binding_sources: Default::default(),
        }
    }
}

// Both JSON preferences and Lua overrides could specify a window icon in v3.
pub(crate) fn remove_legacy_icon(settings: &mut serde_json::Map<String, Value>) {
    if let Some(appearance) = settings
        .get_mut("appearance")
        .and_then(Value::as_object_mut)
    {
        appearance.remove("icon");
    }
}

// Earlier releases named the default dark theme "Obsidian".
pub(crate) fn migrate_legacy_theme_names(config: &mut Config) {
    if config
        .custom_themes
        .iter()
        .any(|theme| theme.name == "Obsidian")
    {
        return;
    }
    if config.appearance.dark_theme == "Obsidian" {
        config.appearance.dark_theme = "Teatime".into();
    }
    if config.appearance.light_theme == "Obsidian" {
        config.appearance.light_theme = "Teatime".into();
    }
}

impl Config {
    pub fn load(paths: &Paths) -> io::Result<Self> {
        let base = Self::load_json(paths)?;
        crate::lua::Layer::load(paths)?.apply(&base)
    }

    pub fn load_json(paths: &Paths) -> io::Result<Self> {
        let Some(mut value) = storage::read::<Value>(&paths.config_file())? else {
            return Ok(Self::default());
        };
        let object = value
            .as_object_mut()
            .ok_or_else(|| invalid("configuration must be a JSON object"))?;
        let mut version = match object.get("version") {
            None => {
                if object.contains_key("shortcuts") {
                    1
                } else {
                    VERSION
                }
            }
            Some(v) => v
                .as_u64()
                .ok_or_else(|| invalid("unsupported configuration version"))?,
        };
        if version == 0 {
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
            version = 1;
        }
        if version == 1 {
            migrate_v1_shortcuts(object)?;
            version = 2;
        }
        if version == 2 {
            version = VERSION;
        }
        if version != VERSION {
            return Err(invalid("unsupported configuration version"));
        }
        // Earlier clients saved this flag in the same schema version.
        object.remove("onboarding_complete");
        remove_legacy_icon(object);
        object.insert("version".into(), VERSION.into());
        let mut config: Self = serde_json::from_value(value)?;
        migrate_legacy_theme_names(&mut config);
        config.validate()?;
        Ok(config)
    }

    pub fn active_bindings(&self, paths: Option<&Paths>) -> io::Result<Vec<ActiveBinding>> {
        let path = paths.map(Paths::config_file);
        let lines = match &path {
            Some(file) if !self.keybindings.bindings.is_empty() => {
                let text = storage::read_bytes(file)?.unwrap_or_default();
                locate_json_binding_lines(
                    &String::from_utf8_lossy(&text),
                    &self.keybindings.bindings,
                )
            }
            _ => Vec::new(),
        };
        let mut bindings = resolve_bindings(&self.keybindings, path.as_deref(), &lines)?;
        for binding in &mut bindings {
            if let Some(source) = self.binding_sources.get(&binding.keys) {
                binding.source = source.clone();
            }
        }
        Ok(bindings)
    }

    pub fn save(&self, paths: &Paths, expected: &Self) -> io::Result<()> {
        self.validate()?;
        let path = paths.config_file();
        let _lock = storage::lock(&path)?;
        if &Self::load_json(paths)? != expected {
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
            || self.appearance.padding > 24
            || !(8.0..=36.0).contains(&self.terminal.font_size)
            || !(1.0..=1.8).contains(&self.terminal.line_height)
            || self.terminal.scrollback_lines > teatime_protocol::MAX_SCROLLBACK_LINES
        {
            return Err(invalid(
                "opacity, padding, typography, or scrollback is out of range",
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
        if self
            .terminal
            .font_family
            .as_ref()
            .is_some_and(|family| !valid_label(family))
        {
            return Err(invalid("invalid terminal font family"));
        }
        self.keybindings.validate()?;
        if self.remote_hosts.len() > 16 {
            return Err(invalid("at most 16 remote hosts can be configured"));
        }
        let mut hosts = std::collections::BTreeSet::new();
        for remote in &self.remote_hosts {
            let host = &remote.host;
            if !valid_label(&remote.label) || !valid_remote_endpoint(host) || !hosts.insert(host) {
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

fn migrate_v1_shortcuts(object: &mut serde_json::Map<String, Value>) -> io::Result<()> {
    let Some(shortcuts_value) = object.remove("shortcuts") else {
        return Ok(());
    };
    let shortcuts = shortcuts_value
        .as_object()
        .ok_or_else(|| invalid("invalid version 1 shortcuts object"))?;
    let mappings: [(&str, &str, &str, Action); 7] = [
        ("settings", "Ctrl+,", "Ctrl+,", Action::SettingsOpen),
        (
            "new_tab",
            "Ctrl+Shift+T",
            "Ctrl+Shift+T",
            Action::TabNew { host: None },
        ),
        (
            "new_window",
            "Ctrl+Shift+N",
            "Ctrl+Shift+I",
            Action::WindowNew,
        ),
        (
            "close_window",
            "Ctrl+Shift+W",
            "Ctrl+Shift+Q",
            Action::WindowClose,
        ),
        (
            "copy",
            "Ctrl+Shift+C",
            "Ctrl+Shift+C",
            Action::ClipboardCopy,
        ),
        (
            "paste",
            "Ctrl+Shift+V",
            "Ctrl+Shift+V",
            Action::ClipboardPaste,
        ),
        ("fullscreen", "F11", "F11", Action::WindowFullscreen),
    ];
    let mut migrated: Vec<BindingEntry> = Vec::new();
    for (field, v1_default_key, current_default_key, action) in mappings {
        if let Some(value) = shortcuts.get(field) {
            let key = value
                .as_str()
                .ok_or_else(|| invalid("version 1 shortcut must be a string"))?;
            if key != v1_default_key {
                migrated.push(BindingEntry {
                    keys: current_default_key.to_owned(),
                    action: action.clone(),
                    enabled: false,
                });
                migrated.push(BindingEntry {
                    keys: key.to_owned(),
                    action,
                    enabled: true,
                });
            }
        }
    }
    if !migrated.is_empty() && !object.contains_key("keybindings") {
        let kb = KeybindingsConfig {
            bindings: migrated,
            ..KeybindingsConfig::default()
        };
        object.insert("keybindings".into(), serde_json::to_value(kb)?);
    }
    Ok(())
}

pub fn fallback_theme(dark: bool) -> &'static Theme {
    let [teatime, paper, ..] = &*BUILTINS;
    if dark { teatime } else { paper }
}

fn valid_label(name: &str) -> bool {
    !name.trim().is_empty() && name.len() <= 64 && !name.chars().any(char::is_control)
}

pub fn valid_remote_endpoint(endpoint: &str) -> bool {
    valid_host(
        endpoint
            .strip_prefix("tailscale://")
            .or_else(|| endpoint.strip_prefix("ssh://"))
            .unwrap_or(endpoint),
    )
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
        if file.version != THEME_VERSION {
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
                version: THEME_VERSION,
                theme: self.clone(),
            },
        )
    }
}

// Terminator's Ambience palette. ANSI black is distinct from the shell background.
const TEATIME: [u32; 16] = [
    0x2E3436, 0xCC0000, 0x4E9A06, 0xC4A000, 0x3465A4, 0x75507B, 0x06989A, 0xD3D7CF, 0x555753,
    0xEF2929, 0x8AE234, 0xFCE94F, 0x729FCF, 0xAD7FA8, 0x34E2E2, 0xEEEEEC,
];
const PAPER: [u32; 16] = [
    0x242830, 0xC62839, 0x1D7A4C, 0x9A6208, 0x2563EB, 0x7C3AED, 0x0E7490, 0xD8DCE3, 0x636A78,
    0xDC2626, 0x16A34A, 0xB4730A, 0x3B82F6, 0x8B5CF6, 0x0891B2, 0x181A1F,
];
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

static BUILTINS: std::sync::LazyLock<[Theme; 5]> = std::sync::LazyLock::new(|| {
    [
        builtin("Teatime", [0xAAAAAA, 0x000000, 0x5B9BF8, 0x273952], TEATIME),
        builtin("Paper", [0x1A1D23, 0xFAFAFB, 0x2563EB, 0xD7E6FD], PAPER),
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
        assert_eq!(old.version, 3);
        assert_eq!(old.appearance.dark_theme, "Ember");
        assert!(defaults.save(&paths, &defaults).is_err());
        defaults.save(&paths, &old).unwrap();
        assert_eq!(Config::load(&paths).unwrap(), defaults);
    }

    #[test]
    fn loads_and_saves_preferences_from_before_wizard_removal() {
        let temp = Temp::new();
        let paths = temp.paths();
        let path = paths.config_file();
        for complete in [false, true] {
            storage::write(
                &path,
                &serde_json::json!({
                    "version": VERSION,
                    "onboarding_complete": complete,
                    "terminal": { "font_size": 18.0 }
                }),
            )
            .unwrap();
            let previous = Config::load(&paths).unwrap();
            assert_eq!(previous.terminal.font_size, 18.0);
            let mut updated = previous.clone();
            updated.terminal.cursor_blink = false;
            updated.save(&paths, &previous).unwrap();
            assert_eq!(Config::load(&paths).unwrap(), updated);
            let saved = storage::read::<Value>(&path).unwrap().unwrap();
            assert!(saved.get("onboarding_complete").is_none());
        }
    }

    #[test]
    fn legacy_icons_are_ignored_in_json_and_lua_and_omitted_on_save() {
        let temp = Temp::new();
        let paths = temp.paths();
        let path = paths.config_file();
        storage::write(
            &path,
            &serde_json::json!({"version": 3, "appearance": {"icon": "midnight", "padding": 8}}),
        )
        .unwrap();
        storage::write_bytes(
            &paths.lua_file(),
            br#"teatime.config { appearance = { icon = "porcelain", scheme = "light" } }"#,
        )
        .unwrap();
        let effective = Config::load(&paths).unwrap();
        assert_eq!(effective.appearance.padding, 8);
        assert_eq!(effective.appearance.scheme, Scheme::Light);

        let base = Config::load_json(&paths).unwrap();
        base.save(&paths, &base).unwrap();
        let saved = storage::read::<Value>(&path).unwrap().unwrap();
        assert!(saved["appearance"].get("icon").is_none());
        assert_eq!(Config::load(&paths).unwrap(), effective);
    }

    #[test]
    fn migrates_v1_shortcuts_and_tracks_lines() {
        let temp = Temp::new();
        let paths = temp.paths();
        storage::write(
            &paths.config_file(),
            &serde_json::json!({
                "version": 1,
                "shortcuts": {
                    "new_tab": "Alt+T",
                    "close_window": "Alt+Q",
                    "fullscreen": "F11"
                }
            }),
        )
        .unwrap();
        let migrated = Config::load(&paths).unwrap();
        assert_eq!(migrated.version, 3);
        let active = migrated.active_bindings(None).unwrap();
        assert!(
            active
                .iter()
                .any(|b| b.keys == "Alt+T" && b.action == Action::TabNew { host: None })
        );
        assert!(active.iter().all(|b| b.keys != "Ctrl+Shift+T"));
        assert!(
            active
                .iter()
                .any(|b| b.keys == "Alt+Q" && b.action == Action::WindowClose)
        );
        assert!(active.iter().all(|b| b.keys != "Ctrl+Shift+Q"));

        // Saving v2 config lets active_bindings locate line numbers in config.json.
        migrated.save(&paths, &migrated).unwrap();
        let with_lines = migrated.active_bindings(Some(&paths)).unwrap();
        let alt_t = with_lines.iter().find(|b| b.keys == "Alt+T").unwrap();
        assert!(matches!(
            alt_t.source,
            crate::keybind::BindingSource::File { line: Some(line), .. } if line > 1
        ));
    }

    #[test]
    fn teatime_matches_terminator_panel_and_menu_colors() {
        let config = Config::default();
        let theme = config.theme("Teatime").unwrap();
        for (index, expected) in [
            (0, 0x2E3436),  // labels and selected menu background
            (4, 0x3465A4),  // panels
            (6, 0x06989A),  // selection, menu and function keys
            (7, 0xD3D7CF),  // panel borders and regular files
            (11, 0xFCE94F), // headings and selected menu text
            (15, 0xEEEEEC), // directories and menu text
        ] {
            assert_eq!(theme.palette[index], Rgb::hex(expected), "ANSI {index}");
        }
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

    #[test]
    fn cursor_color_defaults_to_theme_foreground_and_saves_overrides() {
        let temp = Temp::new();
        let paths = temp.paths();
        storage::write(&paths.config_file(), &serde_json::json!({"version": 3})).unwrap();
        let mut config = Config::load(&paths).unwrap();
        assert_eq!(config.terminal.cursor_color, CursorColor::Foreground);
        for theme in config.themes() {
            assert_eq!(
                config.terminal.cursor_color.resolve(theme),
                theme.foreground
            );
        }

        let custom = Rgb::hex(0xFF8800);
        for (setting, json) in [
            (CursorColor::Custom(custom), "#FF8800"),
            (CursorColor::Theme, "theme"),
            (CursorColor::Foreground, "foreground"),
        ] {
            let previous = config.clone();
            config.terminal.cursor_color = setting;
            config.save(&paths, &previous).unwrap();
            let saved = storage::read::<Value>(&paths.config_file())
                .unwrap()
                .unwrap();
            assert_eq!(saved["terminal"]["cursor_color"], json);
            assert_eq!(Config::load(&paths).unwrap(), config);
        }
        for theme in config.themes() {
            assert_eq!(CursorColor::Theme.resolve(theme), theme.cursor);
            assert_eq!(CursorColor::Custom(custom).resolve(theme), custom);
        }
        assert!(serde_json::from_value::<CursorColor>("#GG8800".into()).is_err());
    }

    #[test]
    fn neutral_defaults_and_backward_compatible_appearance() {
        let defaults = Config::default();
        assert_eq!(defaults.appearance.scheme, Scheme::Dark);
        assert_eq!(defaults.appearance.terminal_scheme, Scheme::Automatic);
        assert_eq!(defaults.appearance.dark_theme, "Teatime");
        assert_eq!(defaults.appearance.light_theme, "Paper");
        assert_eq!(defaults.appearance.padding, 4);
        assert!(!defaults.appearance.auto_hide_tab_bar);
        assert_eq!(fallback_theme(true).name, "Teatime");
        assert_eq!(fallback_theme(true).foreground, Rgb::hex(0xAAAAAA));
        assert_eq!(fallback_theme(true).background, Rgb::hex(0x000000));
        assert_eq!(fallback_theme(false).name, "Paper");

        // Legacy saved themes and configs missing newer appearance fields still load cleanly.
        let temp = Temp::new();
        let paths = temp.paths();
        storage::write(
            &paths.config_file(),
            &serde_json::json!({
                "version": 3,
                "appearance": {
                    "light_theme": "Porcelain",
                    "dark_theme": "Juniper"
                }
            }),
        )
        .unwrap();
        let loaded = Config::load(&paths).unwrap();
        assert_eq!(loaded.appearance.scheme, Scheme::Dark);
        assert_eq!(loaded.appearance.light_theme, "Porcelain");
        assert_eq!(loaded.appearance.dark_theme, "Juniper");
        assert_eq!(loaded.appearance.padding, 4);
        assert!(!loaded.appearance.auto_hide_tab_bar);

        for scheme in [Scheme::Light, Scheme::Automatic] {
            storage::write(
                &paths.config_file(),
                &serde_json::json!({"appearance": {"scheme": scheme}}),
            )
            .unwrap();
            assert_eq!(Config::load(&paths).unwrap().appearance.scheme, scheme);
        }

        // Padding above 24px is rejected.
        let mut bad = defaults;
        bad.appearance.padding = 25;
        assert!(bad.validate().is_err());
    }

    #[test]
    fn legacy_obsidian_theme_migrates_in_json_and_lua_unless_custom() {
        let temp = Temp::new();
        let paths = temp.paths();
        let path = paths.config_file();
        storage::write(
            &path,
            &serde_json::json!({
                "version": VERSION,
                "appearance": { "dark_theme": "Obsidian", "light_theme": "Obsidian" }
            }),
        )
        .unwrap();
        let loaded = Config::load_json(&paths).unwrap();
        assert_eq!(loaded.appearance.dark_theme, "Teatime");
        assert_eq!(loaded.appearance.light_theme, "Teatime");
        loaded.save(&paths, &loaded).unwrap();
        let saved = storage::read::<Value>(&path).unwrap().unwrap();
        assert_eq!(saved["appearance"]["dark_theme"], "Teatime");
        assert_eq!(saved["appearance"]["light_theme"], "Teatime");

        storage::write_bytes(
            &paths.lua_file(),
            br#"teatime.config { appearance = { dark_theme = "Obsidian" } }"#,
        )
        .unwrap();
        let effective = Config::load(&paths).unwrap();
        assert_eq!(effective.appearance.dark_theme, "Teatime");

        // An explicit custom theme named "Obsidian" stays selectable.
        let mut custom = fallback_theme(true).clone();
        custom.name = "Obsidian".into();
        let mut with_custom = Config::default();
        with_custom.custom_themes.push(custom);
        with_custom.appearance.dark_theme = "Obsidian".into();
        storage::write(&path, &with_custom).unwrap();
        let _ = std::fs::remove_file(paths.lua_file());
        let kept = Config::load(&paths).unwrap();
        assert_eq!(kept.appearance.dark_theme, "Obsidian");
    }
}
