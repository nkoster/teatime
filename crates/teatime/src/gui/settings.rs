use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::Arc,
};

use eframe::egui::{
    self, Align, Align2, Color32, CornerRadius, FontId, Frame, Layout, Margin, RichText, Sense,
    Stroke, StrokeKind, Ui, pos2, vec2,
};

use super::{
    SystemFonts,
    ascii_logo::AsciiLogo,
    integration,
    terminal::rgb,
    theme::{
        Chrome, RADIUS_LG, RADIUS_MD, RADIUS_SM, UI_TEXT_SIZE, destructive_button,
        draw_hairline_bottom, draw_hairline_right, primary_button, responsive_row,
        secondary_button, section_heading, setting_row,
    },
};
use crate::{
    action::{Action, Direction, SplitDirection, TabMoveDirection},
    config::{Config, Cursor, CursorColor, Interface, Remote, Rgb, Scheme, Theme, Toolbar},
    keybind::{ActiveBinding, BindingEntry},
    storage::Paths,
};

pub(super) const WINDOW_SIZE: [f32; 2] = [1040.0, 740.0];
pub(super) const MIN_WINDOW_SIZE: [f32; 2] = [560.0, 400.0];

const CHECKBOX_WIDTH: f32 = 26.0;
const SLIDER_WIDTH: f32 = 180.0;
const SEGMENT_WIDTH: f32 = 72.0;
const SCROLLBAR_GAP: f32 = 8.0;
const NAV_ICON_SIZE: f32 = 32.0;
const ABOUT_ICON_SIZE: f32 = 48.0;
const VERSION_TAG: &str = concat!("v", env!("CARGO_PKG_VERSION"));
const WEBSITE_URL: &str = "https://teatime.w3b.net";
const GITHUB_URL: &str = "https://github.com/nkoster/teatime";

pub(super) fn show_close_bar(ui: &mut Ui, chrome: Chrome) -> bool {
    let panel = egui::Panel::top("in-terminal-settings-bar")
        .resizable(false)
        .frame(
            Frame::new()
                .fill(chrome.surface)
                .inner_margin(Margin::symmetric(12, 6)),
        )
        .show(ui, |ui| {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.add(secondary_button(chrome, "Close settings")).clicked()
            })
            .inner
        });
    draw_hairline_bottom(ui, panel.response.rect, chrome.edge);
    panel.inner
}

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
            Self::General => "Color scheme and surface style.",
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
    icon: Arc<egui::IconData>,
    icon_textures: BTreeMap<u32, egui::TextureHandle>,
    ascii_logo: AsciiLogo,
}

