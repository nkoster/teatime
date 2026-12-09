mod layout;
mod settings;
mod terminal;

use std::{
    collections::BTreeMap,
    fs::OpenOptions,
    io::{self, Read},
    os::unix::fs::{MetadataExt as _, OpenOptionsExt as _},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::{Duration, Instant},
};

use eframe::egui::{
    self, Align, Align2, Color32, Frame, Layout, Margin, Rect, RichText, Sense, Stroke, Ui,
    ViewportBuilder, ViewportCommand, ViewportId, pos2,
};
use teatime_protocol::{MAX_SESSIONS, Message, SessionInfo};
use tokio::{runtime::Runtime, sync::mpsc};

use crate::{
    client::{Client, Target},
    config::{Config, Interface, Toolbar},
    socket_for,
    storage::Paths,
};
use layout::{Axis, Desktop, Geometry, Pane, Session, Window, new_session};
use settings::{Settings, dark, mark, selected_theme};
use terminal::{Connection, Presentation, Status, Terminal, keyboard_shortcut, with_opacity};

const APP_ID: &str = "io.teatime.Terminal";
const PERSIST_DELAY: Duration = Duration::from_millis(450);
const PREFERENCES_POLL: Duration = Duration::from_millis(500);

#[derive(Clone, Copy)]
struct Chrome {
    base: Color32,
    surface: Color32,
    edge: Color32,
    mint: Color32,
    text: Color32,
}

impl Chrome {
    fn new(dark: bool) -> Self {
        let gray = Color32::from_rgb;
        if dark {
            Self {
                base: gray(16, 23, 24),
                surface: gray(24, 34, 35),
                edge: gray(44, 60, 59),
                mint: gray(164, 221, 193),
                text: gray(216, 232, 224),
            }
        } else {
            Self {
                base: gray(235, 239, 230),
                surface: gray(249, 250, 244),
                edge: gray(200, 213, 203),
                mint: gray(46, 106, 85),
                text: gray(34, 55, 45),
            }
        }
    }

    fn visuals(self, dark: bool) -> egui::Visuals {
        let mut visuals = if dark {
            egui::Visuals::dark()
        } else {
            egui::Visuals::light()
        };
        visuals.panel_fill = self.base;
        visuals.window_fill = self.surface;
        visuals.faint_bg_color = self.surface;
        visuals.extreme_bg_color = self.base;
        visuals.widgets.inactive.bg_fill = self.surface;
        visuals.widgets.inactive.weak_bg_fill = self.surface;
        visuals.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, self.edge);
        visuals.widgets.hovered.bg_fill = self.edge;
        visuals.widgets.hovered.weak_bg_fill = self.edge;
        visuals.override_text_color = Some(self.text);
        visuals.selection.bg_fill = if dark {
            Color32::from_rgb(44, 83, 68)
        } else {
            Color32::from_rgb(193, 223, 208)
        };
        visuals.selection.stroke = Stroke::new(1.0_f32, self.mint);
        visuals
    }
}

pub fn run(socket: Option<PathBuf>, settings_only: bool) -> io::Result<()> {
    let paths = Paths::discover()?;
    let preferences_modified = config_stamp(&paths.config_file());
    let (config, config_error) = match Config::load(&paths) {
        Ok(config) => (config, None),
        Err(error) => (
            Config::default(),
            Some(format!("Preferences could not be loaded: {error}")),
        ),
    };
    let (desktop, desktop_error) = if config.window.restore_layout && !settings_only {
        match Desktop::load(&paths) {
            Ok(desktop) => (desktop, None),
            Err(error) => (
                None,
                Some(format!("Saved desktop state could not be loaded: {error}")),
            ),
        }
    } else {
        (None, None)
    };
    let fresh = desktop.is_none();
    let desktop = desktop.unwrap_or_default();
    let transparency = desktop_transparency();
    let geometry = if settings_only {
        Geometry {
            size: [800., 620.],
            ..Geometry::default()
        }
    } else {
        desktop.windows[0].geometry.clone()
    };
    let title = if settings_only {
        "Teatime Settings"
    } else {
        "Teatime"
    };
    let icon = eframe::icon_data::from_png_bytes(include_bytes!(
        "../../../../packaging/linux/io.teatime.Terminal.png"
    ))
    .map_err(io::Error::other)?;
    let icon = Arc::new(icon);
    let options = eframe::NativeOptions {
        viewport: viewport(title, &geometry, &config, transparency, icon.clone()),
        renderer: eframe::Renderer::Glow,
        clipboard_shortcuts: false,
        ..Default::default()
    };
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    let (events, inbox) = mpsc::channel(8);
    let settings = Settings::new(&config);
    let mut app = App {
        socket,
        paths,
        saved_config: config.clone(),
        config,
        config_error,
        config_changed: None,
        rejected_config: None,
        preferences_modified,
        preferences_checked: Instant::now(),
        saved_desktop: desktop.clone(),
        desktop,
        desktop_changed: None,
        desktop_error,
        rejected_desktop: None,
        runtime,
        events,
        inbox,
        terminals: BTreeMap::new(),
        focused: BTreeMap::new(),
        serial: 0,
        chrome: Chrome::new(true),
        styled_dark: None,
        font_file: None,
        transparency,
        last_glass: None,
        last_decorations: None,
        last_fullscreen: None,
        show_settings: false,
        settings_only,
        settings,
        fresh,
        initialized: false,
        icon,
        popup: None,
        job: 0,
        notice: None,
    };
    eframe::run_native(
        title,
        options,
        Box::new(move |creation| {
            creation.egui_ctx.set_embed_viewports(false);
            app.apply_style(&creation.egui_ctx);
            Ok(Box::new(DesktopApp(Arc::new(Mutex::new(app)))))
        }),
    )
    .map_err(|error| io::Error::other(error.to_string()))
}

