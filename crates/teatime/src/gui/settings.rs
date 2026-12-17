use std::path::{Path, PathBuf};

use eframe::egui::{
    self, Align, Align2, Color32, CornerRadius, FontId, Frame, Layout, Margin, RichText, Sense,
    Stroke, StrokeKind, Ui, pos2, vec2,
};

use teatime_config::migration::{Migration, Source};

use super::{
    SystemFonts,
    ascii_logo::AsciiLogo,
    integration,
    terminal::rgb,
    theme::{
        Chrome, RADIUS_LG, RADIUS_MD, RADIUS_SM, destructive_button, draw_hairline_right, mark,
        primary_button, secondary_button, section_heading, setting_row,
    },
};
use crate::{
    action::{Action, Direction, SplitDirection, TabMoveDirection},
    config::{Config, Cursor, Icon, Interface, Remote, Scheme, Theme, Toolbar},
    keybind::BindingEntry,
    storage::Paths,
};

pub(super) const WINDOW_SIZE: [f32; 2] = [960.0, 640.0];
pub(super) const MIN_WINDOW_SIZE: [f32; 2] = [560.0, 400.0];

const VERSION_TAG: &str = concat!("v", env!("CARGO_PKG_VERSION"));
const WEBSITE_URL: &str = "https://teatime.w3b.net";
const GITHUB_URL: &str = "https://github.com/nkoster/teatime";

#[derive(Default)]
pub struct SettingsOutcome {
    pub reload: bool,
    pub open_url: Option<String>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Page {
    General,
    Themes,
    Typography,
    Layout,
    Behavior,
    Shortcuts,
    Remote,
    Server,
    Advanced,
    About,
}

impl Page {
    fn title(self) -> &'static str {
        match self {
            Self::General => "General",
            Self::Themes => "Themes",
            Self::Typography => "Typography & Cursor",
            Self::Layout => "Layout & Window",
            Self::Behavior => "Terminal & Scrollback",
            Self::Shortcuts => "Shortcuts",
            Self::Remote => "Remote Hosts",
            Self::Server => "Server",
            Self::Advanced => "Advanced",
            Self::About => "About",
        }
    }

    fn subtitle(self) -> &'static str {
        match self {
            Self::General => "Color scheme, surface style, and application icon.",
            Self::Themes => "Terminal color palettes, live preview, and custom theme files.",
            Self::Typography => "Monospace font rendering, spacing, and cursor appearance.",
            Self::Layout => "Chrome placement, viewport padding, and window behavior.",
            Self::Behavior => "Scrollback depth, clipboard, mouse reporting, and notices.",
            Self::Shortcuts => "Prefix chord key and action keybindings.",
            Self::Remote => "Saved SSH and Tailscale destinations for remote shells.",
            Self::Server => "Local headless daemon startup and socket location.",
            Self::Advanced => "Configuration files, live reload, and system integration.",
            Self::About => "Teatime terminal emulator & persistent multiplexer.",
        }
    }
}

const NAV_GROUPS: &[(&str, &[Page])] = &[
    (
        "Appearance",
        &[Page::General, Page::Themes, Page::Typography, Page::Layout],
    ),
    ("Terminal", &[Page::Behavior, Page::Shortcuts]),
    ("Connections", &[Page::Remote, Page::Server]),
    ("System", &[Page::Advanced]),
];

pub struct Settings {
    page: Page,
    theme_path: String,
    theme_edit: Option<Theme>,
    theme_original: Option<String>,
    remote_label: String,
    remote_host: String,
    socket: String,
    font_file: String,
    prefix: String,
    bind_keys: String,
    bind_action: usize,
    feedback: Option<(String, bool)>,
    ascii_logo: AsciiLogo,
}

