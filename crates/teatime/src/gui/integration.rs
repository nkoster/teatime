use std::{
    env, fs, io,
    process::Stdio,
    sync::Arc,
    time::{Duration, Instant},
};

use eframe::egui;
#[cfg(any(target_os = "linux", target_os = "freebsd"))]
use teatime_unix::paths::absolute_env;
use teatime_unix::paths::user_home;
use tokio::{process::Command, runtime::Handle};

#[cfg(target_os = "linux")]
mod x11_activation;
#[cfg(any(target_os = "linux", target_os = "freebsd"))]
mod x11_icon;

#[cfg(any(target_os = "linux", target_os = "freebsd"))]
pub(super) use x11_icon::WindowIcons;

const CLASSIC_ICON: &[u8] = include_bytes!("../../../../packaging/linux/io.teatime.Terminal.png");
const ICON_16: &[u8] =
    include_bytes!("../../../../packaging/linux/icons/16x16/io.teatime.Terminal.png");
const ICON_22: &[u8] =
    include_bytes!("../../../../packaging/linux/icons/22x22/io.teatime.Terminal.png");
const ICON_24: &[u8] =
    include_bytes!("../../../../packaging/linux/icons/24x24/io.teatime.Terminal.png");
const ICON_32: &[u8] =
    include_bytes!("../../../../packaging/linux/icons/32x32/io.teatime.Terminal.png");
const ICON_48: &[u8] =
    include_bytes!("../../../../packaging/linux/icons/48x48/io.teatime.Terminal.png");
const ICON_64: &[u8] =
    include_bytes!("../../../../packaging/linux/icons/64x64/io.teatime.Terminal.png");
#[cfg(any(target_os = "linux", target_os = "freebsd"))]
const ICON_256: &[u8] =
    include_bytes!("../../../../packaging/linux/icons/256x256/io.teatime.Terminal.png");
#[cfg(any(target_os = "linux", target_os = "freebsd"))]
const ICON_512: &[u8] =
    include_bytes!("../../../../packaging/linux/icons/512x512/io.teatime.Terminal.png");
#[cfg(any(target_os = "linux", target_os = "freebsd"))]
const ICON_SVG: &[u8] = include_bytes!("../../../../packaging/linux/io.teatime.Terminal.svg");

#[cfg(any(target_os = "linux", target_os = "freebsd"))]
pub(super) const WINDOW_ICONS: &[&[u8]] = &[
    ICON_16,
    ICON_22,
    ICON_24,
    ICON_32,
    ICON_48,
    ICON_64,
    CLASSIC_ICON,
];

#[cfg(any(target_os = "linux", target_os = "freebsd"))]
const DESKTOP_ICONS: &[(&str, &[u8])] = &[
    ("icons/hicolor/16x16/apps/io.teatime.Terminal.png", ICON_16),
    ("icons/hicolor/22x22/apps/io.teatime.Terminal.png", ICON_22),
    ("icons/hicolor/24x24/apps/io.teatime.Terminal.png", ICON_24),
    ("icons/hicolor/32x32/apps/io.teatime.Terminal.png", ICON_32),
    ("icons/hicolor/48x48/apps/io.teatime.Terminal.png", ICON_48),
    ("icons/hicolor/64x64/apps/io.teatime.Terminal.png", ICON_64),
    (
        "icons/hicolor/128x128/apps/io.teatime.Terminal.png",
        CLASSIC_ICON,
    ),
    (
        "icons/hicolor/256x256/apps/io.teatime.Terminal.png",
        ICON_256,
    ),
    (
        "icons/hicolor/512x512/apps/io.teatime.Terminal.png",
        ICON_512,
    ),
    (
        "icons/hicolor/scalable/apps/io.teatime.Terminal.svg",
        ICON_SVG,
    ),
];

const ACTIVATION_TIMEOUT: Duration = Duration::from_millis(250);

#[derive(Default)]
pub(super) struct Browser {
    pending: Option<BrowserOpen>,
}

struct BrowserOpen {
    uri: String,
    deadline: Option<Instant>,
}

