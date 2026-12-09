//! Shared Unix transport and descriptor operations.

use std::{
    env,
    fs::File,
    io::{self, Read, Write},
    mem::MaybeUninit,
    os::fd::{AsRawFd, BorrowedFd},
    path::PathBuf,
};

use teatime_protocol::Size;
use tokio::{io::unix::AsyncFd, net::UnixStream};

pub fn effective_uid() -> u32 {
    // SAFETY: geteuid takes no arguments and accesses no Rust memory.
    unsafe { libc::geteuid() }
}

pub fn is_terminal(fd: BorrowedFd<'_>) -> bool {
    // SAFETY: isatty takes a valid open descriptor and accesses no Rust memory.
    unsafe { libc::isatty(fd.as_raw_fd()) == 1 }
}

pub fn default_socket() -> PathBuf {
    if let Some(path) = env::var_os("TEATIME_SOCKET") {
        return PathBuf::from(path);
    }
    let directory = env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .map(|path| path.join("teatime"))
        .unwrap_or_else(|| PathBuf::from(format!("/tmp/teatime-{}", effective_uid())));
    directory.join("control.sock")
}

pub fn verify_peer(stream: &UnixStream) -> io::Result<()> {
    if stream.peer_cred()?.uid() != effective_uid() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "peer UID differs from effective UID",
        ));
    }
    Ok(())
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