impl Settings {
    pub fn new(config: &Config) -> Self {
        Self {
            page: Page::General,
            theme_path: String::new(),
            theme_edit: None,
            theme_original: None,
            remote_label: String::new(),
            remote_host: String::new(),
            socket: config
                .server
                .socket
                .as_ref()
                .map(|path| path.to_string_lossy().into_owned())
                .unwrap_or_default(),
            font_file: font_file_text(config),
            prefix: config.keybindings.prefix.clone(),
            bind_keys: String::new(),
            bind_action: 0,
            feedback: None,
            ascii_logo: AsciiLogo::new(),
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn show(
        &mut self,
        ui: &mut Ui,
        config: &mut Config,
        effective: &Config,
        chrome: Chrome,
        has_lua: bool,
        fonts: &mut Option<SystemFonts>,
        paths: &Paths,
        desktop_file: &Path,
        persistence: Option<&str>,
    ) -> SettingsOutcome {
        let compact = ui.available_width() < 720.0;
        let nav_panel = egui::Panel::left("settings-nav")
            .exact_size(if compact { 192.0 } else { 224.0 })
            .resizable(false)
            .frame(
                Frame::new()
                    .fill(chrome.surface)
                    .inner_margin(Margin::symmetric(12, 16)),
            )
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    mark(ui, chrome, 24.0);
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new("Settings")
                            .size(16.0)
                            .strong()
                            .color(chrome.text),
                    );
                });
                ui.add_space(16.0);
                let footer_height = 46.0;
                let scroll_height = (ui.available_height() - footer_height).max(0.0);
                egui::ScrollArea::vertical()
                    .id_salt("settings-nav-scroll")
                    .max_height(scroll_height)
                    .show(ui, |ui| {
                        for (group_idx, (group_name, pages)) in NAV_GROUPS.iter().enumerate() {
                            if group_idx > 0 {
                                ui.add_space(12.0);
                            }
                            section_heading(ui, chrome, group_name);
                            for &page in *pages {
                                if nav_item(ui, chrome, self.page == page, page.title()) {
                                    self.page = page;
                                    self.feedback = None;
                                }
                            }
                        }
                    });
                ui.with_layout(Layout::bottom_up(Align::LEFT), |ui| {
                    if nav_item_with_badge(
                        ui,
                        chrome,
                        self.page == Page::About,
                        Page::About.title(),
                        Some(VERSION_TAG),
                    ) {
                        self.page = Page::About;
                        self.feedback = None;
                    }
                    ui.add_space(6.0);
                    let (sep, _) =
                        ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
                    ui.painter()
                        .hline(sep.x_range(), sep.center().y, chrome.hairline());
                });
            });
        draw_hairline_right(ui, nav_panel.response.rect, chrome.edge);

        let mut outcome = SettingsOutcome::default();
        egui::CentralPanel::default()
            .frame(
                Frame::new()
                    .fill(chrome.base)
                    .inner_margin(Margin::symmetric(if compact { 16 } else { 28 }, 22)),
            )
            .show(ui, |ui| {
                egui::ScrollArea::vertical()
                    .id_salt(self.page.title())
                    .show(ui, |ui| {
                        ui.set_max_width(ui.available_width().min(680.0));
                        ui.label(
                            RichText::new(self.page.title())
                                .size(22.0)
                                .strong()
                                .color(chrome.text),
                        );
                        ui.add_space(2.0);
                        ui.label(
                            RichText::new(self.page.subtitle())
                                .size(13.0)
                                .color(chrome.text_muted),
                        );
                        if has_lua && self.page != Page::About {
                            ui.add_space(10.0);
                            Frame::new()
                                .fill(chrome.accent_subtle)
                                .stroke(Stroke::new(1.0, chrome.accent.gamma_multiply(0.4)))
                                .corner_radius(CornerRadius::same(RADIUS_MD))
                                .inner_margin(Margin::symmetric(12, 8))
                                .show(ui, |ui| {
                                    ui.label(
                                        RichText::new(
                                            "Changes save to config.json. Settings declared in init.lua take precedence.",
                                        )
                                        .size(12.0)
                                        .color(chrome.text),
                                    );
                                });
                        }
                        ui.add_space(16.0);

                        match self.page {
                            Page::General => {
                                chrome.card_frame().show(ui, |ui| {
                                    appearance(ui, config, chrome, false);
                                });
                                ui.add_space(12.0);
                                chrome.card_frame().show(ui, |ui| {
                                    icon_picker(ui, config, chrome);
                                });
                            }
                            Page::Themes => self.themes(ui, config, chrome),
                            Page::Typography => self.typography(
                                ui,
                                config,
                                chrome,
                                fonts.get_or_insert_with(SystemFonts::load),
                            ),
                            Page::Layout => layout_page(ui, config, chrome),
                            Page::Behavior => behavior_page(ui, config, chrome),
                            Page::Shortcuts => self.shortcuts_page(ui, config, effective, chrome, paths),
                            Page::Remote => self.remotes(ui, config, chrome),
                            Page::Server => self.server_page(ui, config, chrome),
                            Page::Advanced => {
                                outcome.reload |=
                                    self.advanced_page(ui, config, chrome, paths, desktop_file);
                            }
                            Page::About => {
                                outcome.open_url = self.about_page(ui, effective, chrome);
                            }
                        }

                        if let Some((message, is_error)) = &self.feedback {
                            ui.add_space(14.0);
                            ui.label(RichText::new(message).size(12.5).color(if *is_error {
                                chrome.status_danger
                            } else {
                                chrome.status_ok
                            }));
                        }
                        if let Some(error) = persistence {
                            ui.add_space(14.0);
                            Frame::new()
                                .fill(chrome.danger_subtle)
                                .stroke(Stroke::new(1.0, chrome.status_danger.gamma_multiply(0.5)))
                                .corner_radius(CornerRadius::same(RADIUS_MD))
                                .inner_margin(Margin::same(12))
                                .show(ui, |ui| {
                                    ui.horizontal(|ui| {
                                        ui.label(
                                            RichText::new(error)
                                                .size(12.5)
                                                .color(chrome.status_danger),
                                        );
                                        ui.with_layout(
                                            Layout::right_to_left(Align::Center),
                                            |ui| {
                                                if ui
                                                    .add(secondary_button(
                                                        chrome,
                                                        "Reload from disk",
                                                    ))
                                                    .clicked()
                                                {
                                                    outcome.reload = true;
                                                }
                                            },
                                        );
                                    });
                                });
                        }
                    });
            });
        outcome
    }

    pub fn refresh_paths(&mut self, previous: &Config, live: &Config) {
        if previous.server.socket != live.server.socket {
            self.socket = live
                .server
                .socket
                .as_ref()
                .map(|path| path.to_string_lossy().into_owned())
                .unwrap_or_default();
        }
        if previous.terminal.font_file != live.terminal.font_file {
            self.font_file = font_file_text(live);
        }
        if previous.keybindings.prefix != live.keybindings.prefix {
            self.prefix = live.keybindings.prefix.clone();
        }
    }

    fn typography(
        &mut self,
        ui: &mut Ui,
        config: &mut Config,
        chrome: Chrome,
        fonts: &SystemFonts,
    ) {
        chrome.card_frame().show(ui, |ui| {
            section_heading(ui, chrome, "Font");
            self.font_picker(ui, config, chrome, fonts);
            ui.add_space(12.0);
            setting_row(
                ui,
                chrome,
                "Font size",
                "Point size used in terminal panes",
                |ui| {
                    ui.add(
                        egui::Slider::new(&mut config.terminal.font_size, 8.0..=36.0).suffix(" pt"),
                    );
                },
            );
            ui.add_space(8.0);
            setting_row(
                ui,
                chrome,
                "Line height",
                "Vertical line spacing multiplier",
                |ui| {
                    ui.add(egui::Slider::new(
                        &mut config.terminal.line_height,
                        1.0..=1.8,
                    ));
                },
            );
        });

        ui.add_space(12.0);
        chrome.card_frame().show(ui, |ui| {
            section_heading(ui, chrome, "Cursor");
            setting_row(
                ui,
                chrome,
                "Cursor shape",
                "Displayed while a terminal pane has focus",
                |ui| {
                    segmented_choices(
                        ui,
                        chrome,
                        &mut config.terminal.cursor,
                        &[
                            (Cursor::Block, "Block"),
                            (Cursor::Beam, "Beam"),
                            (Cursor::Underline, "Underline"),
                        ],
                    );
                },
            );
            ui.add_space(8.0);
            setting_row(
                ui,
                chrome,
                "Blink cursor",
                "Pulse cursor visibility while the window is active",
                |ui| {
                    ui.checkbox(&mut config.terminal.cursor_blink, "");
                },
            );
        });

        ui.add_space(12.0);
        theme_preview(
            ui,
            selected_theme(ui.ctx(), config),
            chrome,
            config.terminal.font_size,
        );
    }

    fn shortcuts_page(
        &mut self,
        ui: &mut Ui,
        config: &mut Config,
        effective: &Config,
        chrome: Chrome,
        paths: &Paths,
    ) {
        chrome.card_frame().show(ui, |ui| {
            section_heading(ui, chrome, "Prefix chord");
            setting_row(
                ui,
                chrome,
                "Prefix key",
                "Leader key pressed before two-stroke bindings (e.g. Ctrl+B)",
                |ui| {
                    if ui
                        .add(secondary_button(chrome, "Apply").min_size(vec2(68.0, 26.0)))
                        .clicked()
                    {
                        let mut candidate = config.clone();
                        candidate.keybindings.prefix = self.prefix.trim().to_owned();
                        match candidate.validate() {
                            Ok(()) => {
                                *config = candidate;
                                self.feedback = Some(("Prefix key updated.".into(), false));
                            }
                            Err(error) => self.feedback = Some((error.to_string(), true)),
                        }
                    }
                    ui.add(
                        egui::TextEdit::singleline(&mut self.prefix)
                            .hint_text("Ctrl+B")
                            .desired_width(110.0),
                    );
                },
            );
            ui.add_space(8.0);
            setting_row(
                ui,
                chrome,
                "Prefix timeout",
                "How long to wait for the second key after pressing Prefix",
                |ui| {
                    ui.add(
                        egui::Slider::new(&mut config.keybindings.prefix_timeout_ms, 200..=10_000)
                            .suffix(" ms"),
                    );
                },
            );
        });

        ui.add_space(12.0);
        chrome.card_frame().show(ui, |ui| {
            section_heading(ui, chrome, "Add or override binding");
            let catalog = selectable_actions();
            ui.horizontal_wrapped(|ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut self.bind_keys)
                        .hint_text("Ctrl+Shift+D or Prefix V")
                        .desired_width(180.0),
                );
                let current_label = catalog[self.bind_action % catalog.len()].0;
                egui::ComboBox::from_id_salt("binding-action")
                    .selected_text(current_label)
                    .show_ui(ui, |ui| {
                        for (idx, (label, _)) in catalog.iter().enumerate() {
                            ui.selectable_value(&mut self.bind_action, idx, *label);
                        }
                    });
                if ui
                    .add(primary_button(chrome, "Add").min_size(vec2(68.0, 28.0)))
                    .clicked()
                {
                    let keys = self.bind_keys.trim().to_owned();
                    let action = catalog[self.bind_action % catalog.len()].1.clone();
                    let mut candidate = config.clone();
                    candidate.keybindings.bindings.retain(|b| b.keys != keys);
                    candidate.keybindings.bindings.push(BindingEntry {
                        keys,
                        action,
                        enabled: true,
                    });
                    match candidate.validate() {
                        Ok(()) => {
                            *config = candidate;
                            self.bind_keys.clear();
                            self.feedback = Some(("Binding saved.".into(), false));
                        }
                        Err(error) => self.feedback = Some((error.to_string(), true)),
                    }
                }
            });

            if !config.keybindings.bindings.is_empty() {
                ui.add_space(12.0);
                section_heading(ui, chrome, "Custom overrides");
                let mut remove = None;
                for (idx, binding) in config.keybindings.bindings.iter().enumerate() {
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(&binding.keys)
                                .monospace()
                                .size(12.0)
                                .color(chrome.text),
                        );
                        ui.label(
                            RichText::new(binding.action.name())
                                .size(12.5)
                                .color(chrome.text_muted),
                        );
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui
                                .add(
                                    destructive_button(chrome, "Remove").min_size(vec2(64.0, 24.0)),
                                )
                                .clicked()
                            {
                                remove = Some(idx);
                            }
                        });
                    });
                }
                if let Some(idx) = remove {
                    config.keybindings.bindings.remove(idx);
                }
            }
        });

        ui.add_space(12.0);
        chrome.card_frame().show(ui, |ui| {
            section_heading(ui, chrome, "Active bindings");
            match effective.active_bindings(Some(paths)) {
                Ok(active) => {
                    egui::Grid::new("active-bindings-grid")
                        .striped(true)
                        .spacing([16.0, 6.0])
                        .show(ui, |ui| {
                            for col in ["Keys", "Action", "Args", "Source"] {
                                ui.label(
                                    RichText::new(col)
                                        .size(11.5)
                                        .strong()
                                        .color(chrome.text_muted),
                                );
                            }
                            ui.end_row();
                            for binding in active {
                                ui.label(
                                    RichText::new(binding.expanded_keys())
                                        .monospace()
                                        .size(12.0)
                                        .color(chrome.text),
                                );
                                ui.label(
                                    RichText::new(binding.action.name())
                                        .monospace()
                                        .size(12.0)
                                        .color(chrome.text_muted),
                                );
                                ui.label(
                                    RichText::new(binding.action.args_display())
                                        .monospace()
                                        .size(11.5)
                                        .color(chrome.text_faint),
                                );
                                ui.label(
                                    RichText::new(binding.source.to_string())
                                        .size(11.5)
                                        .color(chrome.text_faint),
                                );
                                ui.end_row();
                            }
                        });
                }
                Err(error) => {
                    ui.label(
                        RichText::new(error.to_string())
                            .size(12.5)
                            .color(chrome.status_danger),
                    );
                }
            }
        });
    }

    fn font_picker(
        &mut self,
        ui: &mut Ui,
        config: &mut Config,
        chrome: Chrome,
        fonts: &SystemFonts,
    ) {
        const BUILT_IN: &str = "Built-in monospace font";
        const CUSTOM_FILE: &str = "Custom font file";
        let custom = config.terminal.font_file.is_some();
        let family = config.terminal.font_family.as_deref();
        let selected = if custom {
            CUSTOM_FILE
        } else {
            family.unwrap_or(BUILT_IN)
        };
        let choice = egui::ComboBox::from_id_salt("terminal-font")
            .selected_text(selected)
            .width(ui.available_width())
            .wrap_mode(egui::TextWrapMode::Truncate)
            .show_ui(ui, |ui| {
                ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);
                if ui
                    .selectable_label(!custom && family.is_none(), BUILT_IN)
                    .clicked()
                {
                    return Some(None);
                }
                for name in &fonts.families {
                    if ui
                        .selectable_label(!custom && family == Some(name), name)
                        .clicked()
                    {
                        return Some(Some(name));
                    }
                }
                None
            })
            .inner
            .flatten();
        if let Some(choice) = choice {
            let mut next = config.clone();
            next.terminal.font_family = choice.cloned();
            next.terminal.font_file = None;
            let result = next.validate().and_then(|()| match choice {
                Some(name) => fonts.read(name).map(|_| ()),
                None => Ok(()),
            });
            match result {
                Ok(()) => {
                    *config = next;
                    self.feedback = None;
                }
                Err(error) => self.feedback = Some((error.to_string(), true)),
            }
        }

        ui.add_space(6.0);
        egui::CollapsingHeader::new(CUSTOM_FILE)
            .default_open(custom)
            .show(ui, |ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut self.font_file)
                        .hint_text("Absolute font file path")
                        .desired_width(f32::INFINITY),
                );
                if ui.add(secondary_button(chrome, "Apply file")).clicked() {
                    let path = PathBuf::from(self.font_file.trim());
                    match super::read_font(&path, 0) {
                        Ok(_) => {
                            config.terminal.font_file = Some(path);
                            config.terminal.font_family = None;
                            self.feedback = Some(("Font updated.".into(), false));
                        }
                        Err(error) => self.feedback = Some((error.to_string(), true)),
                    }
                }
            });
    }

    fn themes(&mut self, ui: &mut Ui, config: &mut Config, chrome: Chrome) {
        chrome.card_frame().show(ui, |ui| {
            theme_selectors(ui, config, chrome);
        });
        ui.add_space(12.0);
        let current = selected_theme(ui.ctx(), config).clone();
        theme_preview(ui, &current, chrome, config.terminal.font_size);
        ui.add_space(10.0);

        let name = current.name.clone();
        let is_custom = config.custom_themes.iter().any(|theme| theme.name == name);
        ui.horizontal(|ui| {
            if ui
                .add(secondary_button(chrome, "Duplicate theme").min_size(vec2(124.0, 28.0)))
                .clicked()
            {
                let mut draft = current.clone();
                draft.name = format!("{} copy", draft.name);
                self.theme_original = None;
                self.theme_edit = Some(draft);
            }
            if is_custom
                && ui
                    .add(secondary_button(chrome, "Edit theme").min_size(vec2(96.0, 28.0)))
                    .clicked()
            {
                self.theme_original = Some(name.clone());
                self.theme_edit = Some(current.clone());
            }
            if is_custom
                && ui
                    .add(destructive_button(chrome, "Remove theme").min_size(vec2(114.0, 28.0)))
                    .clicked()
            {
                config.custom_themes.retain(|theme| theme.name != name);
                if config.appearance.light_theme == name {
                    config.appearance.light_theme = "Paper".into();
                }
                if config.appearance.dark_theme == name {
                    config.appearance.dark_theme = "Obsidian".into();
                }
            }
        });

        if let Some(draft) = &mut self.theme_edit {
            ui.add_space(12.0);
            let mut abort = false;
            chrome.card_frame().show(ui, |ui| {
                section_heading(ui, chrome, "Custom theme editor");
                ui.add(
                    egui::TextEdit::singleline(&mut draft.name)
                        .hint_text("Theme name")
                        .desired_width(240.0),
                );
                ui.add_space(8.0);
                ui.horizontal_wrapped(|ui| {
                    for (title, color) in [
                        ("Text", &mut draft.foreground),
                        ("Background", &mut draft.background),
                        ("Cursor", &mut draft.cursor),
                        ("Selection", &mut draft.selection),
                    ] {
                        ui.color_edit_button_srgb(&mut color.0).on_hover_text(title);
                        ui.label(RichText::new(title).size(12.5).color(chrome.text_muted));
                        ui.add_space(6.0);
                    }
                });
                ui.add_space(8.0);
                ui.label(
                    RichText::new("ANSI palette (0–15)")
                        .size(12.0)
                        .color(chrome.text_muted),
                );
                ui.horizontal_wrapped(|ui| {
                    for (index, color) in draft.palette.iter_mut().enumerate() {
                        ui.color_edit_button_srgb(&mut color.0)
                            .on_hover_text(format!("ANSI {index}"));
                    }
                });
                ui.add_space(10.0);
                theme_preview(ui, draft, chrome, config.terminal.font_size);
                ui.add_space(10.0);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui
                        .add(primary_button(chrome, "Save theme").min_size(vec2(96.0, 28.0)))
                        .clicked()
                    {
                        let mut candidate = config.clone();
                        if let Some(original) = &self.theme_original {
                            candidate
                                .custom_themes
                                .retain(|theme| &theme.name != original);
                            if &candidate.appearance.light_theme == original {
                                candidate.appearance.light_theme = draft.name.clone();
                            }
                            if &candidate.appearance.dark_theme == original {
                                candidate.appearance.dark_theme = draft.name.clone();
                            }
                        }
                        candidate.custom_themes.push(draft.clone());
                        match candidate.validate() {
                            Ok(()) => {
                                *config = candidate;
                                abort = true;
                                self.feedback = Some(("Theme saved.".into(), false));
                            }
                            Err(error) => self.feedback = Some((error.to_string(), true)),
                        }
                    }
                    if ui
                        .add(secondary_button(chrome, "Cancel").min_size(vec2(76.0, 28.0)))
                        .clicked()
                    {
                        abort = true;
                    }
                });
            });
            if abort {
                self.theme_edit = None;
            }
        }

        ui.add_space(12.0);
        chrome.card_frame().show(ui, |ui| {
            section_heading(ui, chrome, "Import & export");
            ui.add(
                egui::TextEdit::singleline(&mut self.theme_path)
                    .hint_text("/path/to/theme.json")
                    .desired_width(ui.available_width()),
            );
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if ui
                    .add(secondary_button(chrome, "Import theme").min_size(vec2(106.0, 28.0)))
                    .clicked()
                {
                    match Theme::import(Path::new(&self.theme_path)).and_then(|theme| {
                        let mut candidate = config.clone();
                        candidate.custom_themes.push(theme);
                        candidate.validate()?;
                        *config = candidate;
                        Ok(())
                    }) {
                        Ok(()) => self.feedback = Some(("Theme imported.".into(), false)),
                        Err(error) => self.feedback = Some((error.to_string(), true)),
                    }
                }
                let path = Path::new(&self.theme_path);
                let can_export = !path.exists() && !self.theme_path.trim().is_empty();
                if ui
                    .add_enabled(
                        can_export,
                        secondary_button(chrome, "Export selected").min_size(vec2(118.0, 28.0)),
                    )
                    .clicked()
                {
                    self.feedback = Some(match selected_theme(ui.ctx(), config).export(path) {
                        Ok(()) => ("Theme exported.".into(), false),
                        Err(error) => (error.to_string(), true),
                    });
                }
            });
        });
    }

    fn remotes(&mut self, ui: &mut Ui, config: &mut Config, chrome: Chrome) {
        chrome.card_frame().show(ui, |ui| {
            section_heading(ui, chrome, "Configured hosts");
            ui.label(
                RichText::new(
                    "Use an OpenSSH alias, user@host, ssh://host, or tailscale://node. The remote host needs Teatime on PATH.",
                )
                .size(12.5)
                .color(chrome.text_muted),
            );
            ui.add_space(10.0);
            let mut remove = None;
            if config.remote_hosts.is_empty() {
                ui.label(
                    RichText::new("No remote hosts configured yet.")
                        .size(12.5)
                        .color(chrome.text_faint),
                );
            } else {
                for (index, remote) in config.remote_hosts.iter().enumerate() {
                    Frame::new()
                        .fill(chrome.base)
                        .stroke(Stroke::new(1.0, chrome.edge))
                        .corner_radius(CornerRadius::same(RADIUS_MD))
                        .inner_margin(Margin::symmetric(12, 8))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.label(
                                    RichText::new(&remote.label)
                                        .size(13.0)
                                        .strong()
                                        .color(chrome.text),
                                );
                                ui.label(
                                    RichText::new(&remote.host)
                                        .monospace()
                                        .size(12.0)
                                        .color(chrome.text_muted),
                                );
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    if ui
                                        .add(
                                            destructive_button(chrome, "Remove")
                                                .min_size(vec2(66.0, 24.0)),
                                        )
                                        .clicked()
                                    {
                                        remove = Some(index);
                                    }
                                });
                            });
                        });
                    ui.add_space(4.0);
                }
            }
            if let Some(index) = remove {
                config.remote_hosts.remove(index);
            }
        });

        ui.add_space(12.0);
        chrome.card_frame().show(ui, |ui| {
            section_heading(ui, chrome, "Add remote host");
            ui.horizontal_wrapped(|ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut self.remote_label)
                        .hint_text("Label (e.g. Prod)")
                        .desired_width(150.0),
                );
                ui.add(
                    egui::TextEdit::singleline(&mut self.remote_host)
                        .hint_text("user@host or tailscale://node")
                        .desired_width(240.0),
                );
                if ui
                    .add(primary_button(chrome, "Add host").min_size(vec2(88.0, 28.0)))
                    .clicked()
                {
                    let mut candidate = config.clone();
                    candidate.remote_hosts.push(Remote {
                        label: self.remote_label.trim().into(),
                        host: self.remote_host.trim().into(),
                    });
                    match candidate.validate() {
                        Ok(()) => {
                            *config = candidate;
                            self.remote_label.clear();
                            self.remote_host.clear();
                            self.feedback = Some(("Remote host added.".into(), false));
                        }
                        Err(error) => self.feedback = Some((error.to_string(), true)),
                    }
                }
            });
        });
    }

    fn server_page(&mut self, ui: &mut Ui, config: &mut Config, chrome: Chrome) {
        chrome.card_frame().show(ui, |ui| {
            section_heading(ui, chrome, "Local daemon");
            setting_row(
                ui,
                chrome,
                "Auto-start local server",
                "Launch teatimed on demand when opening terminals",
                |ui| {
                    ui.checkbox(&mut config.server.auto_start, "");
                },
            );
            ui.add_space(12.0);
            ui.label(
                RichText::new("Custom Unix socket path")
                    .size(13.0)
                    .color(chrome.text),
            );
            ui.label(
                RichText::new("Leave empty to use the default XDG runtime socket.")
                    .size(12.0)
                    .color(chrome.text_muted),
            );
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut self.socket)
                        .hint_text("$XDG_RUNTIME_DIR/teatime/control.sock")
                        .desired_width((ui.available_width() - 108.0).max(180.0)),
                );
                if ui
                    .add(secondary_button(chrome, "Apply socket").min_size(vec2(98.0, 28.0)))
                    .clicked()
                {
                    let trimmed = self.socket.trim();
                    let path = PathBuf::from(trimmed);
                    if trimmed.is_empty() || path.is_absolute() {
                        config.server.socket = (!trimmed.is_empty()).then_some(path);
                        self.feedback = Some(("Socket updated for future launches.".into(), false));
                    } else {
                        self.feedback = Some(("Enter an absolute socket path.".into(), true));
                    }
                }
            });
        });
    }

    fn advanced_page(
        &mut self,
        ui: &mut Ui,
        config: &Config,
        chrome: Chrome,
        paths: &Paths,
        desktop_file: &Path,
    ) -> bool {
        let mut reload = false;
        chrome.card_frame().show(ui, |ui| {
            section_heading(ui, chrome, "Files & state");
            for (label, path) in [
                ("Preferences (JSON)", paths.config_file()),
                ("Lua overrides", paths.lua_file()),
                ("Desktop layout state", desktop_file.to_owned()),
            ] {
                let text = path.display().to_string();
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.label(RichText::new(label).size(12.5).color(chrome.text_muted));
                        ui.label(
                            RichText::new(&text)
                                .monospace()
                                .size(11.5)
                                .color(chrome.text),
                        );
                    });
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui
                            .add(secondary_button(chrome, "Copy").min_size(vec2(56.0, 24.0)))
                            .clicked()
                        {
                            ui.ctx().copy_text(text.clone());
                            self.feedback = Some(("Path copied to clipboard.".into(), false));
                        }
                    });
                });
                ui.add_space(6.0);
            }
            ui.add_space(6.0);
            if ui
                .add(
                    secondary_button(chrome, "Reload configuration from disk")
                        .min_size(vec2(210.0, 30.0)),
                )
                .clicked()
            {
                reload = true;
            }
        });

        ui.add_space(12.0);
        chrome.card_frame().show(ui, |ui| {
            section_heading(ui, chrome, "Desktop & CLI integration");
            ui.horizontal_wrapped(|ui| {
                #[cfg(any(target_os = "linux", target_os = "freebsd"))]
                if ui
                    .add(
                        secondary_button(chrome, "Install desktop launcher")
                            .min_size(vec2(170.0, 28.0)),
                    )
                    .clicked()
                {
                    match integration::install_desktop(config.appearance.icon) {
                        Ok(msg) => self.feedback = Some((msg, false)),
                        Err(err) => self.feedback = Some((err.to_string(), true)),
                    }
                }
                #[cfg(not(any(target_os = "linux", target_os = "freebsd")))]
                let _ = config;
                if ui
                    .add(
                        secondary_button(chrome, "Add CLI to ~/.local/bin")
                            .min_size(vec2(170.0, 28.0)),
                    )
                    .clicked()
                {
                    match integration::install_cli() {
                        Ok(msg) => self.feedback = Some((msg, false)),
                        Err(err) => self.feedback = Some((err.to_string(), true)),
                    }
                }
            });
        });
        reload
    }

    fn about_page(&mut self, ui: &mut Ui, effective: &Config, chrome: Chrome) -> Option<String> {
        let mut open_url = None;
        let theme = selected_theme(ui.ctx(), effective);
        self.ascii_logo.show(ui, chrome, theme);

        ui.add_space(12.0);
        chrome.card_frame().show(ui, |ui| {
            ui.horizontal(|ui| {
                mark(ui, chrome, 28.0);
                ui.add_space(6.0);
                ui.vertical(|ui| {
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new("Teatime")
                                .size(16.0)
                                .strong()
                                .color(chrome.text),
                        );
                        Frame::new()
                            .fill(chrome.base)
                            .stroke(Stroke::new(1.0, chrome.edge))
                            .corner_radius(CornerRadius::same(RADIUS_SM))
                            .inner_margin(Margin::symmetric(6, 2))
                            .show(ui, |ui| {
                                ui.label(
                                    RichText::new(VERSION_TAG)
                                        .monospace()
                                        .size(11.5)
                                        .color(chrome.accent),
                                );
                            });
                    });
                    ui.label(
                        RichText::new("It's terminal o'clock!")
                            .size(12.0)
                            .color(chrome.text_muted),
                    );
                });
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui
                        .add(secondary_button(chrome, "Copy version").min_size(vec2(96.0, 26.0)))
                        .on_hover_cursor(egui::CursorIcon::PointingHand)
                        .clicked()
                    {
                        let info = format!(
                            "teatime {} (protocol {})",
                            env!("CARGO_PKG_VERSION"),
                            teatime_protocol::VERSION
                        );
                        ui.ctx().copy_text(info);
                        self.feedback = Some(("Version info copied to clipboard.".into(), false));
                    }
                });
            });

            ui.add_space(10.0);
            let (sep, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
            ui.painter()
                .hline(sep.x_range(), sep.center().y, chrome.hairline());
            ui.add_space(10.0);

            let protocol_label = format!("v{}", teatime_protocol::VERSION);
            for (label, value) in [
                ("Version", env!("CARGO_PKG_VERSION")),
                ("Wire protocol", protocol_label.as_str()),
                ("License", "MIT"),
            ] {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(label).size(12.5).color(chrome.text_muted));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.label(
                            RichText::new(value)
                                .monospace()
                                .size(12.5)
                                .color(chrome.text),
                        );
                    });
                });
                ui.add_space(4.0);
            }

            ui.add_space(6.0);
            ui.horizontal_wrapped(|ui| {
                if ui
                    .add(secondary_button(chrome, "Website").min_size(vec2(84.0, 28.0)))
                    .on_hover_text(WEBSITE_URL)
                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                    .clicked()
                {
                    open_url = Some(WEBSITE_URL.to_owned());
                }
                if ui
                    .add(secondary_button(chrome, "GitHub").min_size(vec2(84.0, 28.0)))
                    .on_hover_text(GITHUB_URL)
                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                    .clicked()
                {
                    open_url = Some(GITHUB_URL.to_owned());
                }
            });
        });

        open_url
    }
}

