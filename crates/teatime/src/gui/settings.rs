use std::path::{Path, PathBuf};

use eframe::egui::{
    self, Align, Align2, Color32, FontId, Frame, Layout, Margin, RichText, Sense, Stroke, Ui, pos2,
    vec2,
};

use teatime_config::migration::{Migration, Source};

use super::{integration, terminal::rgb};
use crate::{
    action::{Action, Direction, SplitDirection},
    config::{Config, Cursor, Icon, Interface, Remote, Scheme, Theme, Toolbar},
    keybind::BindingEntry,
    storage::Paths,
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Page {
    Appearance,
    Themes,
    Fonts,
    Cursor,
    Windows,
    Layout,
    Shortcuts,
    Terminal,
    Scrollback,
    Clipboard,
    Notifications,
    Remote,
    Server,
    Advanced,
}

impl Page {
    fn title(self) -> &'static str {
        match self {
            Self::Appearance => "Appearance",
            Self::Themes => "Themes",
            Self::Fonts => "Fonts and typography",
            Self::Cursor => "Cursor appearance",
            Self::Windows => "Window behavior",
            Self::Layout => "Tabs and panes",
            Self::Shortcuts => "Keyboard shortcuts",
            Self::Terminal => "Terminal behavior",
            Self::Scrollback => "Scrollback",
            Self::Clipboard => "Clipboard",
            Self::Notifications => "Notifications",
            Self::Remote => "Remote hosts",
            Self::Server => "Server configuration",
            Self::Advanced => "Advanced",
        }
    }
}

pub struct Settings {
    page: Page,
    theme_path: String,
    theme_edit: Option<Theme>,
    theme_original: Option<String>,
    remote_label: String,
    remote_host: String,
    socket: String,
    font: String,
    prefix: String,
    bind_keys: String,
    bind_action: usize,
    feedback: Option<String>,
}

impl Settings {
    pub fn new(config: &Config) -> Self {
        Self {
            page: Page::Appearance,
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
            font: font_label(config),
            prefix: config.keybindings.prefix.clone(),
            bind_keys: String::new(),
            bind_action: 0,
            feedback: None,
        }
    }

