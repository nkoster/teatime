use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Seek, SeekFrom, Write},
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::{AtomicU32, Ordering},
    time::Duration,
};

use serde::Serialize;
use teatime_protocol::invalid;
use tokio::signal::unix::{SignalKind, signal};

use crate::storage::private_dir;

const MAX_LOG_TAIL_BYTES: u64 = 2 * 1024 * 1024;
const FOLLOW_CHUNK: usize = 64 * 1024;
const FOLLOW_POLL: Duration = Duration::from_millis(150);
static TEMP_SERIAL: AtomicU32 = AtomicU32::new(0);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ServiceState {
    Installed,
    Updated,
    AlreadyInstalled,
    Removed,
    NotInstalled,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ServiceReport {
    pub path: PathBuf,
    pub state: ServiceState,
    pub enabled: Option<bool>,
}

pub fn server_log_path(state_dir: &Path) -> PathBuf {
    state_dir.join("logs").join("server.log")
}

#[cfg(test)]
fn tail_file(path: &Path, lines: usize) -> io::Result<String> {
    let (text, _, _) = read_tail_with_position(path, lines)?;
    Ok(text)
}

fn read_tail_with_position(path: &Path, lines: usize) -> io::Result<(String, u64, (u64, u64))> {
    let mut file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(path)?;
    let meta = file.metadata()?;
    if !meta.is_file() {
        return Err(invalid("server log must be a regular file"));
    }
    let len = meta.len();
    let identity = (meta.dev(), meta.ino());
    let start = len.saturating_sub(MAX_LOG_TAIL_BYTES);
    if start > 0 {
        file.seek(SeekFrom::Start(start))?;
    }
    let mut bytes = Vec::new();
    file.take(MAX_LOG_TAIL_BYTES).read_to_end(&mut bytes)?;
    let raw = String::from_utf8_lossy(&bytes);
    let content = if start > 0 {
        // Drop a potentially partial leading line when seeking from the middle of a large file.
        match raw.find('\n') {
            Some(pos) => &raw[pos + 1..],
            None => "",
        }
    } else {
        raw.as_ref()
    };
    let tail = last_lines(content, lines);
    Ok((tail, len, identity))
}

fn last_lines(content: &str, count: usize) -> String {
    if content.is_empty() || count == 0 {
        return String::new();
    }
    let mut collected: Vec<&str> = content.lines().rev().take(count).collect();
    collected.reverse();
    let mut out = collected.join("\n");
    if !out.is_empty() {
        out.push('\n');
    }
    out
}

pub async fn stream_logs(state_dir: &Path, lines: usize, follow: bool) -> io::Result<()> {
    let path = server_log_path(state_dir);
    let (initial, mut offset, mut identity) = match read_tail_with_position(&path, lines) {
        Ok(state) => state,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            if !follow {
                return Err(io::Error::new(
                    io::ErrorKind::NotFound,
                    format!("no server log found at {}", path.display()),
                ));
            }
            (String::new(), 0, (0, 0))
        }
        Err(error) => return Err(error),
    };
    {
        let mut stdout = io::stdout().lock();
        stdout.write_all(initial.as_bytes())?;
        stdout.flush()?;
    }
    if !follow {
        return Ok(());
    }

    let mut interrupt = signal(SignalKind::interrupt())?;
    let mut terminate = signal(SignalKind::terminate())?;
    let mut chunk = vec![0u8; FOLLOW_CHUNK];
    loop {
        tokio::select! {
            _ = interrupt.recv() => return Ok(()),
            _ = terminate.recv() => return Ok(()),
            _ = tokio::time::sleep(FOLLOW_POLL) => {}
        }
        let Ok(mut file) = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NONBLOCK)
            .open(&path)
        else {
            continue;
        };
        let Ok(meta) = file.metadata() else {
            continue;
        };
        if !meta.is_file() {
            continue;
        }
        let current_identity = (meta.dev(), meta.ino());
        let len = meta.len();
        if current_identity != identity || len < offset {
            identity = current_identity;
            offset = 0;
        }
        if len == offset {
            continue;
        }
        file.seek(SeekFrom::Start(offset))?;
        let mut stdout = io::stdout().lock();
        loop {
            match file.read(&mut chunk) {
                Ok(0) => break,
                Ok(n) => {
                    offset = offset.saturating_add(n as u64);
                    stdout.write_all(&chunk[..n])?;
                }
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => break,
                Err(error) => return Err(error),
            }
        }
        stdout.flush()?;
    }
}

pub fn install_service(
    config_home: &Path,
    executable: &Path,
    socket: Option<&Path>,
    enable: bool,
) -> io::Result<ServiceReport> {
    platform::install(config_home, executable, socket, enable)
}

pub fn uninstall_service(config_home: &Path, disable: bool) -> io::Result<ServiceReport> {
    platform::uninstall(config_home, disable)
}