fn nav_item(ui: &mut Ui, chrome: Chrome, selected: bool, label: &str) -> bool {
    nav_item_with_badge(ui, chrome, selected, label, None)
}

fn nav_item_with_badge(
    ui: &mut Ui,
    chrome: Chrome,
    selected: bool,
    label: &str,
    badge: Option<&str>,
) -> bool {
    let desired = vec2(ui.available_width(), 28.0);
    let (rect, response) = ui.allocate_exact_size(desired, Sense::click());
    if selected {
        ui.painter()
            .rect_filled(rect, CornerRadius::same(RADIUS_SM), chrome.surface_raised);
        ui.painter().vline(
            rect.left() + 1.0,
            (rect.top() + 5.0)..=(rect.bottom() - 5.0),
            Stroke::new(2.0, chrome.accent),
        );
    } else if response.hovered() {
        ui.painter()
            .rect_filled(rect, CornerRadius::same(RADIUS_SM), chrome.surface_hover);
    }
    ui.painter().text(
        pos2(rect.left() + 10.0, rect.center().y),
        Align2::LEFT_CENTER,
        label,
        FontId::proportional(13.0),
        if selected {
            chrome.text
        } else {
            chrome.text_muted
        },
    );
    if let Some(badge) = badge {
        ui.painter().text(
            pos2(rect.right() - 10.0, rect.center().y),
            Align2::RIGHT_CENTER,
            badge,
            FontId::monospace(11.0),
            if selected {
                chrome.accent
            } else {
                chrome.text_faint
            },
        );
    }
    response
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .clicked()
}

