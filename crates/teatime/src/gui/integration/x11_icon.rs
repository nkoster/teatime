use std::{
    collections::HashSet,
    process,
    sync::{Arc, OnceLock},
    time::{Duration, Instant},
};

use eframe::egui;
use tokio::{runtime::Handle, sync::mpsc, task};
use x11rb::{
    connection::{Connection, RequestConnection as _},
    protocol::xproto::{Atom, AtomEnum, ConnectionExt, PropMode, Window},
    rust_connection::RustConnection,
    wrapper::ConnectionExt as _,
};

x11rb::atom_manager! {
    Atoms: AtomsCookie {
        _NET_CLIENT_LIST,
        _NET_WM_ICON,
        _NET_WM_PID,
    }
}

/// Fixed overhead in bytes for an X11 `ChangeProperty` request header.
const CHANGE_PROPERTY_HEADER_BYTES: usize = 24;
const MAX_INSPECTED_WINDOWS: u32 = 4096;
const RETRY_INTERVAL: Duration = Duration::from_millis(80);
const RETRY_WINDOW: Duration = Duration::from_secs(2);

/// Encodes one or more RGBA icons into the EWMH `_NET_WM_ICON` 32-bit CARDINAL
/// format (`[width, height, ARGB..., ...]`), stopping before `max_request_bytes`.
pub(super) fn encode_net_wm_icon(icons: &[egui::IconData], max_request_bytes: usize) -> Vec<u32> {
    let max_words =
        max_request_bytes.saturating_sub(CHANGE_PROPERTY_HEADER_BYTES) / std::mem::size_of::<u32>();
    let mut words = Vec::new();
    for icon in icons {
        let Some(pixels) = (icon.width as usize).checked_mul(icon.height as usize) else {
            continue;
        };
        if icon.rgba.len() != pixels.saturating_mul(4) {
            continue;
        }
        let Some(entry_words) = pixels.checked_add(2) else {
            continue;
        };
        if words.len().saturating_add(entry_words) > max_words {
            continue;
        }
        words.reserve(entry_words);
        words.push(icon.width);
        words.push(icon.height);
        for &[r, g, b, a] in icon.rgba.as_chunks::<4>().0 {
            // EWMH `_NET_WM_ICON` stores non-premultiplied ARGB in native 32-bit words.
            words.push(u32::from_be_bytes([a, r, g, b]));
        }
    }
    words
}

fn decoded_icons() -> Option<&'static [egui::IconData]> {
    static ICONS: OnceLock<Vec<egui::IconData>> = OnceLock::new();
    let icons = ICONS.get_or_init(|| {
        super::WINDOW_ICONS
            .iter()
            .filter_map(|bytes| eframe::icon_data::from_png_bytes(bytes).ok())
            .collect()
    });
    (!icons.is_empty()).then_some(icons.as_slice())
}

struct ScanResult {
    live: HashSet<Window>,
    updated: Vec<Window>,
}

/// Publishes the full multi-size `_NET_WM_ICON` set on every X11 top-level
/// window owned by this process so window managers and panels pick an exact
/// pre-rendered icon instead of downscaling a single bitmap.
pub(in crate::gui) struct WindowIcons {
    applied: HashSet<Window>,
    in_flight: bool,
    pending_refresh: bool,
    target_windows: usize,
    deadline: Option<Instant>,
    next_poll: Option<Instant>,
    tx: mpsc::Sender<ScanResult>,
    rx: mpsc::Receiver<ScanResult>,
}

impl Default for WindowIcons {
    fn default() -> Self {
        let (tx, rx) = mpsc::channel(4);
        Self {
            applied: HashSet::new(),
            in_flight: false,
            pending_refresh: false,
            target_windows: 0,
            deadline: None,
            next_poll: None,
            tx,
            rx,
        }
    }
}

impl WindowIcons {
    pub(in crate::gui) fn sync(
        &mut self,
        ctx: &egui::Context,
        runtime: &Handle,
        expected_windows: usize,
    ) {
        if super::is_wayland() || expected_windows == 0 || ctx.cumulative_frame_nr() == 0 {
            return;
        }

        while let Ok(result) = self.rx.try_recv() {
            self.in_flight = false;
            self.applied.retain(|window| result.live.contains(window));
            self.applied.extend(result.updated);
            if self.applied.len() >= self.target_windows {
                self.pending_refresh = false;
                self.deadline = None;
                self.next_poll = None;
            }
        }

        let now = Instant::now();
        if expected_windows != self.target_windows {
            if expected_windows > self.target_windows {
                self.pending_refresh = true;
                self.deadline = Some(now + RETRY_WINDOW);
                self.next_poll = Some(now);
            }
            self.target_windows = expected_windows;
        }

        if self.in_flight {
            return;
        }
        let Some(deadline) = self.deadline else {
            return;
        };
        if now >= deadline || (!self.pending_refresh && self.applied.len() >= self.target_windows) {
            self.pending_refresh = false;
            self.deadline = None;
            self.next_poll = None;
            return;
        }
        if let Some(next_poll) = self.next_poll
            && now < next_poll
        {
            ctx.request_repaint_after(next_poll.saturating_duration_since(now));
            return;
        }

        self.in_flight = true;
        self.next_poll = Some(now + RETRY_INTERVAL);
        ctx.request_repaint_after(RETRY_INTERVAL);

        let already_applied = Arc::new(self.applied.clone());
        let tx = self.tx.clone();
        let repaint = ctx.clone();
        runtime.spawn(async move {
            let result = task::spawn_blocking(move || apply_to_process_windows(&already_applied))
                .await
                .unwrap_or_else(|_| ScanResult {
                    live: HashSet::new(),
                    updated: Vec::new(),
                });
            let _ = tx.send(result).await;
            repaint.request_repaint_of(egui::ViewportId::ROOT);
        });
    }
}