fn viewport(
    title: &str,
    geometry: &Geometry,
    config: &Config,
    transparency: bool,
    icon: Arc<egui::IconData>,
) -> ViewportBuilder {
    let mut builder = ViewportBuilder::default()
        .with_app_id(APP_ID)
        .with_title(title)
        .with_inner_size(geometry.size)
        .with_min_inner_size([430., 320.])
        .with_maximized(geometry.maximized)
        .with_decorations(config.window.decorations)
        .with_fullscreen(config.window.fullscreen)
        .with_transparent(transparency)
        .with_icon(icon);
    if let Some(position) = geometry
        .position
        .filter(|_| std::env::var_os("WAYLAND_DISPLAY").is_none())
    {
        builder = builder.with_position(position);
    }
    builder
}

fn desktop_transparency() -> bool {
    if std::env::var_os("WAYLAND_DISPLAY").is_some() {
        return true;
    }
    #[cfg(target_os = "linux")]
    {
        use x11rb::protocol::xproto::ConnectionExt as _;
        if let Ok((connection, screen)) = x11rb::connect(None) {
            let name = format!("_NET_WM_CM_S{screen}");
            return connection
                .intern_atom(true, name.as_bytes())
                .ok()
                .and_then(|cookie| cookie.reply().ok())
                .filter(|reply| reply.atom != x11rb::NONE)
                .and_then(|reply| connection.get_selection_owner(reply.atom).ok())
                .and_then(|cookie| cookie.reply().ok())
                .is_some_and(|reply| reply.owner != x11rb::NONE);
        }
    }
    cfg!(target_os = "macos")
}

fn read_font(path: &Path) -> io::Result<Vec<u8>> {
    const LIMIT: u64 = 16 * 1024 * 1024;
    if !path.is_absolute() {
        return Err(io::Error::other("enter an absolute font path"));
    }
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(path)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::other("font must be a regular file"));
    }
    let mut bytes = Vec::new();
    file.take(LIMIT + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > LIMIT {
        return Err(io::Error::other("font file exceeds 16 MiB"));
    }
    let font =
        ttf_parser::Face::parse(&bytes, 0).map_err(|error| io::Error::other(error.to_string()))?;
    if !font.is_monospaced() {
        return Err(io::Error::other("choose a monospaced font"));
    }
    Ok(bytes)
}

#[derive(PartialEq, Eq)]
struct ConfigStamp {
    device: u64,
    inode: u64,
    modified: Option<std::time::SystemTime>,
    bytes: u64,
}

fn config_stamp(path: &Path) -> Option<ConfigStamp> {
    let file = std::fs::metadata(path).ok()?;
    Some(ConfigStamp {
        device: file.dev(),
        inode: file.ino(),
        modified: file.modified().ok(),
        bytes: file.len(),
    })
}

enum Action {
    Tab(Option<String>),
    Window,
    Pick(Option<String>),
    Split(Axis),
    Detach,
    Reconnect,
    History,
    End,
    Settings,
    Fullscreen,
    CloseWindow,
    Select(usize),
}

enum Popup {
    Sessions {
        window: usize,
        host: Option<String>,
        entries: Option<Vec<SessionInfo>>,
        error: Option<String>,
    },
    History {
        text: Option<String>,
        headline: String,
    },
    End {
        session: Session,
        window: usize,
    },
}

enum ResultEvent {
    Sessions(u64, io::Result<Vec<SessionInfo>>),
    History(u64, io::Result<String>),
    End(u64, io::Result<()>),
}

struct App {
    paths: Paths,
    socket: Option<PathBuf>,
    config: Config,
    saved_config: Config,
    config_error: Option<String>,
    config_changed: Option<Instant>,
    rejected_config: Option<Config>,
    preferences_modified: Option<ConfigStamp>,
    preferences_checked: Instant,
    desktop: Desktop,
    saved_desktop: Desktop,
    desktop_changed: Option<Instant>,
    desktop_error: Option<String>,
    rejected_desktop: Option<Desktop>,
    runtime: Runtime,
    events: mpsc::Sender<ResultEvent>,
    inbox: mpsc::Receiver<ResultEvent>,
    terminals: BTreeMap<Session, Terminal>,
    focused: BTreeMap<u64, Session>,
    serial: u64,
    chrome: Chrome,
    styled_dark: Option<bool>,
    font_file: Option<PathBuf>,
    transparency: bool,
    last_glass: Option<bool>,
    last_decorations: Option<bool>,
    last_fullscreen: Option<bool>,
    show_settings: bool,
    settings_only: bool,
    settings: Settings,
    fresh: bool,
    initialized: bool,
    icon: Arc<egui::IconData>,
    popup: Option<Popup>,
    job: u64,
    notice: Option<(String, Instant)>,
}

struct DesktopApp(Arc<Mutex<App>>);

fn lock_app(app: &Mutex<App>) -> MutexGuard<'_, App> {
    app.lock().unwrap_or_else(PoisonError::into_inner)
}

fn window_viewport(id: u64) -> ViewportId {
    if id == 0 {
        ViewportId::ROOT
    } else {
        ViewportId::from_hash_of((APP_ID, id))
    }
}

enum ChildView {
    Terminal(u64),
    Settings,
}

