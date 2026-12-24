mod ascii_logo;
mod box_drawing;
mod fonts;
#[cfg(target_os = "linux")]
mod freetype;
mod instance;
mod integration;
mod layout;
mod settings;
mod terminal;
mod theme;

use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    os::unix::fs::MetadataExt as _,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

use eframe::egui::{
    self, Align, Align2, Color32, CornerRadius, Event, FontId, Frame, Key, Layout, Margin, Order,
    Rect, RichText, Sense, Stroke, StrokeKind, Ui, ViewportBuilder, ViewportCommand, ViewportId,
    pos2, vec2,
};
use teatime_protocol::{MAX_SESSIONS, Message, PaneTarget, SessionInfo};
use tokio::{runtime::Runtime, sync::mpsc};

use teatime_config::lua::Layer;

use crate::{
    action::{Action, SplitDirection},
    client::{Client, Target},
    config::{Config, Interface, Toolbar},
    control::{ClientMeta, ControlCommand, ControlServer, clients_dir},
    keybind::{
        BindingSource, DispatchResult, KeyCode, KeyDispatcher, KeyStroke, ModMask, encode_key_spec,
    },
    socket_for,
    storage::Paths,
};
use fonts::{SystemFonts, read_font};
use layout::{Axis, Desktop, Geometry, Pane, RESIZE_STEP, Session, Window, new_session};
use settings::{Settings, dark, selected_theme};
use terminal::{
    Attachment, Connection, Launch, Presentation, SearchMatch, ServerSearchResults, Status,
    Terminal, egui_key_stroke, with_opacity,
};
use theme::{
    CHROME_HEIGHT, Chrome, RADIUS_MD, RADIUS_SM, SIDEBAR_WIDTH, UI_TEXT_SIZE,
    VERTICAL_CHROME_WIDTH, destructive_button, draw_hairline_bottom, draw_hairline_left,
    draw_hairline_right, draw_hairline_top, menu_divider, menu_item, menu_item_destructive,
    modal_shell, primary_button, secondary_button, status_dot,
};

const APP_ID: &str = "io.teatime.Terminal";
const APP_TITLE: &str = "Teatime";
const SETTINGS_TITLE: &str = "Teatime Settings";
const PERSIST_DELAY: Duration = Duration::from_millis(450);
const PREFERENCES_POLL: Duration = Duration::from_millis(500);
const LAUNCH_FOCUS_TIMEOUT: Duration = Duration::from_secs(2);