fn apply_to_process_windows(already_applied: &HashSet<Window>) -> ScanResult {
    let mut live = HashSet::new();
    let Some(icons) = decoded_icons() else {
        return ScanResult {
            live,
            updated: Vec::new(),
        };
    };
    let Ok((connection, screen)) = x11rb::connect(None) else {
        return ScanResult {
            live,
            updated: Vec::new(),
        };
    };
    let Some(root) = connection.setup().roots.get(screen).map(|s| s.root) else {
        return ScanResult {
            live,
            updated: Vec::new(),
        };
    };
    let Some(atoms) = Atoms::new(&connection)
        .ok()
        .and_then(|cookie| cookie.reply().ok())
    else {
        return ScanResult {
            live,
            updated: Vec::new(),
        };
    };

    let data = encode_net_wm_icon(icons, connection.maximum_request_bytes());
    if data.is_empty() {
        return ScanResult {
            live,
            updated: Vec::new(),
        };
    }

    let pid = process::id();
    let candidates = candidate_windows(&connection, root, atoms._NET_CLIENT_LIST);
    let mut updated = Vec::new();
    for window in candidates {
        if window_pid(&connection, window, atoms._NET_WM_PID) != Some(pid) {
            continue;
        }
        live.insert(window);
        if already_applied.contains(&window) {
            continue;
        }
        if connection
            .change_property32(
                PropMode::REPLACE,
                window,
                atoms._NET_WM_ICON,
                AtomEnum::CARDINAL,
                &data,
            )
            .is_ok()
        {
            updated.push(window);
        }
    }
    if !updated.is_empty() {
        let _ = connection.flush();
    }
    ScanResult { live, updated }
}

fn candidate_windows(
    connection: &RustConnection,
    root: Window,
    client_list_atom: Atom,
) -> Vec<Window> {
    if let Some(reply) = connection
        .get_property(
            false,
            root,
            client_list_atom,
            AtomEnum::WINDOW,
            0,
            MAX_INSPECTED_WINDOWS,
        )
        .ok()
        .and_then(|cookie| cookie.reply().ok())
        && reply.bytes_after == 0
        && let Some(values) = reply.value32()
    {
        let list: Vec<Window> = values.collect();
        if !list.is_empty() {
            return list;
        }
    }
    connection
        .query_tree(root)
        .ok()
        .and_then(|cookie| cookie.reply().ok())
        .map(|reply| {
            reply
                .children
                .into_iter()
                .take(MAX_INSPECTED_WINDOWS as usize)
                .collect()
        })
        .unwrap_or_default()
}

fn window_pid(connection: &RustConnection, window: Window, pid_atom: Atom) -> Option<u32> {
    connection
        .get_property(false, window, pid_atom, AtomEnum::CARDINAL, 0, 1)
        .ok()?
        .reply()
        .ok()?
        .value32()?
        .next()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encode_net_wm_icon_packs_argb_in_ewmh_order() {
        let first = egui::IconData {
            rgba: vec![
                0x11, 0x22, 0x33, 0xFF, // opaque pixel
                0x93, 0x33, 0xEA, 0x80, // semi-transparent pixel
            ],
            width: 2,
            height: 1,
        };
        let second = egui::IconData {
            rgba: vec![0x00, 0xFF, 0x1E, 0x00],
            width: 1,
            height: 1,
        };

        let encoded = encode_net_wm_icon(&[first, second], 1024);
        assert_eq!(
            encoded,
            vec![2, 1, 0xFF11_2233, 0x8093_33EA, 1, 1, 0x0000_FF1E,]
        );
    }

    #[test]
    fn encode_net_wm_icon_respects_request_byte_budget() {
        let small = egui::IconData {
            rgba: [0x10, 0x20, 0x30, 0xFF].repeat(4),
            width: 2,
            height: 2,
        };
        let large = egui::IconData {
            rgba: [0xAA, 0xBB, 0xCC, 0xFF].repeat(16),
            width: 4,
            height: 4,
        };

        // 24 header bytes + (2 + 4) * 4 = 48 bytes fits `small`, but not `small` + `large`.
        let encoded = encode_net_wm_icon(&[small, large], 48);
        assert_eq!(encoded.len(), 6);
        assert_eq!(&encoded[..2], &[2, 2]);
    }

    #[test]
    fn embedded_x11_icon_set_decodes_and_encodes_all_sizes() {
        let icons = decoded_icons().expect("embedded icons should decode");
        let dims: Vec<(u32, u32)> = icons.iter().map(|i| (i.width, i.height)).collect();
        assert_eq!(
            dims,
            vec![
                (16, 16),
                (22, 22),
                (24, 24),
                (32, 32),
                (48, 48),
                (64, 64),
                (128, 128),
            ]
        );
        let encoded = encode_net_wm_icon(icons, 256 * 1024);
        let expected_words: usize = dims
            .iter()
            .map(|(w, h)| 2 + (*w as usize) * (*h as usize))
            .sum();
        assert_eq!(encoded.len(), expected_words);
    }
}
