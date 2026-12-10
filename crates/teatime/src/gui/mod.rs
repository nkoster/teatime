mod integration;
mod layout;
mod settings;
mod terminal;

use std::{
    collections::{BTreeMap, BTreeSet},
    fs::OpenOptions,
    io::{self, Read},
    os::unix::fs::{MetadataExt as _, OpenOptionsExt as _},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

use eframe::egui::{
    self, Align, Align2, Color32, Event, Frame, Key, Layout, Margin, Rect, RichText, Sense, Stroke,
    Ui, ViewportBuilder, ViewportCommand, ViewportId, pos2,
};
use teatime_protocol::{MAX_SESSIONS, Message, Name, SessionInfo};
use tokio::{runtime::Runtime, sync::mpsc};

use teatime_config::lua::Layer;

use crate::{
    action::{Action, SplitDirection},
    client::{Client, Target},
    config::{Config, Icon, Interface, Toolbar},
    control::{ClientMeta, ControlCommand, ControlServer, clients_dir},
    keybind::{DispatchResult, KeyCode, KeyDispatcher, KeyStroke, ModMask, encode_key_spec},
    socket_for,
    storage::Paths,
};
use layout::{Axis, Desktop, Geometry, Pane, Session, Window, new_session};
use settings::{Settings, dark, mark, selected_theme};
use terminal::{
    Connection, Presentation, SearchMatch, ServerSearchResults, Status, Terminal, egui_key_stroke,
    with_opacity,
};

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

pub fn run(
    socket: Option<PathBuf>,
    settings_only: bool,
    client_label: Option<String>,
) -> io::Result<()> {
    let paths = Paths::discover()?;
    let preferences_modified = preference_stamps(&paths);
    let (preferences, json_error) = match Config::load_json(&paths) {
        Ok(config) => (config, None),
        Err(error) => (Config::default(), Some(error.to_string())),
    };
    let (config, layer, config_error) =
        match Layer::load(&paths).and_then(|layer| Ok((layer.apply(&preferences)?, layer))) {
            Ok((config, layer)) => (config, layer, json_error),
            Err(error) => (
                preferences.clone(),
                Layer::default(),
                Some(error.to_string()),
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
    let icon = integration::icon(config.appearance.icon)?;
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
    let (control_tx, control_rx) = mpsc::channel(16);
    let settings = Settings::new(&preferences);
    let dispatcher = build_dispatcher(&config);
    let label = client_label.or_else(|| std::env::var("TEATIME_CLIENT_LABEL").ok());
    let client_id: Name = format!("gui-{}", std::process::id()).parse()?;
    let control_socket = clients_dir().join(format!("{client_id}.sock"));
    let control_meta = Arc::new(ClientMeta {
        id: client_id.to_string(),
        label: label.clone(),
        windows: AtomicUsize::new(desktop.windows.len()),
        socket: control_socket,
    });
    let mut app = App {
        socket,
        paths,
        saved_config: preferences.clone(),
        preferences,
        layer,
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
        font_choice: (None, None),
        fonts: None,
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
        selected_icon: None,
        onboarding: settings::Onboarding::default(),
        popup: None,
        job: 0,
        notice: None,
        dispatcher,
        pane_overlay: None,
        find: None,
        control_rx,
        control_meta: control_meta.clone(),
        control_server: None,
    };
    eframe::run_native(
        title,
        options,
        Box::new(move |creation| {
            creation.egui_ctx.set_embed_viewports(false);
            app.apply_style(&creation.egui_ctx);
            if !settings_only {
                let wake_ctx = creation.egui_ctx.clone();
                let wake = Arc::new(move || wake_ctx.request_repaint_of(ViewportId::ROOT));
                match ControlServer::start(
                    app.runtime.handle(),
                    &client_id,
                    label,
                    control_meta,
                    control_tx,
                    wake,
                ) {
                    Ok(server) => app.control_server = Some(server),
                    Err(error) => eprintln!("teatime: client control IPC unavailable: {error}"),
                }
            }
            Ok(Box::new(DesktopApp(Arc::new(Mutex::new(app)))))
        }),
    )
    .map_err(|error| io::Error::other(error.to_string()))
}

fn build_dispatcher(config: &Config) -> KeyDispatcher {
    let active = config.active_bindings(None).unwrap_or_default();
    KeyDispatcher::new(
        active,
        Duration::from_millis(config.keybindings.prefix_timeout_ms),
    )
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

fn read_font(path: &Path, index: u32) -> io::Result<egui::FontData> {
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
    let font = ttf_parser::Face::parse(&bytes, index)
        .map_err(|error| io::Error::other(error.to_string()))?;
    if !font.is_monospaced() {
        return Err(io::Error::other("choose a monospaced font"));
    }
    Ok(egui::FontData::from_blob(Arc::new(bytes), index))
}

#[derive(PartialEq, Eq)]
struct ConfigStamp {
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

fn preference_stamps(paths: &Paths) -> [Option<ConfigStamp>; 2] {
    [
        config_stamp(&paths.config_file()),
        config_stamp(&paths.lua_file()),
    ]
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
    RenameTab {
        window: usize,
        draft: String,
        focus: bool,
    },
}

struct FindState {
    window_id: u64,
    query: String,
    case_sensitive: bool,
    regex: bool,
    current: usize,
    focus: bool,
    last_dispatched: Option<(Session, String, bool, bool)>,
    job: u64,
    results: Option<ServerSearchResults>,
    error: Option<String>,
    pending_scroll: bool,
}

enum ResultEvent {
    Sessions(u64, io::Result<Vec<SessionInfo>>),
    History(u64, io::Result<String>),
    Search(u64, io::Result<ServerSearchResults>),
    End(u64, io::Result<()>),
}

enum SidebarIntent {
    Focus(usize, Session),
    Action(Action),
}

struct App {
    paths: Paths,
    socket: Option<PathBuf>,
    config: Config,
    preferences: Config,
    layer: Layer,
    saved_config: Config,
    config_error: Option<String>,
    config_changed: Option<Instant>,
    rejected_config: Option<Config>,
    preferences_modified: [Option<ConfigStamp>; 2],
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
    font_choice: (Option<PathBuf>, Option<String>),
    fonts: Option<fontdb::Database>,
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
    selected_icon: Option<Icon>,
    onboarding: settings::Onboarding,
    popup: Option<Popup>,
    job: u64,
    notice: Option<(String, Instant)>,
    dispatcher: KeyDispatcher,
    pane_overlay: Option<u64>,
    find: Option<FindState>,
    control_rx: mpsc::Receiver<ControlCommand>,
    control_meta: Arc<ClientMeta>,
    control_server: Option<ControlServer>,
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
        self.apply_icon(&ctx);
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
        if !self.preferences.onboarding_complete && !self.initialized {
            let before = self.preferences.clone();
            let finish =
                self.onboarding
                    .show(ui, &mut self.preferences, self.config_error.as_deref());
            if finish {
                self.preferences.onboarding_complete = true;
            }
            if self.preferences != before {
                self.preview_preferences(&ctx);
                ctx.request_repaint();
            }
            if !finish {
                return;
            }
            self.persist(&ctx, true);
        }
        if !self.initialized {
            self.initialized = true;
            if self.fresh && self.desktop.sessions().is_empty() {
                self.dispatch(&ctx, ui, 0, Action::TabNew { host: None });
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
        self.poll_control_commands(&ctx, ui);
        self.control_meta
            .windows
            .store(self.desktop.windows.len(), Ordering::Relaxed);
        let action = self.show_window(ui, 0);
        if let Some(action) = action {
            self.dispatch(&ctx, ui, 0, action);
        }
        self.show_popup(&ctx);
        self.persist(&ctx, false);
    }

    fn poll_control_commands(&mut self, ctx: &egui::Context, ui: &Ui) {
        while let Ok(cmd) = self.control_rx.try_recv() {
            self.dispatch(ctx, ui, 0, cmd.action);
            let _ = cmd.reply.send(Ok(()));
        }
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
                .with_inner_size([860., 640.])
                .with_min_inner_size([560., 400.])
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
                let close_key = ctx.input_mut(|input| {
                    input.consume_key(egui::Modifiers::COMMAND | egui::Modifiers::SHIFT, Key::W)
                        || input.consume_key(egui::Modifiers::NONE, Key::Escape)
                });
                if closing || close_key {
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
                    Some(Action::WindowClose) => self.close_window(index),
                    Some(action) => self.dispatch(&ctx, ui, index, action),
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
        if self.preferences != self.saved_config
            && (self.preferences.onboarding_complete || self.settings_only)
            && let Err(error) = self.preferences.save(&self.paths, &self.saved_config)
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
        self.control_server = None;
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
        let choice = (
            self.config.terminal.font_file.clone(),
            self.config.terminal.font_family.clone(),
        );
        if self.font_choice == choice {
            return;
        }
        self.font_choice = choice;
        let mut fonts = egui::FontDefinitions::default();
        let data = if let Some(path) = self.font_choice.0.as_deref() {
            Some(read_font(path, 0))
        } else {
            self.font_choice.1.as_deref().map(|family| {
                let database = self.fonts.get_or_insert_with(|| {
                    let mut database = fontdb::Database::new();
                    database.load_system_fonts();
                    database
                });
                let id = database.query(&fontdb::Query {
                    families: &[fontdb::Family::Name(family)],
                    ..Default::default()
                });
                match id.and_then(|id| database.face_source(id)) {
                    Some((fontdb::Source::File(path), index)) => read_font(&path, index),
                    _ => Err(io::Error::other(format!(
                        "No supported font found for {family}."
                    ))),
                }
            })
        };
        if let Some(data) = data {
            match data {
                Ok(font) => {
                    let name = "user-terminal".to_owned();
                    fonts.font_data.insert(name.clone(), Arc::new(font));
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

    fn apply_icon(&mut self, ctx: &egui::Context) {
        let variant = self.config.appearance.icon;
        if self.selected_icon != Some(variant)
            && let Ok(icon) = integration::icon(variant)
        {
            self.selected_icon = Some(variant);
            self.icon = icon;
            for window in self.desktop.windows.iter().skip(1) {
                ctx.send_viewport_cmd_to(
                    window_viewport(window.id),
                    ViewportCommand::Icon(Some(self.icon.clone())),
                );
            }
            ctx.send_viewport_cmd(ViewportCommand::Icon(Some(self.icon.clone())));
        }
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
        }
        self.config = config;
        self.repaint_terminals(ctx);
    }

    fn refresh_preferences(&mut self, ctx: &egui::Context) {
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

    fn reload_config_now(&mut self, ctx: &egui::Context) {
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

    fn show_settings_ui(&mut self, ui: &mut Ui) {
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
        if self.settings.show(
            ui,
            &mut self.preferences,
            &self.config,
            !self.layer.is_empty(),
            &self.paths,
            self.config_error.as_deref(),
        ) {
            self.reload_config_now(ui.ctx());
            self.settings = Settings::new(&self.preferences);
        }
        if self.preferences != before {
            self.preview_preferences(ui.ctx());
        }
    }

    fn persist(&mut self, ctx: &egui::Context, now: bool) {
        if self.preferences != self.saved_config
            && (self.preferences.onboarding_complete || self.settings_only)
            && (now || self.rejected_config.as_ref() != Some(&self.preferences))
        {
            let elapsed = self
                .config_changed
                .get_or_insert_with(Instant::now)
                .elapsed();
            if now || elapsed >= PERSIST_DELAY {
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
            Some(host) => Target::remote(host),
            None => Target::Local(socket_for(self.socket.clone(), &self.config)),
        };
        Connection {
            target,
            local_state: self.paths.state.clone(),
            auto_start: self.config.server.auto_start,
            scrollback_lines: self.config.terminal.scrollback_lines,
        }
    }

    fn connect(&mut self, ctx: &egui::Context, session: Session, create: bool) {
        let connection = self.connection(session.host.as_deref());
        let viewport = self
            .desktop
            .windows
            .iter()
            .find(|window| window.tabs.iter().any(|tab| tab.root.contains(&session)))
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
        if let Some(zoomed) = &tab.zoomed
            && tab.root.contains(zoomed)
        {
            return Some(zoomed.clone());
        }
        Some(
            self.focused
                .get(&window.id)
                .filter(|session| tab.root.contains(session))
                .unwrap_or_else(|| tab.root.first())
                .clone(),
        )
    }

    fn consume_keyboard(&mut self, ctx: &egui::Context, window_id: u64) -> Option<Action> {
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
                return None;
            }
            if let Some(idx) = chosen {
                self.pane_overlay = None;
                return Some(Action::PaneGoTo { index: Some(idx) });
            }
            return None;
        }

        // Do not hijack typing inside modals or the find bar.
        if self.popup.is_some()
            || self
                .find
                .as_ref()
                .is_some_and(|find| find.window_id == window_id)
        {
            return None;
        }

        let prefix_active = self.dispatcher.is_prefix_active(now);
        if prefix_active {
            ctx.request_repaint_after(Duration::from_millis(80));
        }

        let mut matched: Option<Action> = None;
        let mut swallow_text = false;
        ctx.input_mut(|input| {
            let mut remaining = Vec::with_capacity(input.events.len());
            for event in std::mem::take(&mut input.events) {
                if matched.is_some() {
                    if swallow_text && matches!(event, Event::Text(_)) {
                        continue;
                    }
                    remaining.push(event);
                    continue;
                }
                match &event {
                    Event::Text(text)
                        if self.dispatcher.is_prefix_active(now) && text.chars().count() == 1 =>
                    {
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
                            match self.dispatcher.handle(stroke, now) {
                                DispatchResult::Action(action) => {
                                    matched = Some(action);
                                    continue;
                                }
                                DispatchResult::Cancelled => continue,
                                DispatchResult::PendingPrefix(_) => continue,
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
                        let is_prefix = self.dispatcher.is_prefix_active(now);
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
                            match self.dispatcher.handle(stroke, now) {
                                DispatchResult::Action(action) => {
                                    matched = Some(action);
                                    swallow_text = true;
                                    continue;
                                }
                                DispatchResult::PendingPrefix(_) => {
                                    swallow_text = true;
                                    ctx.request_repaint_after(Duration::from_millis(80));
                                    continue;
                                }
                                DispatchResult::Cancelled => {
                                    swallow_text = true;
                                    continue;
                                }
                                DispatchResult::Passthrough => {}
                            }
                        }
                        remaining.push(event);
                    }
                    Event::Text(_) if swallow_text => {}
                    _ => remaining.push(event),
                }
            }
            input.events = remaining;
        });
        matched
    }

    fn show_window(&mut self, ui: &mut Ui, index: usize) -> Option<Action> {
        let ctx = ui.ctx().clone();
        let opacity = self.opacity();
        let window_id = self.desktop.windows[index].id;
        let active = self.active(index);
        let status = active
            .as_ref()
            .and_then(|session| self.terminals.get(session))
            .map(Terminal::status);
        let pending_prefix = self.dispatcher.pending_prefix(Instant::now());
        let key_action = self.consume_keyboard(&ctx, window_id);

        let window = &mut self.desktop.windows[index];
        update_geometry(window, &ctx);
        let toolbar_action = toolbar(
            ui,
            window,
            &self.config,
            &self.terminals,
            self.chrome,
            opacity,
            active.as_ref(),
            status.as_ref(),
            pending_prefix,
        );

        let mut sidebar_action = None;
        if window.sidebar_visible {
            let intent = sidebar(
                ui,
                window,
                &self.config,
                &self.terminals,
                self.chrome,
                opacity,
                active.as_ref(),
            );
            match intent {
                Some(SidebarIntent::Focus(tab_idx, session)) => {
                    window.active = tab_idx;
                    self.focused.insert(window_id, session);
                }
                Some(SidebarIntent::Action(act)) => sidebar_action = Some(act),
                None => {}
            }
        }

        let mut action = key_action.or(toolbar_action).or(sidebar_action);
        let mut pane_action = None;
        let overlay_active = self.pane_overlay == Some(window_id);
        let mut close_find = false;

        // Dispatch asynchronous server-side scrollback + live-screen search when query/flags change.
        let mut launch_search = None;
        if let Some(find) = &mut self.find
            && find.window_id == window_id
        {
            if find.query.is_empty() {
                find.results = None;
                find.error = None;
                find.last_dispatched = None;
            } else if let Some(session) = active.as_ref() {
                let key = (
                    session.clone(),
                    find.query.clone(),
                    find.case_sensitive,
                    find.regex,
                );
                if find.last_dispatched.as_ref() != Some(&key) {
                    find.last_dispatched = Some(key);
                    find.error = None;
                    find.current = 0;
                    find.pending_scroll = true;
                    launch_search = Some((
                        session.clone(),
                        find.query.clone(),
                        find.case_sensitive,
                        find.regex,
                    ));
                }
            }
        }
        if let Some((session, query, case_sensitive, regex)) = launch_search {
            let job = self.next_job();
            if let Some(find) = &mut self.find {
                find.job = job;
            }
            let connection = self.connection(session.host.as_deref());
            self.spawn(&ctx, async move {
                let result = async {
                    connection
                        .search(session.name.parse()?, query, case_sensitive, regex, 1000)
                        .await
                }
                .await;
                ResultEvent::Search(job, result)
            });
        }

        // Resolve search matches from server results (scrollback + live) or fallback to local live screen.
        let (search_matches, search_total_scrollback, search_truncated): (
            Vec<SearchMatch>,
            Option<u32>,
            bool,
        ) = if let Some(find) = &self.find
            && find.window_id == window_id
            && !find.query.is_empty()
        {
            if let Some(results) = &find.results {
                let matches = results
                    .hits
                    .iter()
                    .map(|h| SearchMatch {
                        line: h.line,
                        col: h.col,
                        len: h.len,
                    })
                    .collect();
                (matches, Some(results.total_scrollback), results.truncated)
            } else if find.error.is_none() && !find.regex && !find.case_sensitive {
                let local = active
                    .as_ref()
                    .and_then(|s| self.terminals.get(s))
                    .map(|t| t.search_matches(&find.query))
                    .unwrap_or_default();
                (local, None, false)
            } else {
                (Vec::new(), None, false)
            }
        } else {
            (Vec::new(), None, false)
        };
        let mut jump_to_match = false;
        if let Some(find) = &mut self.find
            && find.window_id == window_id
            && !search_matches.is_empty()
        {
            find.current %= search_matches.len();
            if find.pending_scroll {
                find.pending_scroll = false;
                jump_to_match = true;
            }
        }
        let mut active_search_idx = self
            .find
            .as_ref()
            .filter(|f| f.window_id == window_id)
            .map_or(0, |f| f.current);

        let accept_input = !overlay_active
            && self.popup.is_none()
            && !self.find.as_ref().is_some_and(|f| f.window_id == window_id);

        egui::CentralPanel::default()
            .frame(Frame::new().inner_margin(Margin::same(9)))
            .show(ui, |ui| {
                if let Some(find) = &mut self.find
                    && find.window_id == window_id
                {
                    Frame::new()
                        .fill(self.chrome.surface)
                        .stroke(Stroke::new(1.0_f32, self.chrome.edge))
                        .corner_radius(6)
                        .inner_margin(Margin::symmetric(10, 6))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.label(RichText::new("Find:").strong());
                                let edit = ui.add(
                                    egui::TextEdit::singleline(&mut find.query)
                                        .hint_text("Search scrollback & screen…")
                                        .desired_width(240.),
                                );
                                if find.focus {
                                    edit.request_focus();
                                    find.focus = false;
                                }
                                if ui
                                    .add(egui::Button::selectable(find.case_sensitive, "Aa"))
                                    .on_hover_text("Case sensitive")
                                    .clicked()
                                {
                                    find.case_sensitive = !find.case_sensitive;
                                }
                                if ui
                                    .add(egui::Button::selectable(find.regex, ".*"))
                                    .on_hover_text("Regular expression")
                                    .clicked()
                                {
                                    find.regex = !find.regex;
                                }
                                let count = search_matches.len();
                                if let Some(err) = &find.error {
                                    ui.colored_label(ui.visuals().error_fg_color, err);
                                } else if count > 0 {
                                    let suffix = if search_truncated { "+" } else { "" };
                                    ui.monospace(format!("{}/{count}{suffix}", find.current + 1));
                                } else if !find.query.is_empty() {
                                    ui.label("0 matches");
                                }
                                if ui.small_button("Prev").clicked() && count > 0 {
                                    find.current = (find.current + count - 1) % count;
                                    active_search_idx = find.current;
                                    jump_to_match = true;
                                }
                                if ui.small_button("Next").clicked() && count > 0 {
                                    find.current = (find.current + 1) % count;
                                    active_search_idx = find.current;
                                    jump_to_match = true;
                                }
                                if edit.lost_focus()
                                    && ui.input(|i| i.key_pressed(Key::Enter))
                                    && count > 0
                                {
                                    if ui.input(|i| i.modifiers.shift) {
                                        find.current = (find.current + count - 1) % count;
                                    } else {
                                        find.current = (find.current + 1) % count;
                                    }
                                    active_search_idx = find.current;
                                    jump_to_match = true;
                                    edit.request_focus();
                                }
                                if ui.small_button("Close").clicked()
                                    || ui.input(|i| i.key_pressed(Key::Escape))
                                {
                                    close_find = true;
                                }
                            });
                        });
                    ui.add_space(6.);
                }

                if jump_to_match
                    && let Some(total_sb) = search_total_scrollback
                    && let Some(hit) = search_matches.get(active_search_idx)
                    && let Some(session) = active.as_ref()
                    && let Some(terminal) = self.terminals.get_mut(session)
                {
                    terminal.scroll_to_line(hit.line, total_sb);
                }

                let window = &mut self.desktop.windows[index];
                if let Some(tab) = window.tabs.get_mut(window.active) {
                    let theme = selected_theme(ui.ctx(), &self.config);
                    let mut leaves = Vec::new();
                    tab.root.collect(&mut leaves);
                    let pane_numbers: BTreeMap<Session, usize> = if overlay_active {
                        leaves
                            .iter()
                            .enumerate()
                            .map(|(i, s)| ((*s).clone(), i + 1))
                            .collect()
                    } else {
                        BTreeMap::new()
                    };
                    let zoomed = tab.zoomed.clone();
                    let rect = ui.available_rect_before_wrap();
                    let mut view = PaneView {
                        config: &self.config,
                        theme,
                        opacity,
                        active: active.as_ref(),
                        focused: None,
                        context_action: None,
                        terminals: &mut self.terminals,
                        chrome: self.chrome,
                        accept_input,
                        pane_numbers: &pane_numbers,
                        search: (!search_matches.is_empty())
                            .then_some((search_matches.as_slice(), active_search_idx)),
                        search_total_scrollback,
                        zoomed: zoomed.is_some(),
                    };
                    if let Some(zoomed_session) = zoomed {
                        let mut zoomed_pane = Pane::Terminal(zoomed_session);
                        view.show(ui, &mut zoomed_pane, rect);
                    } else {
                        view.show(ui, &mut tab.root, rect);
                    }
                    if let Some(session) = view.focused {
                        self.focused.insert(window_id, session);
                        if overlay_active {
                            self.pane_overlay = None;
                        }
                    }
                    if let Some(ctx_action) = view.context_action {
                        pane_action = Some(ctx_action);
                    }
                } else {
                    ui.centered_and_justified(|ui| {
                        if ui.button("Open a terminal").clicked() {
                            pane_action = Some(Action::TabNew { host: None });
                        }
                    });
                }
            });

        if close_find {
            self.find = None;
        }
        if index == 0 {
            self.status_overlay(&ctx);
        }
        action = action.or(pane_action);
        action
    }

    fn status_overlay(&self, ctx: &egui::Context) {
        let notice = self
            .notice
            .as_ref()
            .filter(|(_, since)| since.elapsed() < Duration::from_secs(5))
            .map(|(message, _)| message.as_str())
            .or(self.config_error.as_deref())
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
        if self.pane_overlay == Some(window.id) {
            self.pane_overlay = None;
        }
        if self.find.as_ref().is_some_and(|f| f.window_id == window.id) {
            self.find = None;
        }
        for tab in &window.tabs {
            let mut leaves = Vec::new();
            tab.root.collect(&mut leaves);
            for session in leaves {
                self.terminals.remove(session);
            }
        }
        self.popup = None;
        self.job = self.job.wrapping_add(1);
    }

    fn dispatch(&mut self, ctx: &egui::Context, ui: &Ui, index: usize, action: Action) {
        let window_id = self.desktop.windows[index].id;
        match action {
            Action::TabNew { host } => {
                if !self.room_for_pane() {
                    return;
                }
                self.serial += 1;
                let session = new_session(host, self.serial);
                self.desktop.windows[index].add(session.clone());
                self.focused.insert(window_id, session.clone());
                self.connect(ctx, session, true);
            }
            Action::TabGoto { index: one_based } => {
                if let Some(zero_based) = one_based.checked_sub(1) {
                    self.desktop.windows[index].select_tab(zero_based);
                    self.pane_overlay = None;
                }
            }
            Action::TabNext => {
                self.desktop.windows[index].next_tab();
                self.pane_overlay = None;
            }
            Action::TabPrevious => {
                self.desktop.windows[index].previous_tab();
                self.pane_overlay = None;
            }
            Action::TabClose => {
                let removed = self.desktop.windows[index].close_active_tab();
                for session in removed {
                    self.terminals.remove(&session);
                }
                self.pane_overlay = None;
            }
            Action::TabRename { title } => {
                if let Some(title) = title {
                    self.desktop.windows[index].rename_active_tab(Some(title));
                } else if let Some(tab) = self.desktop.windows[index]
                    .tabs
                    .get(self.desktop.windows[index].active)
                {
                    let draft = tab.title.clone().unwrap_or_default();
                    self.popup = Some(Popup::RenameTab {
                        window: index,
                        draft,
                        focus: true,
                    });
                }
            }
            Action::WindowNew => {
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
            Action::SessionsPick { host } => {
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
            Action::PaneSplit { direction, host } => {
                if let Some(current) = self.active(index)
                    && self.room_for_pane()
                {
                    let axis = match direction {
                        SplitDirection::Right => Axis::Horizontal,
                        SplitDirection::Down => Axis::Vertical,
                    };
                    self.serial += 1;
                    let target_host = host.or_else(|| current.host.clone());
                    let session = new_session(target_host, self.serial);
                    let window = &mut self.desktop.windows[index];
                    if let Some(tab) = window.tabs.get_mut(window.active) {
                        tab.zoomed = None;
                        if tab.root.split(&current, session.clone(), axis) {
                            self.focused.insert(window.id, session.clone());
                            self.connect(ctx, session, true);
                        }
                    }
                }
            }
            Action::PaneFocus { direction } => {
                if let Some(current) = self.active(index)
                    && let Some(tab) = self.desktop.windows[index]
                        .tabs
                        .get(self.desktop.windows[index].active)
                    && tab.zoomed.is_none()
                    && let Some(next) = tab.root.neighbor(&current, direction)
                {
                    self.focused.insert(window_id, next);
                }
            }
            Action::PaneFocusNext => {
                if let Some(current) = self.active(index)
                    && let Some(tab) = self.desktop.windows[index]
                        .tabs
                        .get(self.desktop.windows[index].active)
                    && tab.zoomed.is_none()
                    && let Some(next) = tab.root.focus_next(&current)
                {
                    self.focused.insert(window_id, next);
                }
            }
            Action::PaneBalance => {
                if let Some(tab) = self.desktop.windows[index].active_tab_mut() {
                    tab.root.balance();
                }
            }
            Action::PaneMove { direction } => {
                if let Some(current) = self.active(index)
                    && let Some(tab) = self.desktop.windows[index].active_tab_mut()
                    && tab.zoomed.is_none()
                {
                    tab.root.move_direction(&current, direction);
                }
            }
            Action::PaneMoveToNewTab => {
                if let Some(current) = self.active(index) {
                    if self.desktop.windows[index].move_pane_to_new_tab(&current) {
                        self.focused.insert(window_id, current);
                    } else {
                        self.notice =
                            Some(("Cannot move the only pane in a tab.".into(), Instant::now()));
                    }
                }
            }
            Action::PaneZoom => {
                if let Some(current) = self.active(index)
                    && let Some(tab) = self.desktop.windows[index].active_tab_mut()
                {
                    tab.toggle_zoom(&current);
                }
            }
            Action::PaneGoTo { index: Some(num) } => {
                if let Some(tab) = self.desktop.windows[index].active_tab_mut()
                    && let Some(target) = tab.root.go_to(num)
                {
                    tab.zoomed = None;
                    self.focused.insert(window_id, target);
                }
            }
            Action::PaneGoTo { index: None } => {
                let count = self.desktop.windows[index]
                    .tabs
                    .get(self.desktop.windows[index].active)
                    .map_or(0, |t| t.root.count());
                if count > 1 {
                    if let Some(tab) = self.desktop.windows[index].active_tab_mut() {
                        tab.zoomed = None;
                    }
                    self.pane_overlay = if self.pane_overlay == Some(window_id) {
                        None
                    } else {
                        Some(window_id)
                    };
                }
            }
            Action::PaneClose { kill: false } => {
                if let Some(session) = self.active(index) {
                    self.desktop.windows[index].detach(&session);
                    self.terminals.remove(&session);
                }
            }
            Action::PaneClose { kill: true } => {
                if let Some(session) = self.active(index) {
                    self.popup = Some(Popup::End {
                        session,
                        window: index,
                    });
                }
            }
            Action::PaneSendKey { key } => {
                if let Some(session) = self.active(index)
                    && let Some(terminal) = self.terminals.get_mut(&session)
                {
                    match encode_key_spec(&key) {
                        Ok(bytes) => terminal.send_raw(bytes),
                        Err(error) => {
                            self.notice = Some((error.to_string(), Instant::now()));
                        }
                    }
                }
            }
            Action::PaneReconnect => {
                if let Some(session) = self.active(index) {
                    self.connect(ctx, session, false);
                }
            }
            Action::PaneHistory => {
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
            Action::FindOpen => {
                let prev = self.find.as_ref().filter(|f| f.window_id == window_id);
                self.find = Some(FindState {
                    window_id,
                    query: prev.map(|f| f.query.clone()).unwrap_or_default(),
                    case_sensitive: prev.is_some_and(|f| f.case_sensitive),
                    regex: prev.is_some_and(|f| f.regex),
                    current: 0,
                    focus: true,
                    last_dispatched: None,
                    job: 0,
                    results: None,
                    error: None,
                    pending_scroll: false,
                });
            }
            Action::ConfigReload => self.reload_config_now(ctx),
            Action::SidebarToggle => {
                let win = &mut self.desktop.windows[index];
                win.sidebar_visible = !win.sidebar_visible;
            }
            Action::SettingsOpen => self.show_settings = true,
            Action::WindowFullscreen => {
                let fullscreen = ctx.input(|input| input.viewport().fullscreen.unwrap_or(false));
                ctx.send_viewport_cmd(ViewportCommand::Fullscreen(!fullscreen));
            }
            Action::WindowClose => ctx.send_viewport_cmd(ViewportCommand::Close),
            Action::ClipboardCopy => {
                if let Some(session) = self.active(index)
                    && let Some(terminal) = self.terminals.get(&session)
                {
                    terminal.trigger_copy(ui);
                }
            }
            Action::ClipboardPaste => {
                if let Some(session) = self.active(index)
                    && let Some(terminal) = self.terminals.get_mut(&session)
                {
                    terminal.trigger_paste(ui);
                }
            }
        }
        self.dispatcher.clear_pending();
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
                ResultEvent::Search(job, result) => {
                    if let Some(find) = &mut self.find
                        && find.job == job
                    {
                        match result {
                            Ok(res) => {
                                find.results = Some(res);
                                find.error = None;
                                find.current = 0;
                                find.pending_scroll = true;
                            }
                            Err(error) => {
                                find.results = None;
                                find.error = Some(error.to_string());
                            }
                        }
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
        let mut cancel_popup = false;
        let mut chosen = None;
        let mut end = None;
        let mut rename = None;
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
            Some(Popup::RenameTab {
                window,
                draft,
                focus,
            }) => {
                egui::Window::new("Rename tab")
                    .open(&mut open)
                    .collapsible(false)
                    .resizable(false)
                    .show(ctx, |ui| {
                        let edit = ui.add(
                            egui::TextEdit::singleline(draft)
                                .hint_text("Leave empty to use default name")
                                .desired_width(240.),
                        );
                        if *focus {
                            edit.request_focus();
                            *focus = false;
                        }
                        let submitted = ui.input(|i| i.key_pressed(Key::Enter));
                        let cancelled = ui.input(|i| i.key_pressed(Key::Escape));
                        ui.horizontal(|ui| {
                            if ui.button("Save").clicked() || submitted {
                                rename = Some((*window, draft.clone()));
                            }
                            if ui.button("Cancel").clicked() || cancelled {
                                cancel_popup = true;
                            }
                        });
                    });
            }
            None => {}
        }
        if !open || cancel_popup || chosen.is_some() || end.is_some() || rename.is_some() {
            self.popup = None;
        }
        if let Some((window_idx, title)) = rename
            && let Some(window) = self.desktop.windows.get_mut(window_idx)
        {
            window.rename_active_tab(Some(title));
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

#[allow(clippy::too_many_arguments)]
fn toolbar(
    ui: &mut Ui,
    window: &Window,
    config: &Config,
    terminals: &BTreeMap<Session, Terminal>,
    chrome: Chrome,
    opacity: f32,
    active: Option<&Session>,
    status: Option<&Status>,
    pending_prefix: Option<KeyStroke>,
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
                    .add(egui::Button::selectable(window.sidebar_visible, "Sidebar"))
                    .on_hover_text("Toggle host/session sidebar")
                    .clicked()
                {
                    *action = Some(Action::SidebarToggle);
                }
                if ui
                    .button("+ Tab")
                    .on_hover_text("Open a local terminal tab")
                    .clicked()
                {
                    *action = Some(Action::TabNew { host: None });
                }
                ui.menu_button("Sessions", |ui| {
                    if ui.button("Attach local session").clicked() {
                        *action = Some(Action::SessionsPick { host: None });
                        ui.close();
                    }
                    for host in &config.remote_hosts {
                        ui.menu_button(&host.label, |ui| {
                            if ui.button("New remote shell").clicked() {
                                *action = Some(Action::TabNew {
                                    host: Some(host.host.clone()),
                                });
                                ui.close();
                            }
                            if ui.button("Split right (remote)").clicked() {
                                *action = Some(Action::PaneSplit {
                                    direction: SplitDirection::Right,
                                    host: Some(host.host.clone()),
                                });
                                ui.close();
                            }
                            if ui.button("Attach remote session").clicked() {
                                *action = Some(Action::SessionsPick {
                                    host: Some(host.host.clone()),
                                });
                                ui.close();
                            }
                        });
                    }
                });
                ui.menu_button("View", |ui| {
                    for (label, command) in [
                        ("New window", Action::WindowNew),
                        (
                            "Split right",
                            Action::PaneSplit {
                                direction: SplitDirection::Right,
                                host: None,
                            },
                        ),
                        (
                            "Split down",
                            Action::PaneSplit {
                                direction: SplitDirection::Down,
                                host: None,
                            },
                        ),
                        ("Balance panes", Action::PaneBalance),
                        ("Zoom pane", Action::PaneZoom),
                        ("Go to pane…", Action::PaneGoTo { index: None }),
                        ("Move pane to new tab", Action::PaneMoveToNewTab),
                        ("Find…", Action::FindOpen),
                        ("History", Action::PaneHistory),
                        ("Reconnect", Action::PaneReconnect),
                        ("Detach pane", Action::PaneClose { kill: false }),
                        ("End session…", Action::PaneClose { kill: true }),
                        ("Rename tab…", Action::TabRename { title: None }),
                        ("Close tab", Action::TabClose),
                        ("Reload config", Action::ConfigReload),
                        ("Fullscreen", Action::WindowFullscreen),
                        ("Close window", Action::WindowClose),
                    ] {
                        if ui.button(label).clicked() {
                            *action = Some(command);
                            ui.close();
                        }
                    }
                });
                if ui.button("Settings").clicked() {
                    *action = Some(Action::SettingsOpen);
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
                    if let Some(prefix) = pending_prefix {
                        ui.separator();
                        ui.label(
                            RichText::new(format!("PREFIX · {prefix}"))
                                .small()
                                .strong()
                                .color(chrome.mint),
                        );
                    }
                });
            }
            let tabs = |ui: &mut Ui, action: &mut Option<Action>| {
                for (index, tab) in window.tabs.iter().enumerate() {
                    let dynamic_title = if tab.title.is_none() {
                        terminals
                            .get(tab.root.first())
                            .and_then(Terminal::title)
                            .map(|osc| {
                                let prefix = if tab.zoomed.is_some() { "[Z] " } else { "" };
                                format!("{prefix}{osc}")
                            })
                    } else {
                        None
                    };
                    let title = dynamic_title.unwrap_or_else(|| tab.display_title(index));
                    let response = ui
                        .add(egui::Button::selectable(index == window.active, title))
                        .on_hover_text(&tab.root.first().name);
                    if response.clicked() || response.secondary_clicked() {
                        *action = Some(Action::TabGoto { index: index + 1 });
                    }
                    response.context_menu(|ui| {
                        if ui.button("Rename tab…").clicked() {
                            *action = Some(Action::TabRename { title: None });
                            ui.close();
                        }
                        if ui.button("New tab").clicked() {
                            *action = Some(Action::TabNew { host: None });
                            ui.close();
                        }
                        if ui.button("Close tab").clicked() {
                            *action = Some(Action::TabClose);
                            ui.close();
                        }
                    });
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
                    Status::Reconnecting => Some("Reconnecting…".to_string()),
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

fn sidebar(
    ui: &mut Ui,
    window: &Window,
    config: &Config,
    terminals: &BTreeMap<Session, Terminal>,
    chrome: Chrome,
    opacity: f32,
    active: Option<&Session>,
) -> Option<SidebarIntent> {
    let mut intent = None;
    egui::Panel::left(egui::Id::unique(("host-sidebar", window.id)))
        .exact_size(204.)
        .resizable(false)
        .frame(
            Frame::new()
                .fill(with_opacity(chrome.surface, opacity))
                .stroke(Stroke::new(1.0_f32, chrome.edge))
                .inner_margin(Margin::symmetric(10, 10)),
        )
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new("Hosts & Terminals").strong());
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.small_button("×").on_hover_text("Hide sidebar").clicked() {
                        intent = Some(SidebarIntent::Action(Action::SidebarToggle));
                    }
                });
            });
            ui.separator();

            // Collect all open sessions per host across tabs of this window.
            let mut local_entries: Vec<(usize, Session)> = Vec::new();
            let mut remote_entries: BTreeMap<String, Vec<(usize, Session)>> = BTreeMap::new();
            for (tab_idx, tab) in window.tabs.iter().enumerate() {
                let mut leaves = Vec::new();
                tab.root.collect(&mut leaves);
                for session in leaves {
                    match &session.host {
                        None => local_entries.push((tab_idx, session.clone())),
                        Some(host) => remote_entries
                            .entry(host.clone())
                            .or_default()
                            .push((tab_idx, session.clone())),
                    }
                }
            }

            egui::ScrollArea::vertical().show(ui, |ui| {
                // Local host group
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Local").strong().color(chrome.mint));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui
                            .small_button("+")
                            .on_hover_text("New local tab")
                            .clicked()
                        {
                            intent = Some(SidebarIntent::Action(Action::TabNew { host: None }));
                        }
                        if ui
                            .small_button("Attach")
                            .on_hover_text("Attach existing local session")
                            .clicked()
                        {
                            intent =
                                Some(SidebarIntent::Action(Action::SessionsPick { host: None }));
                        }
                    });
                });
                if local_entries.is_empty() {
                    ui.small("No open local panes");
                } else {
                    for (tab_idx, session) in &local_entries {
                        sidebar_entry(
                            ui,
                            *tab_idx,
                            session,
                            active == Some(session),
                            terminals.get(session).map(Terminal::status),
                            &mut intent,
                        );
                    }
                }

                // Remote hosts (configured + any ad-hoc open SSH host)
                let mut all_hosts: Vec<(String, String)> = config
                    .remote_hosts
                    .iter()
                    .map(|r| (r.label.clone(), r.host.clone()))
                    .collect();
                let known: BTreeSet<String> = all_hosts.iter().map(|(_, h)| h.clone()).collect();
                for host in remote_entries.keys() {
                    if !known.contains(host) {
                        all_hosts.push((host.clone(), host.clone()));
                    }
                }

                if !all_hosts.is_empty() {
                    ui.add_space(10.);
                    ui.separator();
                }
                for (label, host) in all_hosts {
                    ui.add_space(6.);
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(&label).strong().color(chrome.mint))
                            .on_hover_text(&host);
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui
                                .small_button("+")
                                .on_hover_text(format!("New shell on {label}"))
                                .clicked()
                            {
                                intent = Some(SidebarIntent::Action(Action::TabNew {
                                    host: Some(host.clone()),
                                }));
                            }
                            if ui
                                .small_button("⬌")
                                .on_hover_text(format!("Split active pane with {label}"))
                                .clicked()
                            {
                                intent = Some(SidebarIntent::Action(Action::PaneSplit {
                                    direction: SplitDirection::Right,
                                    host: Some(host.clone()),
                                }));
                            }
                            if ui
                                .small_button("Attach")
                                .on_hover_text(format!("Attach session on {label}"))
                                .clicked()
                            {
                                intent = Some(SidebarIntent::Action(Action::SessionsPick {
                                    host: Some(host.clone()),
                                }));
                            }
                        });
                    });
                    if let Some(entries) = remote_entries.get(&host) {
                        for (tab_idx, session) in entries {
                            sidebar_entry(
                                ui,
                                *tab_idx,
                                session,
                                active == Some(session),
                                terminals.get(session).map(Terminal::status),
                                &mut intent,
                            );
                        }
                    } else {
                        ui.small("No open panes");
                    }
                }
            });
        });
    intent
}

