use std::{
    fs::{self, DirBuilder, File, OpenOptions},
    io,
    os::{
        fd::AsRawFd,
        unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt, OpenOptionsExt, PermissionsExt},
    },
    path::{Path, PathBuf},
    time::Duration,
};

use teatime_unix::{cvt, effective_uid};
use tokio::{
    net::{UnixListener, UnixStream},
    time::timeout,
};

pub struct Socket {
    pub listener: UnixListener,
    path: PathBuf,
    identity: (u64, u64),
    _lease: File,
}

impl Socket {
    pub async fn bind(path: &Path) -> io::Result<Self> {
        let parent = path
            .parent()
            .filter(|_| path.is_absolute())
            .ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidInput, "socket path must be absolute")
            })?;
        match DirBuilder::new().mode(0o700).create(parent) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
        let directory = fs::symlink_metadata(parent)?;
        if !directory.is_dir()
            || directory.uid() != effective_uid()
            || directory.mode() & 0o077 != 0
        {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "socket directory must be private and owned by the daemon UID",
            ));
        }

        let mut lease = path.as_os_str().to_os_string();
        lease.push(".lock");
        let lease = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(lease)?;
        let metadata = lease.metadata()?;
        if !metadata.is_file() || metadata.uid() != effective_uid() || metadata.mode() & 0o077 != 0
        {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "unsafe socket lease",
            ));
        }
        // SAFETY: The lease owns the descriptor for the lifetime of the daemon.
        unsafe {
            cvt(libc::flock(
                lease.as_raw_fd(),
                libc::LOCK_EX | libc::LOCK_NB,
            ))?;
        }

        match fs::symlink_metadata(path) {
            Ok(existing)
                if existing.file_type().is_socket() && existing.uid() == effective_uid() =>
            {
                match timeout(Duration::from_secs(2), UnixStream::connect(path)).await {
                    Ok(Err(error)) if error.kind() == io::ErrorKind::ConnectionRefused => {
                        fs::remove_file(path)?
                    }
                    _ => {
                        return Err(io::Error::new(
                            io::ErrorKind::AddrInUse,
                            "socket already has a listener",
                        ));
                    }
                }
            }
            Ok(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    "socket path is occupied",
                ));
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }

        let listener = UnixListener::bind(path)?;
        let metadata = fs::symlink_metadata(path)?;
        let socket = Self {
            listener,
            path: path.to_owned(),
            identity: (metadata.dev(), metadata.ino()),
            _lease: lease,
        };
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
        Ok(socket)
    }
}

impl Drop for Socket {
    fn drop(&mut self) {
        if let Ok(metadata) = fs::symlink_metadata(&self.path)
            && (metadata.dev(), metadata.ino()) == self.identity
            && let Err(error) = fs::remove_file(&self.path)
        {
            tracing::warn!(path = %self.path.display(), %error, "could not remove socket");
        }
    }
}