impl Browser {
    pub fn open(&mut self, ctx: &egui::Context, runtime: &Handle, uri: String) {
        if cfg!(target_os = "linux") && self.pending.is_none() {
            self.pending = Some(BrowserOpen {
                uri,
                deadline: None,
            });
            // Eframe exposes activation through the root frame, including after a child UI click.
            ctx.request_repaint_of(egui::ViewportId::ROOT);
        } else {
            launch_browser(runtime, uri, None);
        }
    }

    pub fn update(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame, runtime: &Handle) {
        let token = frame
            .take_activation_token()
            .filter(|token| !token.is_empty());
        let Some(pending) = &mut self.pending else {
            return;
        };
        let now = Instant::now();
        if let Some(deadline) = pending.deadline {
            if token.is_none() && now < deadline {
                return;
            }
        } else {
            frame.request_activation_token();
            pending.deadline = Some(now + ACTIVATION_TIMEOUT);
            ctx.request_repaint_after(ACTIVATION_TIMEOUT);
            return;
        }
        if let Some(pending) = self.pending.take() {
            launch_browser(runtime, pending.uri, token);
        }
    }
}

fn launch_browser(runtime: &Handle, uri: String, token: Option<String>) {
    runtime.spawn(async move {
        let mut command = browser_command(&uri, token.as_deref());
        #[cfg(target_os = "linux")]
        let (result, activation) = tokio::join!(
            command.status(),
            x11_activation::Activation::capture(token.as_deref()),
        );
        #[cfg(not(target_os = "linux"))]
        let result = command.status().await;
        match result {
            Ok(status) if status.success() =>
            {
                #[cfg(target_os = "linux")]
                if let Some(activation) = activation {
                    activation.focus_handler(&uri).await;
                }
            }
            Ok(status) => tracing::warn!(%status, "browser launcher exited unsuccessfully"),
            Err(error) => tracing::warn!(%error, "could not run browser launcher"),
        }
    });
}

fn browser_command(uri: &str, token: Option<&str>) -> Command {
    let program = if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    let mut command = Command::new(program);
    command
        .arg(uri)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    // Winit uses both variables so the receiving application's backend can pick its protocol.
    for key in ["DESKTOP_STARTUP_ID", "XDG_ACTIVATION_TOKEN"] {
        if let Some(token) = token {
            command.env(key, token);
        } else {
            command.env_remove(key);
        }
    }
    command
}

pub fn icon() -> io::Result<Arc<egui::IconData>> {
    eframe::icon_data::from_png_bytes(CLASSIC_ICON)
        .map(Arc::new)
        .map_err(io::Error::other)
}

pub fn icon_bucket_for_pixels(physical_px: u32) -> u32 {
    match physical_px {
        0..=18 => 16,
        19..=23 => 22,
        24..=28 => 24,
        29..=40 => 32,
        41..=56 => 48,
        57..=96 => 64,
        _ => 128,
    }
}

const ICON_PURPLE_BG: [f32; 3] = [147.0, 51.0, 234.0];
const TOOLBAR_ICON_GRAY_BG: [u8; 3] = [138, 145, 158];

pub fn icon_for_pixels(physical_px: u32) -> io::Result<egui::IconData> {
    let bytes = match icon_bucket_for_pixels(physical_px) {
        16 => ICON_16,
        22 => ICON_22,
        24 => ICON_24,
        32 => ICON_32,
        48 => ICON_48,
        64 => ICON_64,
        _ => CLASSIC_ICON,
    };
    eframe::icon_data::from_png_bytes(bytes).map_err(io::Error::other)
}

pub fn toolbar_icon_for_pixels(physical_px: u32) -> io::Result<egui::IconData> {
    let mut icon = icon_for_pixels(physical_px)?;
    recolor_toolbar_background(&mut icon);
    Ok(icon)
}