pub fn run(
    socket: Option<PathBuf>,
    settings_only: bool,
    client_label: Option<String>,
    timeout: Duration,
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
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    let default_server = socket_for(None, &config);
    let server = socket.unwrap_or_else(|| default_server.clone());
    let instance = instance::Instance::new(&paths, &clients_dir(), &server);
    let _desktop_lease = if settings_only {
        None
    } else {
        let Some(lease) = runtime.block_on(instance.claim_or_open_window(timeout))? else {
            return Ok(());
        };
        Some(lease)
    };
    let (desktop, desktop_error) = if config.window.restore_layout && !settings_only {
        let loaded = (|| {
            if instance::resolved_path(&server) == instance::resolved_path(&default_server) {
                instance.migrate_layout(&paths.desktop_file())?;
            }
            Desktop::load(&instance.desktop_file)
        })();
        match loaded {
            Ok(desktop) => (desktop, None),
            Err(error) => (
                None,
                Some(format!("Saved desktop state could not be loaded: {error}")),
            ),
        }
    } else {
        (None, None)
    };
    let desktop = desktop.unwrap_or_default();
    let transparency = integration::desktop_transparency();
    let geometry = if settings_only {
        Geometry {
            size: settings::WINDOW_SIZE,
            ..Geometry::default()
        }
    } else {
        desktop.windows[0].geometry.clone()
    };
    let shell_title = std::env::var("SHELL")
        .ok()
        .filter(|shell| !shell.trim().is_empty())
        .unwrap_or_else(|| "/bin/sh".to_owned());
    let (app_name, title) = if settings_only {
        (SETTINGS_TITLE, SETTINGS_TITLE)
    } else {
        (APP_TITLE, shell_title.as_str())
    };
    let icon = integration::icon()?;
    let mut viewport = viewport(title, &geometry, &config, transparency, icon.clone());
    if settings_only {
        viewport = viewport
            .with_min_inner_size(settings::MIN_WINDOW_SIZE)
            .with_fullscreen(false);
    }
    let options = eframe::NativeOptions {
        viewport,
        renderer: eframe::Renderer::Glow,
        clipboard_shortcuts: false,
        ..Default::default()
    };
    let (events, inbox) = mpsc::channel(8);
    let (control_tx, control_rx) = mpsc::channel(16);
    let settings = Settings::new(&preferences, icon.clone());
    let dispatcher = build_dispatcher(&config);
    let shortcut_hints = build_shortcut_hints(&config);
    let label = client_label.or_else(|| std::env::var("TEATIME_CLIENT_LABEL").ok());
    let control_meta = Arc::new(ClientMeta {
        id: format!("gui-{}", std::process::id()),
        label,
        windows: AtomicUsize::new(desktop.windows.len()),
        socket: instance.control_socket,
    });
    let mut app = App {
        socket: server,
        desktop_file: instance.desktop_file,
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
        browser: integration::Browser::default(),
        #[cfg(any(target_os = "linux", target_os = "freebsd"))]
        window_icons: integration::WindowIcons::default(),
        terminals: BTreeMap::new(),
        focused: BTreeMap::new(),
        launch_focus: BTreeMap::new(),
        shell_title,
        window_titles: BTreeMap::new(),
        canvas_sizes: BTreeMap::new(),
        serial: 0,
        chrome: Chrome::new(true),
        styled_appearance: None,
        font_choice: (None, None),
        fonts: None,
        #[cfg(target_os = "linux")]
        renderer: None,
        transparency,
        last_glass: None,
        last_decorations: None,
        last_fullscreen: None,
        settings_view: None,
        settings_only,
        settings,
        initialized: false,
        restoring_layout: false,
        icon,
        popup: None,
        job: 0,
        notice: None,
        dispatcher,
        shortcut_hints,
        pane_overlay: None,
        find: None,
        control_rx,
        control_meta: control_meta.clone(),
        control_server: None,
    };
    eframe::run_native(
        app_name,
        options,
        Box::new(move |creation| {
            #[cfg(target_os = "linux")]
            if let Some(gl) = creation.gl.as_deref() {
                app.renderer = freetype::Renderer::from_env(gl);
            }
            creation.egui_ctx.set_embed_viewports(false);
            creation.egui_ctx.set_fonts(fonts::definitions(None));
            app.apply_style(&creation.egui_ctx);
            if !settings_only {
                app.launch_focus
                    .insert(0, Instant::now() + LAUNCH_FOCUS_TIMEOUT);
                let wake_ctx = creation.egui_ctx.clone();
                let wake = Arc::new(move || wake_ctx.request_repaint_of(ViewportId::ROOT));
                app.control_server = Some(ControlServer::start(
                    app.runtime.handle(),
                    control_meta,
                    control_tx,
                    wake,
                )?);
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

fn dispatch_egui_events(
    dispatcher: &mut KeyDispatcher,
    events: &mut Vec<Event>,
    now: Instant,
) -> (Vec<Action>, bool) {
    let mut matched = Vec::new();
    let mut swallow_text = false;
    let mut request_repaint = false;
    let mut remaining = Vec::with_capacity(events.len());
    for event in std::mem::take(events) {
        if matched
            .last()
            .is_some_and(|action| !updates_pane_focus(action))
        {
            if swallow_text && matches!(event, Event::Text(_)) {
                swallow_text = false;
                continue;
            }
            swallow_text = false;
            remaining.push(event);
            continue;
        }
        match &event {
            Event::Text(text) if dispatcher.is_prefix_active(now) && text.chars().count() == 1 => {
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
                    match dispatcher.handle(stroke, now) {
                        DispatchResult::Action(action) => {
                            matched.push(action);
                            continue;
                        }
                        DispatchResult::Cancelled => continue,
                        DispatchResult::PendingPrefix(_) => {
                            request_repaint = true;
                            continue;
                        }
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
                swallow_text = false;
                let is_prefix = dispatcher.is_prefix_active(now);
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
                    let printable = matches!(stroke.key, KeyCode::Char(_));
                    match dispatcher.handle(stroke, now) {
                        DispatchResult::Action(action) => {
                            matched.push(action);
                            swallow_text = printable;
                            continue;
                        }
                        DispatchResult::PendingPrefix(_) => {
                            swallow_text = printable;
                            request_repaint = true;
                            continue;
                        }
                        DispatchResult::Cancelled => {
                            swallow_text = printable;
                            continue;
                        }
                        DispatchResult::Passthrough => {}
                    }
                }
                remaining.push(event);
            }
            Event::Text(_) if swallow_text => {
                swallow_text = false;
            }
            _ => {
                swallow_text = false;
                remaining.push(event);
            }
        }
    }
    *events = remaining;
    (matched, request_repaint)
}

fn updates_pane_focus(action: &Action) -> bool {
    matches!(
        action,
        Action::PaneSplit { .. }
            | Action::PaneFocus { .. }
            | Action::PaneFocusNext
            | Action::PaneFocusPrevious
            | Action::PaneGoTo { index: Some(_) }
            | Action::TabLast
    )
}

fn action_hint_key(action: &Action) -> String {
    match action {
        Action::PaneSplit {
            direction,
            host: None,
        } => format!("pane.split:{direction:?}"),
        Action::PaneFocus { direction } => format!("pane.focus:{direction:?}"),
        Action::PaneMove { direction } => format!("pane.move:{direction:?}"),
        Action::PaneResize { direction } => format!("pane.resize:{direction:?}"),
        Action::PaneClose { kill } => format!("pane.close:{kill}"),
        Action::TabMove { direction } => format!("client.tab.move:{direction:?}"),
        other => other.name().to_owned(),
    }
}

fn build_shortcut_hints(config: &Config) -> BTreeMap<String, String> {
    let mut ranked: BTreeMap<String, ((bool, bool), String)> = BTreeMap::new();
    for binding in config.active_bindings(None).unwrap_or_default() {
        let key = action_hint_key(&binding.action);
        let is_user = matches!(binding.source, BindingSource::File { .. })
            || config
                .keybindings
                .bindings
                .iter()
                .any(|entry| entry.enabled && entry.keys == binding.keys);
        let rank = (is_user, binding.sequence.len() == 1);
        match ranked.get(&key) {
            Some((existing_rank, _)) if *existing_rank >= rank => {}
            _ => {
                ranked.insert(key, (rank, binding.expanded_keys()));
            }
        }
    }
    ranked.into_iter().map(|(k, (_, v))| (k, v)).collect()
}

fn hint_for<'a>(hints: &'a BTreeMap<String, String>, action: &Action) -> Option<&'a str> {
    hints.get(&action_hint_key(action)).map(String::as_str)
}

fn should_show_chrome(window: &Window, config: &Config) -> bool {
    if !config.appearance.auto_hide_tab_bar {
        return true;
    }
    window.tabs.len() > 1 || window.sidebar_visible
}

fn terminal_window_title<'a>(terminal_title: Option<&'a str>, shell_title: &'a str) -> &'a str {
    terminal_title
        .map(str::trim)
        .filter(|title| !title.is_empty())
        .unwrap_or(shell_title)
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
        .with_drag_and_drop(true)
        .with_icon(icon);
    if let Some(position) = geometry.position.filter(|_| !integration::is_wayland()) {
        builder = builder.with_position(position);
    }
    builder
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

#[derive(Clone, Copy, PartialEq, Eq)]
struct ReadJob {
    id: u64,
    window_id: u64,
    attachment: Attachment,
}

impl ReadJob {
    fn is_current(self, active: Option<Attachment>) -> bool {
        active == Some(self.attachment)
    }
}

enum Popup {
    Sessions {
        window: usize,
        host: Option<String>,
        entries: Option<Vec<SessionInfo>>,
        error: Option<String>,
    },
    History {
        job: ReadJob,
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

type SearchKey = (Attachment, String, bool, bool);

struct FindState {
    window_id: u64,
    query: String,
    case_sensitive: bool,
    regex: bool,
    current: usize,
    focus: bool,
    last_dispatched: Option<SearchKey>,
    job: u64,
    results: Option<ServerSearchResults>,
    error: Option<String>,
    pending_scroll: bool,
}

impl FindState {
    fn next_search(&mut self, attachment: Option<Attachment>) -> Option<SearchKey> {
        let key = attachment
            .filter(|_| !self.query.is_empty())
            .map(|source| (source, self.query.clone(), self.case_sensitive, self.regex));
        if self.last_dispatched == key {
            return None;
        }
        self.results = None;
        self.error = None;
        self.current = 0;
        self.pending_scroll = false;
        self.last_dispatched = key.clone();
        key
    }
}

enum ResultEvent {
    Sessions(u64, io::Result<Vec<SessionInfo>>),
    History(ReadJob, io::Result<String>),
    Search(ReadJob, io::Result<ServerSearchResults>),
    End(u64, io::Result<()>),
}

enum SidebarIntent {
    Focus(usize, Session),
    Action(Action),
}

struct SettingsView {
    window_id: u64,
    in_terminal: bool,
}

struct App {
    #[cfg(target_os = "linux")]
    renderer: Option<freetype::Renderer>,
    paths: Paths,
    socket: PathBuf,
    desktop_file: PathBuf,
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
    browser: integration::Browser,
    #[cfg(any(target_os = "linux", target_os = "freebsd"))]
    window_icons: integration::WindowIcons,
    terminals: BTreeMap<Session, Terminal>,
    focused: BTreeMap<u64, Session>,
    launch_focus: BTreeMap<u64, Instant>,
    shell_title: String,
    window_titles: BTreeMap<u64, String>,
    canvas_sizes: BTreeMap<u64, [f32; 2]>,
    serial: u64,
    chrome: Chrome,
    styled_appearance: Option<(bool, egui::epaint::FontColorTransferFunction)>,
    font_choice: (Option<PathBuf>, Option<String>),
    fonts: Option<SystemFonts>,
    transparency: bool,
    last_glass: Option<bool>,
    last_decorations: Option<bool>,
    last_fullscreen: Option<bool>,
    settings_view: Option<SettingsView>,
    settings_only: bool,
    settings: Settings,
    initialized: bool,
    restoring_layout: bool,
    icon: Arc<egui::IconData>,
    popup: Option<Popup>,
    job: u64,
    notice: Option<(String, Instant)>,
    dispatcher: KeyDispatcher,
    shortcut_hints: BTreeMap<String, String>,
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
    fn logic(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        let mut app = lock_app(&self.0);
        #[cfg(any(target_os = "linux", target_os = "freebsd"))]
        let expected_windows = if app.settings_only {
            1
        } else {
            app.desktop.windows.len()
                + usize::from(
                    app.settings_view
                        .as_ref()
                        .is_some_and(|view| !view.in_terminal),
                )
        };
        let App {
            browser,
            #[cfg(any(target_os = "linux", target_os = "freebsd"))]
            window_icons,
            runtime,
            ..
        } = &mut *app;
        browser.update(ctx, frame, runtime.handle());
        #[cfg(any(target_os = "linux", target_os = "freebsd"))]
        window_icons.sync(ctx, runtime.handle(), expected_windows);
        app.focus_launched_windows(ctx, frame);
        if ctx.input(|input| input.viewport().visible() == Some(false))
            && !app.control_rx.is_empty()
        {
            // The action dispatcher and native viewport creation run in the UI pass.
            ctx.send_viewport_cmd(ViewportCommand::RequestPaintWhileHidden);
        }
    }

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

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        let mut app = lock_app(&self.0);
        #[cfg(target_os = "linux")]
        if let (Some(renderer), Some(gl)) = (app.renderer.take(), _gl) {
            renderer.destroy(gl);
        }
        app.shutdown();
    }
}

impl App {
    fn focus_launched_windows(&mut self, ctx: &egui::Context, frame: &eframe::Frame) {
        if self.launch_focus.is_empty() {
            return;
        }
        let visibility = frame.winit_window().and_then(|window| window.is_visible());
        let x11 = cfg!(any(target_os = "linux", target_os = "freebsd")) && visibility.is_some();
        let now = Instant::now();
        self.launch_focus.retain(|&id, deadline| {
            if now >= *deadline {
                return false;
            }
            let viewport = window_viewport(id);
            let ready = if id == 0 {
                // Eframe shows the root window after its first paint.
                ctx.cumulative_frame_nr() > 0 && visibility != Some(false)
            } else {
                ctx.input(|input| {
                    input.raw.viewports.get(&viewport).is_some_and(|info| {
                        // On X11, the first visibility event confirms the child is mapped.
                        !x11 || info.occluded.is_some()
                    })
                })
            };
            if ready {
                ctx.send_viewport_cmd_to(viewport, ViewportCommand::Focus);
            }
            !ready
        });
        if !self.launch_focus.is_empty() {
            ctx.request_repaint_after(Duration::from_millis(16));
        }
    }

    fn root_ui(&mut self, ui: &mut Ui, frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.refresh_preferences(&ctx);
        self.apply_style(&ctx);
        self.apply_font(&ctx);
        if self.last_decorations != Some(self.config.window.decorations) {
            self.last_decorations = Some(self.config.window.decorations);
            ctx.send_viewport_cmd(ViewportCommand::Decorations(self.config.window.decorations));
        }
        if !self.settings_only && self.last_fullscreen != Some(self.config.window.fullscreen) {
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
            self.persist(&ctx);
            return;
        }
        if !self.initialized {
            self.initialized = true;
            if self.desktop.sessions().is_empty() {
                self.dispatch(&ctx, ui, 0, Action::TabNew { host: None });
            } else {
                let sessions = self
                    .desktop
                    .sessions()
                    .into_iter()
                    .cloned()
                    .collect::<Vec<_>>();
                self.restoring_layout = true;
                for session in sessions {
                    self.connect(&ctx, session, Launch::Attach);
                }
            }
        }
        self.poll_results();
        if self.restoring_layout {
            match restore_outcome(self.terminals.values().map(Terminal::status)) {
                RestoreOutcome::Pending => {}
                RestoreOutcome::Keep => self.restoring_layout = false,
                RestoreOutcome::Replace => {
                    self.restoring_layout = false;
                    while self.desktop.windows.len() > 1 {
                        self.close_window(self.desktop.windows.len() - 1);
                    }
                    self.desktop.windows[0].clear_tabs();
                    self.terminals.clear();
                    self.focused.clear();
                    self.pane_overlay = None;
                    self.find = None;
                    self.popup = None;
                    self.dispatch(&ctx, ui, 0, Action::TabNew { host: None });
                }
            }
        }
        if !self.restoring_layout {
            self.poll_control_commands(&ctx, ui);
        }
        if self.reap_exited_terminals(&ctx) {
            return;
        }
        self.control_meta
            .windows
            .store(self.desktop.windows.len(), Ordering::Relaxed);
        let action = self.show_window(ui, 0);
        if let Some(action) = action {
            self.dispatch(&ctx, ui, 0, action);
        }
        self.show_popup(&ctx);
        self.update_window_title(&ctx, 0);
        self.persist(&ctx);
    }

    fn poll_control_commands(&mut self, ctx: &egui::Context, ui: &Ui) {
        while let Ok(cmd) = self.control_rx.try_recv() {
            if cmd.reply.is_closed() {
                continue;
            }
            let result = if cmd.action == Action::WindowNew {
                self.open_window(ctx, self.active(0).as_ref())
                    .map(|id| {
                        self.launch_focus
                            .insert(id, Instant::now() + LAUNCH_FOCUS_TIMEOUT);
                    })
                    .map_err(str::to_owned)
            } else {
                self.dispatch(ctx, ui, 0, cmd.action);
                Ok(())
            };
            let _ = cmd.reply.send(result);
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
                &self.shell_title,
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
        if self
            .settings_view
            .as_ref()
            .is_some_and(|view| !view.in_terminal)
        {
            let builder = ViewportBuilder::default()
                .with_app_id(APP_ID)
                .with_title(SETTINGS_TITLE)
                .with_inner_size(settings::WINDOW_SIZE)
                .with_min_inner_size(settings::MIN_WINDOW_SIZE)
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
                if self
                    .settings_view
                    .as_ref()
                    .is_none_or(|view| view.in_terminal)
                {
                    return;
                }
                if closing || settings_close_key(&ctx) {
                    self.settings_view = None;
                    ctx.request_repaint_of(ViewportId::ROOT);
                } else {
                    self.show_settings_ui(ui);
                }
            }
            ChildView::Terminal(id) => {
                if self.reap_exited_terminals(&ctx) {
                    return;
                }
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
                let action = self.show_window(ui, index);
                if action == Some(Action::WindowClose) {
                    self.close_window(index);
                } else {
                    if let Some(action) = action {
                        self.dispatch(&ctx, ui, index, action);
                    }
                    self.update_window_title(&ctx, index);
                }
                if self.desktop != self.saved_desktop {
                    ctx.request_repaint_of(ViewportId::ROOT);
                }
            }
        }
        self.persist(&ctx);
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
            && let Err(error) = self.preferences.save(&self.paths, &self.saved_config)
        {
            eprintln!("teatime: could not save preferences: {error}");
        }
        if self.initialized
            && self.config.window.restore_layout
            && self.desktop != self.saved_desktop
            && let Err(error) = self.desktop.save(&self.desktop_file)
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

    fn apply_font(&mut self, ctx: &egui::Context) {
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

    fn persist(&mut self, ctx: &egui::Context) {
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

    fn connection(&self, host: Option<&str>) -> Connection {
        let target = match host {
            Some(host) => Target::remote(host),
            None => Target::Local(self.socket.clone()),
        };
        Connection {
            target,
            local_state: self.paths.state.clone(),
            auto_start: self.config.server.auto_start,
            scrollback_lines: self.config.terminal.scrollback_lines,
        }
    }

    fn connect(&mut self, ctx: &egui::Context, session: Session, launch: Launch) {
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
                launch,
            ),
        );
    }

    fn new_terminal(&mut self, ctx: &egui::Context, session: Session, source: Option<&Session>) {
        let source = source
            .filter(|source| source.host == session.host)
            .and_then(|source| {
                self.terminals
                    .get(source)
                    .and_then(Terminal::pane_id)
                    .map(PaneTarget::Pane)
                    .or_else(|| source.name.parse().ok().map(PaneTarget::Session))
            });
        self.connect(ctx, session, Launch::New { source });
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

    fn active_attachment(&self, window_id: u64) -> Option<Attachment> {
        let index = self
            .desktop
            .windows
            .iter()
            .position(|w| w.id == window_id)?;
        self.terminals.get(&self.active(index)?)?.attachment()
    }

    fn update_window_title(&mut self, ctx: &egui::Context, index: usize) {
        let window_id = self.desktop.windows[index].id;
        let terminal_title = self
            .active(index)
            .and_then(|session| self.terminals.get(&session))
            .and_then(Terminal::title);
        let title = terminal_window_title(terminal_title.as_deref(), &self.shell_title);
        // Winit does not report the current native title on X11.
        if self.window_titles.get(&window_id).map(String::as_str) != Some(title) {
            let title = title.to_owned();
            self.window_titles.insert(window_id, title.clone());
            ctx.send_viewport_cmd(ViewportCommand::Title(title));
        }
    }

    fn consume_keyboard(&mut self, ctx: &egui::Context, window_id: u64) -> Vec<Action> {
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
                return Vec::new();
            }
            if let Some(idx) = chosen {
                self.pane_overlay = None;
                return vec![Action::PaneGoTo { index: Some(idx) }];
            }
            return Vec::new();
        }

        // Do not hijack typing inside modals or the find bar.
        if self.popup.is_some()
            || self
                .find
                .as_ref()
                .is_some_and(|find| find.window_id == window_id)
        {
            return Vec::new();
        }

        let prefix_active = self.dispatcher.is_prefix_active(now);
        if prefix_active {
            ctx.request_repaint_after(Duration::from_millis(80));
        }

        let (matched, request_repaint) = ctx
            .input_mut(|input| dispatch_egui_events(&mut self.dispatcher, &mut input.events, now));
        if request_repaint {
            ctx.request_repaint_after(Duration::from_millis(80));
        }
        matched
    }

    fn show_window(&mut self, ui: &mut Ui, index: usize) -> Option<Action> {
        let ctx = ui.ctx().clone();
        let window_id = self.desktop.windows[index].id;
        update_geometry(&mut self.desktop.windows[index], &ctx);
        if let Some(view) = &mut self.settings_view
            && view.window_id == window_id
            && (view.in_terminal || ctx.input(|input| input.viewport().fullscreen == Some(true)))
        {
            if !view.in_terminal {
                view.in_terminal = true;
                ctx.request_repaint_of(ViewportId::ROOT);
            }
            if settings_close_key(&ctx) || settings::show_close_bar(ui, self.chrome) {
                self.settings_view = None;
                if let Some(terminal) = self.active(index).and_then(|s| self.terminals.get_mut(&s))
                {
                    terminal.request_focus();
                }
                ctx.request_repaint();
            } else {
                self.show_settings_ui(ui);
            }
            return None;
        }

        let opacity = self.opacity();
        let mut key_action = None;
        for action in self.consume_keyboard(&ctx, window_id) {
            if updates_pane_focus(&action) {
                self.dispatch(&ctx, ui, index, action);
            } else {
                key_action = Some(action);
            }
        }
        let previous_active = self.active(index);
        let pending_prefix = self.dispatcher.pending_prefix(Instant::now());

        let chrome_visible = should_show_chrome(&self.desktop.windows[index], &self.config);
        let window = &mut self.desktop.windows[index];
        let mut toolbar_action = None;
        let mut close_tab_index = None;
        if chrome_visible {
            match chrome_bar(
                ui,
                window,
                &self.config,
                &self.terminals,
                &self.shortcut_hints,
                self.chrome,
                opacity,
            ) {
                Some(ChromeIntent::Action(act)) => toolbar_action = Some(act),
                Some(ChromeIntent::CloseTab(tab_idx)) => close_tab_index = Some(tab_idx),
                None => {}
            }
        }
        if let Some(tab) = close_tab_index.and_then(|index| window.remove_tab(index)) {
            let mut leaves = Vec::new();
            tab.root.collect(&mut leaves);
            for session in leaves {
                self.terminals.remove(session);
            }
        }

        let mut sidebar_action = None;
        if self.desktop.windows[index].sidebar_visible {
            let window = &mut self.desktop.windows[index];
            let intent = sidebar(
                ui,
                window,
                &self.config,
                &self.terminals,
                self.chrome,
                opacity,
                previous_active.as_ref(),
            );
            match intent {
                Some(SidebarIntent::Focus(tab_idx, session)) => {
                    window.select_tab(tab_idx);
                    self.focus_pane(window_id, session);
                }
                Some(SidebarIntent::Action(act)) => sidebar_action = Some(act),
                None => {}
            }
        }
        let active = self.active(index);
        if active != previous_active
            && let Some(terminal) = active
                .as_ref()
                .and_then(|session| self.terminals.get_mut(session))
        {
            terminal.request_focus();
        }
        let status = active
            .as_ref()
            .and_then(|session| self.terminals.get(session))
            .map(Terminal::status);

        let mut action = key_action.or(toolbar_action).or(sidebar_action);
        let mut pane_action = None;
        let overlay_active = self.pane_overlay == Some(window_id);
        let mut close_find = false;

        let attachment = active
            .as_ref()
            .and_then(|s| self.terminals.get(s))
            .and_then(Terminal::attachment);
        let launch_search = self
            .find
            .as_mut()
            .filter(|find| find.window_id == window_id)
            .and_then(|find| find.next_search(attachment));
        if let (Some(session), Some((source, query, case_sensitive, regex))) =
            (active.as_ref(), launch_search)
        {
            let job = ReadJob {
                id: self.next_job(),
                window_id,
                attachment: source,
            };
            if let Some(find) = &mut self.find {
                find.job = job.id;
            }
            let connection = self.connection(session.host.as_deref());
            let name = session.name.parse();
            self.spawn(&ctx, async move {
                let result = async {
                    connection
                        .search(source.target(name?), query, case_sensitive, regex, 1000)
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
            && find.last_dispatched.is_some()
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

        // Edge-to-edge terminal canvas: zero wasted outer margin.
        let mut canvas_rect = ui.available_rect_before_wrap();
        egui::CentralPanel::default()
            .frame(Frame::NONE)
            .show(ui, |ui| {
                canvas_rect = ui.available_rect_before_wrap();
                if canvas_rect.width() > 1.0 && canvas_rect.height() > 1.0 {
                    self.canvas_sizes
                        .insert(window_id, [canvas_rect.width(), canvas_rect.height()]);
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
                    let is_split = zoomed.is_none() && leaves.len() > 1;
                    let find_open = self.find.as_ref().is_some_and(|f| f.window_id == window_id);
                    let mut view = PaneView {
                        #[cfg(target_os = "linux")]
                        renderer: self.renderer.as_mut(),
                        config: &self.config,
                        theme,
                        opacity,
                        active: active.as_ref(),
                        focused: None,
                        context_action: None,
                        open_link: None,
                        terminals: &mut self.terminals,
                        shortcut_hints: &self.shortcut_hints,
                        chrome: self.chrome,
                        accept_input,
                        find_open,
                        pane_numbers: &pane_numbers,
                        search: attachment
                            .filter(|_| !search_matches.is_empty())
                            .map(|source| (source, search_matches.as_slice(), active_search_idx)),
                        search_total_scrollback,
                        zoomed: zoomed.is_some(),
                        is_split,
                    };
                    if let Some(zoomed_session) = zoomed {
                        let mut zoomed_pane = Pane::Terminal(zoomed_session);
                        view.show(ui, &mut zoomed_pane, canvas_rect);
                    } else {
                        view.show(ui, &mut tab.root, canvas_rect);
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
                    if let Some(uri) = view.open_link {
                        self.browser.open(&ctx, self.runtime.handle(), uri);
                    }
                } else {
                    ui.painter().rect_filled(
                        canvas_rect,
                        0,
                        with_opacity(self.chrome.base, opacity),
                    );
                    ui.centered_and_justified(|ui| {
                        ui.vertical_centered(|ui| {
                            ui.add_space((canvas_rect.height() * 0.36).max(20.0));
                            ui.label(
                                RichText::new("No open terminal")
                                    .size(16.0)
                                    .color(self.chrome.text_muted),
                            );
                            ui.add_space(10.0);
                            if ui
                                .add(
                                    primary_button(self.chrome, "New terminal")
                                        .min_size(vec2(132.0, 32.0)),
                                )
                                .clicked()
                            {
                                pane_action = Some(Action::TabNew { host: None });
                            }
                        });
                    });
                }
            });

        // Floating Find overlay — never shifts layout or resizes the PTY grid.
        if let Some(find) = &mut self.find
            && find.window_id == window_id
        {
            let find_width = 430.0_f32.min((canvas_rect.width() - 24.0).max(260.0));
            let find_pos = pos2(
                (canvas_rect.right() - find_width - 12.0).max(canvas_rect.left() + 8.0),
                canvas_rect.top() + 10.0,
            );
            let chrome = self.chrome;
            egui::Area::new(egui::Id::unique(("floating-find", window_id)))
                .order(Order::Foreground)
                .fixed_pos(find_pos)
                .show(&ctx, |ui| {
                    Frame::new()
                        .fill(chrome.surface_raised)
                        .stroke(Stroke::new(1.0, chrome.edge_strong))
                        .corner_radius(CornerRadius::same(RADIUS_MD))
                        .inner_margin(Margin::symmetric(8, 6))
                        .show(ui, |ui| {
                            ui.set_min_width(find_width);
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 5.0;
                                let edit = ui.add(
                                    egui::TextEdit::singleline(&mut find.query)
                                        .hint_text("Find in scrollback & screen…")
                                        .desired_width((find_width - 210.0).max(110.0)),
                                );
                                if find.focus {
                                    edit.request_focus();
                                    find.focus = false;
                                }
                                let toggle_btn =
                                    |ui: &mut Ui, active: bool, label: &str, tip: &str| {
                                        ui.add(
                                            egui::Button::new(
                                                RichText::new(label).monospace().size(11.5).color(
                                                    if active {
                                                        chrome.accent
                                                    } else {
                                                        chrome.text_muted
                                                    },
                                                ),
                                            )
                                            .fill(if active {
                                                chrome.accent_subtle
                                            } else {
                                                Color32::TRANSPARENT
                                            })
                                            .stroke(if active {
                                                Stroke::new(1.0, chrome.accent)
                                            } else {
                                                Stroke::NONE
                                            })
                                            .corner_radius(CornerRadius::same(RADIUS_SM))
                                            .min_size(vec2(26.0, 22.0)),
                                        )
                                        .on_hover_text(tip)
                                        .clicked()
                                    };
                                if toggle_btn(ui, find.case_sensitive, "Aa", "Case sensitive") {
                                    find.case_sensitive = !find.case_sensitive;
                                }
                                if toggle_btn(ui, find.regex, ".*", "Regular expression") {
                                    find.regex = !find.regex;
                                }
                                let count = search_matches.len();
                                if let Some(err) = &find.error {
                                    ui.label(
                                        RichText::new(err).size(11.5).color(chrome.status_danger),
                                    );
                                } else if count > 0 {
                                    let suffix = if search_truncated { "+" } else { "" };
                                    ui.label(
                                        RichText::new(format!(
                                            "{}/{count}{suffix}",
                                            find.current + 1
                                        ))
                                        .monospace()
                                        .size(11.5)
                                        .color(chrome.text_muted),
                                    );
                                } else if !find.query.is_empty() {
                                    ui.label(
                                        RichText::new("0/0")
                                            .monospace()
                                            .size(11.5)
                                            .color(chrome.text_faint),
                                    );
                                }
                                let nav_btn = |ui: &mut Ui, label: &str, tip: &str| {
                                    ui.add(
                                        egui::Button::new(
                                            RichText::new(label)
                                                .size(12.0)
                                                .color(chrome.text_muted),
                                        )
                                        .fill(Color32::TRANSPARENT)
                                        .stroke(Stroke::NONE)
                                        .min_size(vec2(22.0, 22.0)),
                                    )
                                    .on_hover_text(tip)
                                    .clicked()
                                };
                                if nav_btn(ui, "↑", "Previous match (Shift+Enter)") && count > 0 {
                                    find.current = (find.current + count - 1) % count;
                                    active_search_idx = find.current;
                                    jump_to_match = true;
                                }
                                if nav_btn(ui, "↓", "Next match (Enter)") && count > 0 {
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
                                if nav_btn(ui, "×", "Close (Esc)")
                                    || ui.input(|i| i.key_pressed(Key::Escape))
                                {
                                    close_find = true;
                                }
                            });
                        });
                });
        }

        if jump_to_match
            && let Some(total_sb) = search_total_scrollback
            && let Some(hit) = search_matches.get(active_search_idx)
            && let Some(session) = active.as_ref()
            && let Some(terminal) = self.terminals.get_mut(session)
            && attachment == terminal.attachment()
        {
            terminal.scroll_to_line(hit.line, total_sb);
        }

        // Minimal corner trigger when auto-hide single-tab bar is active.
        if !chrome_visible {
            let corner_action = hidden_chrome_trigger(
                &ctx,
                window_id,
                canvas_rect,
                &self.config,
                &self.shortcut_hints,
                self.chrome,
            );
            action = action.or(corner_action);
        }

        // Floating prefix chord & connection/exit pills — never shift layout or resize PTY.
        let pill_action = floating_status_pills(
            &ctx,
            window_id,
            canvas_rect,
            self.chrome,
            pending_prefix,
            status.as_ref(),
            active.as_ref(),
            self.config.terminal.notify_on_exit,
        );
        action = action.or(pill_action);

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
        let (notice, is_error) = if let Some((message, _)) = self
            .notice
            .as_ref()
            .filter(|(_, since)| since.elapsed() < Duration::from_secs(5))
        {
            (Some(message.as_str()), false)
        } else if let Some(err) = self
            .config_error
            .as_deref()
            .or(self.desktop_error.as_deref())
        {
            (Some(err), true)
        } else {
            (None, false)
        };
        if let Some(notice) = notice {
            let chrome = self.chrome;
            egui::Area::new(egui::Id::unique("notice"))
                .anchor(Align2::RIGHT_BOTTOM, [-14.0, -14.0])
                .order(Order::Foreground)
                .show(ctx, |ui| {
                    Frame::new()
                        .fill(chrome.surface_raised)
                        .stroke(Stroke::new(
                            1.0,
                            if is_error {
                                chrome.status_danger.gamma_multiply(0.65)
                            } else {
                                chrome.edge_strong
                            },
                        ))
                        .corner_radius(CornerRadius::same(RADIUS_MD))
                        .inner_margin(Margin::symmetric(12, 8))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                status_dot(
                                    ui,
                                    if is_error {
                                        chrome.status_danger
                                    } else {
                                        chrome.accent
                                    },
                                    7.0,
                                );
                                ui.label(RichText::new(notice).size(12.5).color(chrome.text));
                            });
                        });
                });
            ctx.request_repaint_after(Duration::from_secs(5));
        }
    }

    fn reap_exited_terminals(&mut self, ctx: &egui::Context) -> bool {
        let exited: Vec<(Session, i32)> = self
            .terminals
            .iter()
            .filter_map(|(session, terminal)| match terminal.status() {
                Status::Exited(code) => Some((session.clone(), code)),
                _ => None,
            })
            .collect();
        if exited.is_empty() {
            return false;
        }
        self.restoring_layout = false;
        for (session, _) in &exited {
            self.terminals.remove(session);
            if matches!(&self.popup, Some(Popup::End { session: target, .. }) if target == session)
            {
                self.popup = None;
            }
        }
        let outcome = reap_exited_from_desktop(&mut self.desktop, &mut self.focused, &exited);
        for win_id in &outcome.closed_windows {
            self.forget_window_ui(*win_id);
            ctx.request_repaint_of(ViewportId::ROOT);
        }
        for win_id in &outcome.affected_windows {
            if let Some(win_idx) = self.desktop.windows.iter().position(|w| w.id == *win_id) {
                if self.desktop.windows[win_idx].tabs.is_empty() {
                    if self.pane_overlay == Some(*win_id) {
                        self.pane_overlay = None;
                    }
                    if self.find.as_ref().is_some_and(|f| f.window_id == *win_id) {
                        self.find = None;
                    }
                } else {
                    if self.pane_overlay == Some(*win_id)
                        && self.desktop.windows[win_idx]
                            .tabs
                            .get(self.desktop.windows[win_idx].active)
                            .is_none_or(|t| t.root.count() <= 1)
                    {
                        self.pane_overlay = None;
                    }
                    if let Some(next) = self.active(win_idx)
                        && let Some(terminal) = self.terminals.get_mut(&next)
                    {
                        terminal.request_focus();
                    }
                }
                ctx.request_repaint_of(window_viewport(*win_id));
            }
        }
        if outcome.close_root {
            ctx.send_viewport_cmd_to(ViewportId::ROOT, ViewportCommand::Close);
            return true;
        }
        if let Some(code) = outcome.last_nonzero
            && self.config.terminal.notify_on_exit
        {
            self.notice = Some((format!("Shell exited ({code})."), Instant::now()));
        }
        false
    }

    fn close_window(&mut self, index: usize) {
        let window = self.desktop.windows.remove(index);
        self.focused.remove(&window.id);
        self.forget_window_ui(window.id);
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

    fn forget_window_ui(&mut self, window_id: u64) {
        self.launch_focus.remove(&window_id);
        self.window_titles.remove(&window_id);
        if self.pane_overlay == Some(window_id) {
            self.pane_overlay = None;
        }
        if self.find.as_ref().is_some_and(|f| f.window_id == window_id) {
            self.find = None;
        }
        if let Some(view) = &mut self.settings_view
            && view.window_id == window_id
        {
            if view.in_terminal {
                self.settings_view = None;
            } else {
                view.window_id = 0;
            }
        }
    }

    fn focus_pane(&mut self, window_id: u64, session: Session) {
        if let Some(terminal) = self.terminals.get_mut(&session) {
            terminal.request_focus();
        }
        self.focused.insert(window_id, session);
    }

    fn open_window(
        &mut self,
        ctx: &egui::Context,
        source: Option<&Session>,
    ) -> Result<u64, &'static str> {
        if self.desktop.windows.len() >= layout::MAX_WINDOWS {
            return Err("the graphical Teatime has reached its window limit");
        }
        let Some(id) = (1..=layout::MAX_WINDOWS as u64)
            .find(|id| self.desktop.windows.iter().all(|window| window.id != *id))
        else {
            return Err("the graphical Teatime has reached its window limit");
        };
        if !self.room_for_pane() {
            return Err("the graphical Teatime has reached its terminal view limit");
        }
        self.serial += 1;
        let mut window = Window::new(id);
        let session = new_session(None, self.serial);
        window.add(session.clone());
        self.desktop.windows.push(window);
        self.new_terminal(ctx, session, source);
        ctx.request_repaint_of(ViewportId::ROOT);
        Ok(id)
    }

    fn dispatch(&mut self, ctx: &egui::Context, ui: &Ui, index: usize, action: Action) {
        let window_id = self.desktop.windows[index].id;
        let previous_active = self.active(index);
        match action {
            Action::TabNew { host } => {
                if !self.room_for_pane() {
                    return;
                }
                self.serial += 1;
                let session = new_session(host, self.serial);
                self.desktop.windows[index].add(session.clone());
                self.focused.insert(window_id, session.clone());
                self.new_terminal(ctx, session, previous_active.as_ref());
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
            Action::TabLast => {
                self.desktop.windows[index].select_last_tab();
                self.pane_overlay = None;
            }
            Action::TabMove { direction } => {
                self.desktop.windows[index].move_active_tab(direction);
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
                let _ = self.open_window(ctx, previous_active.as_ref());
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
                if let Some(current) = &previous_active
                    && self.room_for_pane()
                {
                    let canvas = self
                        .canvas_sizes
                        .get(&window_id)
                        .copied()
                        .unwrap_or(self.desktop.windows[index].geometry.size);
                    let window = &mut self.desktop.windows[index];
                    if let Some(tab) = window.tabs.get_mut(window.active) {
                        let axis = match direction {
                            SplitDirection::Right => Axis::Horizontal,
                            SplitDirection::Down => Axis::Vertical,
                            SplitDirection::Auto => {
                                tab.root.auto_split_axis(current, canvas[0], canvas[1])
                            }
                        };
                        self.serial += 1;
                        let target_host = host.or_else(|| current.host.clone());
                        let session = new_session(target_host, self.serial);
                        tab.zoomed = None;
                        if tab.root.split(current, session.clone(), axis) {
                            self.new_terminal(ctx, session.clone(), Some(current));
                            self.focus_pane(window_id, session);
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
                    self.focus_pane(window_id, next);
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
                    self.focus_pane(window_id, next);
                }
            }
            Action::PaneFocusPrevious => {
                if let Some(current) = self.active(index)
                    && let Some(tab) = self.desktop.windows[index]
                        .tabs
                        .get(self.desktop.windows[index].active)
                    && tab.zoomed.is_none()
                    && let Some(prev) = tab.root.focus_previous(&current)
                {
                    self.focus_pane(window_id, prev);
                }
            }
            Action::PaneResize { direction } => {
                if let Some(current) = self.active(index)
                    && let Some(tab) = self.desktop.windows[index].active_tab_mut()
                    && tab.zoomed.is_none()
                {
                    tab.root.resize(&current, direction, RESIZE_STEP);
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
                    self.focus_pane(window_id, target);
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
                    self.connect(ctx, session, Launch::Attach);
                }
            }
            Action::PaneHistory => {
                if let Some(session) = self.active(index)
                    && let Some(attachment) =
                        self.terminals.get(&session).and_then(Terminal::attachment)
                {
                    let lines = self.config.terminal.scrollback_lines;
                    if lines == 0 {
                        self.notice =
                            Some(("Scrollback is disabled in Settings.".into(), Instant::now()));
                        return;
                    }
                    let connection = self.connection(session.host.as_deref());
                    let job = ReadJob {
                        id: self.next_job(),
                        window_id,
                        attachment,
                    };
                    self.popup = Some(Popup::History {
                        job,
                        text: None,
                        headline: session.name.clone(),
                    });
                    self.spawn(ctx, async move {
                        let result = async {
                            connection
                                .history(attachment.target(session.name.parse()?), lines)
                                .await
                        }
                        .await;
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
            Action::SettingsOpen => {
                let fullscreen = ctx.input(|input| input.viewport().fullscreen == Some(true));
                let in_terminal = fullscreen
                    || self
                        .settings_view
                        .as_ref()
                        .is_some_and(|view| view.in_terminal && view.window_id == window_id);
                if let Some(view) = &self.settings_view
                    && view.in_terminal
                    && view.window_id != window_id
                {
                    ctx.request_repaint_of(window_viewport(view.window_id));
                }
                self.settings_view = Some(SettingsView {
                    window_id,
                    in_terminal,
                });
            }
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
        let active = self.active(index);
        if active != previous_active
            && let Some(terminal) = active
                .as_ref()
                .and_then(|session| self.terminals.get_mut(session))
        {
            terminal.request_focus();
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
                ResultEvent::History(job, result)
                    if job.is_current(self.active_attachment(job.window_id)) =>
                {
                    if let Some(Popup::History {
                        job: pending, text, ..
                    }) = &mut self.popup
                        && *pending == job
                    {
                        *text = Some(match result {
                            Ok(history) if history.is_empty() => {
                                "There is no retained output above the visible screen.".into()
                            }
                            Ok(history) => history,
                            Err(error) => error.to_string(),
                        });
                    }
                }
                ResultEvent::Search(job, result)
                    if job.is_current(self.active_attachment(job.window_id)) =>
                {
                    if let Some(find) = &mut self.find
                        && find.job == job.id
                        && find.last_dispatched.is_some()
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
        if let Some(Popup::History { job, .. }) = &self.popup
            && !job.is_current(self.active_attachment(job.window_id))
        {
            self.popup = None;
        }
        let mut cancel_popup = false;
        let mut chosen = None;
        let mut end = None;
        let mut rename = None;
        let chrome = self.chrome;
        match &mut self.popup {
            Some(Popup::Sessions {
                window,
                host,
                entries,
                error,
            }) => {
                let subtitle = host
                    .as_deref()
                    .map(|h| format!("Server · {h}"))
                    .unwrap_or_else(|| "Local server sessions".to_owned());
                let outcome = modal_shell(
                    ctx,
                    "attach-session",
                    chrome,
                    "Attach to a session",
                    Some(&subtitle),
                    440.0,
                    |ui| {
                        egui::ScrollArea::vertical().max_height(320.0).show(
                            ui,
                            |ui| match entries {
                                Some(entries) if entries.is_empty() => {
                                    ui.add_space(12.0);
                                    ui.label(
                                        RichText::new("No active sessions on this server.")
                                            .color(chrome.text_muted),
                                    );
                                    ui.add_space(12.0);
                                }
                                Some(entries) => {
                                    for session in entries {
                                        let candidate = Session {
                                            name: session.name.to_string(),
                                            host: host.clone(),
                                        };
                                        let already_open = self.terminals.contains_key(&candidate);
                                        let desired = vec2(ui.available_width(), 36.0);
                                        let (rect, response) =
                                            ui.allocate_exact_size(desired, Sense::click());
                                        if response.hovered() {
                                            ui.painter().rect_filled(
                                                rect,
                                                CornerRadius::same(RADIUS_MD),
                                                chrome.surface_hover,
                                            );
                                        }
                                        ui.painter().circle_filled(
                                            pos2(rect.left() + 12.0, rect.center().y),
                                            3.5,
                                            if already_open {
                                                chrome.status_ok
                                            } else {
                                                chrome.text_faint
                                            },
                                        );
                                        ui.painter().text(
                                            pos2(rect.left() + 24.0, rect.center().y),
                                            Align2::LEFT_CENTER,
                                            &candidate.name,
                                            FontId::proportional(UI_TEXT_SIZE),
                                            chrome.text,
                                        );
                                        let meta = if already_open {
                                            format!("PID {}  ·  Open", session.pid)
                                        } else {
                                            format!("PID {}", session.pid)
                                        };
                                        ui.painter().text(
                                            pos2(rect.right() - 10.0, rect.center().y),
                                            Align2::RIGHT_CENTER,
                                            meta,
                                            FontId::proportional(13.0),
                                            chrome.text_muted,
                                        );
                                        if response
                                            .on_hover_cursor(egui::CursorIcon::PointingHand)
                                            .clicked()
                                        {
                                            chosen = Some((*window, candidate));
                                        }
                                    }
                                }
                                None => {
                                    ui.add_space(12.0);
                                    let msg = error.as_deref().unwrap_or("Loading sessions…");
                                    let color = if error.is_some() {
                                        chrome.status_danger
                                    } else {
                                        chrome.text_muted
                                    };
                                    ui.label(RichText::new(msg).color(color));
                                    ui.add_space(12.0);
                                }
                            },
                        );
                        ui.add_space(14.0);
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui
                                .add(secondary_button(chrome, "Cancel").min_size(vec2(82.0, 30.0)))
                                .clicked()
                            {
                                cancel_popup = true;
                            }
                        });
                    },
                );
                cancel_popup |= outcome.dismissed;
            }
            Some(Popup::History { text, headline, .. }) => {
                let contents = text.as_deref().unwrap_or("Reading retained output…");
                let subtitle = format!("Session · {headline}");
                let mut copy_clicked = false;
                let outcome = modal_shell(
                    ctx,
                    "terminal-history",
                    chrome,
                    "Terminal history",
                    Some(&subtitle),
                    680.0,
                    |ui| {
                        chrome.input_frame().show(ui, |ui| {
                            egui::ScrollArea::both().max_height(380.0).show(ui, |ui| {
                                ui.set_min_width(ui.available_width());
                                ui.label(
                                    RichText::new(contents)
                                        .monospace()
                                        .size(12.0)
                                        .color(chrome.text),
                                );
                            });
                        });
                        ui.add_space(14.0);
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui
                                .add(
                                    primary_button(chrome, "Copy history")
                                        .min_size(vec2(110.0, 30.0)),
                                )
                                .clicked()
                            {
                                copy_clicked = true;
                            }
                            if ui
                                .add(secondary_button(chrome, "Close").min_size(vec2(82.0, 30.0)))
                                .clicked()
                            {
                                cancel_popup = true;
                            }
                        });
                    },
                );
                if copy_clicked {
                    ctx.copy_text(contents.into());
                }
                cancel_popup |= outcome.dismissed;
            }
            Some(Popup::End { session, window }) => {
                let subtitle = format!(
                    "This terminates the running shell process in \"{}\".",
                    session.name
                );
                let submitted = ctx.input(|i| i.key_pressed(Key::Enter));
                let outcome = modal_shell(
                    ctx,
                    "end-session",
                    chrome,
                    "End terminal session?",
                    Some(&subtitle),
                    400.0,
                    |ui| {
                        ui.label(
                            RichText::new(
                                "To keep the shell running in the background, use Detach pane instead.",
                            )
                            .color(chrome.text_muted),
                        );
                        ui.add_space(16.0);
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui
                                .add(
                                    destructive_button(chrome, "End session")
                                        .min_size(vec2(108.0, 30.0)),
                                )
                                .clicked()
                                || submitted
                            {
                                end = Some((session.clone(), *window));
                            }
                            if ui
                                .add(secondary_button(chrome, "Cancel").min_size(vec2(82.0, 30.0)))
                                .clicked()
                            {
                                cancel_popup = true;
                            }
                        });
                    },
                );
                cancel_popup |= outcome.dismissed;
            }
            Some(Popup::RenameTab {
                window,
                draft,
                focus,
            }) => {
                let submitted = ctx.input(|i| i.key_pressed(Key::Enter));
                let outcome = modal_shell(
                    ctx,
                    "rename-tab",
                    chrome,
                    "Rename tab",
                    Some("Leave empty to restore the automatic session title."),
                    380.0,
                    |ui| {
                        let edit = ui.add(
                            egui::TextEdit::singleline(draft)
                                .hint_text("Tab title…")
                                .desired_width(ui.available_width()),
                        );
                        if *focus {
                            edit.request_focus();
                            *focus = false;
                        }
                        ui.add_space(16.0);
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui
                                .add(primary_button(chrome, "Save").min_size(vec2(82.0, 30.0)))
                                .clicked()
                                || submitted
                            {
                                rename = Some((*window, draft.clone()));
                            }
                            if ui
                                .add(secondary_button(chrome, "Cancel").min_size(vec2(82.0, 30.0)))
                                .clicked()
                            {
                                cancel_popup = true;
                            }
                        });
                    },
                );
                cancel_popup |= outcome.dismissed;
            }
            None => {}
        }
        if cancel_popup || chosen.is_some() || end.is_some() || rename.is_some() {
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
                self.connect(ctx, session, Launch::Attach);
            }
        }
        if let Some((session, index)) = end {
            let connection = self.connection(session.host.as_deref());
            let job = self.next_job();
            if let Some(window) = self.desktop.windows.get_mut(index) {
                window.detach(&session);
                self.terminals.remove(&session);
                ctx.request_repaint_of(window_viewport(window.id));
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

#[derive(Debug, PartialEq, Eq)]
enum RestoreOutcome {
    Pending,
    Keep,
    Replace,
}

fn restore_outcome(statuses: impl Iterator<Item = Status>) -> RestoreOutcome {
    let mut outcome = RestoreOutcome::Keep;
    for status in statuses {
        match status {
            Status::Connecting => outcome = RestoreOutcome::Pending,
            Status::Failed {
                missing_on_attach: true,
                ..
            } => {
                if outcome != RestoreOutcome::Pending {
                    outcome = RestoreOutcome::Replace;
                }
            }
            _ => return RestoreOutcome::Keep,
        }
    }
    outcome
}

#[derive(Debug, Default, PartialEq, Eq)]
struct ExitedReapOutcome {
    closed_windows: Vec<u64>,
    affected_windows: Vec<u64>,
    close_root: bool,
    last_nonzero: Option<i32>,
}

fn reap_exited_from_desktop(
    desktop: &mut Desktop,
    focused: &mut BTreeMap<u64, Session>,
    exited: &[(Session, i32)],
) -> ExitedReapOutcome {
    let mut outcome = ExitedReapOutcome::default();
    for (session, code) in exited {
        focused.retain(|_, active| active != session);
        let Some(win_idx) = desktop
            .windows
            .iter_mut()
            .position(|window| window.remove_session(session))
        else {
            continue;
        };
        let win_id = desktop.windows[win_idx].id;
        if desktop.windows[win_idx].tabs.is_empty() && win_idx > 0 {
            desktop.windows.remove(win_idx);
            focused.remove(&win_id);
            outcome.affected_windows.retain(|id| *id != win_id);
            outcome.closed_windows.push(win_id);
        } else {
            if !outcome.affected_windows.contains(&win_id) {
                outcome.affected_windows.push(win_id);
            }
            if !desktop.windows[win_idx].tabs.is_empty() && *code != 0 {
                outcome.last_nonzero = Some(*code);
            }
        }
    }
    if desktop.windows.len() == 1 && desktop.windows[0].tabs.is_empty() {
        outcome.close_root = true;
        outcome.last_nonzero = None;
    }
    outcome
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

fn settings_close_key(ctx: &egui::Context) -> bool {
    ctx.input_mut(|input| {
        let modifiers = egui::Modifiers::COMMAND | egui::Modifiers::SHIFT;
        input.consume_key(modifiers, Key::W)
            || input.consume_key(modifiers, Key::Q)
            || input.consume_key(egui::Modifiers::NONE, Key::Escape)
    })
}

enum ChromeIntent {
    Action(Action),
    CloseTab(usize),
}

fn sessions_menu_body(ui: &mut Ui, config: &Config, chrome: Chrome, action: &mut Option<Action>) {
    if menu_item(ui, chrome, "Attach local session…", None) {
        *action = Some(Action::SessionsPick { host: None });
        ui.close();
    }
    if !config.remote_hosts.is_empty() {
        menu_divider(ui, chrome);
        for host in &config.remote_hosts {
            ui.menu_button(&host.label, |ui| {
                if menu_item(ui, chrome, "New remote shell", None) {
                    *action = Some(Action::TabNew {
                        host: Some(host.host.clone()),
                    });
                    ui.close();
                }
                if menu_item(ui, chrome, "Split right (remote)", None) {
                    *action = Some(Action::PaneSplit {
                        direction: SplitDirection::Right,
                        host: Some(host.host.clone()),
                    });
                    ui.close();
                }
                if menu_item(ui, chrome, "Attach remote session…", None) {
                    *action = Some(Action::SessionsPick {
                        host: Some(host.host.clone()),
                    });
                    ui.close();
                }
            });
        }
    }
}

fn view_menu_body(
    ui: &mut Ui,
    hints: &BTreeMap<String, String>,
    chrome: Chrome,
    action: &mut Option<Action>,
) {
    let groups: &[&[(&str, Action)]] = &[
        &[
            ("New window", Action::WindowNew),
            ("Fullscreen", Action::WindowFullscreen),
        ],
        &[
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
            (
                "Split auto",
                Action::PaneSplit {
                    direction: SplitDirection::Auto,
                    host: None,
                },
            ),
            ("Balance panes", Action::PaneBalance),
            ("Zoom pane", Action::PaneZoom),
            ("Go to pane…", Action::PaneGoTo { index: None }),
            ("Move pane to new tab", Action::PaneMoveToNewTab),
        ],
        &[
            ("Find…", Action::FindOpen),
            ("History", Action::PaneHistory),
            ("Reconnect", Action::PaneReconnect),
        ],
        &[
            ("Rename tab…", Action::TabRename { title: None }),
            ("Close tab", Action::TabClose),
            ("Detach pane", Action::PaneClose { kill: false }),
        ],
        &[("Reload config", Action::ConfigReload)],
    ];
    for (idx, group) in groups.iter().enumerate() {
        if idx > 0 {
            menu_divider(ui, chrome);
        }
        for (label, command) in *group {
            if menu_item(ui, chrome, label, hint_for(hints, command)) {
                *action = Some(command.clone());
                ui.close();
            }
        }
    }
    menu_divider(ui, chrome);
    let end_cmd = Action::PaneClose { kill: true };
    if menu_item_destructive(ui, chrome, "End session…", hint_for(hints, &end_cmd)) {
        *action = Some(end_cmd);
        ui.close();
    }
    if menu_item(
        ui,
        chrome,
        "Close window",
        hint_for(hints, &Action::WindowClose),
    ) {
        *action = Some(Action::WindowClose);
        ui.close();
    }
}

fn tab_row_title(
    tab: &layout::Tab,
    index: usize,
    terminals: &BTreeMap<Session, Terminal>,
) -> String {
    if tab.title.is_none()
        && let Some(osc) = terminals.get(tab.root.first()).and_then(Terminal::title)
    {
        let prefix = if tab.zoomed.is_some() { "[Z] " } else { "" };
        return format!("{prefix}{osc}");
    }
    tab.display_title(index)
}

fn tab_status_color(
    tab: &layout::Tab,
    terminals: &BTreeMap<Session, Terminal>,
    chrome: Chrome,
) -> Option<Color32> {
    match terminals.get(tab.root.first()).map(Terminal::status) {
        Some(Status::Attached) => None,
        Some(Status::Connecting | Status::Reconnecting) => Some(chrome.status_warn),
        Some(Status::Exited(_)) => Some(chrome.text_faint),
        Some(Status::Failed { .. }) => Some(chrome.status_danger),
        None => None,
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_tab_item(
    ui: &mut Ui,
    index: usize,
    tab: &layout::Tab,
    is_active: bool,
    vertical: bool,
    terminals: &BTreeMap<Session, Terminal>,
    hints: &BTreeMap<String, String>,
    chrome: Chrome,
    intent: &mut Option<ChromeIntent>,
) {
    let title = tab_row_title(tab, index, terminals);
    let dot_color = tab_status_color(tab, terminals, chrome);
    let text_color = if is_active {
        chrome.text
    } else {
        chrome.text_muted
    };
    let galley = ui
        .painter()
        .layout_no_wrap(title, FontId::proportional(UI_TEXT_SIZE), text_color);
    let dot_space = if dot_color.is_some() { 13.0 } else { 0.0 };
    let desired = if vertical {
        vec2(ui.available_width().max(110.0), 28.0)
    } else {
        let w = (galley.size().x + dot_space + 38.0).clamp(76.0, 210.0);
        vec2(w, CHROME_HEIGHT - 8.0)
    };
    let (rect, response) = ui.allocate_exact_size(desired, Sense::click());
    let hovered = response.hovered() || ui.rect_contains_pointer(rect);

    // Elevated neutral pill for the active tab so `chrome.accent` stays reserved
    // for the focused split pane border instead of stacking two blue lines.
    if is_active {
        ui.painter().rect(
            rect,
            CornerRadius::same(RADIUS_SM),
            chrome.surface_raised,
            Stroke::new(1.0, chrome.edge_strong),
            StrokeKind::Inside,
        );
    } else if hovered {
        ui.painter()
            .rect_filled(rect, CornerRadius::same(RADIUS_SM), chrome.surface_hover);
    }

    let mut content_x = rect.left() + 9.0;
    if let Some(color) = dot_color {
        ui.painter()
            .circle_filled(pos2(content_x + 3.0, rect.center().y), 3.0, color);
        content_x += 12.0;
    }

    let close_rect =
        Rect::from_center_size(pos2(rect.right() - 12.0, rect.center().y), vec2(16.0, 16.0));
    let show_close = is_active || hovered;
    let text_right = if show_close {
        close_rect.left() - 4.0
    } else {
        rect.right() - 8.0
    };
    let text_clip = Rect::from_min_max(
        pos2(content_x, rect.top()),
        pos2(text_right.max(content_x), rect.bottom()),
    );
    ui.painter().with_clip_rect(text_clip).galley(
        pos2(content_x, rect.center().y - galley.size().y * 0.5),
        galley,
        text_color,
    );

    let mut closed_via_x = false;
    if show_close {
        let close_resp = ui.interact(
            close_rect,
            ui.scope_id().with(("tab-close", index)),
            Sense::click(),
        );
        if close_resp.hovered() {
            ui.painter().rect_filled(
                close_rect,
                CornerRadius::same(RADIUS_SM),
                chrome.surface_hover,
            );
        }
        ui.painter().text(
            close_rect.center(),
            Align2::CENTER_CENTER,
            "×",
            FontId::proportional(13.0),
            if close_resp.hovered() {
                chrome.text
            } else {
                chrome.text_faint
            },
        );
        if close_resp.on_hover_text("Close tab").clicked() {
            *intent = Some(ChromeIntent::CloseTab(index));
            closed_via_x = true;
        }
    }

    let response = response.on_hover_text(&tab.root.first().name);
    if !closed_via_x {
        if response.middle_clicked() {
            *intent = Some(ChromeIntent::CloseTab(index));
        } else if response.clicked() || response.secondary_clicked() {
            *intent = Some(ChromeIntent::Action(Action::TabGoto { index: index + 1 }));
        }
    }
    response.context_menu(|ui| {
        let rename_cmd = Action::TabRename { title: None };
        if menu_item(ui, chrome, "Rename tab…", hint_for(hints, &rename_cmd)) {
            *intent = Some(ChromeIntent::Action(rename_cmd));
            ui.close();
        }
        let new_cmd = Action::TabNew { host: None };
        if menu_item(ui, chrome, "New tab", hint_for(hints, &new_cmd)) {
            *intent = Some(ChromeIntent::Action(new_cmd));
            ui.close();
        }
        menu_divider(ui, chrome);
        if menu_item(ui, chrome, "Close tab", hint_for(hints, &Action::TabClose)) {
            *intent = Some(ChromeIntent::CloseTab(index));
            ui.close();
        }
    });
}

const SIDEBAR_ICON_SIZE: egui::Vec2 = vec2(16.0, 12.0);
const SIDEBAR_ICON_CORNER: u8 = 3;

fn toolbar_sidebar_button(
    ui: &mut Ui,
    chrome: Chrome,
    active: bool,
    draggable: bool,
    tip: &str,
) -> egui::Response {
    let sense = if draggable {
        Sense::click_and_drag()
    } else {
        Sense::click()
    };
    let (rect, response) = ui.allocate_exact_size(vec2(30.0, ui.spacing().interact_size.y), sense);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), tip));

    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        let hovered = response.hovered();
        let bg_fill = if active || hovered {
            chrome.surface_hover
        } else {
            Color32::TRANSPARENT
        };
        let bg_stroke = if hovered {
            Stroke::new(1.0, chrome.edge_strong)
        } else if active {
            Stroke::new(1.0, chrome.edge)
        } else {
            Stroke::NONE
        };
        painter.rect(
            rect,
            CornerRadius::same(RADIUS_SM),
            bg_fill,
            bg_stroke,
            StrokeKind::Inside,
        );

        let fg = if active || hovered {
            chrome.text
        } else {
            chrome.text_muted
        };
        let left = (rect.center().x - SIDEBAR_ICON_SIZE.x * 0.5).round();
        let top = (rect.center().y - SIDEBAR_ICON_SIZE.y * 0.5).round();
        let icon_rect = Rect::from_min_size(pos2(left, top), SIDEBAR_ICON_SIZE);
        let divider_x = icon_rect.left() + 5.5;

        if active {
            let pane_rect = Rect::from_min_max(
                pos2(icon_rect.left() + 0.5, icon_rect.top() + 0.5),
                pos2(divider_x, icon_rect.bottom() - 0.5),
            );
            painter.rect_filled(
                pane_rect,
                CornerRadius {
                    nw: SIDEBAR_ICON_CORNER - 1,
                    sw: SIDEBAR_ICON_CORNER - 1,
                    ne: 0,
                    se: 0,
                },
                fg,
            );
        }
        painter.vline(
            divider_x,
            (icon_rect.top() + 0.75)..=(icon_rect.bottom() - 0.75),
            Stroke::new(1.25, fg),
        );
        painter.rect_stroke(
            icon_rect,
            CornerRadius::same(SIDEBAR_ICON_CORNER),
            Stroke::new(1.35, fg),
            StrokeKind::Inside,
        );
    }

    response.on_hover_text(tip)
}

fn toolbar_icon_button(
    ui: &mut Ui,
    chrome: Chrome,
    icon: &str,
    active: bool,
    tip: &str,
) -> egui::Response {
    let (rect, response) =
        ui.allocate_exact_size(vec2(30.0, ui.spacing().interact_size.y), Sense::click());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), tip));

    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        painter.rect(
            rect,
            CornerRadius::same(RADIUS_SM),
            if active {
                chrome.accent_subtle
            } else {
                Color32::TRANSPARENT
            },
            ui.style().interact(&response).bg_stroke,
            StrokeKind::Inside,
        );

        // Fit the visible glyph inside the border with room for antialiasing.
        let size = rect.shrink(3.0).size().min_elem();
        let color = if active {
            chrome.accent
        } else {
            chrome.text_muted
        };
        let galley = painter.layout_no_wrap(icon.into(), FontId::proportional(size * 1.5), color);
        let bounds = galley.mesh_bounds;
        let scale = size / bounds.size().max_elem();
        let mut shape = egui::epaint::TextShape::new(pos2(0.0, 0.0), galley, color);
        shape.transform(egui::emath::TSTransform::new(
            rect.center().to_vec2() - bounds.center().to_vec2() * scale,
            scale,
        ));
        painter.add(shape);
    }

    response.on_hover_text(tip)
}

/// Ultra-compact single-row chrome bar (tabs first, quiet edge-aligned icon triggers)
/// supporting Above, Below, Left, and Right placements cleanly.
#[allow(clippy::too_many_arguments)]
fn chrome_bar(
    ui: &mut Ui,
    window: &Window,
    config: &Config,
    terminals: &BTreeMap<Session, Terminal>,
    hints: &BTreeMap<String, String>,
    chrome: Chrome,
    opacity: f32,
) -> Option<ChromeIntent> {
    let id = egui::Id::unique(("terminal-toolbar", window.id));
    let position = config.appearance.toolbar;
    let vertical = matches!(position, Toolbar::Left | Toolbar::Right);
    let panel = match position {
        Toolbar::Above => egui::Panel::top(id).exact_size(CHROME_HEIGHT),
        Toolbar::Below => egui::Panel::bottom(id).exact_size(CHROME_HEIGHT),
        Toolbar::Left => egui::Panel::left(id).exact_size(VERTICAL_CHROME_WIDTH),
        Toolbar::Right => egui::Panel::right(id).exact_size(VERTICAL_CHROME_WIDTH),
    };
    let mut intent = None;
    let panel_response = panel
        .resizable(false)
        .frame(
            Frame::new()
                .fill(with_opacity(chrome.surface, opacity))
                .inner_margin(if vertical {
                    Margin::symmetric(6, 6)
                } else {
                    Margin::symmetric(6, 4)
                }),
        )
        .show(ui, |ui| {
            let new_tab_button = |ui: &mut Ui, tip: &str| {
                ui.add(
                    egui::Button::new(RichText::new("+").size(13.0).color(chrome.text_muted))
                        .fill(Color32::TRANSPARENT)
                        .corner_radius(CornerRadius::same(RADIUS_SM))
                        .min_size(vec2(24.0, 22.0)),
                )
                .on_hover_text(tip)
            };

            if vertical {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 3.0;
                    let sb_tip = hint_for(hints, &Action::SidebarToggle)
                        .map(|h| format!("Toggle sidebar ({h})"))
                        .unwrap_or_else(|| "Toggle sidebar".to_owned());
                    let resp = toolbar_sidebar_button(
                        ui,
                        chrome,
                        window.sidebar_visible,
                        !config.window.decorations,
                        &sb_tip,
                    );
                    if !config.window.decorations && resp.drag_started() {
                        ui.ctx().send_viewport_cmd(ViewportCommand::StartDrag);
                    } else if resp.clicked() {
                        intent = Some(ChromeIntent::Action(Action::SidebarToggle));
                    }
                    let new_tip = hint_for(hints, &Action::TabNew { host: None })
                        .map(|h| format!("New tab ({h})"))
                        .unwrap_or_else(|| "New tab".to_owned());
                    if new_tab_button(ui, &new_tip).clicked() {
                        intent = Some(ChromeIntent::Action(Action::TabNew { host: None }));
                    }
                    let mut menu_action = None;
                    ui.menu_button(
                        RichText::new("S▾").size(13.0).color(chrome.text_muted),
                        |ui| sessions_menu_body(ui, config, chrome, &mut menu_action),
                    );
                    ui.menu_button(
                        RichText::new("V▾").size(13.0).color(chrome.text_muted),
                        |ui| view_menu_body(ui, hints, chrome, &mut menu_action),
                    );
                    if let Some(act) = menu_action {
                        intent = Some(ChromeIntent::Action(act));
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let settings_tip = hint_for(hints, &Action::SettingsOpen)
                            .map(|h| format!("Settings ({h})"))
                            .unwrap_or_else(|| "Settings".to_owned());
                        if toolbar_icon_button(ui, chrome, "⚙", false, &settings_tip).clicked() {
                            intent = Some(ChromeIntent::Action(Action::SettingsOpen));
                        }
                    });
                });
                ui.add_space(4.0);
                let (sep, _) =
                    ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
                ui.painter()
                    .hline(sep.x_range(), sep.center().y, chrome.hairline());
                ui.add_space(4.0);
                egui::ScrollArea::vertical()
                    .id_salt(("vertical-tabs", window.id))
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = 2.0;
                        for (index, tab) in window.tabs.iter().enumerate() {
                            draw_tab_item(
                                ui,
                                index,
                                tab,
                                index == window.active,
                                true,
                                terminals,
                                hints,
                                chrome,
                                &mut intent,
                            );
                        }
                    });
            } else {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    let sb_tip = hint_for(hints, &Action::SidebarToggle)
                        .map(|h| format!("Toggle sidebar ({h})"))
                        .unwrap_or_else(|| "Toggle sidebar".to_owned());
                    let resp = toolbar_sidebar_button(
                        ui,
                        chrome,
                        window.sidebar_visible,
                        !config.window.decorations,
                        &sb_tip,
                    );
                    if !config.window.decorations && resp.drag_started() {
                        ui.ctx().send_viewport_cmd(ViewportCommand::StartDrag);
                    } else if resp.clicked() {
                        intent = Some(ChromeIntent::Action(Action::SidebarToggle));
                    }

                    // Reserve compact space on the right for Sessions / View / Settings triggers.
                    let right_cluster_width = 166.0;
                    let tabs_max_width = (ui.available_width() - right_cluster_width).max(90.0);
                    ui.allocate_ui_with_layout(
                        vec2(tabs_max_width, CHROME_HEIGHT - 8.0),
                        Layout::left_to_right(Align::Center),
                        |ui| {
                            egui::ScrollArea::horizontal()
                                .id_salt(("horizontal-tabs", window.id))
                                .scroll_bar_visibility(
                                    egui::scroll_area::ScrollBarVisibility::AlwaysHidden,
                                )
                                .show(ui, |ui| {
                                    ui.horizontal(|ui| {
                                        ui.spacing_mut().item_spacing.x = 3.0;
                                        for (index, tab) in window.tabs.iter().enumerate() {
                                            draw_tab_item(
                                                ui,
                                                index,
                                                tab,
                                                index == window.active,
                                                false,
                                                terminals,
                                                hints,
                                                chrome,
                                                &mut intent,
                                            );
                                        }
                                        let new_tip =
                                            hint_for(hints, &Action::TabNew { host: None })
                                                .map(|h| format!("New tab ({h})"))
                                                .unwrap_or_else(|| "New tab".to_owned());
                                        if new_tab_button(ui, &new_tip).clicked() {
                                            intent = Some(ChromeIntent::Action(Action::TabNew {
                                                host: None,
                                            }));
                                        }
                                    });
                                });
                        },
                    );

                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 3.0;
                        let settings_tip = hint_for(hints, &Action::SettingsOpen)
                            .map(|h| format!("Settings ({h})"))
                            .unwrap_or_else(|| "Settings".to_owned());
                        if toolbar_icon_button(ui, chrome, "⚙", false, &settings_tip).clicked() {
                            intent = Some(ChromeIntent::Action(Action::SettingsOpen));
                        }
                        let mut menu_action = None;
                        ui.menu_button(RichText::new("View").color(chrome.text_muted), |ui| {
                            view_menu_body(ui, hints, chrome, &mut menu_action)
                        });
                        ui.menu_button(RichText::new("Sessions").color(chrome.text_muted), |ui| {
                            sessions_menu_body(ui, config, chrome, &mut menu_action)
                        });
                        if let Some(act) = menu_action {
                            intent = Some(ChromeIntent::Action(act));
                        }
                    });
                });
            }
        });

    let rect = panel_response.response.rect;
    match position {
        Toolbar::Above => draw_hairline_bottom(ui, rect, chrome.edge),
        Toolbar::Below => draw_hairline_top(ui, rect, chrome.edge),
        Toolbar::Left => draw_hairline_right(ui, rect, chrome.edge),
        Toolbar::Right => draw_hairline_left(ui, rect, chrome.edge),
    }
    intent
}