fn layout_page(ui: &mut Ui, config: &mut Config, chrome: Chrome) {
    chrome.card_frame().show(ui, |ui| {
        section_heading(ui, chrome, "Tab bar & canvas");
        ui.label(
            RichText::new("Chrome bar placement")
                .size(13.5)
                .color(chrome.text),
        );
        ui.label(
            RichText::new("Move the tab strip without disturbing open split panes.")
                .size(12.0)
                .color(chrome.text_muted),
        );
        ui.add_space(8.0);
        toolbar_picker(ui, chrome, &mut config.appearance.toolbar);
        ui.add_space(12.0);
        setting_row(
            ui,
            chrome,
            "Auto-hide single-tab bar",
            "Hide the tab strip when only one tab is open and the sidebar is closed",
            |ui| {
                ui.checkbox(&mut config.appearance.auto_hide_tab_bar, "");
            },
        );
        ui.add_space(8.0);
        setting_row(
            ui,
            chrome,
            "Terminal padding",
            "Inner canvas margin around the terminal grid (0 = edge-to-edge)",
            |ui| {
                ui.add(egui::Slider::new(&mut config.appearance.padding, 0..=24).suffix(" px"));
            },
        );
    });

    ui.add_space(12.0);
    chrome.card_frame().show(ui, |ui| {
        section_heading(ui, chrome, "Window");
        setting_row(
            ui,
            chrome,
            "Native window decorations",
            "Display OS title bar and window frame",
            |ui| {
                ui.checkbox(&mut config.window.decorations, "");
            },
        );
        ui.add_space(8.0);
        setting_row(
            ui,
            chrome,
            "Start in fullscreen",
            "Open new sessions directly in fullscreen mode",
            |ui| {
                ui.checkbox(&mut config.window.fullscreen, "");
            },
        );
        ui.add_space(8.0);
        setting_row(
            ui,
            chrome,
            "Restore layouts on launch",
            "Reopen previous window geometry, tabs, and split panes",
            |ui| {
                ui.checkbox(&mut config.window.restore_layout, "");
            },
        );
    });
}

