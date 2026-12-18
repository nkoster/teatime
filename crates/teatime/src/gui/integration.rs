use std::{
    env, fs, io,
    process::Stdio,
    sync::Arc,
    time::{Duration, Instant},
};

use eframe::egui;
use teatime_config::config::Icon;
#[cfg(any(target_os = "linux", target_os = "freebsd"))]
use teatime_unix::paths::absolute_env;
use teatime_unix::paths::user_home;
use tokio::{process::Command, runtime::Handle};

#[cfg(target_os = "linux")]
mod x11_activation;

const ORIGINAL: &[u8] = include_bytes!("../../../../packaging/linux/io.teatime.Terminal.png");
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

pub fn icon(variant: Icon) -> io::Result<Arc<egui::IconData>> {
    let mut icon = eframe::icon_data::from_png_bytes(ORIGINAL).map_err(io::Error::other)?;
    for [red, green, blue, _] in icon.rgba.as_chunks_mut::<4>().0 {
        match variant {
            Icon::Classic => break,
            Icon::Midnight => std::mem::swap(green, blue),
            Icon::Porcelain => {
                let shade = 255 - *green;
                [*red, *green, *blue] = [shade, shade.saturating_sub(12), shade.saturating_sub(23)];
            }
        }
    }
    Ok(Arc::new(icon))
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
pub fn install_desktop(variant: Icon) -> io::Result<String> {
    use image::{ExtendedColorType, ImageEncoder};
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
    let icon_name = match variant {
        Icon::Classic => "io.teatime.Terminal",
        Icon::Midnight => "io.teatime.Terminal-midnight",
        Icon::Porcelain => "io.teatime.Terminal-porcelain",
    };
    let bytes = if variant == Icon::Classic {
        ORIGINAL.to_vec()
    } else {
        let icon = icon(variant)?;
        let mut bytes = Vec::new();
        image::codecs::png::PngEncoder::new(&mut bytes)
            .write_image(
                &icon.rgba,
                icon.width,
                icon.height,
                ExtendedColorType::Rgba8,
            )
            .map_err(io::Error::other)?;
        bytes
    };
    let entry = include_str!("../../../../packaging/linux/io.teatime.Terminal.desktop")
        .replace("Exec=teatime gui", &format!("Exec=\"{escaped}\" gui"))
        .replace("Icon=io.teatime.Terminal", &format!("Icon={icon_name}"));
    install(
        &data.join(format!("icons/hicolor/128x128/apps/{icon_name}.png")),
        &bytes,
    )?;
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
    fn window_icons_decode_with_expected_dimensions_and_colors() {
        for variant in [Icon::Classic, Icon::Midnight, Icon::Porcelain] {
            let decoded = icon(variant).expect("embedded icon should decode");
            assert_eq!((decoded.width, decoded.height), (128, 128));
            assert_eq!(decoded.rgba.len(), 128 * 128 * 4);
            assert_eq!(decoded.rgba[3], 0, "corners should remain transparent");
        }

        let classic = icon(Icon::Classic).expect("classic icon should decode");
        let bg = (15 * 128 + 64) * 4;
        assert_eq!(&classic.rgba[bg..bg + 4], &[147, 51, 234, 255]);
    }
}