impl Settings {
    pub fn new(config: &Config, icon: Arc<egui::IconData>) -> Self {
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
            icon,
            icon_textures: BTreeMap::new(),
            ascii_logo: AsciiLogo::new(),
        }
    }

    fn icon_id(&mut self, ui: &Ui, logical_size: f32) -> egui::TextureId {
        let physical = (logical_size * ui.ctx().pixels_per_point())
            .round()
            .max(1.0) as u32;
        let bucket = integration::icon_bucket_for_pixels(physical);
        self.icon_textures
            .entry(bucket)
            .or_insert_with(|| {
                let data =
                    integration::icon_for_pixels(bucket).unwrap_or_else(|_| (*self.icon).clone());
                let image = egui::ColorImage::from_rgba_unmultiplied(
                    [data.width as usize, data.height as usize],
                    &data.rgba,
                );
                ui.ctx().load_texture(
                    format!("Teatime-settings-{bucket}"),
                    image,
                    egui::TextureOptions::LINEAR,
                )
            })
            .id()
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
        let nav_width = (ui.available_width() * 0.32).clamp(168.0, 224.0);
        let compact = ui.available_width() - nav_width < 480.0;
        let nav_panel = egui::Panel::left("settings-nav")
            .exact_size(nav_width)
            .resizable(false)
            .frame(
                Frame::new()
                    .fill(chrome.surface)
                    .inner_margin(Margin::symmetric(12, 16)),
            )
            .show(ui, |ui| {
                ui.allocate_ui_with_layout(
                    vec2(ui.available_width(), NAV_ICON_SIZE),
                    Layout::left_to_right(Align::Center),
                    |ui| {
                        ui.image((
                            self.icon_id(ui, NAV_ICON_SIZE),
                            vec2(NAV_ICON_SIZE, NAV_ICON_SIZE),
                        ));
                        ui.add_space(4.0);
                        ui.label(
                            RichText::new("Settings")
                                .size(16.0)
                                .strong()
                                .color(chrome.text),
                        );
                    },
                );
                ui.add_space(16.0);
                let footer_height = 46.0;
                let scroll_height = (ui.available_height() - footer_height).max(0.0);
                reserve_scrollbar_space(ui);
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
                reserve_scrollbar_space(ui);
                egui::ScrollArea::vertical()
                    .id_salt(self.page.title())
                    .show(ui, |ui| {
                        ui.set_max_width(ui.available_width().min(760.0));
                        ui.label(
                            RichText::new(self.page.title())
                                .size(22.0)
                                .strong()
                                .color(chrome.text),
                        );
                        ui.add_space(2.0);
                        ui.label(
                            RichText::new(self.page.subtitle())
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
                                        .color(chrome.text),
                                    );
                                });
                        }
                        ui.add_space(16.0);

                        match self.page {
                            Page::General => {
                                chrome.card_frame().show(ui, |ui| {
                                    appearance(ui, config, chrome);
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
                                    self.advanced_page(ui, chrome, paths, desktop_file);
                            }
                            Page::About => {
                                outcome.open_url = self.about_page(ui, effective, chrome);
                            }
                        }

                        if let Some((message, is_error)) = &self.feedback {
                            ui.add_space(14.0);
                            ui.label(RichText::new(message).color(if *is_error {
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
                                    responsive_row(
                                        ui,
                                        [180.0, 140.0],
                                        |ui| {
                                            ui.label(
                                                RichText::new(error)
                                                    .color(chrome.status_danger),
                                            );
                                        },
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
                SLIDER_WIDTH,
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
                SLIDER_WIDTH,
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
                3.0 * SEGMENT_WIDTH + 14.0,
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
                CHECKBOX_WIDTH,
                |ui| {
                    ui.checkbox(&mut config.terminal.cursor_blink, "");
                },
            );
            ui.add_space(8.0);
            let theme = selected_theme(ui.ctx(), config);
            let initial_color = config.terminal.cursor_color.resolve(theme);
            setting_row(ui, chrome, "Cursor color", "", 168.0, |ui| {
                let color = &mut config.terminal.cursor_color;
                let selected = match color {
                    CursorColor::Foreground => "Text color",
                    CursorColor::Theme => "Theme color",
                    CursorColor::Custom(_) => "Custom",
                };
                settings_combo(ui, "terminal-cursor-color", selected, 120.0, |ui| {
                    ui.selectable_value(color, CursorColor::Foreground, "Text color");
                    ui.selectable_value(color, CursorColor::Theme, "Theme color");
                    ui.selectable_value(color, CursorColor::Custom(initial_color), "Custom");
                });
                if let CursorColor::Custom(color) = color {
                    ui.color_edit_button_srgb(&mut color.0)
                        .on_hover_text("Choose cursor color");
                }
            });
        });

        ui.add_space(12.0);
        let theme = selected_theme(ui.ctx(), config);
        theme_preview(
            ui,
            theme,
            config.terminal.cursor_color.resolve(theme),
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
                192.0,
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
                SLIDER_WIDTH,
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
                        .min_size(vec2(150.0, 0.0))
                        .desired_width(180.0),
                );
                let current_label = catalog[self.bind_action % catalog.len()].0;
                settings_combo(ui, "binding-action", current_label, 160.0, |ui| {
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
                    responsive_row(
                        ui,
                        [180.0, 64.0],
                        |ui| {
                            ui.horizontal_wrapped(|ui| {
                                ui.label(
                                    RichText::new(&binding.keys)
                                        .monospace()
                                        .size(12.0)
                                        .color(chrome.text),
                                );
                                ui.label(
                                    RichText::new(binding.action.name()).color(chrome.text_muted),
                                );
                            });
                        },
                        |ui| {
                            if ui
                                .add(
                                    destructive_button(chrome, "Remove").min_size(vec2(64.0, 24.0)),
                                )
                                .clicked()
                            {
                                remove = Some(idx);
                            }
                        },
                    );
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
                    active_bindings(ui, chrome, &active);
                }
                Err(error) => {
                    ui.label(RichText::new(error.to_string()).color(chrome.status_danger));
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
        let choice = settings_combo(ui, "terminal-font", selected, ui.available_width(), |ui| {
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
            ui.add_space(12.0);
            setting_row(
                ui,
                chrome,
                "Reverse selection colors",
                "Swap text and background colors in the selection. Turn off to use the theme's selection color.",
                CHECKBOX_WIDTH,
                |ui| {
                    ui.checkbox(&mut config.terminal.reverse_selection_colors, "");
                },
            );
        });
        ui.add_space(12.0);
        let current = selected_theme(ui.ctx(), config).clone();
        theme_preview(
            ui,
            &current,
            config.terminal.cursor_color.resolve(&current),
            chrome,
            config.terminal.font_size,
        );
        ui.add_space(10.0);

        let name = current.name.clone();
        let is_custom = config.custom_themes.iter().any(|theme| theme.name == name);
        ui.horizontal_wrapped(|ui| {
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
                    config.appearance.dark_theme = "Teatime".into();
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
                        .desired_width(f32::INFINITY),
                );
                ui.add_space(8.0);
                ui.horizontal_wrapped(|ui| {
                    for (title, color) in [
                        ("Text", &mut draft.foreground),
                        ("Background", &mut draft.background),
                        ("Cursor", &mut draft.cursor),
                        ("Selection", &mut draft.selection),
                    ] {
                        let label_width = ui.fonts_mut(|fonts| {
                            fonts
                                .layout_no_wrap(
                                    title.into(),
                                    FontId::proportional(UI_TEXT_SIZE),
                                    chrome.text_muted,
                                )
                                .size()
                                .x
                                .ceil()
                        });
                        let size = ui.spacing().interact_size
                            + vec2(label_width + ui.spacing().item_spacing.x, 0.0);
                        ui.allocate_ui_with_layout(
                            size,
                            Layout::left_to_right(Align::Center),
                            |ui| {
                                ui.color_edit_button_srgb(&mut color.0).on_hover_text(title);
                                ui.label(RichText::new(title).color(chrome.text_muted));
                            },
                        );
                    }
                });
                ui.add_space(8.0);
                ui.label(RichText::new("ANSI palette (0–15)").color(chrome.text_muted));
                ui.horizontal_wrapped(|ui| {
                    for (index, color) in draft.palette.iter_mut().enumerate() {
                        ui.color_edit_button_srgb(&mut color.0)
                            .on_hover_text(format!("ANSI {index}"));
                    }
                });
                ui.add_space(10.0);
                theme_preview(ui, draft, draft.cursor, chrome, config.terminal.font_size);
                ui.add_space(10.0);
                ui.allocate_ui_with_layout(
                    vec2(ui.available_width(), 28.0),
                    Layout::right_to_left(Align::Center).with_main_wrap(true),
                    |ui| {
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
                    },
                );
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
                    .desired_width(f32::INFINITY),
            );
            ui.add_space(8.0);
            ui.horizontal_wrapped(|ui| {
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
                .color(chrome.text_muted),
            );
            ui.add_space(10.0);
            let mut remove = None;
            if config.remote_hosts.is_empty() {
                ui.label(
                    RichText::new("No remote hosts configured yet.")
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
                            responsive_row(
                                ui,
                                [180.0, 66.0],
                                |ui| {
                                    ui.horizontal_wrapped(|ui| {
                                        ui.label(
                                            RichText::new(&remote.label)
                                                .strong()
                                                .color(chrome.text),
                                        );
                                        ui.label(
                                            RichText::new(&remote.host)
                                                .monospace()
                                                .size(12.0)
                                                .color(chrome.text_muted),
                                        );
                                    });
                                },
                                |ui| {
                                    if ui
                                        .add(
                                            destructive_button(chrome, "Remove")
                                                .min_size(vec2(66.0, 24.0)),
                                        )
                                        .clicked()
                                    {
                                        remove = Some(index);
                                    }
                                },
                            );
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
                        .min_size(vec2(120.0, 0.0))
                        .desired_width(150.0),
                );
                ui.add(
                    egui::TextEdit::singleline(&mut self.remote_host)
                        .hint_text("user@host or tailscale://node")
                        .min_size(vec2(180.0, 0.0))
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
                CHECKBOX_WIDTH,
                |ui| {
                    ui.checkbox(&mut config.server.auto_start, "");
                },
            );
            ui.add_space(12.0);
            ui.label(RichText::new("Custom Unix socket path").color(chrome.text));
            ui.label(
                RichText::new("Leave empty to use the default XDG runtime socket.")
                    .color(chrome.text_muted),
            );
            ui.add_space(6.0);
            const APPLY_SOCKET_WIDTH: f32 = 98.0;
            let apply = responsive_row(
                ui,
                [220.0, APPLY_SOCKET_WIDTH],
                |ui| {
                    ui.add(
                        egui::TextEdit::singleline(&mut self.socket)
                            .hint_text("$XDG_RUNTIME_DIR/teatime/control.sock")
                            .desired_width(f32::INFINITY),
                    );
                },
                |ui| {
                    ui.add(
                        secondary_button(chrome, "Apply socket")
                            .min_size(vec2(APPLY_SOCKET_WIDTH, 28.0)),
                    )
                    .clicked()
                },
            );
            if apply {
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
    }

    fn advanced_page(
        &mut self,
        ui: &mut Ui,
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
                responsive_row(
                    ui,
                    [180.0, 56.0],
                    |ui| {
                        ui.label(RichText::new(label).color(chrome.text_muted));
                        ui.label(
                            RichText::new(&text)
                                .monospace()
                                .size(11.5)
                                .color(chrome.text),
                        );
                    },
                    |ui| {
                        if ui
                            .add(secondary_button(chrome, "Copy").min_size(vec2(56.0, 24.0)))
                            .clicked()
                        {
                            ui.ctx().copy_text(text.clone());
                            self.feedback = Some(("Path copied to clipboard.".into(), false));
                        }
                    },
                );
                ui.add_space(6.0);
            }
            ui.add_space(6.0);
            if ui
                .add(
                    secondary_button(chrome, "Reload configuration from disk")
                        .wrap()
                        .min_size(vec2(0.0, 30.0)),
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
                    match integration::install_desktop() {
                        Ok(msg) => self.feedback = Some((msg, false)),
                        Err(err) => self.feedback = Some((err.to_string(), true)),
                    }
                }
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
        let icon = self.icon_id(ui, ABOUT_ICON_SIZE);

        ui.add_space(12.0);
        chrome.card_frame().show(ui, |ui| {
            responsive_row(
                ui,
                [204.0, 104.0],
                |ui| {
                    ui.horizontal(|ui| {
                        ui.image((icon, vec2(ABOUT_ICON_SIZE, ABOUT_ICON_SIZE)));
                        ui.add_space(4.0);
                        ui.vertical(|ui| {
                            ui.horizontal_wrapped(|ui| {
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
                                RichText::new("It's terminal o'clock!").color(chrome.text_muted),
                            );
                        });
                    });
                },
                |ui| {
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
                },
            );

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
                responsive_row(
                    ui,
                    [88.0, 60.0],
                    |ui| {
                        ui.label(RichText::new(label).color(chrome.text_muted));
                    },
                    |ui| {
                        ui.label(
                            RichText::new(value)
                                .monospace()
                                .size(12.5)
                                .color(chrome.text),
                        );
                    },
                );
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

fn reserve_scrollbar_space(ui: &mut Ui) {
    let scroll = &mut ui.spacing_mut().scroll;
    scroll.floating_allocated_width = scroll.bar_width + scroll.bar_outer_margin + SCROLLBAR_GAP;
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
    const PADDING: f32 = 10.0;
    let color = if selected {
        chrome.text
    } else {
        chrome.text_muted
    };
    let label = ui.painter().layout(
        label.into(),
        FontId::proportional(UI_TEXT_SIZE),
        color,
        ui.available_width() - 2.0 * PADDING,
    );
    let desired = vec2(ui.available_width(), 28.0_f32.max(label.size().y + 8.0));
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
    ui.painter().galley(
        pos2(
            rect.left() + PADDING,
            rect.center().y - label.size().y * 0.5,
        ),
        label,
        color,
    );
    if let Some(badge) = badge {
        ui.painter().text(
            pos2(rect.right() - PADDING, rect.center().y),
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
        ui.label(RichText::new("Chrome bar placement").color(chrome.text));
        ui.label(
            RichText::new("Move the tab strip without disturbing open split panes.")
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
            CHECKBOX_WIDTH,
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
            SLIDER_WIDTH,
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
            CHECKBOX_WIDTH,
            |ui| {
                ui.checkbox(&mut config.window.decorations, "");
            },
        );
        ui.add_space(8.0);
        setting_row(
            ui,
            chrome,
            "Start in fullscreen",
            "Apply fullscreen to terminal windows now and when they open",
            CHECKBOX_WIDTH,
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
            CHECKBOX_WIDTH,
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
            SLIDER_WIDTH,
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
            CHECKBOX_WIDTH,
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
            CHECKBOX_WIDTH,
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
            CHECKBOX_WIDTH,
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
            CHECKBOX_WIDTH,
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
            CHECKBOX_WIDTH,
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

fn settings_combo<R>(
    ui: &mut Ui,
    id: &str,
    selected: &str,
    width: f32,
    options: impl FnOnce(&mut Ui) -> R,
) -> egui::InnerResponse<Option<R>> {
    let height = (ui.ctx().content_rect().height() * 0.5).min(360.0);
    egui::ComboBox::from_id_salt(id)
        .selected_text(selected)
        .width(width)
        .height(height)
        .truncate()
        .show_ui(ui, |ui| {
            ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);
            options(ui)
        })
}

fn active_bindings(ui: &mut Ui, chrome: Chrome, bindings: &[ActiveBinding]) {
    let show_binding = |ui: &mut Ui, binding: &ActiveBinding, grid: bool| {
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
        let args = binding.action.args_display();
        if grid || !args.is_empty() {
            ui.label(
                RichText::new(args)
                    .monospace()
                    .size(11.5)
                    .color(chrome.text_faint),
            );
        }
        ui.label(RichText::new(binding.source.to_string()).color(chrome.text_faint));
    };

    const GAP: f32 = 12.0;
    let column_width = (ui.available_width() - 3.0 * GAP) / 4.0;
    if column_width >= 80.0 {
        egui::Grid::new("active-bindings-grid")
            .striped(true)
            .max_col_width(column_width)
            .spacing([GAP, 6.0])
            .show(ui, |ui| {
                for col in ["Keys", "Action", "Args", "Source"] {
                    ui.label(RichText::new(col).strong().color(chrome.text_muted));
                }
                ui.end_row();
                for binding in bindings {
                    show_binding(ui, binding, true);
                    ui.end_row();
                }
            });
    } else {
        for binding in bindings {
            ui.separator();
            ui.horizontal_wrapped(|ui| show_binding(ui, binding, false));
        }
    }
}

fn appearance(ui: &mut Ui, config: &mut Config, chrome: Chrome) {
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
            SLIDER_WIDTH,
            |ui| {
                ui.add(egui::Slider::new(
                    &mut config.appearance.opacity,
                    0.55..=1.0,
                ));
            },
        );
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
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 3.0;
                for (candidate, label) in choices {
                    let active = *value == *candidate;
                    let response = ui.add(
                        egui::Button::new(RichText::new(*label).color(if active {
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
                        .min_size(vec2(SEGMENT_WIDTH, 26.0)),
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
            ui.allocate_ui_with_layout(vec2(64.0, 64.0), Layout::top_down(Align::LEFT), |ui| {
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
                ui.label(RichText::new(label).color(if selected {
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
    let show_selector = |ui: &mut Ui, label: &str, selected: &mut String| {
        ui.label(RichText::new(label).color(chrome.text_muted));
        if let Some(name) = settings_combo(ui, label, selected, ui.available_width(), |ui| {
            names
                .iter()
                .find(|name| ui.selectable_label(*name == selected, *name).clicked())
        })
        .inner
        .flatten()
        {
            selected.clone_from(name);
        }
    };
    if ui.available_width() >= 2.0 * 200.0 + ui.spacing().item_spacing.x {
        ui.columns_const(|[light, dark]| {
            show_selector(light, "Light theme", &mut config.appearance.light_theme);
            show_selector(dark, "Dark theme", &mut config.appearance.dark_theme);
        });
    } else {
        show_selector(ui, "Light theme", &mut config.appearance.light_theme);
        show_selector(ui, "Dark theme", &mut config.appearance.dark_theme);
    }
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

fn theme_preview(ui: &mut Ui, theme: &Theme, cursor_color: Rgb, chrome: Chrome, font: f32) {
    Frame::new()
        .fill(rgb(theme.background))
        .stroke(Stroke::new(1.0, chrome.edge_strong))
        .corner_radius(CornerRadius::same(RADIUS_LG))
        .inner_margin(Margin::same(16))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.allocate_ui_with_layout(
                vec2(ui.available_width(), ui.spacing().interact_size.y),
                Layout::right_to_left(Align::Center),
                |ui| {
                    ui.spacing_mut().item_spacing.x = 3.0;
                    for color in theme.palette.iter().take(8).rev() {
                        let (rect, _) = ui.allocate_exact_size(vec2(9.0, 9.0), Sense::hover());
                        ui.painter()
                            .rect_filled(rect, CornerRadius::same(2), rgb(*color));
                    }
                    ui.add_space(6.0);
                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                        ui.add(
                            egui::Label::new(
                                RichText::new(&theme.name)
                                    .color(rgb(theme.foreground))
                                    .strong(),
                            )
                            .truncate(),
                        );
                    });
                },
            );
            ui.add_space(10.0);
            for (text, color) in [
                ("~/work  $ cargo test --workspace", theme.palette[6]),
                ("test result: ok. 142 passed; 0 failed", theme.palette[2]),
            ] {
                ui.label(
                    RichText::new(text)
                        .monospace()
                        .size(font.min(18.0))
                        .color(rgb(color)),
                );
            }
            let mut prompt = egui::text::LayoutJob::default();
            for (text, color) in [("~/work  $ ", theme.foreground), ("▋", cursor_color)] {
                prompt.append(
                    text,
                    0.0,
                    egui::TextFormat::simple(FontId::monospace(font.min(18.0)), rgb(color)),
                );
            }
            ui.label(prompt);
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
        ("session.rename", Action::SessionRename { name: None }),
        ("client.tab.next", Action::TabNext),
        ("client.tab.previous", Action::TabPrevious),
        ("client.tab.last", Action::TabLast),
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
    fn settings_labels_use_the_context_menu_font() {
        let ctx = egui::Context::default();
        ctx.set_fonts(super::super::fonts::definitions(None));
        let chrome = Chrome::new(true);
        let mut config = Config::default();
        config.appearance.interface = Interface::Glass;
        chrome.apply(
            &ctx,
            super::super::theme::terminal_text_transfer(selected_theme(&ctx, &config)),
        );
        let mut output = ctx.run_ui(Default::default(), |ui| {
            super::super::theme::menu_item(ui, chrome, "Copy", None);
            nav_item(ui, chrome, true, "General");
            appearance(ui, &mut config, chrome);
        });
        output.textures_delta.clear();
        let font = |label: &str| {
            output
                .shapes
                .iter()
                .find_map(|clipped| match &clipped.shape {
                    egui::Shape::Text(text) if text.galley.text() == label => {
                        Some(&text.galley.job.sections[0].format.font_id)
                    }
                    _ => None,
                })
                .unwrap_or_else(|| panic!("missing {label}"))
        };
        for label in ["General", "COLOR SCHEME", "Automatic", "Opacity"] {
            assert_eq!(font(label), font("Copy"), "{label}");
        }
    }

    #[test]
    fn settings_scrollbars_leave_space_beside_content() {
        let paths = Paths {
            config: PathBuf::new(),
            state: PathBuf::new(),
            cache: PathBuf::new(),
        };
        let effective = Config::default();
        let mut config = effective.clone();
        let mut settings = Settings::new(&config, integration::icon().unwrap());
        settings.page = Page::Layout;

        let chrome = Chrome::new(true);
        let ctx = egui::Context::default();
        ctx.set_fonts(super::super::fonts::definitions(None));
        chrome.apply(
            &ctx,
            super::super::theme::terminal_text_transfer(selected_theme(&ctx, &effective)),
        );
        let track_color = Color32::MAGENTA;
        ctx.style_mut_of(egui::Theme::Dark, |style| {
            style.animation_time = 0.0;
            style.visuals.extreme_bg_color = track_color;
            // Measure the widest track without moving the pointer between scroll areas.
            style.spacing.scroll.floating_width = style.spacing.scroll.bar_width;
            style.spacing.scroll.dormant_background_opacity = 1.0;
        });

        let mut frame = || {
            ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        MIN_WINDOW_SIZE.into(),
                    )),
                    ..Default::default()
                },
                |ui| {
                    settings.show(
                        ui,
                        &mut config,
                        &effective,
                        chrome,
                        true,
                        &mut None,
                        &paths,
                        &paths.desktop_file(),
                        None,
                    );
                },
            )
        };
        // Detect overflow before measuring the layout with both scrollbars.
        frame().textures_delta.clear();
        let mut output = frame();
        output.textures_delta.clear();
        let rectangles = || {
            output.shapes.iter().filter_map(|clipped| {
                if let egui::Shape::Rect(rect) = &clipped.shape {
                    Some(rect)
                } else {
                    None
                }
            })
        };
        let selected_item = rectangles()
            .find(|rect| rect.fill == chrome.surface_raised)
            .expect("selected navigation item");
        for label in [Page::Behavior.title(), Page::Typography.title()] {
            let bounds = output
                .shapes
                .iter()
                .find_map(|clipped| match &clipped.shape {
                    egui::Shape::Text(text) if text.galley.text() == label => {
                        Some(text.visual_bounding_rect())
                    }
                    _ => None,
                })
                .unwrap();
            assert!(
                bounds.right() <= selected_item.rect.right(),
                "{label} extends to {} beyond {}",
                bounds.right(),
                selected_item.rect.right()
            );
        }
        let card = rectangles()
            .find(|rect| rect.fill == chrome.surface && rect.stroke.color == chrome.edge)
            .expect("settings card");
        let mut tracks = rectangles().filter(|rect| rect.fill == track_color);
        for content in [selected_item, card] {
            let track = tracks.next().expect("vertical scrollbar track");
            let gap = track.rect.left() - content.rect.right();
            assert!(gap >= SCROLLBAR_GAP - 1.0, "scrollbar gap was {gap}");
        }
        assert!(tracks.next().is_none());
    }

    #[test]
    fn settings_controls_fit_at_native_and_embedded_widths() {
        let paths = Paths {
            config: PathBuf::from(format!("/home/{}", "long-directory/".repeat(12))),
            state: PathBuf::new(),
            cache: PathBuf::new(),
        };
        let mut effective = Config::default();
        effective.appearance.interface = Interface::Glass;
        effective.appearance.terminal_scheme = Scheme::Dark;
        effective.terminal.cursor_color = CursorColor::Custom(Rgb([12, 34, 56]));
        let mut theme = selected_theme(&egui::Context::default(), &effective).clone();
        theme.name = "Long custom terminal theme with contrasting accent colors".into();
        effective.appearance.dark_theme = theme.name.clone();
        effective.custom_themes.push(theme.clone());
        effective.remote_hosts.push(Remote {
            label: "Development host with a descriptive custom label".into(),
            host: format!("user@{}.example.test", "abc.".repeat(25)),
        });
        effective.keybindings.bindings.push(BindingEntry {
            keys: "Ctrl+Shift+Alt+F12".into(),
            action: Action::TabNew {
                host: Some(effective.remote_hosts[0].host.clone()),
            },
            enabled: true,
        });

        let chrome = Chrome::new(true);
        for width in [WINDOW_SIZE[0], MIN_WINDOW_SIZE[0], 430.0] {
            for (page, labels) in [
                (Page::General, &["Automatic", "Classic", "Glass"][..]),
                (
                    Page::Themes,
                    &[
                        "Light theme",
                        "Dark theme",
                        "Reverse selection colors",
                        "Remove theme",
                        "Background",
                        "Selection",
                        "Save theme",
                        "Export selected",
                    ][..],
                ),
                (Page::Typography, &["Underline", "Custom"][..]),
                (Page::Layout, &["Right", "Start in fullscreen"][..]),
                (Page::Behavior, &["Confirm multiline paste"][..]),
                (
                    Page::Shortcuts,
                    &["Apply", "Add", "Remove", "client.tab.new"][..],
                ),
                (
                    Page::Remote,
                    &["Remove", "Add host", &effective.remote_hosts[0].host][..],
                ),
                (Page::Server, &["Apply socket"][..]),
                (
                    Page::Advanced,
                    &["Copy", "Add CLI to ~/.local/bin", "Reload from disk"][..],
                ),
                (Page::About, &["Pulse", "Copy version", "GitHub"][..]),
            ] {
                let ctx = egui::Context::default();
                ctx.set_fonts(super::super::fonts::definitions(None));
                chrome.apply(&ctx, super::super::theme::terminal_text_transfer(&theme));
                let mut config = effective.clone();
                let mut fonts = Some(SystemFonts::default());
                let mut settings = Settings::new(&config, integration::icon().unwrap());
                settings.page = page;
                settings.theme_edit = Some(theme.clone());

                let mut output = ctx.run_ui(
                    egui::RawInput {
                        // Leave enough height to inspect the full page within its vertical scroll area.
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            vec2(width, 2400.0),
                        )),
                        ..Default::default()
                    },
                    |ui| {
                        settings.show(
                            ui,
                            &mut config,
                            &effective,
                            chrome,
                            false,
                            &mut fonts,
                            &paths,
                            &paths.desktop_file(),
                            Some("Settings could not be saved to the configuration directory."),
                        );
                    },
                );
                output.textures_delta.clear();
                let label_bounds = |label| {
                    output
                        .shapes
                        .iter()
                        .find_map(|clipped| match &clipped.shape {
                            egui::Shape::Text(text) if text.galley.text() == label => {
                                Some((text.visual_bounding_rect(), clipped.clip_rect))
                            }
                            _ => None,
                        })
                };
                for label in labels
                    .iter()
                    .copied()
                    .chain([Page::Behavior.title(), Page::Typography.title()])
                {
                    let (bounds, clip) = label_bounds(label).unwrap_or_else(|| {
                        panic!("missing {label} on {} at {width}", page.title())
                    });
                    assert!(
                        clip.contains_rect(bounds),
                        "{label} is clipped on {} at {width}: {bounds} outside {clip}",
                        page.title(),
                    );
                }
                if page == Page::Themes {
                    let light = label_bounds("Light theme").unwrap().0;
                    let dark = label_bounds("Dark theme").unwrap().0;
                    if width == WINDOW_SIZE[0] {
                        assert_eq!(light.min.y, dark.min.y);
                        assert!(dark.min.x > light.max.x);
                    } else {
                        assert_eq!(light.min.x, dark.min.x);
                        assert!(dark.min.y > light.max.y);
                    }
                }
            }
        }
    }

    #[test]
    fn typography_controls_fit_and_allow_changing_cursor_color() {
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
        let mut settings = Settings::new(&config, integration::icon().unwrap());
        settings.page = Page::Typography;
        let mut fonts = Some(SystemFonts::default());

        let mut frame = |config: &mut Config, width, events| {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    vec2(width, 760.0),
                )),
                events,
                ..Default::default()
            };
            let mut output = ctx.run_ui(input, |ui| {
                settings.show(
                    ui,
                    config,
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
            output
        };
        let label_bounds = |output: &egui::FullOutput, label| {
            output
                .shapes
                .iter()
                .find_map(|clipped| match &clipped.shape {
                    egui::Shape::Text(text) if text.galley.text() == label => {
                        Some((text.visual_bounding_rect(), clipped.clip_rect))
                    }
                    _ => None,
                })
                .unwrap_or_else(|| panic!("missing {label}"))
        };
        for width in [WINDOW_SIZE[0], MIN_WINDOW_SIZE[0], WINDOW_SIZE[0]] {
            let output = frame(&mut config, width, vec![]);
            for label in [
                "/fonts/mono.ttf",
                "Apply file",
                "Block",
                "Beam",
                "Underline",
                "Cursor color",
                "Text color",
            ] {
                let (bounds, clip) = label_bounds(&output, label);
                assert!(
                    clip.contains_rect(bounds),
                    "{label} is clipped at width {width}"
                );
            }
        }

        let output = frame(&mut config, WINDOW_SIZE[0], vec![]);
        let mut click = |config: &mut Config, pos| {
            let button = |pressed| egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            };
            frame(
                config,
                WINDOW_SIZE[0],
                vec![egui::Event::PointerMoved(pos), button(true)],
            );
            frame(config, WINDOW_SIZE[0], vec![button(false)]);
            frame(config, WINDOW_SIZE[0], vec![])
        };
        let output = click(&mut config, label_bounds(&output, "Text color").0.center());
        let output = click(&mut config, label_bounds(&output, "Custom").0.center());
        assert_eq!(
            config.terminal.cursor_color,
            CursorColor::Custom(selected_theme(&ctx, &config).foreground)
        );
        let output = click(&mut config, label_bounds(&output, "Custom").0.center());
        click(&mut config, label_bounds(&output, "Text color").0.center());
        assert_eq!(config.terminal.cursor_color, CursorColor::Foreground);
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
        let mut settings = Settings::new(&config, integration::icon().unwrap());
        settings.page = Page::About;
        let mut fonts = Some(SystemFonts::default());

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

    #[test]
    fn settings_and_about_app_icons_use_expected_sizes_and_buckets() {
        let paths = Paths {
            config: PathBuf::new(),
            state: PathBuf::new(),
            cache: PathBuf::new(),
        };
        let effective = Config::default();
        let chrome = Chrome::new(true);
        let ctx = egui::Context::default();
        ctx.set_fonts(super::super::fonts::definitions(None));
        chrome.apply(
            &ctx,
            super::super::theme::terminal_text_transfer(selected_theme(&ctx, &effective)),
        );
        let mut config = effective.clone();
        let mut settings = Settings::new(&config, integration::icon().unwrap());
        settings.page = Page::About;
        let mut fonts = Some(SystemFonts::default());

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

        let nav_tex = settings
            .icon_textures
            .get(&32)
            .expect("32px sidebar icon bucket should be loaded")
            .id();
        let about_tex = settings
            .icon_textures
            .get(&48)
            .expect("48px About icon bucket should be loaded")
            .id();
        assert_ne!(nav_tex, about_tex);

        let icon_rect = |tex_id| {
            output
                .shapes
                .iter()
                .find_map(|clipped| match &clipped.shape {
                    egui::Shape::Mesh(mesh) if mesh.texture_id == tex_id => {
                        Some((mesh.calc_bounds(), clipped.clip_rect))
                    }
                    egui::Shape::Rect(rect) if rect.fill_texture_id() == tex_id => {
                        Some((rect.rect, clipped.clip_rect))
                    }
                    _ => None,
                })
        };

        let (nav_rect, nav_clip) = icon_rect(nav_tex).expect("missing sidebar icon mesh");
        assert_eq!(nav_rect.size(), vec2(NAV_ICON_SIZE, NAV_ICON_SIZE));
        assert!(nav_clip.contains_rect(nav_rect));

        let settings_label = output
            .shapes
            .iter()
            .find_map(|clipped| match &clipped.shape {
                egui::Shape::Text(text) if text.galley.text() == "Settings" => {
                    Some(text.galley.rect.translate(text.pos.to_vec2()))
                }
                _ => None,
            })
            .expect("missing Settings header label");
        assert!(
            (nav_rect.center().y - settings_label.center().y).abs() <= 1.0,
            "Settings title should be vertically centered beside the sidebar icon: icon={nav_rect:?}, label={settings_label:?}"
        );

        let (about_rect, about_clip) = icon_rect(about_tex).expect("missing About icon mesh");
        assert_eq!(about_rect.size(), vec2(ABOUT_ICON_SIZE, ABOUT_ICON_SIZE));
        assert!(about_clip.contains_rect(about_rect));
    }
}