    pub fn show(
        &mut self,
        ui: &mut Ui,
        config: &mut Config,
        effective: &Config,
        has_lua: bool,
        paths: &Paths,
        persistence: Option<&str>,
    ) -> bool {
        let sidebar_fill = ui.visuals().faint_bg_color;
        egui::Panel::left("settings-nav")
            .exact_size(218.0)
            .resizable(false)
            .frame(
                Frame::new()
                    .fill(sidebar_fill)
                    .inner_margin(Margin::symmetric(14, 16)),
            )
            .show(ui, |ui| {
                ui.label(RichText::new("Teatime").size(21.).strong());
                ui.add_space(12.);
                egui::ScrollArea::vertical().show(ui, |ui| {
                    for page in [
                        Page::Appearance,
                        Page::Themes,
                        Page::Fonts,
                        Page::Cursor,
                        Page::Windows,
                        Page::Layout,
                        Page::Shortcuts,
                        Page::Terminal,
                        Page::Scrollback,
                        Page::Clipboard,
                        Page::Notifications,
                        Page::Remote,
                        Page::Server,
                        Page::Advanced,
                    ] {
                        if ui
                            .add(
                                egui::Button::selectable(self.page == page, page.title())
                                    .min_size(vec2(ui.available_width(), 28.)),
                            )
                            .clicked()
                        {
                            self.page = page;
                            self.feedback = None;
                        }
                    }
                });
            });
        let mut reload = false;
        egui::CentralPanel::default().frame(Frame::new().fill(ui.visuals().panel_fill).inner_margin(Margin::symmetric(26, 22)))
            .show(ui, |ui| {
                egui::ScrollArea::vertical().id_salt(self.page.title()).show(ui, |ui| {
                    ui.label(RichText::new(self.page.title()).size(27.).strong());
                    ui.add_space(14.);
                    if has_lua {
                        ui.label("Changes are saved to config.json. Settings declared in init.lua take precedence.");
                    }
                    match self.page {
                        Page::Appearance => { appearance(ui, config, false); icon_picker(ui, config); }
                        Page::Themes => self.themes(ui, config),
                        Page::Fonts => {
                            ui.label("Monospace font family or absolute font file path");
                            ui.add(egui::TextEdit::singleline(&mut self.font)
                                .hint_text("Use the built-in monospace font").desired_width(350.0));
                            if ui.button("Apply font").clicked() {
                                let path = PathBuf::from(self.font.trim());
                                let mut next = config.clone();
                                let font = self.font.trim();
                                next.terminal.font_file = path.is_absolute().then(|| path.clone());
                                next.terminal.font_family = (!font.is_empty() && !path.is_absolute()).then(|| font.to_owned());
                                match next.validate().and_then(|()| {
                                    next.terminal.font_file.as_deref()
                                        .map_or(Ok(()), |path| super::read_font(path, 0).map(|_| ()))
                                }) {
                                    Ok(()) => { *config = next; self.feedback = None; }
                                    Err(error) => self.feedback = Some(error.to_string()),
                                }
                            }
                            ui.add(egui::Slider::new(&mut config.terminal.font_size, 8.0..=36.0).text("Font size (pt)"));
                            ui.add(egui::Slider::new(&mut config.terminal.line_height, 1.0..=1.8).text("Line height"));
                            ui.add_space(18.);
                            theme_preview(ui, selected_theme(ui.ctx(), config), config.terminal.font_size);
                        }
                        Page::Cursor => {
                            choices(ui, &mut config.terminal.cursor, &[
                                (Cursor::Block, "Block"), (Cursor::Beam, "Beam"), (Cursor::Underline, "Underline")]);
                            ui.checkbox(&mut config.terminal.cursor_blink, "Blink while focused");
                        }
                        Page::Windows => {
                            ui.checkbox(&mut config.window.decorations, "Show native window decorations");
                            ui.checkbox(&mut config.window.fullscreen, "Start in fullscreen");
                            ui.checkbox(&mut config.window.restore_layout, "Restore window geometry and layouts");
                        }
                        Page::Layout => {
                            ui.label("Toolbar and tabs");
                            toolbar(ui, &mut config.appearance.toolbar);
                        }
                        Page::Shortcuts => self.shortcuts_page(ui, config, effective, paths),
                        Page::Terminal => {
                            ui.checkbox(&mut config.terminal.confirm_multiline_paste, "Confirm multiline paste");
                            ui.checkbox(&mut config.terminal.mouse_reporting, "Send mouse events to terminal applications");
                            ui.label("Terminal capabilities are negotiated with the session server.");
                        }
                        Page::Scrollback => {
                            ui.add(
                                egui::Slider::new(
                                    &mut config.terminal.scrollback_lines,
                                    0..=teatime_protocol::MAX_SCROLLBACK_LINES,
                                )
                                .logarithmic(true)
                                .text("Retained scrollback lines"),
                            );
                            ui.label("Scroll inline with the mouse wheel or Shift+PageUp/PageDown, or search across scrollback with Find.");
                        }
                        Page::Clipboard => {
                            ui.checkbox(&mut config.terminal.copy_on_select, "Copy terminal text when selected");
                            ui.checkbox(&mut config.terminal.confirm_multiline_paste, "Confirm multiline paste");
                        }
                        Page::Notifications => {
                            ui.checkbox(&mut config.terminal.notify_on_exit, "Show a notice when a shell exits");
                        }
                        Page::Remote => self.remotes(ui, config),
                        Page::Server => {
                            ui.checkbox(&mut config.server.auto_start, "Start the local server automatically");
                            ui.label("Unix socket for new connections");
                            ui.add(egui::TextEdit::singleline(&mut self.socket).hint_text("Use the XDG runtime socket").desired_width(350.0));
                            if ui.button("Apply socket").clicked() {
                                let path = PathBuf::from(self.socket.trim());
                                if self.socket.trim().is_empty() || path.is_absolute() {
                                    config.server.socket = (!self.socket.trim().is_empty()).then_some(path);
                                    self.feedback = Some("Socket updated for new views and reconnects.".into());
                                } else {
                                    self.feedback = Some("Enter an absolute socket path.".into());
                                }
                            }
                        }
                        Page::Advanced => {
                            ui.label("Configuration and desktop state");
                            ui.monospace(paths.config_file().display().to_string());
                            ui.monospace(paths.lua_file().display().to_string());
                            ui.monospace(paths.desktop_file().display().to_string());
                            if ui.button("Reload configuration from disk").clicked() { reload = true; }
                        }
                    }
                    if let Some(message) = &self.feedback {
                        ui.add_space(12.);
                        ui.label(message);
                    }
                    if let Some(error) = persistence {
                        ui.add_space(12.);
                        ui.colored_label(ui.visuals().error_fg_color, error);
                        if ui.button("Reload from disk").clicked() { reload = true; }
                    }
                });
            });
        reload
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
        if previous.terminal.font_file != live.terminal.font_file
            || previous.terminal.font_family != live.terminal.font_family
        {
            self.font = font_label(live);
        }
        if previous.keybindings.prefix != live.keybindings.prefix {
            self.prefix = live.keybindings.prefix.clone();
        }
    }

