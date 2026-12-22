use std::{
    fs::{File, OpenOptions},
    io::{self, Write},
    mem::MaybeUninit,
    os::{
        fd::{AsFd, AsRawFd},
        unix::fs::OpenOptionsExt,
    },
};

use teatime_protocol::{RESET_ANSI_MODES, Size};
use teatime_unix::{PollFile, cvt, terminal_size};

pub struct Tty {
    pub file: PollFile,
    saved: Option<libc::termios>,
    alternate: bool,
}

fn open_terminal() -> io::Result<File> {
    let mut options = OpenOptions::new();
    options
        .read(true)
        .write(true)
        .custom_flags(libc::O_NONBLOCK | libc::O_NOCTTY);
    // Darwin's /dev/tty proxy does not provide the underlying TTY's kqueue
    // filters. Reopen the device so O_NONBLOCK stays private to this client.
    #[cfg(target_os = "macos")]
    for fd in [libc::STDIN_FILENO, libc::STDOUT_FILENO, libc::STDERR_FILENO] {
        use std::{ffi::OsStr, os::unix::ffi::OsStrExt};

        // SAFETY: tcgetpgrp only queries the descriptor and rejects redirected streams.
        if unsafe { libc::tcgetpgrp(fd) } == -1 {
            continue;
        }
        let mut path = [0u8; libc::PATH_MAX as usize];
        // SAFETY: ttyname_r writes at most path.len() bytes, including the NUL.
        if unsafe { libc::ttyname_r(fd, path.as_mut_ptr().cast(), path.len()) } != 0 {
            continue;
        }
        let Ok(name) = std::ffi::CStr::from_bytes_until_nul(&path) else {
            continue;
        };
        let Ok(file) = options.open(OsStr::from_bytes(name.to_bytes())) else {
            continue;
        };
        // SAFETY: The descriptor is live. Darwin rejects TIOCGPGRP for a
        // terminal other than this process's controlling terminal.
        if unsafe { libc::tcgetpgrp(file.as_raw_fd()) } != -1 {
            return Ok(file);
        }
    }
    options.open("/dev/tty")
}

impl Tty {
    pub fn open() -> io::Result<Self> {
        Ok(Self {
            file: PollFile::new(open_terminal()?)?,
            saved: None,
            alternate: false,
        })
    }

    pub fn size(&self) -> io::Result<Size> {
        terminal_size(self.file.file().as_fd())
    }

    pub async fn enter(&mut self) -> io::Result<()> {
        let fd = self.file.file().as_raw_fd();
        let mut saved = MaybeUninit::uninit();
        // SAFETY: fd is a live TTY and tcgetattr writes the output on success.
        let saved = unsafe {
            cvt(libc::tcgetattr(fd, saved.as_mut_ptr()))?;
            saved.assume_init()
        };
        let mut raw = saved;
        // SAFETY: Both termios objects are initialized and fd is still open.
        unsafe {
            libc::cfmakeraw(&mut raw);
            cvt(libc::tcsetattr(fd, libc::TCSANOW, &raw))?;
        }
        self.saved = Some(saved);
        self.alternate = true;
        self.file.write_all(b"\x1b[?1049h").await
    }

    pub async fn leave(&mut self) -> io::Result<()> {
        let restored = self.restore();
        let display = async {
            if self.alternate {
                // CAN abandons any escape sequence interrupted by a failed draw.
                self.file.write_all(b"\x18").await?;
                self.file.write_all(RESET_ANSI_MODES.as_bytes()).await?;
                self.file.write_all(b"\x1b[?1049l").await?;
                self.alternate = false;
            }
            Ok(())
        }
        .await;
        restored.and(display)
    }

    fn restore(&mut self) -> io::Result<()> {
        while let Some(saved) = &self.saved {
            // SAFETY: The terminal and its original attributes remain live.
            let result = unsafe {
                cvt(libc::tcsetattr(
                    self.file.file().as_raw_fd(),
                    libc::TCSANOW,
                    saved,
                ))
            };
            match result {
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                result => result?,
            };
            self.saved = None;
        }
        Ok(())
    }
}

impl Drop for Tty {
    fn drop(&mut self) {
        let _ = self.restore();
        if self.alternate {
            let _ = self.file.file().write_all(b"\x18");
            let _ = self.file.file().write_all(RESET_ANSI_MODES.as_bytes());
            let _ = self.file.file().write_all(b"\x1b[?1049l");
        }
    }
}