fn behavior_page(ui: &mut Ui, config: &mut Config, chrome: Chrome) {
    chrome.card_frame().show(ui, |ui| {
        section_heading(ui, chrome, "Scrollback");
        setting_row(
            ui,
            chrome,
            "Retained scrollback lines",
            "Server-owned scrollback history per session (applies to new daemons)",
            |ui| {
                ui.add(
                    egui::Slider::new(
                        &mut config.terminal.scrollback_lines,
                        0..=teatime_protocol::MAX_SCROLLBACK_LINES,
                    )
                    .logarithmic(true),
                );
            },
        );
        ui.add_space(4.0);
        ui.label(
            RichText::new(
                "Scroll inline with the mouse wheel or Shift+PageUp/PageDown, or search history with Find.",
            )
            .size(12.0)
            .color(chrome.text_faint),
        );
    });

    ui.add_space(12.0);
    chrome.card_frame().show(ui, |ui| {
        section_heading(ui, chrome, "Interaction & clipboard");
        setting_row(
            ui,
            chrome,
            "Mouse reporting",
            "Forward mouse clicks and wheel events to terminal applications",
            |ui| {
                ui.checkbox(&mut config.terminal.mouse_reporting, "");
            },
        );
        ui.add_space(8.0);
        setting_row(
            ui,
            chrome,
            "Report right-clicks",
            "Send right-clicks to the terminal application when it requests mouse input. Shift-right-click opens the Teatime menu.",
            |ui| {
                ui.add_enabled(
                    config.terminal.mouse_reporting,
                    egui::Checkbox::without_text(&mut config.terminal.mouse_reporting_right_click),
                );
            },
        );
        ui.add_space(8.0);
        setting_row(
            ui,
            chrome,
            "Copy on select",
            "Automatically copy selected terminal text to the clipboard",
            |ui| {
                ui.checkbox(&mut config.terminal.copy_on_select, "");
            },
        );
        ui.add_space(8.0);
        setting_row(
            ui,
            chrome,
            "Confirm multiline paste",
            "Ask before sending multi-line clipboard text to the shell",
            |ui| {
                ui.checkbox(&mut config.terminal.confirm_multiline_paste, "");
            },
        );
        ui.add_space(8.0);
        setting_row(
            ui,
            chrome,
            "Notify on non-zero shell exit",
            "Display a notice when a shell exits with a non-zero status while other panes remain open",
            |ui| {
                ui.checkbox(&mut config.terminal.notify_on_exit, "");
            },
        );
    });
}