    fn shortcuts_page(
        &mut self,
        ui: &mut Ui,
        config: &mut Config,
        effective: &Config,
        paths: &Paths,
    ) {
        ui.label("Configure a prefix key (e.g. Ctrl+B) and custom action bindings.");
        ui.horizontal(|ui| {
            ui.label("Prefix key");
            ui.add(
                egui::TextEdit::singleline(&mut self.prefix)
                    .hint_text("Ctrl+B")
                    .desired_width(120.),
            );
            if ui.button("Apply prefix").clicked() {
                let mut candidate = config.clone();
                candidate.keybindings.prefix = self.prefix.trim().to_owned();
                match candidate.validate() {
                    Ok(()) => {
                        *config = candidate;
                        self.feedback = Some("Prefix key updated.".into());
                    }
                    Err(error) => self.feedback = Some(error.to_string()),
                }
            }
        });
        ui.add(
            egui::Slider::new(&mut config.keybindings.prefix_timeout_ms, 200..=10_000)
                .text("Prefix timeout (ms)"),
        );

        ui.add_space(10.);
        ui.label(RichText::new("Add or override binding").strong());
        let catalog = selectable_actions();
        ui.horizontal_wrapped(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut self.bind_keys)
                    .hint_text("e.g. Ctrl+Shift+D or Prefix V")
                    .desired_width(180.),
            );
            let current_label = catalog[self.bind_action % catalog.len()].0;
            egui::ComboBox::from_id_salt("binding-action")
                .selected_text(current_label)
                .show_ui(ui, |ui| {
                    for (idx, (label, _)) in catalog.iter().enumerate() {
                        ui.selectable_value(&mut self.bind_action, idx, *label);
                    }
                });
            if ui.button("Add binding").clicked() {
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
                        self.feedback = Some("Binding saved.".into());
                    }
                    Err(error) => self.feedback = Some(error.to_string()),
                }
            }
        });

        if !config.keybindings.bindings.is_empty() {
            ui.add_space(10.);
            ui.label(RichText::new("Custom bindings").strong());
            let mut remove = None;
            for (idx, binding) in config.keybindings.bindings.iter().enumerate() {
                ui.horizontal(|ui| {
                    ui.monospace(&binding.keys);
                    ui.label(binding.action.name());
                    if ui.small_button("Remove").clicked() {
                        remove = Some(idx);
                    }
                });
            }
            if let Some(idx) = remove {
                config.keybindings.bindings.remove(idx);
            }
        }

        ui.add_space(12.);
        ui.label(RichText::new("Active bindings").strong());
        match effective.active_bindings(Some(paths)) {
            Ok(active) => {
                egui::Grid::new("active-bindings-grid")
                    .striped(true)
                    .spacing([14., 4.])
                    .show(ui, |ui| {
                        ui.strong("Keys");
                        ui.strong("Action");
                        ui.strong("Args");
                        ui.strong("Source");
                        ui.end_row();
                        for binding in active {
                            ui.monospace(binding.expanded_keys());
                            ui.monospace(binding.action.name());
                            ui.monospace(binding.action.args_display());
                            ui.small(binding.source.to_string());
                            ui.end_row();
                        }
                    });
            }
            Err(error) => {
                ui.colored_label(ui.visuals().error_fg_color, error.to_string());
            }
        }
    }

    fn themes(&mut self, ui: &mut Ui, config: &mut Config) {
        theme_selectors(ui, config);
        ui.add_space(12.);
        let current = selected_theme(ui.ctx(), config).clone();
        theme_preview(ui, &current, config.terminal.font_size);
        ui.add_space(10.);
        let name = current.name.clone();
        let is_custom = config.custom_themes.iter().any(|theme| theme.name == name);
        ui.horizontal(|ui| {
            if ui.button("Duplicate theme").clicked() {
                let mut draft = current.clone();
                draft.name = format!("{} copy", draft.name);
                self.theme_original = None;
                self.theme_edit = Some(draft);
            }
            if is_custom && ui.button("Edit custom theme").clicked() {
                self.theme_original = Some(name.clone());
                self.theme_edit = Some(current.clone());
            }
            if is_custom && ui.button("Remove custom theme").clicked() {
                config.custom_themes.retain(|theme| theme.name != name);
                if config.appearance.light_theme == name {
                    config.appearance.light_theme = "Porcelain".into();
                }
                if config.appearance.dark_theme == name {
                    config.appearance.dark_theme = "Juniper".into();
                }
            }
        });
        if let Some(draft) = &mut self.theme_edit {
            ui.separator();
            ui.label("Theme editor");
            ui.text_edit_singleline(&mut draft.name);
            ui.horizontal_wrapped(|ui| {
                for (title, color) in [
                    ("Text", &mut draft.foreground),
                    ("Background", &mut draft.background),
                    ("Cursor", &mut draft.cursor),
                    ("Selection", &mut draft.selection),
                ] {
                    ui.color_edit_button_srgb(&mut color.0).on_hover_text(title);
                    ui.label(title);
                }
            });
            ui.horizontal_wrapped(|ui| {
                for (index, color) in draft.palette.iter_mut().enumerate() {
                    ui.color_edit_button_srgb(&mut color.0)
                        .on_hover_text(format!("ANSI {index}"));
                }
            });
            theme_preview(ui, draft, config.terminal.font_size);
            let mut abort = false;
            ui.horizontal(|ui| {
                if ui.button("Save custom theme").clicked() {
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
                            self.feedback = Some("Theme saved.".into());
                        }
                        Err(error) => self.feedback = Some(error.to_string()),
                    }
                }
                abort |= ui.button("Cancel").clicked();
            });
            if abort {
                self.theme_edit = None;
            }
        }
        ui.separator();
        ui.label("Theme file");
        ui.add(
            egui::TextEdit::singleline(&mut self.theme_path)
                .hint_text("/path/to/theme.json")
                .desired_width(350.0),
        );
        ui.horizontal(|ui| {
            if ui.button("Import").clicked() {
                match Theme::import(Path::new(&self.theme_path)).and_then(|theme| {
                    let mut candidate = config.clone();
                    candidate.custom_themes.push(theme);
                    candidate.validate()?;
                    *config = candidate;
                    Ok(())
                }) {
                    Ok(()) => self.feedback = Some("Theme imported.".into()),
                    Err(error) => self.feedback = Some(error.to_string()),
                }
            }
            let path = Path::new(&self.theme_path);
            let export = ui.add_enabled(
                !path.exists() && !self.theme_path.trim().is_empty(),
                egui::Button::new("Export selected theme"),
            );
            if export.clicked() {
                self.feedback = Some(match selected_theme(ui.ctx(), config).export(path) {
                    Ok(()) => "Theme exported.".into(),
                    Err(error) => error.to_string(),
                });
            }
        });
    }

    fn remotes(&mut self, ui: &mut Ui, config: &mut Config) {
        ui.label("Use an OpenSSH host alias or user@host. The remote host needs Teatime on PATH.");
        let mut remove = None;
        for (index, remote) in config.remote_hosts.iter().enumerate() {
            ui.horizontal(|ui| {
                ui.label(&remote.label);
                ui.monospace(&remote.host);
                if ui.small_button("Remove").clicked() {
                    remove = Some(index);
                }
            });
        }
        if let Some(index) = remove {
            config.remote_hosts.remove(index);
        }
        ui.horizontal(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut self.remote_label)
                    .hint_text("Label")
                    .desired_width(130.),
            );
            ui.add(
                egui::TextEdit::singleline(&mut self.remote_host)
                    .hint_text("user@host")
                    .desired_width(180.),
            );
            if ui.button("Add host").clicked() {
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
                        self.feedback = None;
                    }
                    Err(error) => self.feedback = Some(error.to_string()),
                }
            }
        });
    }
}