fn sidebar_entry(
    ui: &mut Ui,
    tab_idx: usize,
    session: &Session,
    is_active: bool,
    status: Option<Status>,
    intent: &mut Option<SidebarIntent>,
) {
    let indicator = match status {
        Some(Status::Attached) => "●",
        Some(Status::Connecting | Status::Reconnecting) => "○",
        Some(Status::Exited(_)) => "■",
        Some(Status::Failed(_)) | None => "!",
    };
    let short = if session.name.starts_with("shell-") {
        format!(
            "Tab {} · {}",
            tab_idx + 1,
            &session.name[..session.name.len().min(12)]
        )
    } else {
        format!("Tab {} · {}", tab_idx + 1, session.name)
    };
    if ui
        .add(
            egui::Button::selectable(is_active, format!("{indicator} {short}"))
                .min_size(egui::vec2(ui.available_width(), 24.)),
        )
        .on_hover_text(&session.name)
        .clicked()
    {
        *intent = Some(SidebarIntent::Focus(tab_idx, session.clone()));
    }
}

struct PaneView<'a> {
    config: &'a Config,
    theme: &'a crate::config::Theme,
    opacity: f32,
    active: Option<&'a Session>,
    focused: Option<Session>,
    context_action: Option<Action>,
    terminals: &'a mut BTreeMap<Session, Terminal>,
    chrome: Chrome,
    accept_input: bool,
    pane_numbers: &'a BTreeMap<Session, usize>,
    search: Option<(&'a [SearchMatch], usize)>,
    search_total_scrollback: Option<u32>,
    zoomed: bool,
}

