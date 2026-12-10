use std::{env, io, path::PathBuf};

pub fn absolute_env(name: &str) -> Option<PathBuf> {
    env::var_os(name)
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
}

pub fn user_home() -> io::Result<PathBuf> {
    absolute_env("HOME").ok_or_else(|| io::Error::other("HOME has no absolute path"))
}

pub fn runtime_dir() -> PathBuf {
    absolute_env("XDG_RUNTIME_DIR")
        .map(|path| path.join("teatime"))
        .unwrap_or_else(|| PathBuf::from(format!("/tmp/teatime-{}", super::effective_uid())))
}

pub fn default_socket() -> PathBuf {
    env::var_os("TEATIME_SOCKET").map_or_else(|| runtime_dir().join("control.sock"), PathBuf::from)
}