fn font_label(config: &Config) -> String {
    config
        .terminal
        .font_file
        .as_ref()
        .map(|path| path.to_string_lossy().into_owned())
        .or_else(|| config.terminal.font_family.clone())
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
    pub fn show(&mut self, ui: &mut Ui, config: &mut Config, error: Option<&str>) -> bool {
        let mut finish = false;
        egui::CentralPanel::default()
            .frame(Frame::new().inner_margin(Margin::symmetric(40, 30)))
            .show(ui, |ui| {
                egui::ScrollArea::vertical().show(ui, |ui| {
                    ui.set_max_width(920.);
                    ui.horizontal(|ui| {
                        mark(ui, 30.);
                        ui.label(RichText::new("Teatime").size(20.).strong());
                    });
                    ui.add_space(17.);
                    ui.label(RichText::new("Make Teatime yours").size(34.).strong());
                    ui.label(
                        "Choose how your terminal looks. You can change these settings anytime.",
                    );
                    ui.add_space(20.);
                    if ui.available_width() >= 710. {
                        ui.columns(2, |columns| {
                            appearance(&mut columns[0], config, true);
                            columns[1].label(RichText::new("Terminal preview").strong());
                            columns[1].add_space(6.);
                            let theme = selected_theme(columns[1].ctx(), config);
                            theme_preview(&mut columns[1], theme, 15.);
                            columns[1].add_space(12.);
                            theme_selectors(&mut columns[1], config);
                        });
                    } else {
                        appearance(ui, config, true);
                        ui.add_space(14.);
                        theme_preview(ui, selected_theme(ui.ctx(), config), 15.);
                        theme_selectors(ui, config);
                    }
                    ui.add_space(12.);
                    icon_picker(ui, config);
                    self.import(ui, config);
                    self.integration(ui, config.appearance.icon);
                    if let Some(error) = error {
                        ui.add_space(8.);
                        ui.colored_label(ui.visuals().error_fg_color, error);
                    }
                    ui.add_space(14.);
                    ui.separator();
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        finish = ui
                            .add(
                                egui::Button::new(RichText::new("Open terminal").strong())
                                    .fill(ui.visuals().selection.bg_fill)
                                    .min_size(vec2(154., 36.)),
                            )
                            .clicked();
                    });
                });
            });
        finish
    }

    fn import(&mut self, ui: &mut Ui, config: &mut Config) {
        if self.imports.is_empty() {
            return;
        }
        ui.collapsing("Import existing configuration", |ui| {
            for (source, path) in &self.imports {
                if ui
                    .button(format!("Preview {source} import"))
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
            if let Some(report) = &self.preview {
                egui::ScrollArea::vertical()
                    .id_salt("import-preview")
                    .max_height(150.)
                    .show(ui, |ui| {
                        for entry in &report.entries {
                            let status = entry.reason.as_deref().unwrap_or("Ready to import");
                            ui.label(format!("{} · {} · {status}", entry.line, entry.directive));
                        }
                    });
                if ui.button("Use compatible settings").clicked()
                    && let Some(report) = self.preview.take()
                {
                    // Rebase on any edits made while the preview was open.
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
    }

    fn integration(&mut self, ui: &mut Ui, variant: Icon) {
        ui.collapsing("Desktop and command-line integration", |ui| {
            #[cfg(target_os = "linux")]
            if ui.button("Install desktop launcher").clicked() {
                self.feedback = Some(
                    integration::install_desktop(variant).unwrap_or_else(|error| error.to_string()),
                );
            }
            #[cfg(not(target_os = "linux"))]
            let _ = variant;
            if ui.button("Add CLI to ~/.local/bin").clicked() {
                self.feedback =
                    Some(integration::install_cli().unwrap_or_else(|error| error.to_string()));
            }
        });
        if let Some(message) = &self.feedback {
            ui.label(message);
        }
    }
}

fn icon_picker(ui: &mut Ui, config: &mut Config) {
    ui.label(RichText::new("Application icon").strong());
    choices(
        ui,
        &mut config.appearance.icon,
        &[
            (Icon::Classic, "Classic"),
            (Icon::Midnight, "Midnight"),
            (Icon::Porcelain, "Porcelain"),
        ],
    );
}

fn appearance(ui: &mut Ui, config: &mut Config, include_toolbar: bool) {
    ui.label(RichText::new("Application color scheme").strong());
    choices(
        ui,
        &mut config.appearance.scheme,
        &[
            (Scheme::Automatic, "Automatic"),
            (Scheme::Light, "Light"),
            (Scheme::Dark, "Dark"),
        ],
    );
    ui.add_space(10.);
    ui.label(RichText::new("Interface style").strong());
    choices(
        ui,
        &mut config.appearance.interface,
        &[(Interface::Classic, "Classic"), (Interface::Glass, "Glass")],
    );
    if config.appearance.interface == Interface::Glass {
        ui.add(egui::Slider::new(&mut config.appearance.opacity, 0.55..=1.0).text("Opacity"));
        ui.label("Blur follows compositor support.");
    }
    if include_toolbar {
        ui.add_space(10.);
        ui.label(RichText::new("Toolbar and tabs").strong());
        toolbar(ui, &mut config.appearance.toolbar);
    }
}

fn choices<T: Copy + PartialEq>(ui: &mut Ui, value: &mut T, choices: &[(T, &str)]) {
    ui.horizontal_wrapped(|ui| {
        for (candidate, label) in choices {
            if ui
                .add(
                    egui::Button::selectable(*value == *candidate, *label).min_size(vec2(76., 31.)),
                )
                .clicked()
            {
                *value = *candidate;
            }
        }
    });
}

fn toolbar(ui: &mut Ui, value: &mut Toolbar) {
    ui.horizontal_wrapped(|ui| {
        for (position, label) in [
            (Toolbar::Above, "Above"),
            (Toolbar::Below, "Below"),
            (Toolbar::Left, "Left"),
            (Toolbar::Right, "Right"),
        ] {
            ui.vertical(|ui| {
                let (rect, response) = ui.allocate_exact_size(vec2(62., 42.), Sense::click());
                let visuals = ui.style().interact(&response);
                ui.painter().rect_filled(rect, 5, visuals.bg_fill);
                if *value == position {
                    ui.painter().rect_stroke(
                        rect,
                        5,
                        ui.visuals().selection.stroke,
                        egui::StrokeKind::Inside,
                    );
                }
                let body = rect.shrink(8.);
                ui.painter()
                    .rect_filled(body, 3, ui.visuals().extreme_bg_color);
                let mut strip = body;
                match position {
                    Toolbar::Above => strip.max.y = strip.min.y + 5.,
                    Toolbar::Below => strip.min.y = strip.max.y - 5.,
                    Toolbar::Left => strip.max.x = strip.min.x + 7.,
                    Toolbar::Right => strip.min.x = strip.max.x - 7.,
                }
                ui.painter()
                    .rect_filled(strip, 2, ui.visuals().selection.bg_fill);
                if response.on_hover_text(label).clicked() {
                    *value = position;
                }
                ui.small(label);
            });
        }
    });
}

fn theme_selectors(ui: &mut Ui, config: &mut Config) {
    ui.label(RichText::new("Terminal color scheme").strong());
    choices(
        ui,
        &mut config.appearance.terminal_scheme,
        &[
            (Scheme::Automatic, "Automatic"),
            (Scheme::Light, "Light"),
            (Scheme::Dark, "Dark"),
        ],
    );
    let names = config
        .themes()
        .map(|theme| theme.name.clone())
        .collect::<Vec<_>>();
    ui.horizontal_wrapped(|ui| {
        for (label, selected) in [
            ("Light theme", &mut config.appearance.light_theme),
            ("Dark theme", &mut config.appearance.dark_theme),
        ] {
            egui::ComboBox::from_id_salt(label)
                .selected_text(format!("{label} · {selected}"))
                .show_ui(ui, |ui| {
                    for name in &names {
                        ui.selectable_value(selected, name.clone(), name);
                    }
                });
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

fn theme_preview(ui: &mut Ui, theme: &Theme, font: f32) {
    Frame::new()
        .fill(rgb(theme.background))
        .stroke(Stroke::new(1.0_f32, rgb(theme.palette[8])))
        .corner_radius(10)
        .inner_margin(Margin::same(15))
        .show(ui, |ui| {
            ui.set_min_width((ui.available_width()).max(220.0));
            ui.label(
                RichText::new(&theme.name)
                    .color(rgb(theme.foreground))
                    .strong(),
            );
            ui.add_space(9.);
            for (text, color) in [
                ("~/work  $ cargo test", theme.palette[6]),
                ("ok  ·  25 tests passed", theme.palette[2]),
                ("~/work  $ ▋", theme.cursor),
            ] {
                ui.label(
                    RichText::new(text)
                        .monospace()
                        .size(font.min(21.))
                        .color(rgb(color)),
                );
            }
            ui.add_space(8.);
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 4.;
                for color in theme.palette {
                    let (rect, _) = ui.allocate_exact_size(vec2(11., 11.), Sense::hover());
                    ui.painter().rect_filled(rect, 3, rgb(color));
                }
            });
        });
}

pub fn mark(ui: &mut Ui, size: f32) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(vec2(size, size), Sense::drag());
    let mint = Color32::from_rgb(156, 222, 192);
    ui.painter().rect_filled(rect, 7, mint);
    ui.painter().text(
        pos2(rect.center().x, rect.center().y - 1.),
        Align2::CENTER_CENTER,
        "›_",
        FontId::monospace(size * 0.65),
        Color32::from_rgb(16, 33, 27),
    );
    response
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
