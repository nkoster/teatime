use std::{
    env,
    fs::File,
    io,
    os::{
        fd::{AsRawFd, FromRawFd, RawFd},
        unix::{fs::MetadataExt, process::ExitStatusExt},
    },
    path::Path,
    process::{ExitStatus, Stdio},
    ptr,
};

use teatime_protocol::{MAX_CWD, Size};
use teatime_unix::{PollFile, cvt};
use tokio::process::{Child, Command};

pub struct Pty {
    pub master: Master,
    pub child: Child,
    pub pid: libc::pid_t,
}

impl Pty {
    // Call on the blocking pool with the server's spawn lock held.
    pub fn spawn(size: Size, directory: Option<File>) -> io::Result<Self> {
        let directory =
            directory.filter(|file| file.metadata().is_ok_and(|meta| meta.nlink() != 0));
        let (master, slave) = open(size)?;
        let master = Master(PollFile::new(master)?);
        // In-process lifecycle tests must not start a developer's login shell.
        let shell = env::var_os("SHELL")
            .filter(|_| !cfg!(test))
            .filter(|path| Path::new(path).is_absolute())
            .unwrap_or_else(|| "/bin/sh".into());
        let mut command = Command::new(shell);
        command
            .arg("-i")
            .env("TERM", "xterm-256color")
            .env("COLORTERM", "truecolor")
            .stdin(Stdio::from(slave.try_clone()?))
            .stdout(Stdio::from(slave.try_clone()?))
            .stderr(Stdio::from(slave))
            .kill_on_drop(true);
        // SAFETY: The callback uses only async-signal-safe operations and errno
        // access. The directory descriptor stays open through the callback and
        // fd 0 already belongs to the slave by the time it is invoked.
        unsafe {
            command.pre_exec(move || {
                if let Some(directory) = &directory {
                    // Enter the directory through its open descriptor. If it has
                    // become inaccessible, the child keeps the daemon's cwd.
                    libc::fchdir(directory.as_raw_fd());
                }
                cvt(libc::setsid())?;
                cvt(libc::ioctl(libc::STDIN_FILENO, set_ctty_request(), 0))?;
                reset_signals()?;
                Ok(())
            });
        }
        let child = command.spawn()?;
        let pid = child
            .id()
            .and_then(|id| libc::pid_t::try_from(id).ok())
            .filter(|pid| *pid > 0)
            .ok_or_else(|| io::Error::other("spawned shell has no usable process ID"))?;
        Ok(Self { master, child, pid })
    }

    #[cfg(target_os = "linux")]
    pub fn working_directory(&self) -> Option<File> {
        use std::{fs::OpenOptions, os::unix::fs::OpenOptionsExt};

        // The pane actor owns the child and does not reap it during this lookup.
        // O_PATH preserves directory identity and needs no directory read access.
        OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_PATH | libc::O_DIRECTORY)
            .open(format!("/proc/{}/cwd", self.child.id()?))
            .ok()
    }

    #[cfg(not(target_os = "linux"))]
    pub fn working_directory(&self) -> Option<File> {
        None
    }

    pub fn resize(&self, size: Size) -> io::Result<()> {
        let size = winsize(size);
        // SAFETY: The descriptor is owned by master and size is valid for this ioctl.
        unsafe {
            cvt(libc::ioctl(
                self.master.0.file().as_raw_fd(),
                libc::TIOCSWINSZ,
                &size,
            ))?;
        }
        Ok(())
    }

    pub async fn terminate(&mut self) -> io::Result<ExitStatus> {
        self.signal_termination();
        self.child.wait().await
    }

    fn signal_termination(&mut self) {
        if self.child.id().is_none() {
            return;
        }
        // SAFETY: The master is open and both positive IDs name process groups
        // whose identities we check. An unreaped leader pins its own PID.
        unsafe {
            let foreground = libc::tcgetpgrp(self.master.0.file().as_raw_fd());
            if foreground > 0 && foreground != self.pid && libc::getsid(foreground) == self.pid {
                libc::kill(-foreground, libc::SIGKILL);
            }
            libc::kill(-self.pid, libc::SIGKILL);
        }
        let _ = self.child.start_kill();
    }
}

impl Drop for Pty {
    fn drop(&mut self) {
        self.signal_termination();
    }
}

pub struct Master(PollFile);

impl Master {
    pub async fn read(&self, buffer: &mut [u8]) -> io::Result<usize> {
        pty_io(self.0.read(buffer).await)
    }

    pub fn try_read(&self, buffer: &mut [u8]) -> io::Result<usize> {
        pty_io(self.0.try_read(buffer))
    }

    pub async fn write(&self, bytes: &[u8]) -> io::Result<usize> {
        pty_io(self.0.write(bytes).await)
    }
}

fn pty_io(result: io::Result<usize>) -> io::Result<usize> {
    // Some Unix PTY masters report EIO instead of returning zero after slave closure.
    match result {
        Err(error) if error.raw_os_error() == Some(libc::EIO) => Ok(0),
        result => result,
    }
}