fn font_file_text(config: &Config) -> String {
    config
        .terminal
        .font_file
        .as_ref()
        .map(|path| path.to_string_lossy().into_owned())
        .unwrap_or_default()
}

pub struct Onboarding {
    imports: Vec<(Source, PathBuf)>,
    preview: Option<Migration>,
    feedback: Option<String>,
}

impl Default for Onboarding {
    fn default() -> Self {
        Self {
            imports: [Source::Tmux, Source::Ghostty, Source::Herd]
                .into_iter()
                .filter_map(|source| source.discover().map(|path| (source, path)))
                .collect(),
            preview: None,
            feedback: None,
        }
    }
}

impl Onboarding {
    pub fn show(
        &mut self,
        ui: &mut Ui,
        config: &mut Config,
        chrome: Chrome,
        error: Option<&str>,
    ) -> bool {
        let mut finish = false;
        egui::CentralPanel::default()
            .frame(
                Frame::new()
                    .fill(chrome.base)
                    .inner_margin(Margin::symmetric(36, 28)),
            )
            .show(ui, |ui| {
                egui::ScrollArea::vertical().show(ui, |ui| {
                    ui.set_max_width(ui.available_width().min(880.0));
                    ui.horizontal(|ui| {
                        mark(ui, chrome, 30.0);
                        ui.add_space(6.0);
                        ui.label(
                            RichText::new("Teatime")
                                .size(18.0)
                                .strong()
                                .color(chrome.text),
                        );
                    });
                    ui.add_space(16.0);
                    ui.label(
                        RichText::new("Make Teatime yours")
                            .size(28.0)
                            .strong()
                            .color(chrome.text),
                    );
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new(
                            "Choose your appearance and terminal theme. Everything can be adjusted anytime in Settings.",
                        )
                        .size(13.5)
                        .color(chrome.text_muted),
                    );
                    ui.add_space(20.0);

                    if ui.available_width() >= 700.0 {
                        ui.columns(2, |columns| {
                            chrome.card_frame().show(&mut columns[0], |ui| {
                                appearance(ui, config, chrome, true);
                                ui.add_space(12.0);
                                icon_picker(ui, config, chrome);
                            });
                            chrome.card_frame().show(&mut columns[1], |ui| {
                                section_heading(ui, chrome, "Terminal preview");
                                let theme = selected_theme(ui.ctx(), config).clone();
                                theme_preview(ui, &theme, chrome, 14.5);
                                ui.add_space(14.0);
                                theme_selectors(ui, config, chrome);
                            });
                        });
                    } else {
                        chrome.card_frame().show(ui, |ui| {
                            appearance(ui, config, chrome, true);
                            ui.add_space(12.0);
                            icon_picker(ui, config, chrome);
                        });
                        ui.add_space(12.0);
                        chrome.card_frame().show(ui, |ui| {
                            section_heading(ui, chrome, "Terminal preview");
                            let theme = selected_theme(ui.ctx(), config).clone();
                            theme_preview(ui, &theme, chrome, 14.5);
                            ui.add_space(14.0);
                            theme_selectors(ui, config, chrome);
                        });
                    }

                    ui.add_space(12.0);
                    self.import(ui, config, chrome);
                    self.integration(ui, chrome, config.appearance.icon);

                    if let Some(error) = error {
                        ui.add_space(10.0);
                        ui.label(
                            RichText::new(error)
                                .size(12.5)
                                .color(chrome.status_danger),
                        );
                    }
                    ui.add_space(18.0);
                    let (sep, _) =
                        ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
                    ui.painter()
                        .hline(sep.x_range(), sep.center().y, chrome.hairline());
                    ui.add_space(14.0);
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        finish = ui
                            .add(
                                primary_button(chrome, "Open terminal")
                                    .min_size(vec2(148.0, 36.0)),
                            )
                            .clicked();
                    });
                });
            });
        finish
    }

    fn import(&mut self, ui: &mut Ui, config: &mut Config, chrome: Chrome) {
        if self.imports.is_empty() {
            return;
        }
        chrome.card_frame().show(ui, |ui| {
            ui.collapsing("Import existing configuration", |ui| {
                ui.add_space(4.0);
                ui.horizontal_wrapped(|ui| {
                    for (source, path) in &self.imports {
                        if ui
                            .add(secondary_button(chrome, &format!("Preview {source}")))
                            .on_hover_text(path.display().to_string())
                            .clicked()
                        {
                            match Migration::read(*source, path, config) {
                                Ok(report) => {
                                    self.preview = Some(report);
                                    self.feedback = None;
                                }
                                Err(error) => {
                                    self.preview = None;
                                    self.feedback = Some(error.to_string());
                                }
                            }
                        }
                    }
                });
                if let Some(report) = &self.preview {
                    ui.add_space(8.0);
                    chrome.input_frame().show(ui, |ui| {
                        egui::ScrollArea::vertical()
                            .id_salt("import-preview")
                            .max_height(140.0)
                            .show(ui, |ui| {
                                for entry in &report.entries {
                                    let status =
                                        entry.reason.as_deref().unwrap_or("Ready to import");
                                    ui.label(
                                        RichText::new(format!(
                                            "{} · {} · {status}",
                                            entry.line, entry.directive
                                        ))
                                        .monospace()
                                        .size(11.5)
                                        .color(chrome.text_muted),
                                    );
                                }
                            });
                    });
                    ui.add_space(8.0);
                    if ui
                        .add(primary_button(chrome, "Use compatible settings"))
                        .clicked()
                        && let Some(report) = self.preview.take()
                    {
                        match Migration::read(report.source, &report.path, config) {
                            Ok(latest) => {
                                *config = latest.config;
                                self.feedback = Some(
                                    "Imported settings will be saved when you open the terminal."
                                        .into(),
                                );
                            }
                            Err(error) => self.feedback = Some(error.to_string()),
                        }
                    }
                }
            });
        });
        ui.add_space(8.0);
    }

    fn integration(&mut self, ui: &mut Ui, chrome: Chrome, variant: Icon) {
        chrome.card_frame().show(ui, |ui| {
            ui.collapsing("Desktop and command-line integration", |ui| {
                ui.add_space(4.0);
                ui.horizontal_wrapped(|ui| {
                    #[cfg(target_os = "linux")]
                    if ui
                        .add(secondary_button(chrome, "Install desktop launcher"))
                        .clicked()
                    {
                        self.feedback = Some(
                            integration::install_desktop(variant)
                                .unwrap_or_else(|error| error.to_string()),
                        );
                    }
                    #[cfg(not(target_os = "linux"))]
                    let _ = variant;
                    if ui
                        .add(secondary_button(chrome, "Add CLI to ~/.local/bin"))
                        .clicked()
                    {
                        self.feedback = Some(
                            integration::install_cli().unwrap_or_else(|error| error.to_string()),
                        );
                    }
                });
            });
            if let Some(message) = &self.feedback {
                ui.add_space(6.0);
                ui.label(RichText::new(message).size(12.0).color(chrome.text_muted));
            }
        });
    }
}

fn icon_picker(ui: &mut Ui, config: &mut Config, chrome: Chrome) {
    section_heading(ui, chrome, "Application icon");
    segmented_choices(
        ui,
        chrome,
        &mut config.appearance.icon,
        &[
            (Icon::Classic, "Classic"),
            (Icon::Midnight, "Midnight"),
            (Icon::Porcelain, "Porcelain"),
        ],
    );
}

