use std::{
    env, fs,
    path::Path,
    process::{self, Stdio},
    time::{Duration, Instant},
};

use teatime_unix::paths::{absolute_env, user_home};
use tokio::{process::Command, task, time};
use x11rb::{
    connection::Connection,
    properties::WmClass,
    protocol::xproto::{Atom, AtomEnum, ClientMessageEvent, ConnectionExt, EventMask, Window},
    rust_connection::RustConnection,
};

x11rb::atom_manager! {
    Atoms: AtomsCookie {
        _NET_ACTIVE_WINDOW,
        _NET_CLIENT_LIST,
        _NET_WM_PID,
    }
}

const ACTIVATION_GRACE: Duration = Duration::from_millis(300);
const ACTIVATION_WINDOW: Duration = Duration::from_secs(2);

pub(super) struct Activation {
    source: Window,
    timestamp: u32,
    started: Instant,
}

impl Activation {
    pub(super) async fn capture(token: Option<&str>) -> Option<Self> {
        let (_, time) = token?.rsplit_once("_TIME")?;
        let timestamp = time.parse::<u32>().ok()?;
        if timestamp == 0 || super::is_wayland() {
            return None;
        }
        let started = Instant::now();
        task::spawn_blocking(move || {
            let display = Display::connect()?;
            let source = display.active()?;
            let pid = display.property(source, display.atoms._NET_WM_PID, AtomEnum::CARDINAL)?;
            (pid == process::id()).then_some(Self {
                source,
                timestamp,
                started,
            })
        })
        .await
        .ok()?
    }

    pub(super) async fn focus_handler(self, uri: &str) {
        if self.started.elapsed() >= ACTIVATION_WINDOW {
            return;
        }
        let scheme = if uri.starts_with("https://") {
            "x-scheme-handler/https"
        } else {
            "x-scheme-handler/http"
        };
        time::sleep(ACTIVATION_GRACE.saturating_sub(self.started.elapsed())).await;
        let source = self.source;
        let Ok(Some(display)) = task::spawn_blocking(move || {
            let display = Display::connect()?;
            (display.active() == Some(source)).then_some(display)
        })
        .await
        else {
            return;
        };
        let Ok(Ok(output)) = time::timeout(
            ACTIVATION_WINDOW.saturating_sub(self.started.elapsed()),
            Command::new("xdg-mime")
                .args(["query", "default", scheme])
                .stdin(Stdio::null())
                .stderr(Stdio::null())
                .kill_on_drop(true)
                .output(),
        )
        .await
        else {
            return;
        };
        if output.status.success()
            && let Ok(id) = String::from_utf8(output.stdout)
        {
            let _ = task::spawn_blocking(move || {
                if let Some(class) = startup_wm_class(id.trim()) {
                    display.focus_matching_window(&self, &class);
                }
            })
            .await;
        }
    }
}

struct Display {
    connection: RustConnection,
    atoms: Atoms,
    root: Window,
}

impl Display {
    fn connect() -> Option<Self> {
        let (connection, screen) = x11rb::connect(None).ok()?;
        let root = connection.setup().roots.get(screen)?.root;
        let atoms = Atoms::new(&connection).ok()?.reply().ok()?;
        Some(Self {
            connection,
            atoms,
            root,
        })
    }

    fn active(&self) -> Option<Window> {
        self.property(self.root, self.atoms._NET_ACTIVE_WINDOW, AtomEnum::WINDOW)
    }

    fn property(&self, window: Window, atom: Atom, kind: AtomEnum) -> Option<u32> {
        self.connection
            .get_property(false, window, atom, kind, 0, 1)
            .ok()?
            .reply()
            .ok()?
            .value32()?
            .next()
    }

    fn focus_matching_window(&self, activation: &Activation, class: &str) -> Option<()> {
        let windows = self
            .connection
            .get_property(
                false,
                self.root,
                self.atoms._NET_CLIENT_LIST,
                AtomEnum::WINDOW,
                0,
                4096,
            )
            .ok()?
            .reply()
            .ok()?;
        if windows.bytes_after != 0 {
            return None;
        }
        let mut matches = windows.value32()?.filter(|&window| {
            window != activation.source
                && WmClass::get(&self.connection, window)
                    .ok()
                    .and_then(|cookie| cookie.reply_unchecked().ok().flatten())
                    .is_some_and(|wm_class| {
                        [wm_class.instance(), wm_class.class()].contains(&class.as_bytes())
                    })
        });
        let window = matches.next()?;
        if matches.next().is_some()
            || activation.started.elapsed() >= ACTIVATION_WINDOW
            || self.active() != Some(activation.source)
        {
            return None;
        }
        // EWMH source 1 is an application request. The original interaction
        // timestamp and active client let the window manager apply its focus policy.
        let event = ClientMessageEvent::new(
            32,
            window,
            self.atoms._NET_ACTIVE_WINDOW,
            [1, activation.timestamp, activation.source, 0, 0],
        );
        self.connection
            .send_event(
                false,
                self.root,
                EventMask::SUBSTRUCTURE_NOTIFY | EventMask::SUBSTRUCTURE_REDIRECT,
                event,
            )
            .ok()?;
        self.connection.flush().ok()
    }
}

fn startup_wm_class(id: &str) -> Option<String> {
    if !id.ends_with(".desktop") || Path::new(id).file_name()?.to_str()? != id {
        return None;
    }
    let data_home =
        absolute_env("XDG_DATA_HOME").or_else(|| user_home().ok().map(|p| p.join(".local/share")));
    let data_dirs = env::var_os("XDG_DATA_DIRS")
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "/usr/local/share:/usr/share".into());
    let entry = data_home
        .into_iter()
        .chain(env::split_paths(&data_dirs).filter(|path| path.is_absolute()))
        .map(|dir| dir.join("applications").join(id))
        .find_map(|path| fs::read_to_string(path).ok())?;
    let mut group = "";
    for line in entry.lines().map(str::trim) {
        if let Some(name) = line.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            group = name;
        } else if group == "Desktop Entry"
            && let Some((key, value)) = line.split_once('=')
            && key.trim_end() == "StartupWMClass"
        {
            return Some(value.trim().to_owned()).filter(|value| !value.is_empty());
        }
    }
    None
}