#[cfg(target_os = "linux")]
pub fn working_directory_path(pid: u32) -> String {
    std::fs::read_link(format!("/proc/{pid}/cwd"))
        .ok()
        .map(|path| sanitize_cwd(&path.to_string_lossy()))
        .unwrap_or_default()
}

#[cfg(not(target_os = "linux"))]
pub fn working_directory_path(_pid: u32) -> String {
    String::new()
}

pub(crate) fn sanitize_cwd(raw: &str) -> String {
    let cleaned: String = raw.chars().filter(|ch| !ch.is_control()).collect();
    if cleaned.len() <= MAX_CWD {
        return cleaned;
    }
    const ELLIPSIS: &str = "…";
    let budget = MAX_CWD - ELLIPSIS.len();
    let mut start = cleaned.len() - budget;
    while start < cleaned.len() && !cleaned.is_char_boundary(start) {
        start += 1;
    }
    format!("{ELLIPSIS}{}", &cleaned[start..])
}

pub fn status_code(status: ExitStatus) -> i32 {
    status
        .code()
        .or_else(|| status.signal().map(|signal| 128 + signal))
        .unwrap_or(1)
}

fn winsize(size: Size) -> libc::winsize {
    libc::winsize {
        ws_row: size.rows().get(),
        ws_col: size.cols().get(),
        ws_xpixel: 0,
        ws_ypixel: 0,
    }
}

fn open(size: Size) -> io::Result<(File, File)> {
    let (mut master, mut slave) = (-1, -1);
    let mut size = winsize(size);
    // SAFETY: openpty receives writable outputs, a valid winsize pointer and
    // null optional parameters. After success each returned descriptor is owned
    // exactly once. The server serializes all fork/exec with this allocation.
    let (master, slave) = unsafe {
        cvt(libc::openpty(
            &mut master,
            &mut slave,
            ptr::null_mut(),
            ptr::null_mut(),
            &raw mut size,
        ))?;
        (File::from_raw_fd(master), File::from_raw_fd(slave))
    };
    cloexec(master.as_raw_fd())?;
    cloexec(slave.as_raw_fd())?;
    // SAFETY: The master descriptor is live and both commands use integer arguments.
    unsafe {
        let flags = cvt(libc::fcntl(master.as_raw_fd(), libc::F_GETFL))?;
        cvt(libc::fcntl(
            master.as_raw_fd(),
            libc::F_SETFL,
            flags | libc::O_NONBLOCK,
        ))?;
    }
    Ok((master, slave))
}

fn cloexec(fd: RawFd) -> io::Result<()> {
    // SAFETY: The caller owns a live descriptor and flags match F_SETFD.
    unsafe {
        cvt(libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC))?;
    }
    Ok(())
}

fn reset_signals() -> io::Result<()> {
    // SAFETY: Valid signums are used with initialized writable signal sets.
    unsafe {
        for signal in [
            libc::SIGPIPE,
            libc::SIGCHLD,
            libc::SIGINT,
            libc::SIGQUIT,
            libc::SIGTERM,
            libc::SIGHUP,
            libc::SIGTSTP,
            libc::SIGTTIN,
            libc::SIGTTOU,
        ] {
            let mut action: libc::sigaction = std::mem::zeroed();
            action.sa_sigaction = libc::SIG_DFL;
            cvt(libc::sigemptyset(&mut action.sa_mask))?;
            cvt(libc::sigaction(signal, &action, ptr::null_mut()))?;
        }
        let mut mask = std::mem::zeroed();
        cvt(libc::sigemptyset(&mut mask))?;
        cvt(libc::sigprocmask(libc::SIG_SETMASK, &mask, ptr::null_mut()))?;
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn set_ctty_request() -> libc::c_ulong {
    libc::c_ulong::from(libc::TIOCSCTTY)
}

#[cfg(target_os = "linux")]
fn set_ctty_request() -> libc::Ioctl {
    libc::TIOCSCTTY
}

#[cfg(target_os = "freebsd")]
fn set_ctty_request() -> libc::c_ulong {
    libc::TIOCSCTTY
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_cwd_strips_controls_and_preserves_utf8_tail_within_limit() {
        assert_eq!(sanitize_cwd("/tmp/clean"), "/tmp/clean");
        assert_eq!(sanitize_cwd("/tmp/a\x1b[31mb\nc"), "/tmp/a[31mbc");

        let long_ascii = format!("/{}/project", "a".repeat(MAX_CWD + 40));
        let truncated = sanitize_cwd(&long_ascii);
        assert!(truncated.len() <= MAX_CWD);
        assert!(truncated.starts_with('…'));
        assert!(truncated.ends_with("/project"));

        let long_utf8 = format!("/{}", "界".repeat(MAX_CWD));
        let truncated_utf8 = sanitize_cwd(&long_utf8);
        assert!(truncated_utf8.len() <= MAX_CWD);
        assert!(truncated_utf8.starts_with('…'));
        assert!(truncated_utf8.chars().all(|ch| !ch.is_control()));
    }
}
