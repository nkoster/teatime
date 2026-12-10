use std::{env, fs, io, path::PathBuf, sync::Arc};

use eframe::egui;
use teatime_config::config::Icon;

const ORIGINAL: &[u8] = include_bytes!("../../../../packaging/linux/io.teatime.Terminal.png");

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

fn absolute_env(key: &str) -> Option<PathBuf> {
    env::var_os(key)
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
}

fn home() -> io::Result<PathBuf> {
    absolute_env("HOME").ok_or_else(|| io::Error::other("HOME has no absolute path"))
}

pub fn install_cli() -> io::Result<String> {
    let directory = home()?.join(".local/bin");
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

#[cfg(target_os = "linux")]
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

    let data =
        absolute_env("XDG_DATA_HOME").map_or_else(|| home().map(|p| p.join(".local/share")), Ok)?;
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