pub fn recolor_toolbar_background(icon: &mut egui::IconData) {
    let purple_norm_sq = ICON_PURPLE_BG[0] * ICON_PURPLE_BG[0]
        + ICON_PURPLE_BG[1] * ICON_PURPLE_BG[1]
        + ICON_PURPLE_BG[2] * ICON_PURPLE_BG[2];

    for px in icon.rgba.as_chunks_mut::<4>().0 {
        let [r, g, b, a] = *px;
        if a == 0 || b <= g {
            continue;
        }
        // Outer rounded-rectangle pixels (`a < 255`) are pure background blended over
        // transparency; opaque `b > g` pixels lie along the black-to-purple silhouette edge.
        let coverage = if a < 255 {
            1.0
        } else {
            let dot = f32::from(r) * ICON_PURPLE_BG[0]
                + f32::from(g) * ICON_PURPLE_BG[1]
                + f32::from(b) * ICON_PURPLE_BG[2];
            (dot / purple_norm_sq).clamp(0.0, 1.0)
        };
        px[0] = (f32::from(TOOLBAR_ICON_GRAY_BG[0]) * coverage).round() as u8;
        px[1] = (f32::from(TOOLBAR_ICON_GRAY_BG[1]) * coverage).round() as u8;
        px[2] = (f32::from(TOOLBAR_ICON_GRAY_BG[2]) * coverage).round() as u8;
    }
}

pub fn is_wayland() -> bool {
    cfg!(any(target_os = "linux", target_os = "freebsd"))
        && env::var_os("WAYLAND_DISPLAY").is_some()
}