/// Subtle unobtrusive corner menu shown only when `auto_hide_tab_bar` hides the docked chrome bar.
fn hidden_chrome_trigger(
    ctx: &egui::Context,
    window_id: u64,
    canvas: Rect,
    config: &Config,
    hints: &BTreeMap<String, String>,
    chrome: Chrome,
) -> Option<Action> {
    let mut action = None;
    let pos = pos2(
        (canvas.right() - 36.0).max(canvas.left() + 6.0),
        canvas.top() + 8.0,
    );
    egui::Area::new(egui::Id::unique(("hidden-chrome-trigger", window_id)))
        .order(Order::Foreground)
        .fixed_pos(pos)
        .show(ctx, |ui| {
            Frame::new()
                .fill(chrome.surface_raised.gamma_multiply(0.82))
                .stroke(Stroke::new(1.0, chrome.edge))
                .corner_radius(CornerRadius::same(RADIUS_SM))
                .inner_margin(Margin::symmetric(4, 2))
                .show(ui, |ui| {
                    let trigger = ui.button(RichText::new("⋯").size(13.0).color(chrome.text_muted));
                    let popup_frame = Frame::popup(ui.style());
                    let max_height = ctx.content_rect().bottom()
                        - trigger.rect.bottom()
                        - popup_frame.total_margin().sum().y;
                    egui::Popup::menu(&trigger)
                        .align(egui::RectAlign::BOTTOM_END)
                        .align_alternatives(&[])
                        .frame(popup_frame)
                        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                        .show(|ui| {
                            ui.set_max_height(max_height.max(0.0));
                            for (label, command) in [
                                ("New tab", Action::TabNew { host: None }),
                                ("Toggle sidebar", Action::SidebarToggle),
                                ("Settings…", Action::SettingsOpen),
                            ] {
                                if menu_item(ui, chrome, label, hint_for(hints, &command)) {
                                    action = Some(command);
                                }
                            }
                            menu_divider(ui, chrome);
                            egui::ScrollArea::vertical().show(ui, |ui| {
                                egui::CollapsingHeader::new("Sessions")
                                    .show_background(true)
                                    .show(ui, |ui| {
                                        sessions_menu_body(ui, config, chrome, &mut action)
                                    });
                                egui::CollapsingHeader::new("View")
                                    .show_background(true)
                                    .show(ui, |ui| view_menu_body(ui, hints, chrome, &mut action));
                            });
                            if action.is_some() {
                                ui.close();
                            }
                        });
                });
        });
    action
}