impl PaneView<'_> {
    fn show(&mut self, ui: &mut Ui, pane: &mut Pane, region: Rect) {
        match pane {
            Pane::Terminal(session) => {
                if let Some(terminal) = self.terminals.get_mut(session) {
                    let is_active = self.active == Some(session);
                    let style = Presentation {
                        config: self.config,
                        theme: self.theme,
                        opacity: self.opacity,
                        active: is_active,
                        accept_input: self.accept_input,
                        pane_number: self.pane_numbers.get(session).copied(),
                        search: if is_active { self.search } else { None },
                        search_total_scrollback: if is_active {
                            self.search_total_scrollback
                        } else {
                            None
                        },
                    };
                    let mut child = ui.new_child(
                        egui::UiBuilder::new()
                            .id_salt(session.name.as_str())
                            .max_rect(region)
                            .layout(Layout::top_down(Align::Min)),
                    );
                    child.set_clip_rect(region);
                    let tracking =
                        self.config.terminal.mouse_reporting && terminal.mouse_tracking_active();
                    let shift = ui.input(|i| i.modifiers.shift);
                    let response = terminal.show(&mut child, region, &style);
                    if response.clicked()
                        || response.secondary_clicked()
                        || response.drag_started()
                        || response.has_focus()
                    {
                        self.focused = Some(session.clone());
                    }
                    if !tracking || shift {
                        response.context_menu(|ui| {
                            if ui.button("Copy").clicked() {
                                self.context_action = Some(Action::ClipboardCopy);
                                ui.close();
                            }
                            if ui.button("Paste").clicked() {
                                self.context_action = Some(Action::ClipboardPaste);
                                ui.close();
                            }
                            if ui.button("Find…").clicked() {
                                self.context_action = Some(Action::FindOpen);
                                ui.close();
                            }
                            ui.separator();
                            if ui.button("Split right").clicked() {
                                self.context_action = Some(Action::PaneSplit {
                                    direction: SplitDirection::Right,
                                    host: None,
                                });
                                ui.close();
                            }
                            if ui.button("Split down").clicked() {
                                self.context_action = Some(Action::PaneSplit {
                                    direction: SplitDirection::Down,
                                    host: None,
                                });
                                ui.close();
                            }
                            if !self.config.remote_hosts.is_empty() {
                                ui.menu_button("Split with remote", |ui| {
                                    for remote in &self.config.remote_hosts {
                                        if ui.button(&remote.label).clicked() {
                                            self.context_action = Some(Action::PaneSplit {
                                                direction: SplitDirection::Right,
                                                host: Some(remote.host.clone()),
                                            });
                                            ui.close();
                                        }
                                    }
                                });
                            }
                            ui.separator();
                            let zoom_label = if self.zoomed {
                                "Unzoom pane"
                            } else {
                                "Zoom pane"
                            };
                            if ui.button(zoom_label).clicked() {
                                self.context_action = Some(Action::PaneZoom);
                                ui.close();
                            }
                            if ui.button("Balance panes").clicked() {
                                self.context_action = Some(Action::PaneBalance);
                                ui.close();
                            }
                            if ui.button("Move to new tab").clicked() {
                                self.context_action = Some(Action::PaneMoveToNewTab);
                                ui.close();
                            }
                            ui.separator();
                            if ui.button("History").clicked() {
                                self.context_action = Some(Action::PaneHistory);
                                ui.close();
                            }
                            if ui.button("Reconnect").clicked() {
                                self.context_action = Some(Action::PaneReconnect);
                                ui.close();
                            }
                            if ui.button("Detach pane").clicked() {
                                self.context_action = Some(Action::PaneClose { kill: false });
                                ui.close();
                            }
                            if ui.button("End session…").clicked() {
                                self.context_action = Some(Action::PaneClose { kill: true });
                                ui.close();
                            }
                        });
                    }
                    if is_active {
                        ui.painter().rect_stroke(
                            region,
                            5,
                            Stroke::new(1.0_f32, self.chrome.mint),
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