pub fn desktop_transparency() -> bool {
    if is_wayland() {
        return true;
    }
    #[cfg(any(target_os = "linux", target_os = "freebsd"))]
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

pub fn install_cli() -> io::Result<String> {
    let directory = user_home()?.join(".local/bin");
    fs::create_dir_all(&directory)?;
    let link = directory.join("teatime");
    let executable = env::current_exe()?;
    if executable != link {
        match std::os::unix::fs::symlink(&executable, &link) {
            Ok(()) => {}
            Err(error)
                if error.kind() == io::ErrorKind::AlreadyExists
                    && fs::read_link(&link).is_ok_and(|target| target == executable) => {}
            Err(error) => return Err(io::Error::other(format!("{}: {error}", link.display()))),
        }
    }
    let in_path =
        env::var_os("PATH").is_some_and(|path| env::split_paths(&path).any(|p| p == directory));
    Ok(if in_path {
        format!("CLI available at {}", link.display())
    } else {
        format!(
            "CLI available at {}. Add {} to PATH to run teatime by name.",
            link.display(),
            directory.display()
        )
    })
}

#[cfg(any(target_os = "linux", target_os = "freebsd"))]
fn install_icon_file(path: &std::path::Path, contents: &[u8]) -> io::Result<()> {
    use std::io::Write;

    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    match path.symlink_metadata() {
        Ok(meta) => {
            if !meta.is_file() {
                return Err(io::Error::other(format!(
                    "{}: refusing to replace non-regular file",
                    path.display()
                )));
            }
            if meta.len() == contents.len() as u64 && fs::read(path)? == contents {
                return Ok(());
            }
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(io::Error::other(format!("{}: {error}", path.display()))),
    }

    let parent = path
        .parent()
        .ok_or_else(|| io::Error::other(format!("{}: missing parent directory", path.display())))?;
    let name = path
        .file_name()
        .and_then(|value| value.to_str())
        .unwrap_or("icon");
    let pid = std::process::id();
    for attempt in 0..32u32 {
        let staging = parent.join(format!(".{name}.{pid}.{attempt}.tmp"));
        match fs::File::create_new(&staging) {
            Ok(mut file) => {
                if let Err(error) = file.write_all(contents).and_then(|()| file.sync_all()) {
                    let _ = fs::remove_file(&staging);
                    return Err(error);
                }
                drop(file);
                if let Err(error) = fs::rename(&staging, path) {
                    let _ = fs::remove_file(&staging);
                    return Err(io::Error::other(format!("{}: {error}", path.display())));
                }
                return Ok(());
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(io::Error::other(format!("{}: {error}", staging.display()))),
        }
    }
    Err(io::Error::other(format!(
        "{}: could not create staging file",
        path.display()
    )))
}

#[cfg(any(target_os = "linux", target_os = "freebsd"))]
pub fn install_desktop() -> io::Result<String> {
    use std::{io::Write, path::Path};

    fn install(path: &Path, contents: &[u8]) -> io::Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let result = fs::File::create_new(path);
        match result {
            Ok(mut file) => {
                if let Err(error) = file.write_all(contents).and_then(|()| file.sync_all()) {
                    let _ = fs::remove_file(path);
                    return Err(error);
                }
            }
            Err(error)
                if error.kind() == io::ErrorKind::AlreadyExists
                    && path.symlink_metadata()?.is_file()
                    && path.metadata()?.len() == contents.len() as u64
                    && fs::read(path)? == contents => {}
            Err(error) => return Err(io::Error::other(format!("{}: {error}", path.display()))),
        }
        Ok(())
    }

    let data = absolute_env("XDG_DATA_HOME")
        .map_or_else(|| user_home().map(|p| p.join(".local/share")), Ok)?;
    let launcher = data.join("applications/io.teatime.Terminal.desktop");
    let executable = env::current_exe()?;
    let executable = executable
        .to_str()
        .filter(|path| !path.chars().any(char::is_control))
        .ok_or_else(|| {
            io::Error::other("the executable path cannot be stored in a desktop entry")
        })?;
    // Exec arguments are quoted after unescaping the Desktop Entry string value.
    let mut escaped = String::new();
    for ch in executable.chars() {
        match ch {
            '\\' => escaped.push_str(r"\\\\"),
            '"' | '$' | '`' => {
                escaped.push_str(r"\\");
                escaped.push(ch);
            }
            '%' => escaped.push_str("%%"),
            _ => escaped.push(ch),
        }
    }
    let entry = include_str!("../../../../packaging/linux/io.teatime.Terminal.desktop")
        .replace("Exec=teatime gui", &format!("Exec=\"{escaped}\" gui"));
    for (relative, contents) in DESKTOP_ICONS {
        install_icon_file(&data.join(relative), contents)?;
    }
    install(&launcher, entry.as_bytes())?;
    Ok(format!(
        "Desktop launcher installed at {}",
        launcher.display()
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn browser_launch_forwards_only_fresh_activation_credentials() {
        let uri = "https://example.test/?q=one&next=two";
        for token in [Some("teatime_TIME123"), None] {
            let command = browser_command(uri, token);
            let command = command.as_std();
            assert!(command.get_args().eq([uri]));
            for variable in ["DESKTOP_STARTUP_ID", "XDG_ACTIVATION_TOKEN"] {
                assert_eq!(
                    command.get_envs().find(|&(key, _)| key == variable),
                    Some((variable.as_ref(), token.map(AsRef::as_ref))),
                );
            }
        }
    }

    #[test]
    fn window_icon_uses_classic_colors_and_transparent_corners() {
        let classic = icon().expect("embedded icon should decode");
        assert_eq!((classic.width, classic.height), (128, 128));
        assert_eq!(classic.rgba.len(), 128 * 128 * 4);
        assert_eq!(classic.rgba[3], 0, "corners should remain transparent");
        let bg = (15 * 128 + 64) * 4;
        assert_eq!(&classic.rgba[bg..bg + 4], &[147, 51, 234, 255]);
    }

    #[test]
    fn icon_for_pixels_selects_matching_optically_tuned_size() {
        for (requested, expected) in [
            (16, 16),
            (22, 22),
            (24, 24),
            (32, 32),
            (44, 48),
            (64, 64),
            (128, 128),
        ] {
            let decoded = icon_for_pixels(requested).expect("bucket icon should decode");
            assert_eq!((decoded.width, decoded.height), (expected, expected));
        }
    }

    #[test]
    fn toolbar_icon_uses_gray_background_while_preserving_teapot_and_prompt() {
        let gray_tile = [
            TOOLBAR_ICON_GRAY_BG[0],
            TOOLBAR_ICON_GRAY_BG[1],
            TOOLBAR_ICON_GRAY_BG[2],
            255,
        ];
        for size in [16, 22, 24, 32, 48, 64, 128] {
            let decoded = toolbar_icon_for_pixels(size).expect("toolbar icon should decode");
            assert_eq!((decoded.width, decoded.height), (size, size));
            assert_eq!(
                decoded.rgba[3], 0,
                "{size}x{size} toolbar icon corner should remain transparent"
            );
            let mut has_gray = false;
            let mut has_purple = false;
            let mut has_black = false;
            let mut has_green = false;
            for &px in decoded.rgba.as_chunks::<4>().0 {
                if px == gray_tile {
                    has_gray = true;
                } else if px == [147, 51, 234, 255]
                    || (px[3] > 0 && px[2].saturating_sub(px[1]) > 20)
                {
                    has_purple = true;
                } else if px == [0, 0, 0, 255] {
                    has_black = true;
                } else if px[3] == 255 && px[1] >= 200 && px[0] <= 60 && px[2] <= 60 {
                    has_green = true;
                }
            }
            assert!(
                has_gray,
                "{size}x{size} toolbar icon should contain gray tile"
            );
            assert!(
                !has_purple,
                "{size}x{size} toolbar icon should not contain purple background pixels"
            );
            assert!(
                has_black,
                "{size}x{size} toolbar icon should preserve black teapot"
            );
            assert!(
                has_green,
                "{size}x{size} toolbar icon should preserve green prompt"
            );
        }
    }

    #[cfg(any(target_os = "linux", target_os = "freebsd"))]
    #[test]
    fn desktop_icon_set_has_expected_sizes_and_brand_colors() {
        let expected = [
            (16, ICON_16),
            (22, ICON_22),
            (24, ICON_24),
            (32, ICON_32),
            (48, ICON_48),
            (64, ICON_64),
            (128, CLASSIC_ICON),
            (256, ICON_256),
            (512, ICON_512),
        ];
        for (size, bytes) in expected {
            let decoded = eframe::icon_data::from_png_bytes(bytes)
                .unwrap_or_else(|error| panic!("{size}x{size} icon should decode: {error}"));
            assert_eq!((decoded.width, decoded.height), (size, size));
            assert_eq!(
                decoded.rgba[3], 0,
                "{size}x{size} top-left corner should remain transparent"
            );
            let mut has_purple = false;
            let mut has_black = false;
            let mut has_green = false;
            for &px in decoded.rgba.as_chunks::<4>().0 {
                if px == [147, 51, 234, 255] {
                    has_purple = true;
                } else if px == [0, 0, 0, 255] {
                    has_black = true;
                } else if px[3] == 255 && px[1] >= 200 && px[0] <= 60 && px[2] <= 60 {
                    has_green = true;
                }
            }
            assert!(has_purple, "{size}x{size} icon should contain purple tile");
            assert!(has_black, "{size}x{size} icon should contain black teapot");
            assert!(has_green, "{size}x{size} icon should contain green prompt");
        }
        let svg = std::str::from_utf8(ICON_SVG).expect("SVG icon should be valid UTF-8");
        assert!(svg.contains("<svg") && svg.contains("#9333EA"));
    }

    #[cfg(any(target_os = "linux", target_os = "freebsd"))]
    #[test]
    fn install_icon_file_updates_existing_and_refuses_symlinks() {
        let root = std::env::temp_dir().join(format!(
            "teatime-icon-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let target = root.join("icons/hicolor/16x16/apps/io.teatime.Terminal.png");
        install_icon_file(&target, b"old-icon").expect("initial install should succeed");
        assert_eq!(fs::read(&target).unwrap(), b"old-icon");

        install_icon_file(&target, b"new-icon").expect("updating regular icon should succeed");
        assert_eq!(fs::read(&target).unwrap(), b"new-icon");

        let link = root.join("symlink.png");
        std::os::unix::fs::symlink(&target, &link).expect("symlink creation should succeed");
        let err = install_icon_file(&link, b"evil").expect_err("symlink replacement must fail");
        assert!(err.to_string().contains("non-regular file"));
        assert_eq!(fs::read(&target).unwrap(), b"new-icon");

        let _ = fs::remove_dir_all(&root);
    }
}
