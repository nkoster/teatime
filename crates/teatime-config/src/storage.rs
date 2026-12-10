use std::{
    env,
    fs::{self, DirBuilder, File, OpenOptions},
    io::{self, Read, Write},
    os::{
        fd::AsRawFd,
        unix::fs::{DirBuilderExt, OpenOptionsExt},
    },
    path::{Path, PathBuf},
    sync::atomic::{AtomicU32, Ordering},
};

use serde::{Serialize, de::DeserializeOwned};

const DOCUMENT_LIMIT: u64 = 512 * 1024;
static TEMP_ID: AtomicU32 = AtomicU32::new(0);

#[derive(Clone)]
pub struct Paths {
    pub config: PathBuf,
    pub state: PathBuf,
    pub cache: PathBuf,
}

impl Paths {
    pub fn discover() -> io::Result<Self> {
        Self::from_env(env::var_os)
    }

    fn from_env(get: impl Fn(&'static str) -> Option<std::ffi::OsString>) -> io::Result<Self> {
        let absolute = |name| {
            get(name)
                .map(PathBuf::from)
                .filter(|path| path.is_absolute())
        };
        let base = |variable, fallback| {
            absolute(variable)
                .or_else(|| absolute("HOME").map(|home| home.join(fallback)))
                .map(|path| path.join("teatime"))
                .ok_or_else(|| {
                    io::Error::other(format!("{variable} and HOME have no absolute path"))
                })
        };
        Ok(Self {
            config: base("XDG_CONFIG_HOME", ".config")?,
            state: base("XDG_STATE_HOME", ".local/state")?,
            cache: base("XDG_CACHE_HOME", ".cache")?,
        })
    }

    pub fn config_file(&self) -> PathBuf {
        self.config.join("config.json")
    }

    pub fn lua_file(&self) -> PathBuf {
        self.config.join("init.lua")
    }

    pub fn desktop_file(&self) -> PathBuf {
        self.state.join("desktop.json")
    }
}

pub fn private_dir(path: &Path) -> io::Result<()> {
    DirBuilder::new().mode(0o700).recursive(true).create(path)
}

pub fn read<T: DeserializeOwned>(path: &Path) -> io::Result<Option<T>> {
    let Some(bytes) = read_bytes(path)? else {
        return Ok(None);
    };
    serde_json::from_slice(&bytes)
        .map(Some)
        .map_err(io::Error::other)
}

pub(crate) fn read_bytes(path: &Path) -> io::Result<Option<Vec<u8>>> {
    let file = match OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(path)
    {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    if !file.metadata()?.is_file() {
        return Err(teatime_protocol::invalid(
            "expected a regular configuration file",
        ));
    }
    let mut bytes = Vec::new();
    file.take(DOCUMENT_LIMIT + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > DOCUMENT_LIMIT {
        return Err(teatime_protocol::invalid(
            "configuration document exceeds 512 KiB",
        ));
    }
    Ok(Some(bytes))
}

pub fn write(path: &Path, value: &impl Serialize) -> io::Result<()> {
    let mut bytes = serde_json::to_vec_pretty(value)?;
    bytes.push(b'\n');
    write_bytes(path, &bytes)
}

pub fn write_bytes(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let parent = parent(path)?;
    if bytes.len() as u64 > DOCUMENT_LIMIT {
        return Err(teatime_protocol::invalid(
            "configuration document exceeds 512 KiB",
        ));
    }
    private_dir(parent)?;
    let (temporary, mut file) = loop {
        let serial = TEMP_ID.fetch_add(1, Ordering::Relaxed);
        let temporary = parent.join(format!(".teatime-{}-{serial}.tmp", std::process::id()));
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&temporary)
        {
            Ok(file) => break (temporary, file),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    };
    let result = (|| {
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&temporary, path)?;
        File::open(parent)?.sync_all()
    })();
    if result.is_err() {
        let _ = fs::remove_file(temporary);
    }
    result
}

pub fn lock(path: &Path) -> io::Result<File> {
    private_dir(parent(path)?)?;
    let mut name = path.as_os_str().to_os_string();
    name.push(".lock");
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(name)?;
    if !file.metadata()?.is_file() {
        return Err(teatime_protocol::invalid("invalid configuration lock file"));
    }
    // SAFETY: The live descriptor is held by the returned File for the update.
    unsafe {
        teatime_unix::cvt(libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB))?;
    }
    Ok(file)
}

fn parent(path: &Path) -> io::Result<&Path> {
    path.parent()
        .map(|parent| {
            if parent.as_os_str().is_empty() {
                Path::new(".")
            } else {
                parent
            }
        })
        .ok_or_else(|| teatime_protocol::invalid("expected a file path"))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    pub(crate) struct Temp(pub PathBuf);

    impl Temp {
        pub fn new() -> Self {
            loop {
                let id = TEMP_ID.fetch_add(1, Ordering::Relaxed);
                let path =
                    env::temp_dir().join(format!("teatime-storage-{}-{id}", std::process::id()));
                match DirBuilder::new().mode(0o700).create(&path) {
                    Ok(()) => return Self(path),
                    Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                    Err(error) => panic!("could not create fixture: {error}"),
                }
            }
        }

        pub fn paths(&self) -> Paths {
            Paths {
                config: self.0.join("config"),
                state: self.0.join("state"),
                cache: self.0.join("cache"),
            }
        }
    }

    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn resolves_xdg_paths_and_ignores_relative_values() {
        let paths = Paths::from_env(|key| match key {
            "HOME" => Some("/home/testing".into()),
            "XDG_STATE_HOME" => Some("/state".into()),
            "XDG_CONFIG_HOME" => Some("relative".into()),
            _ => None,
        })
        .unwrap();
        assert_eq!(paths.config, Path::new("/home/testing/.config/teatime"));
        assert_eq!(paths.state, Path::new("/state/teatime"));
        assert_eq!(paths.cache, Path::new("/home/testing/.cache/teatime"));
    }

    #[test]
    fn replacement_is_atomic_and_private() {
        let temp = Temp::new();
        let path = temp.0.join("settings.json");
        write(&path, &"before").unwrap();
        let mut old = File::open(&path).unwrap();
        write(&path, &"after").unwrap();
        let mut original = String::new();
        old.read_to_string(&mut original).unwrap();
        assert_eq!(original, "\"before\"\n");
        assert_eq!(read::<String>(&path).unwrap().as_deref(), Some("after"));
        assert_eq!(
            fs::metadata(path).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
}