/// Floating prefix chord & connection/exit pills anchored cleanly over the terminal
/// without shifting layout or resizing the PTY grid.
#[allow(clippy::too_many_arguments)]
fn floating_status_pills(
    ctx: &egui::Context,
    window_id: u64,
    canvas: Rect,
    chrome: Chrome,
    pending_prefix: Option<KeyStroke>,
    status: Option<&Status>,
    active: Option<&Session>,
    notify_on_exit: bool,
) -> Option<Action> {
    let status_info = status.and_then(|s| match s {
        Status::Attached | Status::Reconnecting => None,
        Status::Connecting => Some(("Connecting…".to_owned(), chrome.status_warn, false)),
        Status::Exited(code) if notify_on_exit => {
            Some((format!("Shell exited ({code})"), chrome.text_muted, true))
        }
        Status::Exited(_) => None,
        Status::Failed { message, .. } => Some((message.clone(), chrome.status_danger, true)),
    });
    if pending_prefix.is_none() && status_info.is_none() {
        return None;
    }
    let mut action = None;
    let anchor = pos2(
        canvas.left() + 12.0,
        (canvas.bottom() - 40.0).max(canvas.top() + 8.0),
    );
    egui::Area::new(egui::Id::unique(("floating-pills", window_id)))
        .order(Order::Foreground)
        .fixed_pos(anchor)
        .show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                if let Some(prefix) = pending_prefix {
                    Frame::new()
                        .fill(chrome.surface_raised)
                        .stroke(Stroke::new(1.0, chrome.accent))
                        .corner_radius(CornerRadius::same(RADIUS_MD))
                        .inner_margin(Margin::symmetric(10, 5))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                status_dot(ui, chrome.accent, 6.0);
                                ui.label(
                                    RichText::new(format!("PREFIX · {prefix}"))
                                        .monospace()
                                        .size(11.5)
                                        .strong()
                                        .color(chrome.text),
                                );
                            });
                        });
                }
                if let Some((text, dot, can_reconnect)) = status_info {
                    Frame::new()
                        .fill(chrome.surface_raised)
                        .stroke(Stroke::new(1.0, chrome.edge_strong))
                        .corner_radius(CornerRadius::same(RADIUS_MD))
                        .inner_margin(Margin::symmetric(10, 5))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                status_dot(ui, dot, 6.5);
                                ui.label(RichText::new(text).size(12.0).color(chrome.text))
                                    .on_hover_text(
                                        active.map_or("", |session| session.name.as_str()),
                                    );
                                if can_reconnect
                                    && ui
                                        .add(
                                            egui::Button::new(
                                                RichText::new("Reconnect")
                                                    .size(11.5)
                                                    .color(chrome.accent),
                                            )
                                            .fill(chrome.accent_subtle)
                                            .stroke(Stroke::NONE)
                                            .corner_radius(CornerRadius::same(RADIUS_SM))
                                            .min_size(vec2(68.0, 20.0)),
                                        )
                                        .clicked()
                                {
                                    action = Some(Action::PaneReconnect);
                                }
                            });
                        });
                }
            });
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
    let panel = egui::Panel::left(egui::Id::unique(("host-sidebar", window.id)))
        .exact_size(SIDEBAR_WIDTH)
        .resizable(false)
        .frame(
            Frame::new()
                .fill(with_opacity(chrome.surface, opacity))
                .inner_margin(Margin::symmetric(10, 10)),
        )
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new("Workspace")
                        .size(13.0)
                        .strong()
                        .color(chrome.text),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui
                        .add(
                            egui::Button::new(
                                RichText::new("×").size(14.0).color(chrome.text_muted),
                            )
                            .fill(Color32::TRANSPARENT)
                            .stroke(Stroke::NONE)
                            .min_size(vec2(22.0, 22.0)),
                        )
                        .on_hover_text("Hide sidebar")
                        .clicked()
                    {
                        intent = Some(SidebarIntent::Action(Action::SidebarToggle));
                    }
                });
            });
            ui.add_space(6.0);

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

            let action_icon = |ui: &mut Ui, icon: &str, tip: &str| {
                ui.add(
                    egui::Button::new(RichText::new(icon).size(12.0).color(chrome.text_muted))
                        .fill(Color32::TRANSPARENT)
                        .stroke(Stroke::NONE)
                        .corner_radius(CornerRadius::same(RADIUS_SM))
                        .min_size(vec2(20.0, 20.0)),
                )
                .on_hover_text(tip)
                .clicked()
            };

            egui::ScrollArea::vertical().show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 3.0;
                // Local host group
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new("LOCAL")
                            .size(10.5)
                            .strong()
                            .color(chrome.text_faint),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 2.0;
                        if action_icon(ui, "+", "New local tab") {
                            intent = Some(SidebarIntent::Action(Action::TabNew { host: None }));
                        }
                        if action_icon(ui, "↗", "Attach existing local session") {
                            intent =
                                Some(SidebarIntent::Action(Action::SessionsPick { host: None }));
                        }
                    });
                });
                if local_entries.is_empty() {
                    ui.label(
                        RichText::new("No open local panes")
                            .size(12.0)
                            .color(chrome.text_faint),
                    );
                } else {
                    for (tab_idx, session) in &local_entries {
                        sidebar_entry(
                            ui,
                            *tab_idx,
                            session,
                            active == Some(session),
                            terminals.get(session).map(Terminal::status),
                            chrome,
                            &mut intent,
                        );
                    }
                }

                // Remote hosts (configured + any ad-hoc open SSH/Tailscale host)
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
                    ui.add_space(12.0);
                    ui.label(
                        RichText::new("REMOTE HOSTS")
                            .size(10.5)
                            .strong()
                            .color(chrome.text_faint),
                    );
                    ui.add_space(2.0);
                }
                for (label, host) in all_hosts {
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(&label).size(12.5).strong().color(chrome.text))
                            .on_hover_text(&host);
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            ui.spacing_mut().item_spacing.x = 2.0;
                            if action_icon(ui, "+", &format!("New shell on {label}")) {
                                intent = Some(SidebarIntent::Action(Action::TabNew {
                                    host: Some(host.clone()),
                                }));
                            }
                            if action_icon(ui, "⬌", &format!("Split active pane with {label}")) {
                                intent = Some(SidebarIntent::Action(Action::PaneSplit {
                                    direction: SplitDirection::Right,
                                    host: Some(host.clone()),
                                }));
                            }
                            if action_icon(ui, "↗", &format!("Attach session on {label}")) {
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
                                chrome,
                                &mut intent,
                            );
                        }
                    } else {
                        ui.label(
                            RichText::new("No open panes")
                                .size(11.5)
                                .color(chrome.text_faint),
                        );
                    }
                }
            });
        });
    draw_hairline_right(ui, panel.response.rect, chrome.edge);
    intent
}