fn write_atomic_text(path: &Path, content: &str, mode: u32) -> io::Result<ServiceState> {
    if let Ok(existing) = fs::read_to_string(path)
        && existing == content
    {
        return Ok(ServiceState::AlreadyInstalled);
    }
    let existed = path.exists();
    let parent = path
        .parent()
        .ok_or_else(|| invalid("service path has no parent directory"))?;
    private_dir(parent)?;
    let (temporary, mut file) = loop {
        let serial = TEMP_SERIAL.fetch_add(1, Ordering::Relaxed);
        let temporary = parent.join(format!(".teatime-svc-{}-{serial}.tmp", std::process::id()));
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(mode)
            .open(&temporary)
        {
            Ok(file) => break (temporary, file),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    };
    let result = (|| {
        file.write_all(content.as_bytes())?;
        file.sync_all()?;
        drop(file);
        fs::rename(&temporary, path)?;
        File::open(parent)?.sync_all()
    })();
    if result.is_err() {
        let _ = fs::remove_file(temporary);
    }
    result?;
    Ok(if existed {
        ServiceState::Updated
    } else {
        ServiceState::Installed
    })
}

#[cfg(target_os = "linux")]
mod platform {
    use super::*;

    const UNIT_NAME: &str = "teatime.service";

    pub fn install(
        config_home: &Path,
        executable: &Path,
        socket: Option<&Path>,
        enable: bool,
    ) -> io::Result<ServiceReport> {
        let path = config_home.join("systemd").join("user").join(UNIT_NAME);
        let content = render_unit(executable, socket)?;
        let state = write_atomic_text(&path, &content, 0o644)?;
        if enable {
            run_systemctl(&["--user", "daemon-reload"])?;
            run_systemctl(&["--user", "enable", "--now", UNIT_NAME])?;
        }
        Ok(ServiceReport {
            path,
            state,
            enabled: Some(enable),
        })
    }

    pub fn uninstall(config_home: &Path, disable: bool) -> io::Result<ServiceReport> {
        let path = config_home.join("systemd").join("user").join(UNIT_NAME);
        if disable {
            // Best-effort disable if the unit is currently active/enabled.
            let _ = run_systemctl(&["--user", "disable", "--now", UNIT_NAME]);
        }
        let state = match fs::remove_file(&path) {
            Ok(()) => ServiceState::Removed,
            Err(error) if error.kind() == io::ErrorKind::NotFound => ServiceState::NotInstalled,
            Err(error) => return Err(error),
        };
        if disable && state == ServiceState::Removed {
            let _ = run_systemctl(&["--user", "daemon-reload"]);
        }
        Ok(ServiceReport {
            path,
            state,
            enabled: Some(false),
        })
    }

    pub fn render_unit(executable: &Path, socket: Option<&Path>) -> io::Result<String> {
        let exe = systemd_escape(executable)?;
        let mut exec_start = format!("{exe} server run");
        if let Some(socket) = socket {
            if !socket.is_absolute() {
                return Err(invalid("service socket path must be absolute"));
            }
            let escaped = systemd_escape(socket)?;
            exec_start.push_str(" --socket ");
            exec_start.push_str(&escaped);
        }
        Ok(format!(
            "[Unit]\n\
             Description=Teatime persistent terminal session server\n\
             After=default.target\n\
             \n\
             [Service]\n\
             Type=simple\n\
             ExecStart={exec_start}\n\
             Restart=on-failure\n\
             RestartSec=2\n\
             \n\
             [Install]\n\
             WantedBy=default.target\n"
        ))
    }

    fn systemd_escape(path: &Path) -> io::Result<String> {
        let text = path
            .to_str()
            .ok_or_else(|| invalid("service path must be valid UTF-8"))?;
        if text.is_empty() || text.chars().any(char::is_control) {
            return Err(invalid("service path contains invalid control characters"));
        }
        let mut out = String::with_capacity(text.len() + 2);
        out.push('"');
        for ch in text.chars() {
            match ch {
                '\\' => out.push_str("\\\\"),
                '"' => out.push_str("\\\""),
                '%' => out.push_str("%%"),
                other => out.push(other),
            }
        }
        out.push('"');
        Ok(out)
    }

    fn run_systemctl(args: &[&str]) -> io::Result<()> {
        let output = Command::new("systemctl").args(args).output().map_err(|e| {
            io::Error::new(
                e.kind(),
                format!("could not invoke systemctl (pass --no-enable to skip): {e}"),
            )
        })?;
        if output.status.success() {
            return Ok(());
        }
        let stderr = String::from_utf8_lossy(&output.stderr);
        Err(io::Error::other(format!(
            "systemctl {} failed: {}",
            args.join(" "),
            stderr.trim()
        )))
    }
}

#[cfg(target_os = "macos")]
mod platform {
    use super::*;

    const LABEL: &str = "io.teatime.server";

    pub fn install(
        _config_home: &Path,
        executable: &Path,
        socket: Option<&Path>,
        enable: bool,
    ) -> io::Result<ServiceReport> {
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .ok_or_else(|| io::Error::other("HOME is not set to an absolute path"))?;
        let path = home
            .join("Library")
            .join("LaunchAgents")
            .join(format!("{LABEL}.plist"));
        let content = render_plist(executable, socket)?;
        let state = write_atomic_text(&path, &content, 0o644)?;
        if enable {
            run_launchctl(&["load", "-w", &path.to_string_lossy()])?;
        }
        Ok(ServiceReport {
            path,
            state,
            enabled: Some(enable),
        })
    }

    pub fn uninstall(_config_home: &Path, disable: bool) -> io::Result<ServiceReport> {
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .ok_or_else(|| io::Error::other("HOME is not set to an absolute path"))?;
        let path = home
            .join("Library")
            .join("LaunchAgents")
            .join(format!("{LABEL}.plist"));
        if disable && path.exists() {
            let _ = run_launchctl(&["unload", "-w", &path.to_string_lossy()]);
        }
        let state = match fs::remove_file(&path) {
            Ok(()) => ServiceState::Removed,
            Err(error) if error.kind() == io::ErrorKind::NotFound => ServiceState::NotInstalled,
            Err(error) => return Err(error),
        };
        Ok(ServiceReport {
            path,
            state,
            enabled: Some(false),
        })
    }

    fn render_plist(executable: &Path, socket: Option<&Path>) -> io::Result<String> {
        let mut args = vec![
            xml_escape(executable)?,
            "server".to_owned(),
            "run".to_owned(),
        ];
        if let Some(socket) = socket {
            if !socket.is_absolute() {
                return Err(invalid("service socket path must be absolute"));
            }
            args.push("--socket".to_owned());
            args.push(xml_escape(socket)?);
        }
        let entries = args
            .into_iter()
            .map(|a| format!("        <string>{a}</string>"))
            .collect::<Vec<_>>()
            .join("\n");
        Ok(format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
             <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
             <plist version=\"1.0\">\n\
             <dict>\n\
                 <key>Label</key>\n\
                 <string>{LABEL}</string>\n\
                 <key>ProgramArguments</key>\n\
                 <array>\n\
             {entries}\n\
                 </array>\n\
                 <key>KeepAlive</key>\n\
                 <true/>\n\
                 <key>RunAtLoad</key>\n\
                 <true/>\n\
             </dict>\n\
             </plist>\n"
        ))
    }

    fn xml_escape(path: &Path) -> io::Result<String> {
        let text = path
            .to_str()
            .ok_or_else(|| invalid("service path must be valid UTF-8"))?;
        if text.is_empty() || text.chars().any(char::is_control) {
            return Err(invalid("service path contains invalid control characters"));
        }
        Ok(text
            .replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
            .replace('"', "&quot;"))
    }

    fn run_launchctl(args: &[&str]) -> io::Result<()> {
        let output = Command::new("launchctl").args(args).output()?;
        if output.status.success() {
            return Ok(());
        }
        let stderr = String::from_utf8_lossy(&output.stderr);
        Err(io::Error::other(format!(
            "launchctl {} failed: {}",
            args.join(" "),
            stderr.trim()
        )))
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
mod platform {
    use super::*;

    pub fn install(
        _config_home: &Path,
        _executable: &Path,
        _socket: Option<&Path>,
        _enable: bool,
    ) -> io::Result<ServiceReport> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "automatic service installation is not supported on this platform; run `teatime server run` under your system service manager",
        ))
    }

    pub fn uninstall(_config_home: &Path, _disable: bool) -> io::Result<ServiceReport> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "automatic service removal is not supported on this platform",
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::tests::Temp;

    #[test]
    fn tail_file_returns_requested_trailing_lines() {
        let temp = Temp::new();
        let log = temp.0.join("server.log");
        let mut content = String::new();
        for i in 1..=20 {
            content.push_str(&format!("line-{i:02}\n"));
        }
        fs::write(&log, &content).unwrap();
        assert_eq!(tail_file(&log, 3).unwrap(), "line-18\nline-19\nline-20\n");
        assert_eq!(tail_file(&log, 50).unwrap(), content);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn systemd_unit_install_is_idempotent_and_escapes_paths() {
        let temp = Temp::new();
        let exe = Path::new("/opt/tea%time/bin/teatime");
        let sock = Path::new("/run/user/1000/tea time/control.sock");
        let first = install_service(&temp.0, exe, Some(sock), false).unwrap();
        assert_eq!(first.state, ServiceState::Installed);
        let unit = fs::read_to_string(&first.path).unwrap();
        assert!(unit.contains("ExecStart=\"/opt/tea%%time/bin/teatime\" server run --socket \"/run/user/1000/tea time/control.sock\""));

        let second = install_service(&temp.0, exe, Some(sock), false).unwrap();
        assert_eq!(second.state, ServiceState::AlreadyInstalled);

        let updated = install_service(&temp.0, exe, None, false).unwrap();
        assert_eq!(updated.state, ServiceState::Updated);

        let removed = uninstall_service(&temp.0, false).unwrap();
        assert_eq!(removed.state, ServiceState::Removed);
        assert!(!first.path.exists());

        let missing = uninstall_service(&temp.0, false).unwrap();
        assert_eq!(missing.state, ServiceState::NotInstalled);
    }
}