impl eframe::App for DesktopApp {
    fn ui(&mut self, ui: &mut Ui, frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        let children = {
            let mut app = lock_app(&self.0);
            app.root_ui(ui, frame);
            app.child_viewports(&ctx)
        };
        for (id, builder, child) in children {
            let state = Arc::downgrade(&self.0);
            ctx.show_viewport_deferred(id, builder, move |ui, _class| {
                if let Some(state) = state.upgrade() {
                    lock_app(&state).child_ui(ui, &child);
                }
            });
        }
    }

    fn clear_color(&self, _: &egui::Visuals) -> [f32; 4] {
        lock_app(&self.0).clear_color()
    }

    fn on_exit(&mut self, _: Option<&eframe::glow::Context>) {
        lock_app(&self.0).shutdown();
    }
}

impl App {
    fn root_ui(&mut self, ui: &mut Ui, frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.refresh_preferences(&ctx);
        self.apply_style(&ctx);
        self.apply_font(&ctx);
        if self.last_decorations != Some(self.config.window.decorations) {
            self.last_decorations = Some(self.config.window.decorations);
            ctx.send_viewport_cmd(ViewportCommand::Decorations(self.config.window.decorations));
        }
        if self.last_fullscreen != Some(self.config.window.fullscreen) {
            self.last_fullscreen = Some(self.config.window.fullscreen);
            ctx.send_viewport_cmd(ViewportCommand::Fullscreen(self.config.window.fullscreen));
        }
        let glass = self.opacity() < 1.;
        if self.last_glass != Some(glass)
            && let Some(window) = frame.winit_window()
        {
            window.set_blur(glass);
            self.last_glass = Some(glass);
        }
        if self.settings_only {
            self.show_settings_ui(ui);
            self.persist(&ctx, false);
            return;
        }
        if !self.config.onboarding_complete && !self.initialized {
            if settings::onboarding(ui, &mut self.config, self.config_error.as_deref()) {
                self.config.onboarding_complete = true;
                self.persist(&ctx, true);
            } else {
                return;
            }
        }
        if !self.initialized {
            self.initialized = true;
            if self.fresh && self.desktop.sessions().is_empty() {
                self.action(&ctx, 0, Action::Tab(None));
            } else {
                let sessions = self
                    .desktop
                    .sessions()
                    .into_iter()
                    .cloned()
                    .collect::<Vec<_>>();
                for session in sessions {
                    self.connect(&ctx, session, false);
                }
            }
        }
        self.poll_results();
        let action = self.show_window(ui, 0);
        if let Some(action) = action {
            self.action(&ctx, 0, action);
        }
        self.show_popup(&ctx);
        self.persist(&ctx, false);
    }

    fn child_viewports(
        &self,
        ctx: &egui::Context,
    ) -> Vec<(ViewportId, ViewportBuilder, ChildView)> {
        if !self.initialized {
            return Vec::new();
        }
        let mut children = Vec::new();
        for window in self.desktop.windows.iter().skip(1) {
            let id = window_viewport(window.id);
            let mut builder = viewport(
                "Teatime",
                &window.geometry,
                &self.config,
                self.transparency,
                self.icon.clone(),
            );
            // Native window events own geometry after creation.
            if ctx.input(|input| input.raw.viewports.contains_key(&id)) {
                builder.inner_size = None;
                builder.position = None;
                builder.maximized = None;
            }
            children.push((id, builder, ChildView::Terminal(window.id)));
        }
        if self.show_settings {
            let builder = ViewportBuilder::default()
                .with_app_id(APP_ID)
                .with_title("Teatime Settings")
                .with_inner_size([800., 620.])
                .with_min_inner_size([520., 390.])
                .with_icon(self.icon.clone());
            children.push((
                ViewportId::from_hash_of("teatime-settings"),
                builder,
                ChildView::Settings,
            ));
        }
        children
    }

    fn child_ui(&mut self, ui: &mut Ui, child: &ChildView) {
        let ctx = ui.ctx().clone();
        let closing = ui.input(|input| input.viewport().close_requested());
        match child {
            ChildView::Settings => {
                let shortcut = keyboard_shortcut(&self.config.shortcuts.close_window).is_some_and(
                    |shortcut| ctx.input_mut(|input| input.consume_shortcut(&shortcut)),
                );
                if closing || shortcut {
                    self.show_settings = false;
                    ctx.request_repaint_of(ViewportId::ROOT);
                } else {
                    self.show_settings_ui(ui);
                }
            }
            ChildView::Terminal(id) => {
                let Some(index) = self
                    .desktop
                    .windows
                    .iter()
                    .position(|window| window.id == *id)
                else {
                    return;
                };
                if closing {
                    self.close_window(index);
                    ctx.request_repaint_of(ViewportId::ROOT);
                    return;
                }
                let opacity = self.opacity();
                let base_alpha = if opacity < 1.0 { opacity * 0.35 } else { 1.0 };
                ui.painter().rect_filled(
                    ui.max_rect(),
                    0,
                    with_opacity(self.chrome.base, base_alpha),
                );
                match self.show_window(ui, index) {
                    Some(Action::CloseWindow) => self.close_window(index),
                    Some(action) => self.action(&ctx, index, action),
                    None => {}
                }
                if self.desktop != self.saved_desktop {
                    ctx.request_repaint_of(ViewportId::ROOT);
                }
            }
        }
        self.persist(&ctx, false);
    }