fn sidebar_entry(
    ui: &mut Ui,
    tab_idx: usize,
    session: &Session,
    is_active: bool,
    status: Option<Status>,
    chrome: Chrome,
    intent: &mut Option<SidebarIntent>,
) {
    let dot_color = match status {
        Some(Status::Attached) => chrome.status_ok,
        Some(Status::Connecting | Status::Reconnecting) => chrome.status_warn,
        Some(Status::Exited(_)) => chrome.text_faint,
        Some(Status::Failed { .. }) | None => chrome.status_danger,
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
    let desired = vec2(ui.available_width(), 26.0);
    let (rect, response) = ui.allocate_exact_size(desired, Sense::click());
    if is_active {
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
    ui.painter()
        .circle_filled(pos2(rect.left() + 11.0, rect.center().y), 3.0, dot_color);
    let text_color = if is_active {
        chrome.text
    } else {
        chrome.text_muted
    };
    let text_clip = Rect::from_min_max(
        pos2(rect.left() + 20.0, rect.top()),
        pos2(rect.right() - 6.0, rect.bottom()),
    );
    ui.painter().with_clip_rect(text_clip).text(
        pos2(rect.left() + 20.0, rect.center().y),
        Align2::LEFT_CENTER,
        short,
        FontId::proportional(12.5),
        text_color,
    );
    if response
        .on_hover_text(&session.name)
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .clicked()
    {
        *intent = Some(SidebarIntent::Focus(tab_idx, session.clone()));
    }
}

struct PaneView<'a> {
    #[cfg(target_os = "linux")]
    renderer: Option<&'a mut freetype::Renderer>,
    config: &'a Config,
    theme: &'a crate::config::Theme,
    opacity: f32,
    active: Option<&'a Session>,
    focused: Option<Session>,
    context_action: Option<Action>,
    open_link: Option<String>,
    terminals: &'a mut BTreeMap<Session, Terminal>,
    shortcut_hints: &'a BTreeMap<String, String>,
    chrome: Chrome,
    accept_input: bool,
    find_open: bool,
    pane_numbers: &'a BTreeMap<Session, usize>,
    search: Option<(Attachment, &'a [SearchMatch], usize)>,
    search_total_scrollback: Option<u32>,
    zoomed: bool,
    is_split: bool,
}

impl PaneView<'_> {
    fn show(&mut self, ui: &mut Ui, pane: &mut Pane, region: Rect) {
        match pane {
            Pane::Terminal(session) => {
                if let Some(terminal) = self.terminals.get_mut(session) {
                    let is_active = self.active == Some(session);
                    let style = Presentation {
                        #[cfg(target_os = "linux")]
                        batch: self.renderer.as_mut().and_then(|renderer| {
                            let terminal = &self.config.terminal;
                            renderer.batch(
                                ui.ctx(),
                                terminal.font_size,
                                terminal.line_height,
                                self.opacity,
                            )
                        }),
                        config: self.config,
                        theme: self.theme,
                        chrome: self.chrome,
                        opacity: self.opacity,
                        active: is_active,
                        accept_input: self.accept_input,
                        find_open: self.find_open && is_active,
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
                    let report_right_click = self.config.terminal.mouse_reporting
                        && self.config.terminal.mouse_reporting_right_click
                        && terminal.mouse_tracking_active();
                    let shift = ui.input(|i| i.modifiers.shift);
                    let (response, link) = terminal.show(&mut child, region, &style);
                    if response.clicked()
                        || response.middle_clicked()
                        || response.secondary_clicked()
                        || response.drag_started()
                    {
                        self.focused = Some(session.clone());
                    }
                    if self.accept_input
                        && response.clicked()
                        && ui.input(|i| i.modifiers.ctrl || i.modifiers.mac_cmd)
                        && let Some(uri) = link.as_ref().filter(|uri| terminal::is_web_link(uri))
                    {
                        self.open_link = Some(uri.clone());
                    }
                    if self.accept_input
                        && (!report_right_click || shift || response.context_menu_opened())
                    {
                        let link_id = response.id.with("context-link");
                        if response.secondary_clicked() {
                            ui.ctx().data_mut(|data| data.insert_temp(link_id, link));
                        }
                        let chrome = self.chrome;
                        let hints = self.shortcut_hints;
                        let zoomed = self.zoomed;
                        let remotes = &self.config.remote_hosts;
                        response.context_menu(|ui| {
                            ui.set_min_width(224.0);
                            if let Some(uri) = ui
                                .ctx()
                                .data(|data| data.get_temp::<Option<String>>(link_id))
                                .flatten()
                            {
                                if terminal::is_web_link(&uri)
                                    && menu_item(ui, chrome, "Open link", None)
                                {
                                    self.open_link = Some(uri.clone());
                                    ui.close();
                                }
                                if menu_item(ui, chrome, "Copy link address", None) {
                                    ui.ctx().copy_text(uri);
                                    ui.close();
                                }
                                menu_divider(ui, chrome);
                            }
                            if menu_item(
                                ui,
                                chrome,
                                "Copy",
                                hint_for(hints, &Action::ClipboardCopy),
                            ) {
                                self.context_action = Some(Action::ClipboardCopy);
                                ui.close();
                            }
                            if menu_item(
                                ui,
                                chrome,
                                "Paste",
                                hint_for(hints, &Action::ClipboardPaste),
                            ) {
                                self.context_action = Some(Action::ClipboardPaste);
                                ui.close();
                            }
                            if menu_item(ui, chrome, "Find…", hint_for(hints, &Action::FindOpen))
                            {
                                self.context_action = Some(Action::FindOpen);
                                ui.close();
                            }
                            menu_divider(ui, chrome);
                            let split_right = Action::PaneSplit {
                                direction: SplitDirection::Right,
                                host: None,
                            };
                            if menu_item(ui, chrome, "Split right", hint_for(hints, &split_right)) {
                                self.context_action = Some(split_right);
                                ui.close();
                            }
                            let split_down = Action::PaneSplit {
                                direction: SplitDirection::Down,
                                host: None,
                            };
                            if menu_item(ui, chrome, "Split down", hint_for(hints, &split_down)) {
                                self.context_action = Some(split_down);
                                ui.close();
                            }
                            let split_auto = Action::PaneSplit {
                                direction: SplitDirection::Auto,
                                host: None,
                            };
                            if menu_item(ui, chrome, "Split auto", hint_for(hints, &split_auto)) {
                                self.context_action = Some(split_auto);
                                ui.close();
                            }
                            if !remotes.is_empty() {
                                ui.menu_button("Split with remote", |ui| {
                                    for remote in remotes {
                                        if menu_item(ui, chrome, &remote.label, None) {
                                            self.context_action = Some(Action::PaneSplit {
                                                direction: SplitDirection::Right,
                                                host: Some(remote.host.clone()),
                                            });
                                            ui.close();
                                        }
                                    }
                                });
                            }
                            menu_divider(ui, chrome);
                            let zoom_label = if zoomed { "Unzoom pane" } else { "Zoom pane" };
                            if menu_item(ui, chrome, zoom_label, hint_for(hints, &Action::PaneZoom))
                            {
                                self.context_action = Some(Action::PaneZoom);
                                ui.close();
                            }
                            if menu_item(
                                ui,
                                chrome,
                                "Balance panes",
                                hint_for(hints, &Action::PaneBalance),
                            ) {
                                self.context_action = Some(Action::PaneBalance);
                                ui.close();
                            }
                            if menu_item(
                                ui,
                                chrome,
                                "Move to new tab",
                                hint_for(hints, &Action::PaneMoveToNewTab),
                            ) {
                                self.context_action = Some(Action::PaneMoveToNewTab);
                                ui.close();
                            }
                            menu_divider(ui, chrome);
                            if menu_item(
                                ui,
                                chrome,
                                "History",
                                hint_for(hints, &Action::PaneHistory),
                            ) {
                                self.context_action = Some(Action::PaneHistory);
                                ui.close();
                            }
                            if menu_item(
                                ui,
                                chrome,
                                "Reconnect",
                                hint_for(hints, &Action::PaneReconnect),
                            ) {
                                self.context_action = Some(Action::PaneReconnect);
                                ui.close();
                            }
                            let detach_cmd = Action::PaneClose { kill: false };
                            if menu_item(ui, chrome, "Detach pane", hint_for(hints, &detach_cmd)) {
                                self.context_action = Some(detach_cmd);
                                ui.close();
                            }
                            menu_divider(ui, chrome);
                            let end_cmd = Action::PaneClose { kill: true };
                            if menu_item_destructive(
                                ui,
                                chrome,
                                "End session…",
                                hint_for(hints, &end_cmd),
                            ) {
                                self.context_action = Some(end_cmd);
                                ui.close();
                            }
                        });
                        if !response.context_menu_opened() {
                            ui.ctx().data_mut(|data| {
                                data.remove::<Option<String>>(link_id);
                            });
                        }
                    }
                    // Subtle active-pane focus indicator only when multiple panes are visible.
                    if self.is_split && is_active {
                        ui.painter().hline(
                            region.x_range(),
                            region.top() + 1.0,
                            Stroke::new(2.0, self.chrome.accent),
                        );
                        ui.painter().rect_stroke(
                            region,
                            0,
                            Stroke::new(1.0, self.chrome.accent.gamma_multiply(0.35)),
                            StrokeKind::Inside,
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
                // Crisp 1px hairline visual divider with a comfortable 6px drag hit target.
                const VISUAL_GAP: f32 = 1.0;
                const HIT_WIDTH: f32 = 6.0;
                let (mut front, mut back) = (region, region);
                let (divider_rect, hit_rect) = match axis {
                    Axis::Horizontal => {
                        let boundary = (region.left() + region.width() * *share).round();
                        front.max.x = boundary;
                        back.min.x = boundary + VISUAL_GAP;
                        (
                            Rect::from_min_max(
                                pos2(boundary, region.top()),
                                pos2(boundary + VISUAL_GAP, region.bottom()),
                            ),
                            Rect::from_min_max(
                                pos2(boundary - HIT_WIDTH * 0.5, region.top()),
                                pos2(boundary + HIT_WIDTH * 0.5, region.bottom()),
                            ),
                        )
                    }
                    Axis::Vertical => {
                        let boundary = (region.top() + region.height() * *share).round();
                        front.max.y = boundary;
                        back.min.y = boundary + VISUAL_GAP;
                        (
                            Rect::from_min_max(
                                pos2(region.left(), boundary),
                                pos2(region.right(), boundary + VISUAL_GAP),
                            ),
                            Rect::from_min_max(
                                pos2(region.left(), boundary - HIT_WIDTH * 0.5),
                                pos2(region.right(), boundary + HIT_WIDTH * 0.5),
                            ),
                        )
                    }
                };
                if front.is_positive() {
                    self.show(ui, first, front);
                }
                if back.is_positive() {
                    self.show(ui, second, back);
                }
                let response = ui
                    .interact(
                        hit_rect,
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
                let divider_color = if response.dragged() || response.hovered() {
                    self.chrome.accent
                } else {
                    self.chrome.edge
                };
                ui.painter().rect_filled(divider_rect, 0, divider_color);
                if response.dragged() {
                    let delta = ui.input(|input| input.pointer.delta());
                    let proportion = match axis {
                        Axis::Horizontal => delta.x / region.width().max(1.0),
                        Axis::Vertical => delta.y / region.height().max(1.0),
                    };
                    *share = (*share + proportion).clamp(0.15, 0.85);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terminal_window_title_uses_the_focused_title_or_shell_path() {
        let shell = "/usr/bin/zsh";
        assert_eq!(terminal_window_title(Some("  Editor  "), shell), "Editor");
        assert_eq!(terminal_window_title(Some("  "), shell), shell);
        assert_eq!(terminal_window_title(None, shell), shell);
    }

    #[test]
    fn auto_hide_tab_bar_only_hides_single_tab_without_sidebar() {
        let mut config = Config::default();
        let mut win = Window::new(0);
        win.add(new_session(None, 1));

        // Default: always visible.
        assert!(should_show_chrome(&win, &config));

        // Auto-hide enabled with 1 tab and closed sidebar -> hidden for maximum viewport.
        config.appearance.auto_hide_tab_bar = true;
        assert!(!should_show_chrome(&win, &config));

        // Opening sidebar reveals chrome bar.
        win.sidebar_visible = true;
        assert!(should_show_chrome(&win, &config));

        // Closing sidebar and adding a 2nd tab reveals chrome bar.
        win.sidebar_visible = false;
        win.add(new_session(None, 2));
        assert!(should_show_chrome(&win, &config));
    }

    #[test]
    fn hidden_tab_bar_menu_keeps_settings_accessible() {
        let ctx = egui::Context::default();
        let chrome = Chrome::new(true);
        let mut config = Config::default();
        config.appearance.auto_hide_tab_bar = true;
        chrome.apply(
            &ctx,
            theme::terminal_text_transfer(selected_theme(&ctx, &config)),
        );
        ctx.style_mut_of(egui::Theme::Dark, |style| style.animation_time = 0.0);
        let canvas = Rect::from_min_size(pos2(0.0, 0.0), vec2(430.0, 320.0));
        let hints = build_shortcut_hints(&config);
        let frame = |events| {
            let mut action = None;
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(canvas),
                    events,
                    ..Default::default()
                },
                |_| action = hidden_chrome_trigger(&ctx, 0, canvas, &config, &hints, chrome),
            );
            output.textures_delta.clear();
            (output, action)
        };
        let visible_label = |output: &egui::FullOutput, label| {
            output
                .shapes
                .iter()
                .find_map(|clipped| match &clipped.shape {
                    egui::Shape::Text(text) if text.galley.text() == label => {
                        let bounds = text.visual_bounding_rect();
                        clipped
                            .clip_rect
                            .contains_rect(bounds)
                            .then(|| bounds.center())
                    }
                    _ => None,
                })
        };
        let label_pos = |output: &egui::FullOutput, label| {
            visible_label(output, label).unwrap_or_else(|| panic!("missing {label}"))
        };
        let click = |pos| {
            let button = |pressed| Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            };
            frame(vec![Event::PointerMoved(pos), button(true)]);
            let (_, action) = frame(vec![button(false)]);
            (frame(vec![]).0, action)
        };

        frame(vec![]);
        let trigger = label_pos(&frame(vec![]).0, "⋯");
        let (menu, _) = click(trigger);
        for (section, first_item) in [
            ("Sessions", "Attach local session…"),
            ("View", "New window"),
        ] {
            let (hovered, _) = frame(vec![Event::PointerMoved(label_pos(&menu, section))]);
            assert!(visible_label(&hovered, first_item).is_none());
            let (hovered, _) = frame(vec![]);
            assert!(visible_label(&hovered, first_item).is_none());
        }
        assert_eq!(
            click(label_pos(&menu, "Settings…")).1,
            Some(Action::SettingsOpen)
        );

        let (menu, _) = click(trigger);
        let (expanded, _) = click(label_pos(&menu, "View"));
        assert!(visible_label(&expanded, "New window").is_some());
        assert_eq!(
            click(label_pos(&expanded, "Settings…")).1,
            Some(Action::SettingsOpen),
        );

        let (menu, _) = click(trigger);
        let (expanded, _) = click(label_pos(&menu, "Sessions"));
        let (closed, action) = click(label_pos(&expanded, "Attach local session…"));
        assert_eq!(action, Some(Action::SessionsPick { host: None }));
        assert!(visible_label(&closed, "Settings…").is_none());
    }

    #[test]
    fn shortcut_hints_resolve_active_bindings() {
        let mut config = Config::default();
        let hints = build_shortcut_hints(&config);
        assert_eq!(
            hint_for(&hints, &Action::ClipboardCopy),
            Some("Ctrl+Shift+C")
        );
        assert_eq!(hint_for(&hints, &Action::FindOpen), Some("Ctrl+Shift+F"));
        assert_eq!(
            hint_for(&hints, &Action::SidebarToggle),
            Some("Ctrl+Shift+B")
        );
        // Direct Terminator single-chord shortcuts take priority over Prefix chords.
        assert_eq!(
            hint_for(
                &hints,
                &Action::PaneSplit {
                    direction: SplitDirection::Right,
                    host: None,
                }
            ),
            Some("Ctrl+Shift+E")
        );
        assert_eq!(
            hint_for(
                &hints,
                &Action::PaneSplit {
                    direction: SplitDirection::Down,
                    host: None,
                }
            ),
            Some("Ctrl+Shift+O")
        );
        assert_eq!(
            hint_for(
                &hints,
                &Action::PaneSplit {
                    direction: SplitDirection::Auto,
                    host: None,
                }
            ),
            Some("Ctrl+Shift+A")
        );
        assert_eq!(hint_for(&hints, &Action::PaneZoom), Some("Ctrl+Shift+X"));
        assert_eq!(
            hint_for(&hints, &Action::PaneClose { kill: false }),
            Some("Ctrl+Shift+W")
        );
        assert_eq!(hint_for(&hints, &Action::WindowClose), Some("Ctrl+Shift+Q"));
        assert_eq!(hint_for(&hints, &Action::WindowNew), Some("Ctrl+Shift+I"));
        assert_eq!(
            hint_for(&hints, &Action::TabRename { title: None }),
            Some("Ctrl+Alt+A")
        );
        assert_eq!(hint_for(&hints, &Action::PaneBalance), Some("Ctrl+B E"));

        // User custom binding overrides built-in menu hint.
        config
            .keybindings
            .bindings
            .push(crate::keybind::BindingEntry {
                keys: "Alt+Z".into(),
                action: Action::PaneZoom,
                enabled: true,
            });
        let custom_hints = build_shortcut_hints(&config);
        assert_eq!(hint_for(&custom_hints, &Action::PaneZoom), Some("Alt+Z"));
    }

    #[test]
    fn gui_keyboard_interception_dispatches_tmux_resize_and_last_tab() {
        use crate::action::Direction;

        let mut dispatcher = build_dispatcher(&Config::default());
        let now = Instant::now();
        let ctrl = egui::Modifiers {
            ctrl: true,
            ..egui::Modifiers::NONE
        };
        let key_press = |key, modifiers| Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        };

        for (key, direction) in [
            (Key::ArrowLeft, Direction::Left),
            (Key::ArrowRight, Direction::Right),
            (Key::ArrowUp, Direction::Up),
            (Key::ArrowDown, Direction::Down),
        ] {
            let mut events = vec![key_press(key, ctrl)];
            assert!(
                dispatch_egui_events(&mut dispatcher, &mut events, now)
                    .0
                    .is_empty()
            );
            assert_eq!(events, vec![key_press(key, ctrl)]);

            events.insert(0, key_press(Key::B, ctrl));
            let (actions, _) = dispatch_egui_events(&mut dispatcher, &mut events, now);
            assert_eq!(actions, vec![Action::PaneResize { direction }]);
            assert!(events.is_empty());
        }

        let mut events = vec![
            key_press(Key::B, ctrl),
            key_press(Key::L, egui::Modifiers::NONE),
            Event::Text("l".into()),
        ];
        let (actions, _) = dispatch_egui_events(&mut dispatcher, &mut events, now);
        assert_eq!(actions, vec![Action::TabLast]);
        assert!(events.is_empty());
    }

    #[test]
    fn gui_keyboard_interception_consumes_terminator_shortcuts_without_leaking() {
        use crate::action::{Direction, TabMoveDirection};

        let config = Config::default();
        let mut dispatcher = build_dispatcher(&config);
        let now = Instant::now();

        let ctrl_shift = egui::Modifiers {
            ctrl: true,
            shift: true,
            ..egui::Modifiers::NONE
        };
        let ctrl = egui::Modifiers {
            ctrl: true,
            ..egui::Modifiers::NONE
        };
        let alt = egui::Modifiers {
            alt: true,
            ..egui::Modifiers::NONE
        };
        let ctrl_alt = egui::Modifiers {
            ctrl: true,
            alt: true,
            ..egui::Modifiers::NONE
        };

        let cases: &[(Key, egui::Modifiers, Option<&str>, Action)] = &[
            (
                Key::O,
                ctrl_shift,
                Some("O"),
                Action::PaneSplit {
                    direction: SplitDirection::Down,
                    host: None,
                },
            ),
            (
                Key::E,
                ctrl_shift,
                Some("E"),
                Action::PaneSplit {
                    direction: SplitDirection::Right,
                    host: None,
                },
            ),
            (
                Key::A,
                ctrl_shift,
                Some("A"),
                Action::PaneSplit {
                    direction: SplitDirection::Auto,
                    host: None,
                },
            ),
            (
                Key::ArrowUp,
                alt,
                None,
                Action::PaneFocus {
                    direction: Direction::Up,
                },
            ),
            (Key::Tab, ctrl, None, Action::PaneFocusNext),
            (Key::Tab, ctrl_shift, None, Action::PaneFocusPrevious),
            (
                Key::ArrowRight,
                ctrl_shift,
                None,
                Action::PaneResize {
                    direction: Direction::Right,
                },
            ),
            (Key::X, ctrl_shift, Some("X"), Action::PaneZoom),
            (
                Key::W,
                ctrl_shift,
                Some("W"),
                Action::PaneClose { kill: false },
            ),
            (Key::Q, ctrl_shift, Some("Q"), Action::WindowClose),
            (Key::I, ctrl_shift, Some("I"), Action::WindowNew),
            (Key::PageDown, ctrl, None, Action::TabNext),
            (Key::PageUp, ctrl, None, Action::TabPrevious),
            (
                Key::PageDown,
                ctrl_shift,
                None,
                Action::TabMove {
                    direction: TabMoveDirection::Right,
                },
            ),
            (
                Key::PageUp,
                ctrl_shift,
                None,
                Action::TabMove {
                    direction: TabMoveDirection::Left,
                },
            ),
            (
                Key::A,
                ctrl_alt,
                Some("a"),
                Action::TabRename { title: None },
            ),
        ];

        for (key, modifiers, text, expected) in cases {
            let mut events = vec![Event::Key {
                key: *key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: *modifiers,
            }];
            if let Some(ch) = text {
                events.push(Event::Text((*ch).into()));
            }
            let (action, repaint) = dispatch_egui_events(&mut dispatcher, &mut events, now);
            assert_eq!(
                action.as_slice(),
                std::slice::from_ref(expected),
                "failed for {key:?}"
            );
            assert!(!repaint);
            assert!(
                events.is_empty(),
                "bound stroke {key:?} leaked events to terminal: {events:?}"
            );
        }

        // Unbound plain Tab passes through untouched to the terminal.
        let mut plain_tab = vec![Event::Key {
            key: Key::Tab,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }];
        let (action, _) = dispatch_egui_events(&mut dispatcher, &mut plain_tab, now);
        assert!(action.is_empty());
        assert_eq!(plain_tab.len(), 1);
    }

    #[test]
    fn pane_cycling_consumes_every_bound_press_in_a_frame() {
        let mut dispatcher = build_dispatcher(&Config::default());
        let tab = |shift| Event::Key {
            key: Key::Tab,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers {
                ctrl: true,
                shift,
                ..egui::Modifiers::NONE
            },
        };
        let mut events = vec![tab(false), tab(false), tab(true), Event::Text("x".into())];
        let (actions, _) = dispatch_egui_events(&mut dispatcher, &mut events, Instant::now());
        assert_eq!(
            actions,
            [
                Action::PaneFocusNext,
                Action::PaneFocusNext,
                Action::PaneFocusPrevious
            ]
        );
        assert_eq!(events, vec![Event::Text("x".into())]);
    }

    #[test]
    fn startup_replaces_layout_only_when_every_session_is_missing() {
        let missing = Status::Failed {
            message: "session no longer exists".into(),
            missing_on_attach: true,
        };
        let offline = Status::Failed {
            message: "could not connect to daemon".into(),
            missing_on_attach: false,
        };

        assert_eq!(
            restore_outcome([missing.clone(), missing.clone()].into_iter()),
            RestoreOutcome::Replace
        );
        assert_eq!(
            restore_outcome([Status::Connecting, missing.clone()].into_iter()),
            RestoreOutcome::Pending
        );
        assert_eq!(
            restore_outcome([missing.clone(), Status::Attached].into_iter()),
            RestoreOutcome::Keep
        );
        assert_eq!(
            restore_outcome([missing.clone(), offline].into_iter()),
            RestoreOutcome::Keep
        );
        assert_eq!(
            restore_outcome([missing, Status::Exited(0)].into_iter()),
            RestoreOutcome::Keep
        );
        assert_eq!(restore_outcome(std::iter::empty()), RestoreOutcome::Keep);
    }

    #[test]
    fn reap_exited_closes_panes_tabs_child_windows_and_last_root_window() {
        let sess = |name: &str| Session {
            name: name.into(),
            host: None,
        };
        let a = sess("a");
        let b = sess("b");
        let c = sess("c");
        let d = sess("d");

        let mut desktop = Desktop::default();
        desktop.windows[0].add(a.clone());
        assert!(
            desktop.windows[0].tabs[0]
                .root
                .split(&a, b.clone(), Axis::Horizontal)
        );
        desktop.windows[0].add(c.clone());
        let mut child = Window::new(1);
        child.add(d.clone());
        let child_id = child.id;
        desktop.windows.push(child);

        let mut focused = BTreeMap::new();
        focused.insert(0, b.clone());
        focused.insert(child_id, d.clone());

        // Exited split pane in background tab removes only that pane and reports non-zero exit.
        let out = reap_exited_from_desktop(&mut desktop, &mut focused, &[(b.clone(), 1)]);
        assert!(!out.close_root);
        assert_eq!(out.affected_windows, vec![0]);
        assert_eq!(out.last_nonzero, Some(1));
        assert!(!focused.contains_key(&0));
        assert!(matches!(&desktop.windows[0].tabs[0].root, Pane::Terminal(s) if s == &a));
        assert_eq!(desktop.windows[0].active, 1);

        // Exited active tab in root window closes that tab and keeps the remaining tab `a`.
        let out = reap_exited_from_desktop(&mut desktop, &mut focused, &[(c.clone(), 0)]);
        assert!(!out.close_root);
        assert_eq!(out.last_nonzero, None);
        assert_eq!(desktop.windows[0].tabs.len(), 1);
        assert_eq!(desktop.windows[0].active, 0);

        // Exited last pane in child window closes the child window without closing root.
        let out = reap_exited_from_desktop(&mut desktop, &mut focused, &[(d.clone(), 0)]);
        assert!(!out.close_root);
        assert_eq!(out.closed_windows, vec![child_id]);
        assert_eq!(desktop.windows.len(), 1);
        assert!(!focused.contains_key(&child_id));

        // Exited last pane in the only remaining (root) window closes the root window.
        let out = reap_exited_from_desktop(&mut desktop, &mut focused, &[(a.clone(), 0)]);
        assert!(out.close_root);
        assert!(desktop.windows[0].tabs.is_empty());
        assert_eq!(out.last_nonzero, None);
    }

    #[test]
    fn reap_exited_in_root_window_does_not_close_other_open_child_windows() {
        let a = Session {
            name: "a".into(),
            host: None,
        };
        let b = Session {
            name: "b".into(),
            host: None,
        };
        let mut desktop = Desktop::default();
        desktop.windows[0].add(a.clone());
        let mut child = Window::new(1);
        child.add(b.clone());
        let child_id = child.id;
        desktop.windows.push(child);
        let mut focused = BTreeMap::new();

        // Root window becomes empty while child window is still open -> do not close app.
        let out = reap_exited_from_desktop(&mut desktop, &mut focused, &[(a, 0)]);
        assert!(!out.close_root);
        assert!(desktop.windows[0].tabs.is_empty());
        assert_eq!(desktop.windows.len(), 2);

        // Once the child window's last shell also exits, root closes cleanly.
        let out = reap_exited_from_desktop(&mut desktop, &mut focused, &[(b, 130)]);
        assert!(out.close_root);
        assert_eq!(out.closed_windows, vec![child_id]);
        assert_eq!(desktop.windows.len(), 1);
    }

    fn visit_shapes(shapes: &[egui::Shape], f: &mut impl FnMut(&egui::Shape)) {
        for shape in shapes {
            f(shape);
            if let egui::Shape::Vec(children) = shape {
                visit_shapes(children, f);
            }
        }
    }

    #[test]
    fn chrome_bar_renders_vector_sidebar_switch_in_open_and_closed_states() {
        let ctx = egui::Context::default();
        let terminals = BTreeMap::new();
        let hints = BTreeMap::new();
        let chrome = Chrome::new(true);

        for toolbar in [Toolbar::Above, Toolbar::Left] {
            for decorations in [true, false] {
                for sidebar_visible in [false, true] {
                    let mut window = Window::new(0);
                    window.sidebar_visible = sidebar_visible;
                    let mut config = Config::default();
                    config.appearance.toolbar = toolbar;
                    config.window.decorations = decorations;

                    let mut output = ctx.run_ui(
                        egui::RawInput {
                            screen_rect: Some(Rect::from_min_size(
                                pos2(0.0, 0.0),
                                vec2(800.0, 600.0),
                            )),
                            ..Default::default()
                        },
                        |ui| {
                            let _ =
                                chrome_bar(ui, &window, &config, &terminals, &hints, chrome, 1.0);
                        },
                    );
                    output.textures_delta.clear();

                    let expected_fg = if sidebar_visible {
                        chrome.text
                    } else {
                        chrome.text_muted
                    };
                    let mut icon_outlines = 0usize;
                    let mut pane_fills = 0usize;
                    let mut divider_lines = 0usize;
                    let mut mesh_shapes = 0usize;
                    let top_level: Vec<egui::Shape> =
                        output.shapes.into_iter().map(|c| c.shape).collect();
                    visit_shapes(&top_level, &mut |shape| match shape {
                        egui::Shape::Mesh(_) => mesh_shapes += 1,
                        egui::Shape::Rect(rect) => {
                            if rect.rect.size() == SIDEBAR_ICON_SIZE
                                && rect.corner_radius == CornerRadius::same(SIDEBAR_ICON_CORNER)
                                && rect.stroke == Stroke::new(1.35, expected_fg)
                            {
                                icon_outlines += 1;
                            }
                            if rect.fill == expected_fg
                                && rect.corner_radius
                                    == (CornerRadius {
                                        nw: SIDEBAR_ICON_CORNER - 1,
                                        sw: SIDEBAR_ICON_CORNER - 1,
                                        ne: 0,
                                        se: 0,
                                    })
                            {
                                pane_fills += 1;
                            }
                        }
                        egui::Shape::LineSegment { stroke, .. }
                            if *stroke == Stroke::new(1.25, expected_fg) =>
                        {
                            divider_lines += 1;
                        }
                        _ => {}
                    });

                    assert_eq!(
                        mesh_shapes, 0,
                        "chrome bar should not render raster meshes (toolbar={toolbar:?} decorations={decorations} sidebar_visible={sidebar_visible})"
                    );
                    assert_eq!(
                        icon_outlines, 1,
                        "expected one vector sidebar outline (toolbar={toolbar:?} decorations={decorations} sidebar_visible={sidebar_visible})"
                    );
                    assert_eq!(
                        divider_lines, 1,
                        "expected one vector sidebar divider (toolbar={toolbar:?} decorations={decorations} sidebar_visible={sidebar_visible})"
                    );
                    assert_eq!(
                        pane_fills,
                        usize::from(sidebar_visible),
                        "expected filled sidebar pane only when open (toolbar={toolbar:?} decorations={decorations} sidebar_visible={sidebar_visible})"
                    );
                }
            }
        }
    }

    #[test]
    fn active_tab_renders_as_neutral_elevated_pill_without_accent_line() {
        let ctx = egui::Context::default();
        let mut window = Window::new(0);
        window.add(new_session(None, 1));
        window.add(new_session(None, 2));
        let terminals = BTreeMap::new();
        let hints = BTreeMap::new();

        for dark in [true, false] {
            let chrome = Chrome::new(dark);
            for toolbar in [
                Toolbar::Above,
                Toolbar::Below,
                Toolbar::Left,
                Toolbar::Right,
            ] {
                let mut config = Config::default();
                config.appearance.toolbar = toolbar;

                let mut output = ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(800.0, 600.0))),
                        ..Default::default()
                    },
                    |ui| {
                        let _ = chrome_bar(ui, &window, &config, &terminals, &hints, chrome, 1.0);
                    },
                );
                output.textures_delta.clear();

                let mut elevated_pills = 0usize;
                let mut accent_shapes = 0usize;
                let top_level: Vec<egui::Shape> =
                    output.shapes.into_iter().map(|c| c.shape).collect();
                visit_shapes(&top_level, &mut |shape| match shape {
                    egui::Shape::Rect(rect) => {
                        if rect.fill == chrome.surface_raised
                            && rect.stroke == Stroke::new(1.0, chrome.edge_strong)
                            && rect.corner_radius == CornerRadius::same(RADIUS_SM)
                        {
                            elevated_pills += 1;
                        }
                        if rect.fill == chrome.accent || rect.stroke.color == chrome.accent {
                            accent_shapes += 1;
                        }
                    }
                    egui::Shape::LineSegment { stroke, .. } if stroke.color == chrome.accent => {
                        accent_shapes += 1;
                    }
                    egui::Shape::Path(path)
                        if path.stroke.color == egui::epaint::ColorMode::Solid(chrome.accent) =>
                    {
                        accent_shapes += 1;
                    }
                    _ => {}
                });

                assert_eq!(
                    elevated_pills, 1,
                    "expected one elevated active tab pill for dark={dark} toolbar={toolbar:?}"
                );
                assert_eq!(
                    accent_shapes, 0,
                    "expected no accent line or fill in tab bar for dark={dark} toolbar={toolbar:?}"
                );
            }
        }
    }
}