fn appearance(ui: &mut Ui, config: &mut Config, chrome: Chrome, include_toolbar: bool) {
    section_heading(ui, chrome, "Color scheme");
    segmented_choices(
        ui,
        chrome,
        &mut config.appearance.scheme,
        &[
            (Scheme::Automatic, "Automatic"),
            (Scheme::Light, "Light"),
            (Scheme::Dark, "Dark"),
        ],
    );
    ui.add_space(12.0);
    section_heading(ui, chrome, "Interface surface");
    segmented_choices(
        ui,
        chrome,
        &mut config.appearance.interface,
        &[(Interface::Classic, "Classic"), (Interface::Glass, "Glass")],
    );
    if config.appearance.interface == Interface::Glass {
        ui.add_space(8.0);
        setting_row(
            ui,
            chrome,
            "Opacity",
            "Background blur follows compositor support",
            |ui| {
                ui.add(egui::Slider::new(
                    &mut config.appearance.opacity,
                    0.55..=1.0,
                ));
            },
        );
    }
    if include_toolbar {
        ui.add_space(12.0);
        section_heading(ui, chrome, "Chrome bar placement");
        toolbar_picker(ui, chrome, &mut config.appearance.toolbar);
    }
}

fn segmented_choices<T: Copy + PartialEq>(
    ui: &mut Ui,
    chrome: Chrome,
    value: &mut T,
    choices: &[(T, &str)],
) {
    Frame::new()
        .fill(chrome.base)
        .stroke(Stroke::new(1.0, chrome.edge))
        .corner_radius(CornerRadius::same(RADIUS_MD))
        .inner_margin(Margin::same(3))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 3.0;
                for (candidate, label) in choices {
                    let active = *value == *candidate;
                    let response = ui.add(
                        egui::Button::new(RichText::new(*label).size(12.5).color(if active {
                            chrome.text
                        } else {
                            chrome.text_muted
                        }))
                        .fill(if active {
                            chrome.surface_raised
                        } else {
                            Color32::TRANSPARENT
                        })
                        .stroke(if active {
                            Stroke::new(1.0, chrome.edge_strong)
                        } else {
                            Stroke::NONE
                        })
                        .corner_radius(CornerRadius::same(RADIUS_SM))
                        .min_size(vec2(72.0, 26.0)),
                    );
                    if response.clicked() {
                        *value = *candidate;
                    }
                }
            });
        });
}

fn toolbar_picker(ui: &mut Ui, chrome: Chrome, value: &mut Toolbar) {
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 10.0;
        for (position, label) in [
            (Toolbar::Above, "Above"),
            (Toolbar::Below, "Below"),
            (Toolbar::Left, "Left"),
            (Toolbar::Right, "Right"),
        ] {
            let selected = *value == position;
            ui.vertical(|ui| {
                let (rect, response) = ui.allocate_exact_size(vec2(64.0, 44.0), Sense::click());
                ui.painter().rect_filled(
                    rect,
                    CornerRadius::same(RADIUS_MD),
                    if selected {
                        chrome.surface_raised
                    } else if response.hovered() {
                        chrome.surface_hover
                    } else {
                        chrome.base
                    },
                );
                ui.painter().rect_stroke(
                    rect,
                    CornerRadius::same(RADIUS_MD),
                    Stroke::new(
                        if selected { 1.5 } else { 1.0 },
                        if selected { chrome.accent } else { chrome.edge },
                    ),
                    StrokeKind::Inside,
                );
                let body = rect.shrink(7.0);
                ui.painter()
                    .rect_filled(body, CornerRadius::same(3), chrome.surface);
                let mut strip = body;
                match position {
                    Toolbar::Above => strip.max.y = strip.min.y + 5.0,
                    Toolbar::Below => strip.min.y = strip.max.y - 5.0,
                    Toolbar::Left => strip.max.x = strip.min.x + 8.0,
                    Toolbar::Right => strip.min.x = strip.max.x - 8.0,
                }
                ui.painter().rect_filled(
                    strip,
                    CornerRadius::same(2),
                    if selected {
                        chrome.accent
                    } else {
                        chrome.text_faint
                    },
                );
                if response
                    .on_hover_text(label)
                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                    .clicked()
                {
                    *value = position;
                }
                ui.label(RichText::new(label).size(11.5).color(if selected {
                    chrome.text
                } else {
                    chrome.text_muted
                }));
            });
        }
    });
}

fn theme_selectors(ui: &mut Ui, config: &mut Config, chrome: Chrome) {
    section_heading(ui, chrome, "Terminal color scheme");
    segmented_choices(
        ui,
        chrome,
        &mut config.appearance.terminal_scheme,
        &[
            (Scheme::Automatic, "Automatic"),
            (Scheme::Light, "Light"),
            (Scheme::Dark, "Dark"),
        ],
    );
    ui.add_space(12.0);
    let names = config
        .themes()
        .map(|theme| theme.name.clone())
        .collect::<Vec<_>>();
    ui.horizontal_wrapped(|ui| {
        for (label, selected) in [
            ("Light theme", &mut config.appearance.light_theme),
            ("Dark theme", &mut config.appearance.dark_theme),
        ] {
            ui.vertical(|ui| {
                ui.label(RichText::new(label).size(12.0).color(chrome.text_muted));
                egui::ComboBox::from_id_salt(label)
                    .selected_text(selected.as_str())
                    .width(154.0)
                    .show_ui(ui, |ui| {
                        for name in &names {
                            ui.selectable_value(selected, name.clone(), name);
                        }
                    });
            });
            ui.add_space(8.0);
        }
    });
}

pub fn dark(ctx: &egui::Context, scheme: Scheme) -> bool {
    match scheme {
        Scheme::Automatic => ctx.system_theme().unwrap_or(egui::Theme::Dark) == egui::Theme::Dark,
        Scheme::Light => false,
        Scheme::Dark => true,
    }
}

pub fn selected_theme<'a>(ctx: &egui::Context, config: &'a Config) -> &'a Theme {
    let dark = dark(ctx, config.appearance.terminal_scheme);
    let name = if dark {
        &config.appearance.dark_theme
    } else {
        &config.appearance.light_theme
    };
    config
        .theme(name)
        .unwrap_or_else(|| crate::config::fallback_theme(dark))
}

fn theme_preview(ui: &mut Ui, theme: &Theme, chrome: Chrome, font: f32) {
    Frame::new()
        .fill(rgb(theme.background))
        .stroke(Stroke::new(1.0, chrome.edge_strong))
        .corner_radius(CornerRadius::same(RADIUS_LG))
        .inner_margin(Margin::same(16))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width().max(220.0));
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(&theme.name)
                        .size(12.5)
                        .color(rgb(theme.foreground))
                        .strong(),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 3.0;
                    for color in theme.palette.iter().take(8).rev() {
                        let (rect, _) = ui.allocate_exact_size(vec2(9.0, 9.0), Sense::hover());
                        ui.painter()
                            .rect_filled(rect, CornerRadius::same(2), rgb(*color));
                    }
                });
            });
            ui.add_space(10.0);
            for (text, color) in [
                ("~/work  $ cargo test --workspace", theme.palette[6]),
                ("test result: ok. 142 passed; 0 failed", theme.palette[2]),
                ("~/work  $ ▋", theme.cursor),
            ] {
                ui.label(
                    RichText::new(text)
                        .monospace()
                        .size(font.min(18.0))
                        .color(rgb(color)),
                );
            }
            ui.add_space(10.0);
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                for color in theme.palette {
                    let (rect, _) = ui.allocate_exact_size(vec2(12.0, 10.0), Sense::hover());
                    ui.painter()
                        .rect_filled(rect, CornerRadius::same(2), rgb(color));
                }
            });
        });
}

