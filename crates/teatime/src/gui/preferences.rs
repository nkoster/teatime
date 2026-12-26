//! Live preferences, font and style updates, and persistence of settings and layout.

use std::{
    os::unix::fs::MetadataExt as _,
    path::Path,
    time::{Duration, Instant},
};

use eframe::egui::{self, Event, Key, Ui, ViewportCommand};
use teatime_config::lua::Layer;

use super::{
    App,
    fonts::{self, SystemFonts, read_font},
    settings::{Settings, dark, selected_theme},
    shortcuts::{build_dispatcher, build_shortcut_hints},
    theme::{self, Chrome},
    window_viewport,
};
use crate::{
    config::{Config, Interface},
    storage::Paths,
};

const PERSIST_DELAY: Duration = Duration::from_millis(450);
const PREFERENCES_POLL: Duration = Duration::from_millis(500);

#[derive(PartialEq, Eq)]
pub(super) struct ConfigStamp {
    device: u64,
    inode: u64,
    modified: Option<std::time::SystemTime>,
    changed: (i64, i64),
    bytes: u64,
}

fn config_stamp(path: &Path) -> Option<ConfigStamp> {
    let file = std::fs::metadata(path).ok()?;
    Some(ConfigStamp {
        device: file.dev(),
        inode: file.ino(),
        modified: file.modified().ok(),
        changed: (file.ctime(), file.ctime_nsec()),
        bytes: file.len(),
    })
}

pub(super) fn preference_stamps(paths: &Paths) -> [Option<ConfigStamp>; 2] {
    [
        config_stamp(&paths.config_file()),
        config_stamp(&paths.lua_file()),
    ]
}

pub(super) fn settings_close_key(ctx: &egui::Context) -> bool {
    ctx.input_mut(|input| {
        let modifiers = egui::Modifiers::COMMAND | egui::Modifiers::SHIFT;
        input.consume_key(modifiers, Key::W)
            || input.consume_key(modifiers, Key::Q)
            || input.consume_key(egui::Modifiers::NONE, Key::Escape)
    })
}

impl App {
    pub(super) fn opacity(&self) -> f32 {
        if self.transparency && self.config.appearance.interface == Interface::Glass {
            self.config.appearance.opacity
        } else {
            1.
        }
    }

    pub(super) fn apply_style(&mut self, ctx: &egui::Context) {
        let dark = dark(ctx, self.config.appearance.scheme);
        let text_transfer = theme::terminal_text_transfer(selected_theme(ctx, &self.config));
        let appearance = (dark, text_transfer);
        if self.styled_appearance == Some(appearance) {
            return;
        }
        self.styled_appearance = Some(appearance);
        self.chrome = Chrome::new(dark);
        self.chrome.apply(ctx, text_transfer);
        // egui applies atlas options at the start of the next pass.
        ctx.request_repaint();
        self.repaint_terminals(ctx);
    }

    pub(super) fn apply_font(&mut self, ctx: &egui::Context) {
        let choice = (
            self.config.terminal.font_file.clone(),
            self.config.terminal.font_family.clone(),
        );
        if self.font_choice == choice {
            return;
        }
        self.font_choice = choice;
        let data = if let Some(path) = self.font_choice.0.as_deref() {
            Some(read_font(path, 0))
        } else {
            self.font_choice.1.as_deref().map(|family| {
                self.fonts
                    .get_or_insert_with(SystemFonts::load)
                    .read(family)
            })
        };
        let custom = match data {
            Some(Ok(regular)) => {
                let bold = fonts::variable_bold(&regular).or_else(|| {
                    self.fonts
                        .get_or_insert_with(SystemFonts::load)
                        .static_bold(&regular)
                });
                Some((regular, bold))
            }
            Some(Err(error)) => {
                self.notice = Some((
                    format!("Using the built-in terminal font. {error}"),
                    Instant::now(),
                ));
                None
            }
            None => None,
        };
        ctx.set_fonts(fonts::definitions(custom));
    }

    fn preview_preferences(&mut self, ctx: &egui::Context) {
        match self.layer.apply(&self.preferences) {
            Ok(config) => self.update_config(ctx, config),
            Err(error) => self.config_error = Some(error.to_string()),
        }
    }

    fn update_config(&mut self, ctx: &egui::Context, config: Config) {
        if self.config.keybindings != config.keybindings {
            self.dispatcher = build_dispatcher(&config);
            self.shortcut_hints = build_shortcut_hints(&config);
        }
        // Move open settings before applying fullscreen to the terminal windows.
        if config.window.fullscreen
            && !self.config.window.fullscreen
            && let Some(view) = &mut self.settings_view
        {
            view.in_terminal = true;
        }
        self.config = config;
        self.apply_style(ctx);
        self.repaint_terminals(ctx);
    }

