//! Desktop startup, shared application state and native viewport lifecycle.

mod actions;
mod ascii_logo;
mod box_drawing;
mod chrome;
mod dialogs;
mod fonts;
#[cfg(target_os = "linux")]
mod freetype;
mod instance;
mod integration;
mod layout;
mod panes;
mod preferences;
mod sessions;
mod settings;
mod shortcuts;
mod sidebar;
mod terminal;
mod theme;
mod window;

use std::{
    collections::BTreeMap,
    io,
    path::PathBuf,
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

use eframe::egui::{self, Ui, ViewportBuilder, ViewportCommand, ViewportId};
use teatime_config::lua::Layer;
use teatime_protocol::Name;
use tokio::{runtime::Runtime, sync::mpsc};

use crate::{
    action::Action,
    client::SessionListing,
    config::Config,
    control::{ClientMeta, ControlCommand, ControlServer, clients_dir},
    keybind::KeyDispatcher,
    socket_for,
    storage::Paths,
};
use fonts::{SystemFonts, read_font};
use layout::{Desktop, Geometry, Session};
use preferences::{PreferenceWatcher, settings_close_key};
use sessions::{RestoreOutcome, restore_outcome};
use settings::Settings;
use shortcuts::{build_dispatcher, build_shortcut_hints};
use terminal::{Attachment, Launch, ServerSearchResults, Terminal, with_opacity};
use theme::Chrome;

const APP_ID: &str = "io.teatime.Terminal";
const APP_TITLE: &str = "Teatime";
const SETTINGS_TITLE: &str = "Teatime Settings";

const LAUNCH_FOCUS_TIMEOUT: Duration = Duration::from_secs(2);

pub fn run(
    socket: Option<PathBuf>,
    settings_only: bool,
    client_label: Option<String>,
    timeout: Duration,
) -> io::Result<()> {
    let paths = Paths::discover()?;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    // Take the baseline before loading so edits during startup are detected.
    let (watcher, preference_changes) = runtime.block_on(PreferenceWatcher::new(&paths));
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
        preference_changes,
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
        pane_drags: BTreeMap::new(),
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
            creation
                .egui_ctx
                .add_glyph_rasterizer(fonts::emoji_rasterizer());
            app.apply_style(&creation.egui_ctx);
            app.runtime.spawn(watcher.run(creation.egui_ctx.clone()));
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
        entries: Option<SessionListing>,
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
    RenameSession {
        session: Session,
        draft: String,
        error: Option<String>,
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
    Sessions(u64, io::Result<SessionListing>),
    History(ReadJob, io::Result<String>),
    Search(ReadJob, io::Result<ServerSearchResults>),
    End(u64, io::Result<()>),
    Rename(u64, Session, Name, io::Result<()>),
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
    preference_changes: mpsc::Receiver<()>,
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
    pane_drags: BTreeMap<u64, panes::PaneDrag>,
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

fn settings_viewport() -> ViewportId {
    ViewportId::from_hash_of("teatime-settings")
}

enum ChildView {
    Terminal(u64),
    Settings,
}

// egui accumulates wheel motion before widgets see individual events. A NaN
// can poison the accumulator and trigger a debug assertion during that pass.
fn filter_wheel_motion(input: &mut egui::RawInput) {
    input.events.retain(
        |event| !matches!(event, egui::Event::MouseWheel { delta, .. } if !delta.is_finite()),
    );
}

impl eframe::App for DesktopApp {
    fn raw_input_hook(&mut self, _ctx: &egui::Context, input: &mut egui::RawInput) {
        filter_wheel_motion(input);
    }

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
            && (!app.control_rx.is_empty() || app.preferences_pending())
        {
            // Actions and preference changes can affect visible child windows.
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
        if self.preferences_pending() {
            self.reload_preferences(&ctx);
        }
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
        self.sync_resolved_sessions();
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
            children.push((settings_viewport(), builder, ChildView::Settings));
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