    fn clear_color(&self) -> [f32; 4] {
        let color = with_opacity(
            self.chrome.base,
            if self.settings_only || !self.initialized {
                1.
            } else {
                let opacity = self.opacity();
                if opacity < 1.0 { opacity * 0.35 } else { 1.0 }
            },
        );
        color.to_normalized_gamma_f32()
    }

    fn shutdown(&mut self) {
        if self.config != self.saved_config
            && (self.config.onboarding_complete || self.settings_only)
            && let Err(error) = self.config.save(&self.paths, &self.saved_config)
        {
            eprintln!("teatime: could not save preferences: {error}");
        }
        if self.initialized
            && self.config.window.restore_layout
            && self.desktop != self.saved_desktop
            && let Err(error) = self.desktop.save(&self.paths)
        {
            eprintln!("teatime: could not save desktop state: {error}");
        }
        self.terminals.clear();
    }
}

impl App {
    fn opacity(&self) -> f32 {
        if self.transparency && self.config.appearance.interface == Interface::Glass {
            self.config.appearance.opacity
        } else {
            1.
        }
    }

    fn apply_style(&mut self, ctx: &egui::Context) {
        let dark = dark(ctx, self.config.appearance.scheme);
        if self.styled_dark == Some(dark) {
            return;
        }
        self.styled_dark = Some(dark);
        self.chrome = Chrome::new(dark);
        ctx.set_theme(if dark {
            egui::Theme::Dark
        } else {
            egui::Theme::Light
        });
        ctx.set_visuals(self.chrome.visuals(dark));
    }

    fn apply_font(&mut self, ctx: &egui::Context) {
        if self.font_file == self.config.terminal.font_file {
            return;
        }
        self.font_file = self.config.terminal.font_file.clone();
        let mut fonts = egui::FontDefinitions::default();
        if let Some(path) = self.font_file.as_deref() {
            match read_font(path) {
                Ok(bytes) => {
                    let name = "user-terminal".to_owned();
                    fonts
                        .font_data
                        .insert(name.clone(), Arc::new(egui::FontData::from_owned(bytes)));
                    fonts
                        .families
                        .entry(egui::FontFamily::Monospace)
                        .or_default()
                        .insert(0, name);
                }
                Err(error) => {
                    self.notice = Some((
                        format!("Using the built-in terminal font. {error}"),
                        Instant::now(),
                    ));
                }
            }
        }
        ctx.set_fonts(fonts);
    }

    fn refresh_preferences(&mut self, ctx: &egui::Context) {
        ctx.request_repaint_after(PREFERENCES_POLL);
        if self.preferences_checked.elapsed() < PREFERENCES_POLL || self.config != self.saved_config
        {
            return;
        }
        self.preferences_checked = Instant::now();
        let stamp = config_stamp(&self.paths.config_file());
        if stamp == self.preferences_modified {
            return;
        }
        self.preferences_modified = stamp;
        match Config::load(&self.paths) {
            Ok(config) => {
                self.settings.refresh_paths(&self.saved_config, &config);
                self.config = config.clone();
                self.saved_config = config;
                self.config_error = None;
                self.rejected_config = None;
                self.repaint_terminals(ctx);
            }
            Err(error) => self.config_error = Some(error.to_string()),
        }
    }

    fn repaint_terminals(&self, ctx: &egui::Context) {
        for window in &self.desktop.windows {
            ctx.request_repaint_of(window_viewport(window.id));
        }
    }

    fn show_settings_ui(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx();
        let paste = ctx.input_mut(|input| {
            let mods = egui::Modifiers::COMMAND;
            let paste = input.consume_key(mods, egui::Key::V)
                || input.consume_key(egui::Modifiers::NONE, egui::Key::Paste);
            if input.consume_key(mods, egui::Key::C)
                || input.consume_key(egui::Modifiers::NONE, egui::Key::Copy)
            {
                input.events.push(egui::Event::Copy);
            }
            if input.consume_key(mods, egui::Key::X)
                || input.consume_key(egui::Modifiers::NONE, egui::Key::Cut)
            {
                input.events.push(egui::Event::Cut);
            }
            paste
        });
        if paste {
            ctx.send_viewport_cmd(ViewportCommand::RequestPaste);
        }
        let before = self.config.clone();
        if self.settings.show(
            ui,
            &mut self.config,
            &self.paths,
            self.config_error.as_deref(),
        ) {
            match Config::load(&self.paths) {
                Ok(config) => {
                    self.config = config.clone();
                    self.saved_config = config;
                    self.settings = Settings::new(&self.config);
                    self.config_error = None;
                    self.rejected_config = None;
                }
                Err(error) => self.config_error = Some(error.to_string()),
            }
        }
        if self.config != before {
            self.repaint_terminals(ui.ctx());
        }
    }