    pub(super) fn refresh_preferences(&mut self, ctx: &egui::Context) {
        ctx.request_repaint_after(PREFERENCES_POLL);
        if self.preferences_checked.elapsed() < PREFERENCES_POLL {
            return;
        }
        self.preferences_checked = Instant::now();
        let stamps = preference_stamps(&self.paths);
        if stamps != self.preferences_modified && self.preferences == self.saved_config {
            self.reload_preferences(ctx, stamps);
        }
    }

    fn reload_preferences(
        &mut self,
        ctx: &egui::Context,
        stamps: [Option<ConfigStamp>; 2],
    ) -> bool {
        self.preferences_modified = stamps;
        let result = Config::load_json(&self.paths).and_then(|base| {
            let layer = Layer::load(&self.paths)?;
            let config = layer.apply(&base)?;
            Ok((base, layer, config))
        });
        match result {
            Ok((base, layer, config)) => {
                self.settings.refresh_paths(&self.preferences, &base);
                self.preferences = base.clone();
                self.saved_config = base;
                self.layer = layer;
                self.config_error = None;
                self.rejected_config = None;
                self.update_config(ctx, config);
                true
            }
            Err(error) => {
                self.config_error = Some(error.to_string());
                false
            }
        }
    }

    pub(super) fn reload_config_now(&mut self, ctx: &egui::Context) {
        let stamps = preference_stamps(&self.paths);
        let message = if self.reload_preferences(ctx, stamps) {
            "Configuration reloaded.".into()
        } else {
            format!(
                "Reload failed · {}",
                self.config_error.as_deref().unwrap_or_default()
            )
        };
        self.notice = Some((message, Instant::now()));
    }

    fn repaint_terminals(&self, ctx: &egui::Context) {
        for window in &self.desktop.windows {
            ctx.request_repaint_of(window_viewport(window.id));
        }
    }

    pub(super) fn show_settings_ui(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx();
        let paste = ctx.input_mut(|input| {
            let mods = egui::Modifiers::COMMAND;
            let paste = input.consume_key(mods, Key::V)
                || input.consume_key(egui::Modifiers::NONE, Key::Paste);
            if input.consume_key(mods, Key::C)
                || input.consume_key(egui::Modifiers::NONE, Key::Copy)
            {
                input.events.push(Event::Copy);
            }
            if input.consume_key(mods, Key::X) || input.consume_key(egui::Modifiers::NONE, Key::Cut)
            {
                input.events.push(Event::Cut);
            }
            paste
        });
        if paste {
            ctx.send_viewport_cmd(ViewportCommand::RequestPaste);
        }
        let before = self.preferences.clone();
        let outcome = self.settings.show(
            ui,
            &mut self.preferences,
            &self.config,
            self.chrome,
            !self.layer.is_empty(),
            &mut self.fonts,
            &self.paths,
            &self.desktop_file,
            self.config_error.as_deref(),
        );
        if let Some(url) = outcome.open_url {
            self.browser.open(ui.ctx(), self.runtime.handle(), url);
        }
        if outcome.reload {
            self.reload_config_now(ui.ctx());
            self.settings = Settings::new(&self.preferences, self.icon.clone());
        }
        if self.preferences != before {
            self.preview_preferences(ui.ctx());
        }
    }

    pub(super) fn persist(&mut self, ctx: &egui::Context) {
        if self.preferences != self.saved_config
            && self.rejected_config.as_ref() != Some(&self.preferences)
        {
            let elapsed = self
                .config_changed
                .get_or_insert_with(Instant::now)
                .elapsed();
            if elapsed >= PERSIST_DELAY {
                match self
                    .layer
                    .apply(&self.preferences)
                    .and_then(|_| self.preferences.save(&self.paths, &self.saved_config))
                {
                    Ok(()) => {
                        self.saved_config = self.preferences.clone();
                        self.rejected_config = None;
                    }
                    Err(error) => {
                        self.config_error = Some(error.to_string());
                        self.rejected_config = Some(self.preferences.clone());
                    }
                }
                self.config_changed = None;
            } else {
                ctx.request_repaint_after(PERSIST_DELAY - elapsed);
            }
        } else {
            self.config_changed = None;
        }
        if self.initialized
            && self.config.window.restore_layout
            && self.desktop != self.saved_desktop
            && self.rejected_desktop.as_ref() != Some(&self.desktop)
        {
            let elapsed = self
                .desktop_changed
                .get_or_insert_with(Instant::now)
                .elapsed();
            if elapsed >= PERSIST_DELAY {
                match self.desktop.save(&self.desktop_file) {
                    Ok(()) => {
                        self.saved_desktop = self.desktop.clone();
                        self.desktop_error = None;
                    }
                    Err(error) => {
                        self.desktop_error = Some(error.to_string());
                        self.rejected_desktop = Some(self.desktop.clone());
                    }
                }
                self.desktop_changed = None;
            } else {
                ctx.request_repaint_after(PERSIST_DELAY - elapsed);
            }
        } else {
            self.desktop_changed = None;
        }
    }
}
