//! Shared Unix transport and descriptor operations.

pub mod paths;
pub use paths::default_socket;

use std::{
    fs::{self, File},
    io::{self, Read, Write},
    mem::MaybeUninit,
    os::{
        fd::{AsRawFd, BorrowedFd},
        unix::fs::PermissionsExt,
    },
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

use teatime_protocol::Size;
use tokio::{
    io::unix::AsyncFd,
    net::{UnixListener, UnixStream},
};

pub fn effective_uid() -> u32 {
    // SAFETY: geteuid takes no arguments and accesses no Rust memory.
    unsafe { libc::geteuid() }
}

pub fn is_terminal(fd: BorrowedFd<'_>) -> bool {
    // SAFETY: isatty takes a valid open descriptor and accesses no Rust memory.
    unsafe { libc::isatty(fd.as_raw_fd()) == 1 }
}

pub fn verify_peer(stream: &UnixStream) -> io::Result<()> {
    // Tokio uses the platform's credential API, including getpeereid on BSD and macOS.
    if stream.peer_cred()?.uid() != effective_uid() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "peer UID differs from effective UID",
        ));
    }
    Ok(())
}

static SOCKET_SERIAL: AtomicU64 = AtomicU64::new(0);

struct TempSocket(Option<PathBuf>);

impl Drop for TempSocket {
    fn drop(&mut self) {
        if let Some(path) = self.0.take() {
            let _ = fs::remove_file(path);
        }
    }
}

/// Bind a Unix domain listener so `path` appears atomically with mode `0o600`.
///
/// The caller must already have verified that `path`'s parent directory is
/// private (`0o700`) and serialized replacement of `path`. Binding a temporary
/// sibling, restricting its permissions, and renaming it into place removes the
/// window between `bind(2)` and `chmod(2)` without mutating the process umask.
pub fn bind_private_socket(path: &Path) -> io::Result<UnixListener> {
    let parent = path
        .parent()
        .filter(|_| path.is_absolute())
        .ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidInput, "socket path must be absolute")
        })?;
    match fs::symlink_metadata(path) {
        Ok(_) => {
            return Err(io::Error::new(
                io::ErrorKind::AddrInUse,
                "socket path already exists",
            ));
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }

    let pid = std::process::id();
    for _ in 0..64 {
        let serial = SOCKET_SERIAL.fetch_add(1, Ordering::Relaxed);
        let temp = parent.join(format!(".s{pid:x}-{serial:x}"));
        let listener = match UnixListener::bind(&temp) {
            Ok(listener) => listener,
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::AddrInUse | io::ErrorKind::AlreadyExists
                ) =>
            {
                continue;
            }
            Err(error) => return Err(error),
        };
        let mut guard = TempSocket(Some(temp.clone()));
        fs::set_permissions(&temp, fs::Permissions::from_mode(0o600))?;
        fs::rename(&temp, path)?;
        guard.0 = None;
        return Ok(listener);
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "could not allocate temporary socket path",
    ))
}

pub fn cvt(result: libc::c_int) -> io::Result<libc::c_int> {
    if result == -1 {
        Err(io::Error::last_os_error())
    } else {
        Ok(result)
    }
}

pub fn terminal_size(fd: BorrowedFd<'_>) -> io::Result<Size> {
    let mut size = MaybeUninit::<libc::winsize>::uninit();
    // SAFETY: The kernel initializes the winsize at this writable address on success.
    let size = unsafe {
        cvt(libc::ioctl(
            fd.as_raw_fd(),
            libc::TIOCGWINSZ,
            size.as_mut_ptr(),
        ))?;
        size.assume_init()
    };
    Size::new(size.ws_row, size.ws_col)
}

/// A file whose descriptor must already have O_NONBLOCK set.
pub struct PollFile(AsyncFd<File>);

impl PollFile {
    pub fn new(file: File) -> io::Result<Self> {
        // SAFETY: File owns its descriptor, and we never replace it or close it
        // through a raw descriptor while it is registered.
        unsafe { AsyncFd::register(file) }
            .map(Self)
            .map_err(|error| error.into_parts().1)
    }

    pub fn file(&self) -> &File {
        self.0.get_ref()
    }

    pub fn try_read(&self, out: &mut [u8]) -> io::Result<usize> {
        self.file().read(out)
    }

    pub async fn read(&self, out: &mut [u8]) -> io::Result<usize> {
        loop {
            let mut ready = self.0.readable().await?;
            match ready.try_io(|fd| fd.get_ref().read(out)) {
                Ok(Err(error)) if error.kind() == io::ErrorKind::Interrupted => continue,
                Ok(result) => return result,
                Err(_) => continue,
            }
        }
    }

    pub async fn write(&self, bytes: &[u8]) -> io::Result<usize> {
        loop {
            let mut ready = self.0.writable().await?;
            match ready.try_io(|fd| fd.get_ref().write(bytes)) {
                Ok(Err(error)) if error.kind() == io::ErrorKind::Interrupted => continue,
                Ok(Ok(0)) => return Err(io::ErrorKind::WriteZero.into()),
                Ok(result) => return result,
                Err(_) => continue,
            }
        }
    }

    pub async fn write_all(&self, mut bytes: &[u8]) -> io::Result<()> {
        while !bytes.is_empty() {
            bytes = &bytes[self.write(bytes).await?..];
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::{
        fs::DirBuilder,
        os::unix::fs::{DirBuilderExt, MetadataExt, symlink},
        time::Duration,
    };

    use super::*;

    #[tokio::test]
    async fn bind_private_socket_publishes_mode_0600_atomically_and_rejects_occupied_paths() {
        let dir = std::env::temp_dir().join(format!(
            "teatime-unix-test-{}-{}",
            std::process::id(),
            SOCKET_SERIAL.fetch_add(1, Ordering::Relaxed)
        ));
        DirBuilder::new().mode(0o700).create(&dir).unwrap();

        let existing = dir.join("occupied.sock");
        fs::write(&existing, b"not a socket").unwrap();
        assert_eq!(
            bind_private_socket(&existing).unwrap_err().kind(),
            io::ErrorKind::AddrInUse
        );
        let link = dir.join("link.sock");
        symlink(&existing, &link).unwrap();
        assert_eq!(
            bind_private_socket(&link).unwrap_err().kind(),
            io::ErrorKind::AddrInUse
        );

        // Repeatedly race a connecting client against socket creation: the
        // first moment connect() succeeds, mode must already be 0o600.
        for i in 0..32 {
            let sock = dir.join(format!("race-{i}.sock"));
            let probe = sock.clone();
            let connector = tokio::spawn(async move {
                loop {
                    if let Ok(stream) = UnixStream::connect(&probe).await {
                        let mode = fs::symlink_metadata(&probe).unwrap().mode();
                        assert_eq!(mode & 0o777, 0o600);
                        return stream;
                    }
                    tokio::time::sleep(Duration::from_micros(50)).await;
                }
            });
            let listener = bind_private_socket(&sock).unwrap();
            let (accepted, client) = tokio::join!(listener.accept(), connector);
            accepted.unwrap();
            client.unwrap();
            drop(listener);
            fs::remove_file(&sock).unwrap();
        }

        // No temporary sibling sockets should remain in the directory.
        let leftover: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .filter_map(|entry| {
                let name = entry.ok()?.file_name();
                name.to_string_lossy().starts_with(".s").then_some(name)
            })
            .collect();
        assert!(leftover.is_empty(), "{leftover:?}");
        fs::remove_dir_all(&dir).unwrap();
    }
}