    fn persist(&mut self, ctx: &egui::Context, now: bool) {
        if self.config != self.saved_config
            && (self.config.onboarding_complete || self.settings_only)
            && (now || self.rejected_config.as_ref() != Some(&self.config))
        {
            let elapsed = self
                .config_changed
                .get_or_insert_with(Instant::now)
                .elapsed();
            if now || elapsed >= PERSIST_DELAY {
                match self.config.save(&self.paths, &self.saved_config) {
                    Ok(()) => {
                        self.saved_config = self.config.clone();
                        self.config_error = None;
                    }
                    Err(error) => {
                        self.config_error = Some(error.to_string());
                        self.rejected_config = Some(self.config.clone());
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
                match self.desktop.save(&self.paths) {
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

    fn connection(&self, host: Option<&str>) -> Connection {
        let target = match host {
            Some(host) => Target::Ssh(host.into()),
            None => Target::Local(socket_for(self.socket.clone(), &self.config)),
        };
        Connection {
            target,
            local_state: self.paths.state.clone(),
            auto_start: self.config.server.auto_start,
        }
    }

    fn connect(&mut self, ctx: &egui::Context, session: Session, create: bool) {
        let connection = self.connection(session.host.as_deref());
        let viewport = self
            .desktop
            .windows
            .iter()
            .find(|window| window.tabs.iter().any(|pane| pane.contains(&session)))
            .map_or(ViewportId::ROOT, |window| window_viewport(window.id));
        self.terminals.remove(&session);
        self.terminals.insert(
            session.clone(),
            Terminal::spawn(
                self.runtime.handle(),
                ctx,
                viewport,
                &session,
                connection,
                create,
            ),
        );
    }

    fn active(&self, index: usize) -> Option<Session> {
        let window = &self.desktop.windows[index];
        let tab = window.tabs.get(window.active)?;
        Some(
            self.focused
                .get(&window.id)
                .filter(|session| tab.contains(session))
                .unwrap_or_else(|| tab.first())
                .clone(),
        )
    }

    fn show_window(&mut self, ui: &mut Ui, index: usize) -> Option<Action> {
        let ctx = ui.ctx().clone();
        let opacity = self.opacity();
        let active = self.active(index);
        let status = active
            .as_ref()
            .and_then(|session| self.terminals.get(session))
            .map(Terminal::status);
        let window = &mut self.desktop.windows[index];
        update_geometry(window, &ctx);
        let shortcut = shortcuts(&ctx, &self.config);
        let toolbar = toolbar(
            ui,
            window,
            &self.config,
            self.chrome,
            opacity,
            active.as_ref(),
            status.as_ref(),
        );
        let action = shortcut.or(toolbar);
        let mut pane_action = None;
        egui::CentralPanel::default()
            .frame(Frame::new().inner_margin(Margin::same(9)))
            .show(ui, |ui| {
                if let Some(tab) = window.tabs.get_mut(window.active) {
                    let theme = selected_theme(ui.ctx(), &self.config);
                    let mut view = PaneView {
                        config: &self.config,
                        theme,
                        opacity,
                        active: active.as_ref(),
                        focused: None,
                        terminals: &mut self.terminals,
                        chrome: self.chrome,
                    };
                    let rect = ui.available_rect_before_wrap();
                    view.show(ui, tab, rect);
                    if let Some(session) = view.focused {
                        self.focused.insert(window.id, session);
                    }
                } else {
                    ui.centered_and_justified(|ui| {
                        if ui.button("Open a terminal").clicked() {
                            pane_action = Some(Action::Tab(None));
                        }
                    });
                }
            });
        if index == 0 {
            self.status_overlay(&ctx);
        }
        action.or(pane_action)
    }

    fn status_overlay(&self, ctx: &egui::Context) {
        let notice = self
            .notice
            .as_ref()
            .filter(|(_, since)| since.elapsed() < Duration::from_secs(5))
            .map(|(message, _)| message.as_str())
            .or(self.desktop_error.as_deref());
        if let Some(notice) = notice {
            egui::Area::new(egui::Id::unique("notice"))
                .anchor(Align2::RIGHT_BOTTOM, [-18., -17.])
                .order(egui::Order::Foreground)
                .show(ctx, |ui| {
                    Frame::new()
                        .fill(self.chrome.surface)
                        .stroke(Stroke::new(1.0_f32, self.chrome.edge))
                        .corner_radius(7)
                        .inner_margin(Margin::same(10))
                        .show(ui, |ui| {
                            ui.label(notice);
                        });
                });
            ctx.request_repaint_after(Duration::from_secs(5));
        }
    }

    fn close_window(&mut self, index: usize) {
        let window = self.desktop.windows.remove(index);
        self.focused.remove(&window.id);
        for tab in &window.tabs {
            let mut leaves = Vec::new();
            tab.collect(&mut leaves);
            for session in leaves {
                self.terminals.remove(session);
            }
        }
        // A popup stores a window index. Closing a window may shift it.
        self.popup = None;
        self.job = self.job.wrapping_add(1);
    }

    fn action(&mut self, ctx: &egui::Context, index: usize, action: Action) {
        match action {
            Action::Tab(host) => {
                if !self.room_for_pane() {
                    return;
                }
                self.serial += 1;
                let session = new_session(host, self.serial);
                self.desktop.windows[index].add(session.clone());
                self.connect(ctx, session, true);
            }
            Action::Window => {
                if self.desktop.windows.len() >= layout::MAX_WINDOWS || !self.room_for_pane() {
                    return;
                }
                self.serial += 1;
                let Some(id) = (1..=layout::MAX_WINDOWS as u64)
                    .find(|id| self.desktop.windows.iter().all(|window| window.id != *id))
                else {
                    return;
                };
                let mut window = Window::new(id);
                let session = new_session(None, self.serial);
                window.add(session.clone());
                self.desktop.windows.push(window);
                self.connect(ctx, session, true);
            }
            Action::Pick(host) => {
                let connection = self.connection(host.as_deref());
                self.popup = Some(Popup::Sessions {
                    window: index,
                    host,
                    entries: None,
                    error: None,
                });
                let job = self.next_job();
                self.spawn(ctx, async move {
                    let result = async {
                        connection.prepare().await?;
                        match Client::request(&connection.target, Message::List).await? {
                            Message::Sessions(entries) => Ok(entries),
                            _ => Err(io::Error::other("unexpected session listing")),
                        }
                    }
                    .await;
                    ResultEvent::Sessions(job, result)
                });
            }
            Action::Split(axis) => {
                if let Some(current) = self.active(index)
                    && self.room_for_pane()
                {
                    self.serial += 1;
                    let session = new_session(current.host.clone(), self.serial);
                    let window = &mut self.desktop.windows[index];
                    if window.tabs[window.active].split(&current, session.clone(), axis) {
                        self.focused.insert(window.id, session.clone());
                        self.connect(ctx, session, true);
                    }
                }
            }
            Action::Detach => {
                if let Some(session) = self.active(index) {
                    self.desktop.windows[index].detach(&session);
                    self.terminals.remove(&session);
                }
            }
            Action::Reconnect => {
                if let Some(session) = self.active(index) {
                    self.connect(ctx, session, false);
                }
            }
            Action::History => {
                if let Some(session) = self.active(index) {
                    let lines = self.config.terminal.scrollback_lines;
                    if lines == 0 {
                        self.notice =
                            Some(("Scrollback is disabled in Settings.".into(), Instant::now()));
                        return;
                    }
                    let connection = self.connection(session.host.as_deref());
                    self.popup = Some(Popup::History {
                        text: None,
                        headline: session.name.clone(),
                    });
                    let job = self.next_job();
                    self.spawn(ctx, async move {
                        let result =
                            async { connection.history(session.name.parse()?, lines).await }.await;
                        ResultEvent::History(job, result)
                    });
                }
            }
            Action::End => {
                if let Some(session) = self.active(index) {
                    self.popup = Some(Popup::End {
                        session,
                        window: index,
                    });
                }
            }
            Action::Settings => self.show_settings = true,
            Action::Fullscreen => {
                let fullscreen = ctx.input(|input| input.viewport().fullscreen.unwrap_or(false));
                ctx.send_viewport_cmd(ViewportCommand::Fullscreen(!fullscreen));
            }
            Action::CloseWindow => ctx.send_viewport_cmd(ViewportCommand::Close),
            Action::Select(tab) => self.desktop.windows[index].active = tab,
        }
        ctx.request_repaint();
        ctx.request_repaint_of(ViewportId::ROOT);
    }

    fn room_for_pane(&mut self) -> bool {
        if self.desktop.sessions().len() < MAX_SESSIONS {
            true
        } else {
            self.notice = Some((
                format!("The desktop already has {MAX_SESSIONS} terminal views."),
                Instant::now(),
            ));
            false
        }
    }

    fn next_job(&mut self) -> u64 {
        self.job = self.job.wrapping_add(1);
        self.job
    }

    fn spawn(
        &self,
        ctx: &egui::Context,
        future: impl std::future::Future<Output = ResultEvent> + Send + 'static,
    ) {
        let ctx = ctx.clone();
        let events = self.events.clone();
        self.runtime.spawn(async move {
            let event = future.await;
            if events.send(event).await.is_ok() {
                ctx.request_repaint_of(ViewportId::ROOT);
            }
        });
    }

    fn poll_results(&mut self) {
        while let Ok(message) = self.inbox.try_recv() {
            match message {
                ResultEvent::Sessions(job, result) if self.job == job => {
                    if let Some(Popup::Sessions { entries, error, .. }) = &mut self.popup {
                        match result {
                            Ok(list) => *entries = Some(list),
                            Err(fault) => *error = Some(fault.to_string()),
                        }
                    }
                }
                ResultEvent::History(job, result) if self.job == job => {
                    if let Some(Popup::History { text, .. }) = &mut self.popup {
                        *text = Some(match result {
                            Ok(history) if history.is_empty() => {
                                "There is no retained output above the visible screen.".into()
                            }
                            Ok(history) => history,
                            Err(error) => error.to_string(),
                        });
                    }
                }
                ResultEvent::End(job, Err(error)) if self.job == job => {
                    self.notice = Some((error.to_string(), Instant::now()));
                }
                _ => {}
            }
        }
    }

    fn show_popup(&mut self, ctx: &egui::Context) {
        let mut open = true;
        let mut chosen = None;
        let mut end = None;
        match &mut self.popup {
            Some(Popup::Sessions {
                window,
                host,
                entries,
                error,
            }) => {
                egui::Window::new("Attach to a session")
                    .open(&mut open)
                    .collapsible(false)
                    .show(ctx, |ui| {
                        egui::ScrollArea::vertical().max_height(380.).show(
                            ui,
                            |ui| match entries {
                                Some(entries) if entries.is_empty() => {
                                    ui.label("The server has no sessions.");
                                }
                                Some(entries) => {
                                    for session in entries {
                                        if ui
                                            .button(format!(
                                                "{}    ·    PID {}",
                                                session.name, session.pid
                                            ))
                                            .clicked()
                                        {
                                            chosen = Some((
                                                *window,
                                                Session {
                                                    name: session.name.to_string(),
                                                    host: host.clone(),
                                                },
                                            ));
                                        }
                                    }
                                }
                                None => {
                                    ui.label(error.as_deref().unwrap_or("Loading sessions…"));
                                }
                            },
                        );
                    });
            }
            Some(Popup::History { text, headline }) => {
                egui::Window::new("Terminal history")
                    .open(&mut open)
                    .default_size([670., 430.])
                    .show(ctx, |ui| {
                        ui.label(headline.as_str());
                        let contents = text.as_deref().unwrap_or("Reading retained output…");
                        if ui.button("Copy history").clicked() {
                            ctx.copy_text(contents.into());
                        }
                        egui::ScrollArea::both().show(ui, |ui| {
                            ui.monospace(contents);
                        });
                    });
            }
            Some(Popup::End { session, window }) => {
                egui::Window::new("End terminal session?")
                    .open(&mut open)
                    .collapsible(false)
                    .resizable(false)
                    .show(ctx, |ui| {
                        ui.label(format!("This stops the shell in {}.", session.name));
                        if ui.button("End session").clicked() {
                            end = Some((session.clone(), *window));
                        }
                    });
            }
            None => {}
        }
        if !open || chosen.is_some() || end.is_some() {
            self.popup = None;
        }
        if let Some((index, session)) = chosen {
            if self.terminals.contains_key(&session) {
                self.notice = Some((
                    "This session already has a view in Teatime.".into(),
                    Instant::now(),
                ));
            } else if self.room_for_pane()
                && let Some(window) = self.desktop.windows.get_mut(index)
            {
                window.add(session.clone());
                self.connect(ctx, session, false);
            }
        }
        if let Some((session, index)) = end {
            let connection = self.connection(session.host.as_deref());
            let job = self.next_job();
            if let Some(window) = self.desktop.windows.get_mut(index) {
                window.detach(&session);
                self.terminals.remove(&session);
            }
            self.spawn(ctx, async move {
                let result = async {
                    connection.prepare().await?;
                    match Client::request(&connection.target, Message::Kill(session.name.parse()?))
                        .await?
                    {
                        Message::Ok => Ok(()),
                        _ => Err(io::Error::other("unexpected kill response")),
                    }
                }
                .await;
                ResultEvent::End(job, result)
            });
        }
    }
}

fn update_geometry(window: &mut Window, ctx: &egui::Context) {
    ctx.input(|input| {
        let viewport = input.viewport();
        let maximized = viewport.maximized.unwrap_or(false);
        window.geometry.maximized = maximized;
        if !maximized && !viewport.fullscreen.unwrap_or(false) {
            if let Some(inner) = viewport.inner_rect {
                let size = inner.size();
                if size.x >= 100. && size.y >= 100. {
                    window.geometry.size = [size.x, size.y];
                }
            }
            if let Some(outer) = viewport.outer_rect {
                window.geometry.position = Some([outer.min.x, outer.min.y]);
            }
        }
    });
}

fn shortcuts(ctx: &egui::Context, config: &Config) -> Option<Action> {
    for (binding, action) in [
        (&config.shortcuts.settings, Action::Settings),
        (&config.shortcuts.new_tab, Action::Tab(None)),
        (&config.shortcuts.new_window, Action::Window),
        (&config.shortcuts.close_window, Action::CloseWindow),
        (&config.shortcuts.fullscreen, Action::Fullscreen),
    ] {
        if let Some(shortcut) = keyboard_shortcut(binding)
            && ctx.input_mut(|input| input.consume_shortcut(&shortcut))
        {
            return Some(action);
        }
    }
    None
}

fn toolbar(
    ui: &mut Ui,
    window: &Window,
    config: &Config,
    chrome: Chrome,
    opacity: f32,
    active: Option<&Session>,
    status: Option<&Status>,
) -> Option<Action> {
    let id = egui::Id::unique(("terminal-toolbar", window.id));
    let position = config.appearance.toolbar;
    let vertical = matches!(position, Toolbar::Left | Toolbar::Right);
    let panel = match position {
        Toolbar::Above => egui::Panel::top(id),
        Toolbar::Below => egui::Panel::bottom(id),
        Toolbar::Left => egui::Panel::left(id).exact_size(176.),
        Toolbar::Right => egui::Panel::right(id).exact_size(176.),
    };
    let mut action = None;
    panel
        .resizable(false)
        .frame(
            Frame::new()
                .fill(with_opacity(chrome.surface, opacity))
                .stroke(Stroke::new(1.0_f32, chrome.edge))
                .inner_margin(Margin::symmetric(10, 7)),
        )
        .show(ui, |ui| {
            let caption = |ui: &mut Ui| {
                let response = mark(ui, 24.);
                if response.drag_started() && !config.window.decorations {
                    ui.ctx().send_viewport_cmd(ViewportCommand::StartDrag);
                }
                ui.label(RichText::new("Teatime").strong());
            };
            let buttons = |ui: &mut Ui, action: &mut Option<Action>| {
                if ui
                    .button("+ Tab")
                    .on_hover_text("Open a local terminal tab")
                    .clicked()
                {
                    *action = Some(Action::Tab(None));
                }
                ui.menu_button("Sessions", |ui| {
                    if ui.button("Attach local session").clicked() {
                        *action = Some(Action::Pick(None));
                        ui.close();
                    }
                    for host in &config.remote_hosts {
                        ui.menu_button(&host.label, |ui| {
                            if ui.button("New remote shell").clicked() {
                                *action = Some(Action::Tab(Some(host.host.clone())));
                                ui.close();
                            }
                            if ui.button("Attach remote session").clicked() {
                                *action = Some(Action::Pick(Some(host.host.clone())));
                                ui.close();
                            }
                        });
                    }
                });
                ui.menu_button("View", |ui| {
                    for (label, command) in [
                        ("New window", Action::Window),
                        ("Split side by side", Action::Split(Axis::Horizontal)),
                        ("Split top and bottom", Action::Split(Axis::Vertical)),
                        ("History", Action::History),
                        ("Reconnect", Action::Reconnect),
                        ("Detach view", Action::Detach),
                        ("End session…", Action::End),
                        ("Fullscreen", Action::Fullscreen),
                        ("Close window", Action::CloseWindow),
                    ] {
                        if ui.button(label).clicked() {
                            *action = Some(command);
                            ui.close();
                        }
                    }
                });
                if ui.button("Settings").clicked() {
                    *action = Some(Action::Settings);
                }
            };
            if vertical {
                ui.horizontal(caption);
                ui.add_space(8.);
                ui.horizontal_wrapped(|ui| buttons(ui, &mut action));
            } else {
                ui.horizontal(|ui| {
                    caption(ui);
                    ui.separator();
                    buttons(ui, &mut action);
                });
            }
            let tabs = |ui: &mut Ui, action: &mut Option<Action>| {
                for (index, tab) in window.tabs.iter().enumerate() {
                    let session = tab.first();
                    let title = if session.name.starts_with("shell-") {
                        format!("Shell {}", index + 1)
                    } else {
                        session.name.clone()
                    };
                    let title = if session.host.is_some() {
                        format!("{title} · SSH")
                    } else {
                        title
                    };
                    if ui
                        .add(egui::Button::selectable(index == window.active, title))
                        .on_hover_text(&session.name)
                        .clicked()
                    {
                        *action = Some(Action::Select(index));
                    }
                }
            };
            if !window.tabs.is_empty() {
                if vertical {
                    ui.separator();
                    egui::ScrollArea::vertical()
                        .max_height(290.)
                        .show(ui, |ui| tabs(ui, &mut action));
                } else {
                    egui::ScrollArea::horizontal()
                        .max_height(33.)
                        .show(ui, |ui| {
                            ui.horizontal(|ui| tabs(ui, &mut action));
                        });
                }
            }
            if let Some(status) = status {
                let info = match status {
                    Status::Attached => None,
                    Status::Connecting => Some("Connecting…".to_string()),
                    Status::Exited(status) if config.terminal.notify_on_exit => {
                        Some(format!("Shell exited with status {status}"))
                    }
                    Status::Exited(_) => None,
                    Status::Failed(error) => Some(error.clone()),
                };
                if let Some(info) = info {
                    ui.label(RichText::new(info).small().color(chrome.mint))
                        .on_hover_text(active.map_or("", |session| session.name.as_str()));
                }
            }
        });
    action
}

struct PaneView<'a> {
    config: &'a Config,
    theme: &'a crate::config::Theme,
    opacity: f32,
    active: Option<&'a Session>,
    focused: Option<Session>,
    terminals: &'a mut BTreeMap<Session, Terminal>,
    chrome: Chrome,
}

impl PaneView<'_> {
    fn show(&mut self, ui: &mut Ui, pane: &mut Pane, region: Rect) {
        match pane {
            Pane::Terminal(session) => {
                if let Some(terminal) = self.terminals.get_mut(session) {
                    let style = Presentation {
                        config: self.config,
                        theme: self.theme,
                        opacity: self.opacity,
                        active: self.active == Some(session),
                    };
                    let mut child = ui.new_child(
                        egui::UiBuilder::new()
                            .id_salt(session.name.as_str())
                            .max_rect(region)
                            .layout(Layout::top_down(Align::Min)),
                    );
                    child.set_clip_rect(region);
                    let response = terminal.show(&mut child, region, &style);
                    if response.clicked() || response.drag_started() || response.has_focus() {
                        self.focused = Some(session.clone());
                    }
                    if self.active == Some(session) {
                        ui.painter().rect_stroke(
                            region,
                            5,
                            Stroke::new(1.0_f32, self.chrome.edge),
                            egui::StrokeKind::Inside,
                        );
                    }
                }
            }
            Pane::Split {
                axis,
                share,
                first,
                second,
            } => {
                const GAP: f32 = 7.;
                let (mut front, mut back) = (region, region);
                let gap = match axis {
                    Axis::Horizontal => {
                        let boundary = region.left() + region.width() * *share;
                        front.max.x = boundary - GAP / 2.;
                        back.min.x = boundary + GAP / 2.;
                        Rect::from_min_max(
                            pos2(front.right(), region.top()),
                            pos2(back.left(), region.bottom()),
                        )
                    }
                    Axis::Vertical => {
                        let boundary = region.top() + region.height() * *share;
                        front.max.y = boundary - GAP / 2.;
                        back.min.y = boundary + GAP / 2.;
                        Rect::from_min_max(
                            pos2(region.left(), front.bottom()),
                            pos2(region.right(), back.top()),
                        )
                    }
                };
                let response = ui
                    .interact(
                        gap,
                        ui.scope_id().with((
                            "split",
                            first.first().name.as_str(),
                            second.first().name.as_str(),
                        )),
                        Sense::drag(),
                    )
                    .on_hover_cursor(match axis {
                        Axis::Horizontal => egui::CursorIcon::ResizeHorizontal,
                        Axis::Vertical => egui::CursorIcon::ResizeVertical,
                    });
                if response.dragged() {
                    let delta = ui.input(|input| input.pointer.delta());
                    let proportion = match axis {
                        Axis::Horizontal => delta.x / region.width().max(1.),
                        Axis::Vertical => delta.y / region.height().max(1.),
                    };
                    *share = (*share + proportion).clamp(0.15, 0.85);
                }
                if front.is_positive() {
                    self.show(ui, first, front);
                }
                if back.is_positive() {
                    self.show(ui, second, back);
                }
            }
        }
    }
}
