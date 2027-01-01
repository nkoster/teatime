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

use teatime_unix::{bind_private_socket, cvt, effective_uid, verify_peer};
use tokio::{
    net::{UnixListener, UnixStream},
    time::timeout,
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Access {
    Owner,
    Capture(u32),
    Viewer(u32),
}

pub struct Socket {
    listener: UnixListener,
    access: Access,
    path: PathBuf,
    identity: (u64, u64),
    _lease: File,
}

impl Socket {
    // Authenticate before reading any client-controlled bytes. A rejected
    // connection must not trigger the listener's error backoff.
    pub async fn accept(&self) -> io::Result<Option<(UnixStream, Access)>> {
        let (stream, _) = self.listener.accept().await?;
        let verified = match self.access {
            Access::Owner => verify_peer(&stream).is_ok(),
            Access::Capture(uid) | Access::Viewer(uid) => {
                stream.peer_cred().is_ok_and(|peer| peer.uid() == uid)
            }
        };
        Ok(verified.then_some((stream, self.access)))
    }

    pub async fn accept_optional(
        socket: Option<&Self>,
    ) -> io::Result<Option<(UnixStream, Access)>> {
        match socket {
            Some(socket) => socket.accept().await,
            None => std::future::pending().await,
        }
    }

    pub async fn bind(path: &Path, access: Access) -> io::Result<Self> {
        let restricted = access != Access::Owner;
        let parent = path
            .parent()
            .filter(|_| path.is_absolute())
            .ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidInput, "socket path must be absolute")
            })?;
        if !restricted {
            match DirBuilder::new().mode(0o700).create(parent) {
                Ok(()) => {}
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(error),
            }
        }
        let directory = fs::symlink_metadata(parent)?;
        let safe_mode = match access {
            Access::Owner => directory.mode() & 0o077 == 0,
            Access::Capture(_) | Access::Viewer(_) => {
                matches!(directory.mode() & 0o7777, 0o710 | 0o2710)
            }
        };
        if !directory.is_dir() || directory.uid() != effective_uid() || !safe_mode {
            let reason = match access {
                Access::Owner => "socket directory must be private and owned by the daemon UID",
                Access::Capture(_) | Access::Viewer(_) => {
                    "restricted socket requires a daemon-owned directory with mode 0710 or 2710"
                }
            };
            return Err(io::Error::new(io::ErrorKind::PermissionDenied, reason));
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

        // The restricted directory allows group traversal, never group writes.
        // Even a connection queued before chmod must pass the peer UID check.
        let listener = if restricted {
            UnixListener::bind(path)?
        } else {
            bind_private_socket(path)?
        };
        let metadata = fs::symlink_metadata(path)?;
        let socket = Self {
            listener,
            access,
            path: path.to_owned(),
            identity: (metadata.dev(), metadata.ino()),
            _lease: lease,
        };
        if restricted {
            if metadata.gid() != directory.gid() {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "restricted socket must inherit the directory group (use mode 2710)",
                ));
            }
            fs::set_permissions(path, fs::Permissions::from_mode(0o620))?;
        }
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