fn selectable_actions() -> Vec<(&'static str, Action)> {
    vec![
        (
            "pane.split (right)",
            Action::PaneSplit {
                direction: SplitDirection::Right,
                host: None,
            },
        ),
        (
            "pane.split (down)",
            Action::PaneSplit {
                direction: SplitDirection::Down,
                host: None,
            },
        ),
        (
            "pane.split (auto)",
            Action::PaneSplit {
                direction: SplitDirection::Auto,
                host: None,
            },
        ),
        (
            "pane.focus (left)",
            Action::PaneFocus {
                direction: Direction::Left,
            },
        ),
        (
            "pane.focus (right)",
            Action::PaneFocus {
                direction: Direction::Right,
            },
        ),
        (
            "pane.focus (up)",
            Action::PaneFocus {
                direction: Direction::Up,
            },
        ),
        (
            "pane.focus (down)",
            Action::PaneFocus {
                direction: Direction::Down,
            },
        ),
        ("pane.focus_next", Action::PaneFocusNext),
        ("pane.focus_previous", Action::PaneFocusPrevious),
        (
            "pane.resize (left)",
            Action::PaneResize {
                direction: Direction::Left,
            },
        ),
        (
            "pane.resize (right)",
            Action::PaneResize {
                direction: Direction::Right,
            },
        ),
        (
            "pane.resize (up)",
            Action::PaneResize {
                direction: Direction::Up,
            },
        ),
        (
            "pane.resize (down)",
            Action::PaneResize {
                direction: Direction::Down,
            },
        ),
        (
            "pane.move (left)",
            Action::PaneMove {
                direction: Direction::Left,
            },
        ),
        (
            "pane.move (right)",
            Action::PaneMove {
                direction: Direction::Right,
            },
        ),
        (
            "pane.move (up)",
            Action::PaneMove {
                direction: Direction::Up,
            },
        ),
        (
            "pane.move (down)",
            Action::PaneMove {
                direction: Direction::Down,
            },
        ),
        ("pane.balance", Action::PaneBalance),
        ("pane.zoom", Action::PaneZoom),
        ("pane.go_to", Action::PaneGoTo { index: None }),
        ("pane.move_to_new_tab", Action::PaneMoveToNewTab),
        ("pane.close", Action::PaneClose { kill: false }),
        ("client.tab.new", Action::TabNew { host: None }),
        ("client.tab.close", Action::TabClose),
        ("client.tab.rename", Action::TabRename { title: None }),
        ("client.tab.next", Action::TabNext),
        ("client.tab.previous", Action::TabPrevious),
        (
            "client.tab.move (left)",
            Action::TabMove {
                direction: TabMoveDirection::Left,
            },
        ),
        (
            "client.tab.move (right)",
            Action::TabMove {
                direction: TabMoveDirection::Right,
            },
        ),
        ("client.find.open", Action::FindOpen),
        ("client.sidebar.toggle", Action::SidebarToggle),
        ("client.config.reload", Action::ConfigReload),
        ("client.settings.open", Action::SettingsOpen),
        ("client.window.new", Action::WindowNew),
        ("client.window.close", Action::WindowClose),
        ("client.window.fullscreen", Action::WindowFullscreen),
        ("clipboard.copy", Action::ClipboardCopy),
        ("clipboard.paste", Action::ClipboardPaste),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typography_controls_fit_the_settings_width() {
        let paths = Paths {
            config: PathBuf::new(),
            state: PathBuf::new(),
            cache: PathBuf::new(),
        };
        let mut effective = Config::default();
        effective.terminal.font_file = Some(PathBuf::from("/fonts/mono.ttf"));
        let chrome = Chrome::new(true);
        let ctx = egui::Context::default();
        chrome.apply(
            &ctx,
            super::super::theme::terminal_text_transfer(selected_theme(&ctx, &effective)),
        );
        let mut config = effective.clone();
        let mut settings = Settings::new(&config);
        settings.page = Page::Typography;
        let mut fonts = Some(SystemFonts::from_database(fontdb::Database::new()));

        for width in [WINDOW_SIZE[0], MIN_WINDOW_SIZE[0], WINDOW_SIZE[0]] {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    vec2(width, 760.0),
                )),
                ..Default::default()
            };
            let mut output = ctx.run_ui(input, |ui| {
                settings.show(
                    ui,
                    &mut config,
                    &effective,
                    chrome,
                    false,
                    &mut fonts,
                    &paths,
                    &paths.desktop_file(),
                    None,
                );
            });
            output.textures_delta.clear();
            for label in [
                "/fonts/mono.ttf",
                "Apply file",
                "Block",
                "Beam",
                "Underline",
            ] {
                let (bounds, clip) = output
                    .shapes
                    .iter()
                    .find_map(|clipped| match &clipped.shape {
                        egui::Shape::Text(text) if text.galley.text() == label => {
                            Some((text.visual_bounding_rect(), clipped.clip_rect))
                        }
                        _ => None,
                    })
                    .unwrap_or_else(|| panic!("missing {label} at width {width}"));
                assert!(
                    clip.contains_rect(bounds),
                    "{label} is clipped at width {width}"
                );
            }
        }
    }

    #[test]
    fn about_footer_and_page_render_without_clipping() {
        let paths = Paths {
            config: PathBuf::new(),
            state: PathBuf::new(),
            cache: PathBuf::new(),
        };
        let effective = Config::default();
        let chrome = Chrome::new(true);
        let ctx = egui::Context::default();
        chrome.apply(
            &ctx,
            super::super::theme::terminal_text_transfer(selected_theme(&ctx, &effective)),
        );
        let mut config = effective.clone();
        let mut settings = Settings::new(&config);
        settings.page = Page::About;
        let mut fonts = Some(SystemFonts::from_database(fontdb::Database::new()));

        for [width, height] in [WINDOW_SIZE, MIN_WINDOW_SIZE] {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    vec2(width, height),
                )),
                ..Default::default()
            };
            let mut output = ctx.run_ui(input, |ui| {
                settings.show(
                    ui,
                    &mut config,
                    &effective,
                    chrome,
                    true,
                    &mut fonts,
                    &paths,
                    &paths.desktop_file(),
                    None,
                );
            });
            output.textures_delta.clear();

            // Sidebar footer is always visible and unclipped at both default and minimum height.
            for label in ["About", VERSION_TAG] {
                let (bounds, clip) = output
                    .shapes
                    .iter()
                    .find_map(|clipped| match &clipped.shape {
                        egui::Shape::Text(text) if text.galley.text() == label => {
                            Some((text.visual_bounding_rect(), clipped.clip_rect))
                        }
                        _ => None,
                    })
                    .unwrap_or_else(|| panic!("missing {label} at {width}x{height}"));
                assert!(
                    clip.contains_rect(bounds),
                    "{label} is clipped at {width}x{height}"
                );
            }

            // ASCII teapot rendered hundreds of glyph shapes.
            let text_shapes = output
                .shapes
                .iter()
                .filter(|clipped| matches!(clipped.shape, egui::Shape::Text(_)))
                .count();
            assert!(
                text_shapes > 500,
                "expected animated ASCII teapot glyphs, got only {text_shapes}"
            );

            // Lua override notice is hidden on the About page.
            assert!(
                !output.shapes.iter().any(|clipped| match &clipped.shape {
                    egui::Shape::Text(text) => text.galley.text().contains("init.lua"),
                    _ => false,
                }),
                "init.lua banner should not appear on About page"
            );
        }

        // At default height, controls and project details render cleanly in view.
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                vec2(WINDOW_SIZE[0], 820.0),
            )),
            ..Default::default()
        };
        let mut output = ctx.run_ui(input, |ui| {
            settings.show(
                ui,
                &mut config,
                &effective,
                chrome,
                false,
                &mut fonts,
                &paths,
                &paths.desktop_file(),
                None,
            );
        });
        output.textures_delta.clear();
        for label in [
            "Pulse",
            "Pause",
            "Copy version",
            "Website",
            "GitHub",
            env!("CARGO_PKG_VERSION"),
        ] {
            let (bounds, clip) = output
                .shapes
                .iter()
                .find_map(|clipped| match &clipped.shape {
                    egui::Shape::Text(text) if text.galley.text() == label => {
                        Some((text.visual_bounding_rect(), clipped.clip_rect))
                    }
                    _ => None,
                })
                .unwrap_or_else(|| panic!("missing About control {label}"));
            assert!(clip.contains_rect(bounds), "{label} is clipped on About");
        }
    }
}
