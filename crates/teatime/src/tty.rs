use std::{
    fs::OpenOptions,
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

impl Tty {
    pub fn open() -> io::Result<Self> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(libc::O_NONBLOCK | libc::O_NOCTTY)
            .open("/dev/tty")?;
        Ok(Self {
            file: PollFile::new(file)?,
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
