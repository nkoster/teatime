use std::{
    fmt, fs,
    hash::{BuildHasher, RandomState},
    io,
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};

use teatime_protocol::{
    ANSI_DISPLAY, ErrorCode, FrameReader, HISTORY_STREAM, Incoming, MAX_HISTORY_ROW_BYTES,
    MAX_SCROLLBACK_LINES, MULTI_ATTACH, Message, Name, PaneIdentity, PaneTarget, READ_ONLY,
    RESUME_PANE, SCROLLBACK, SERVER_CONTROL, SESSION_INFO, ServerStatus, SessionDetail,
    SessionInfo, Size, VERSION, invalid, write_frame,
};
use teatime_unix::{default_socket, verify_peer};
use tokio::{
    io::AsyncWriteExt,
    net::UnixStream,
    process::{Child, Command},
    task::JoinHandle,
    time::{Instant, sleep, timeout},
};

use crate::{
    cli::ServerSpec,
    config::{Config, valid_host},
    transport::{Channel, Reader, Ssh, Transport, Writer, safe_diagnostic},
};

pub const IO_TIMEOUT: Duration = Duration::from_secs(8);
const MAX_LOG_BYTES: u64 = 4 * 1024 * 1024;
const STDERR_GRACE: Duration = Duration::from_millis(250);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    Local(PathBuf),
    Ssh(String),
    Tailscale(String),
}

impl Target {
    pub fn resolve(spec: Option<&ServerSpec>, config: &Config) -> io::Result<Self> {
        match spec {
            None => Ok(Self::Local(default_local_socket(config))),
            Some(ServerSpec::Socket(path)) => {
                if !path.is_absolute() {
                    return Err(invalid("socket path must be absolute"));
                }
                Ok(Self::Local(path.clone()))
            }
            Some(ServerSpec::Server(raw)) => Self::resolve_server_str(raw, config),
        }
    }

    pub fn resolve_server_str(raw: &str, config: &Config) -> io::Result<Self> {
        if let Some(socket) = raw.strip_prefix("unix://") {
            let path = PathBuf::from(socket);
            if !path.is_absolute() {
                return Err(invalid("unix:// server address must use an absolute path"));
            }
            return Ok(Self::Local(path));
        }
        if raw.starts_with("ssh://") || raw.starts_with("tailscale://") {
            if !crate::config::valid_remote_endpoint(raw) {
                return Err(invalid("invalid remote destination"));
            }
            return Ok(Self::remote(raw));
        }
        if raw.starts_with('/') {
            return Ok(Self::Local(PathBuf::from(raw)));
        }
        if raw == "local" {
            return Ok(Self::Local(default_local_socket(config)));
        }
        if let Some(remote) = config.remote_hosts.iter().find(|r| r.label == raw) {
            return Ok(Self::remote(&remote.host));
        }
        if valid_host(raw) {
            return Ok(Self::Ssh(raw.to_owned()));
        }
        Err(invalid(
            "invalid server target; use a label, absolute socket path, unix://PATH, ssh://HOST, or tailscale://HOST",
        ))
    }

    pub fn remote(endpoint: &str) -> Self {
        if let Some(host) = endpoint.strip_prefix("tailscale://") {
            Self::Tailscale(host.into())
        } else {
            Self::Ssh(endpoint.strip_prefix("ssh://").unwrap_or(endpoint).into())
        }
    }

    pub fn ssh(&self) -> Option<Ssh<'_>> {
        match self {
            Self::Ssh(host) => Some(Ssh {
                host,
                tailscale: false,
            }),
            Self::Tailscale(host) => Some(Ssh {
                host,
                tailscale: true,
            }),
            Self::Local(_) => None,
        }
    }

    pub fn display_address(&self) -> String {
        match self {
            Self::Local(path) => format!("unix://{}", path.display()),
            Self::Ssh(host) => format!("ssh://{host}"),
            Self::Tailscale(host) => format!("tailscale://{host}"),
        }
    }

    pub fn local_path(&self) -> Option<&Path> {
        match self {
            Self::Local(path) => Some(path),
            Self::Ssh(_) | Self::Tailscale(_) => None,
        }
    }
}

pub fn default_local_socket(config: &Config) -> PathBuf {
    std::env::var_os("TEATIME_SOCKET")
        .map(PathBuf::from)
        .or_else(|| config.server.socket.clone())
        .unwrap_or_else(default_socket)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StartOutcome {
    AlreadyRunning,
    Started,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SessionListing {
    Detailed(Vec<SessionDetail>),
    Legacy(Vec<SessionInfo>),
}

impl SessionListing {
    #[cfg(feature = "gui")]
    pub fn is_empty(&self) -> bool {
        match self {
            Self::Detailed(entries) => entries.is_empty(),
            Self::Legacy(entries) => entries.is_empty(),
        }
    }
}

pub struct Client {
    pub reader: FrameReader<Reader>,
    writer: Writer,
    timeout: Duration,
    negotiated: u32,
    _proxy: Option<Child>,
    stderr: Option<JoinHandle<String>>,
}

impl Client {
    pub async fn connect_with_timeout(
        target: &Target,
        capabilities: u32,
        io_timeout: Duration,
    ) -> io::Result<Self> {
        Self::connect_negotiated(target, capabilities, 0, io_timeout).await
    }

    pub async fn connect_negotiated(
        target: &Target,
        required: u32,
        optional: u32,
        io_timeout: Duration,
    ) -> io::Result<Self> {
        let channel = match target {
            Target::Local(path) => path.as_path().open(io_timeout).await?,
            Target::Ssh(_) | Target::Tailscale(_) => {
                target
                    .ssh()
                    .ok_or_else(|| invalid("expected an SSH destination"))?
                    .open(io_timeout)
                    .await?
            }
        };
        Self::handshake(channel, required, optional, io_timeout).await
    }

    pub async fn connect_agent(
        path: &Path,
        owner_uid: u32,
        io_timeout: Duration,
    ) -> io::Result<Self> {
        Self::connect_pinned(
            path,
            owner_uid,
            ANSI_DISPLAY | teatime_protocol::AGENT_IO,
            0,
            io_timeout,
        )
        .await
    }

    pub async fn connect_pinned(
        path: &Path,
        owner_uid: u32,
        required: u32,
        optional: u32,
        io_timeout: Duration,
    ) -> io::Result<Self> {
        let stream = timeout(io_timeout, UnixStream::connect(path)).await??;
        if stream.peer_cred()?.uid() != owner_uid {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "unexpected socket owner UID",
            ));
        }
        Self::handshake(Channel::local(stream), required, optional, io_timeout).await
    }

    async fn handshake(
        channel: Channel,
        required: u32,
        optional: u32,
        io_timeout: Duration,
    ) -> io::Result<Self> {
        let advertised = required | optional;
        let Channel {
            reader,
            writer,
            child,
            stderr,
        } = channel;
        let mut client = Self {
            reader: FrameReader::new(reader, Incoming::Responses),
            writer,
            timeout: io_timeout,
            negotiated: 0,
            _proxy: child,
            stderr,
        };
        let handshake = async {
            client
                .send(Message::Hello {
                    min: VERSION,
                    max: VERSION,
                    capabilities: advertised,
                })
                .await?;
            match client.receive().await? {
                Message::Welcome {
                    version: VERSION,
                    capabilities,
                } if capabilities & required == required => {
                    client.negotiated = advertised & capabilities;
                    client.reader.set_capabilities(client.negotiated);
                    Ok(())
                }
                Message::Welcome {
                    version: VERSION,
                    capabilities,
                } if required & RESUME_PANE != 0 && capabilities & RESUME_PANE == 0 => {
                    Err(incompatible_daemon())
                }
                _ if required & READ_ONLY != 0 => Err(io::Error::new(
                    io::ErrorKind::Unsupported,
                    "daemon does not support read-only viewing",
                )),
                _ => Err(invalid(
                    "daemon did not negotiate the requested protocol capabilities",
                )),
            }
        }
        .await;
        if let Err(error) = handshake {
            return Err(client.enrich_error(error).await);
        }
        Ok(client)
    }

    pub fn supports(&self, capability: u32) -> bool {
        self.negotiated & capability == capability
    }

    pub async fn list_sessions(&mut self) -> io::Result<SessionListing> {
        if self.supports(SESSION_INFO) {
            self.send(Message::ListDetails).await?;
            match self.receive().await? {
                Message::SessionDetails(entries) => Ok(SessionListing::Detailed(entries)),
                _ => Err(invalid("unexpected daemon response")),
            }
        } else {
            self.send(Message::List).await?;
            match self.receive().await? {
                Message::Sessions(entries) => Ok(SessionListing::Legacy(entries)),
                _ => Err(invalid("unexpected daemon response")),
            }
        }
    }

    #[cfg_attr(not(feature = "gui"), allow(dead_code))]
    pub async fn list_with_timeout(
        target: &Target,
        io_timeout: Duration,
    ) -> io::Result<SessionListing> {
        let mut client =
            Self::connect_negotiated(target, ANSI_DISPLAY, SESSION_INFO, io_timeout).await?;
        client.list_sessions().await
    }

    /// Assemble the full range before exposing any rows. Only legacy daemons
    /// need another connection and a fresh relative query for each slice.
    pub async fn read_scrollback(
        mut self,
        server: &Target,
        target: PaneTarget,
        offset: u32,
        mut limit: u16,
    ) -> io::Result<(u32, u32, Vec<String>)> {
        let streaming = self.supports(HISTORY_STREAM);
        let mut next = offset;
        let mut total = None;
        let mut rows = Vec::new();
        loop {
            if total.is_none() || !streaming {
                self.send(Message::ScrollbackQuery {
                    target: target.clone(),
                    offset: next,
                    limit,
                })
                .await?;
            }
            let Message::ScrollbackSlice {
                total_lines,
                offset: actual,
                rows: page,
            } = self.receive().await?
            else {
                return Err(invalid("unexpected scrollback response"));
            };
            if total.is_some_and(|previous| previous != total_lines) {
                return Err(invalid("scrollback changed during history retrieval"));
            }
            let count =
                u16::try_from(page.len()).map_err(|_| invalid("too many scrollback rows"))?;
            if total_lines > MAX_SCROLLBACK_LINES
                || actual != next.min(total_lines)
                || count > limit
                || (streaming && page.iter().any(|row| row.len() > MAX_HISTORY_ROW_BYTES))
                || u32::from(count) > total_lines - actual
                || (count == 0 && actual < total_lines)
            {
                return Err(invalid("invalid scrollback range"));
            }
            // Pages arrive newest first, but each page is in display order.
            rows.extend(page.into_iter().rev());
            next = actual + u32::from(count);
            limit -= count;
            if limit == 0 || next == total_lines {
                rows.reverse();
                return Ok((total_lines, offset.min(total_lines), rows));
            }
            total = Some(total_lines);
            if !streaming {
                let timeout = self.timeout;
                drop(self);
                self = Self::connect_negotiated(
                    server,
                    ANSI_DISPLAY | SCROLLBACK,
                    teatime_protocol::EXTENDED_SGR,
                    timeout,
                )
                .await?;
            }
        }
    }

    /// Connects directly first (avoiding spurious probe connections) and only starts
    /// a missing local daemon if `auto_start` is enabled and the local socket is down.
    pub async fn connect_auto(
        target: &Target,
        capabilities: u32,
        io_timeout: Duration,
        state_dir: Option<&Path>,
        auto_start: bool,
    ) -> io::Result<Self> {
        Self::connect_auto_negotiated(target, capabilities, 0, io_timeout, state_dir, auto_start)
            .await
    }

    pub async fn connect_auto_negotiated(
        target: &Target,
        required: u32,
        optional: u32,
        io_timeout: Duration,
        state_dir: Option<&Path>,
        auto_start: bool,
    ) -> io::Result<Self> {
        match Self::connect_negotiated(target, required, optional, io_timeout).await {
            Ok(client) => Ok(client),
            Err(error)
                if auto_start
                    && matches!(
                        error.kind(),
                        io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
                    ) =>
            {
                if let (Target::Local(path), Some(state)) = (target, state_dir) {
                    tracing::debug!(socket = %path.display(), "starting local daemon on demand");
                    start_local_with_timeout(path, state, true, io_timeout).await?;
                    Self::connect_negotiated(target, required, optional, io_timeout).await
                } else {
                    Err(error)
                }
            }
            Err(error) => Err(error),
        }
    }

    pub async fn attach(&mut self, target: &AttachTarget, requested: Size) -> io::Result<Snapshot> {
        if !self.supports(RESUME_PANE) {
            return Err(incompatible_daemon());
        }
        let view = self.supports(READ_ONLY);
        let request = match target {
            AttachTarget::Session(name) if view => Message::View(PaneTarget::Session(name.clone())),
            AttachTarget::Pane(id) if view => Message::View(PaneTarget::Pane(*id)),
            AttachTarget::Resume(identity) if view => Message::ResumeView(*identity),
            AttachTarget::Session(name) => Message::Attach {
                name: name.clone(),
                size: requested,
            },
            AttachTarget::Pane(pane_id) => Message::AttachPane {
                pane_id: *pane_id,
                size: requested,
            },
            AttachTarget::Resume(identity) => Message::ResumePane {
                identity: *identity,
                size: requested,
            },
        };
        self.send(request).await?;
        let Message::AttachedIdentity(identity) = self.receive().await? else {
            return Err(invalid("expected attached pane identity"));
        };
        match target {
            AttachTarget::Resume(original) if *original != identity => {
                return Err(unverified_pane());
            }
            AttachTarget::Pane(expected) if *expected != identity.pane_id => {
                return Err(invalid("unexpected attached pane ID"));
            }
            _ => {}
        }
        match self.receive().await? {
            Message::Snapshot { seq: 0, size, ansi }
                if view
                    || size == requested
                    || (self.supports(MULTI_ATTACH)
                        && size.rows() <= requested.rows()
                        && size.cols() <= requested.cols()) =>
            {
                Ok(Snapshot {
                    requested,
                    size,
                    ansi,
                    identity,
                })
            }
            _ => Err(invalid(
                "expected initial terminal snapshot at the requested size",
            )),
        }
    }

    pub fn timeout(&self) -> Duration {
        self.timeout
    }

    pub async fn send(&mut self, message: Message) -> io::Result<()> {
        timeout(self.timeout, write_frame(&mut self.writer, &message)).await?
    }

    pub async fn reply(&mut self) -> io::Result<Option<Message>> {
        timeout(self.timeout, self.reader.read()).await?
    }

    pub async fn receive(&mut self) -> io::Result<Message> {
        match self.reply().await.and_then(require_response) {
            Ok(message) => Ok(message),
            Err(error) => Err(self.enrich_error(error).await),
        }
    }

    #[cfg_attr(not(feature = "gui"), allow(dead_code))]
    pub async fn request(target: &Target, message: Message) -> io::Result<Message> {
        Self::request_with_timeout(target, message, IO_TIMEOUT).await
    }

    pub async fn request_with_timeout(
        target: &Target,
        message: Message,
        io_timeout: Duration,
    ) -> io::Result<Message> {
        let mut client = Self::connect_with_timeout(target, ANSI_DISPLAY, io_timeout).await?;
        client.send(message).await?;
        client.receive().await
    }

    async fn enrich_error(&mut self, error: io::Error) -> io::Error {
        if daemon_error_code(&error).is_some() {
            return error;
        }
        let Some(mut handle) = self.stderr.take() else {
            return error;
        };
        if let Ok(Ok(detail)) = timeout(STDERR_GRACE, &mut handle).await {
            let trimmed = detail.trim();
            if !trimmed.is_empty() {
                let kind = if [
                    "Permission denied",
                    "Host key verification failed",
                    "REMOTE HOST IDENTIFICATION HAS CHANGED",
                ]
                .iter()
                .any(|message| trimmed.contains(message))
                {
                    io::ErrorKind::PermissionDenied
                } else {
                    error.kind()
                };
                return io::Error::new(kind, format!("{error} (ssh: {trimmed})"));
            }
        }
        handle.abort();
        error
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        if let Some(stderr) = self.stderr.take() {
            stderr.abort();
        }
    }
}

#[derive(Debug)]
struct DaemonError {
    code: ErrorCode,
    detail: String,
}

impl fmt::Display for DaemonError {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.write_str(&self.detail)
    }
}

impl std::error::Error for DaemonError {}

pub(crate) fn daemon_error_code(error: &io::Error) -> Option<ErrorCode> {
    error
        .get_ref()
        .and_then(|inner| inner.downcast_ref::<DaemonError>())
        .map(|error| error.code)
}

#[derive(Clone)]
pub enum AttachTarget {
    Session(Name),
    Pane(u32),
    Resume(PaneIdentity),
}

pub struct Snapshot {
    pub identity: PaneIdentity,
    pub requested: Size,
    pub size: Size,
    pub ansi: String,
}

fn incompatible_daemon() -> io::Error {
    io::Error::new(
        io::ErrorKind::Unsupported,
        "daemon lacks RESUME_PANE. Upgrade the running Teatime daemon to attach",
    )
}

fn unverified_pane() -> io::Error {
    invalid("cannot verify the original pane. Please select a session or pane again")
}

pub struct Reconnect {
    pub owner_uid: Option<u32>,
    identity: PaneIdentity,
    deadline: Instant,
    delay: Duration,
    jitter: RandomState,
    attempt: u32,
}

impl Reconnect {
    pub fn new(identity: PaneIdentity) -> Self {
        Self {
            identity,
            owner_uid: None,
            deadline: Instant::now() + Duration::from_secs(60),
            delay: Duration::from_millis(250),
            jitter: RandomState::new(),
            attempt: 0,
        }
    }

    // Only transport loss and an attachment that is still being released are retryable.
    // Malformed data and protocol/authorization refusals remain terminal errors.
    pub fn transport_lost(error: &io::Error) -> bool {
        matches!(
            error.kind(),
            io::ErrorKind::UnexpectedEof
                | io::ErrorKind::BrokenPipe
                | io::ErrorKind::ConnectionReset
                | io::ErrorKind::ConnectionAborted
                | io::ErrorKind::ConnectionRefused
                | io::ErrorKind::NotConnected
                | io::ErrorKind::TimedOut
                | io::ErrorKind::NetworkUnreachable
                | io::ErrorKind::HostUnreachable
        )
    }

    pub async fn attach(
        &mut self,
        target: &Target,
        size: impl Fn() -> io::Result<Size>,
        required: u32,
        optional: u32,
        io_timeout: Duration,
    ) -> io::Result<(Client, Snapshot)> {
        let attempts = async {
            loop {
                self.attempt += 1;
                let jitter = self.jitter.hash_one(self.attempt) % 125;
                sleep(self.delay + Duration::from_millis(jitter)).await;
                self.delay = (self.delay * 2).min(Duration::from_secs(3));
                let attempt = async {
                    let mut client = if let Some(uid) = self.owner_uid {
                        let path = target
                            .local_path()
                            .ok_or_else(|| invalid("expected local viewer socket"))?;
                        Client::connect_pinned(path, uid, required, optional, io_timeout).await?
                    } else {
                        Client::connect_negotiated(target, required, optional, io_timeout).await?
                    };
                    let snapshot = client
                        .attach(&AttachTarget::Resume(self.identity), size()?)
                        .await?;
                    Ok((client, snapshot))
                }
                .await;
                match attempt {
                    Err(ref error)
                        if Self::transport_lost(error)
                            || matches!(
                                daemon_error_code(error),
                                Some(ErrorCode::Attached | ErrorCode::Capacity)
                            ) => {}
                    Err(error) if daemon_error_code(&error) == Some(ErrorCode::Missing) => {
                        return Err(unverified_pane());
                    }
                    result => return result,
                }
            }
        };
        tokio::time::timeout_at(self.deadline, attempts)
            .await
            .map_err(|_| {
                io::Error::new(
                    io::ErrorKind::TimedOut,
                    "remote session reconnect timed out",
                )
            })?
    }
}

pub fn require_response(message: Option<Message>) -> io::Result<Message> {
    match message {
        Some(Message::Error { code, detail }) => Err(io::Error::other(DaemonError {
            code,
            detail: safe_diagnostic(&detail),
        })),
        Some(message) => Ok(message),
        None => Err(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "disconnected from daemon",
        )),
    }
}

pub async fn query_status(
    target: &Target,
    io_timeout: Duration,
) -> io::Result<Option<ServerStatus>> {
    let mut client =
        match Client::connect_with_timeout(target, ANSI_DISPLAY | SERVER_CONTROL, io_timeout).await
        {
            Ok(client) => client,
            Err(error)
                if matches!(target, Target::Local(_))
                    && matches!(
                        error.kind(),
                        io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
                    ) =>
            {
                return Ok(None);
            }
            Err(error) => return Err(error),
        };
    client.send(Message::Status).await?;
    match client.receive().await? {
        Message::ServerStatus(status) => Ok(Some(status)),
        _ => Err(invalid("unexpected daemon status response")),
    }
}

pub async fn request_shutdown(target: &Target, io_timeout: Duration) -> io::Result<()> {
    let mut client =
        match Client::connect_with_timeout(target, ANSI_DISPLAY | SERVER_CONTROL, io_timeout).await
        {
            Ok(client) => client,
            Err(error)
                if matches!(target, Target::Local(_))
                    && matches!(
                        error.kind(),
                        io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
                    ) =>
            {
                return Err(io::Error::new(
                    io::ErrorKind::NotFound,
                    "server is not running",
                ));
            }
            Err(error) => return Err(error),
        };
    client.send(Message::Shutdown).await?;
    match client.receive().await? {
        Message::Ok => {}
        _ => return Err(invalid("unexpected shutdown response")),
    }
    match target {
        Target::Local(path) => {
            drop(client);
            // The daemon removes its socket after joining connections and reaping shells.
            // A new connection can be reset while the listener closes.
            timeout(io_timeout, async {
                while tokio::fs::try_exists(path).await? {
                    sleep(Duration::from_millis(25)).await;
                }
                Ok::<(), io::Error>(())
            })
            .await
            .map_err(|_| {
                io::Error::new(
                    io::ErrorKind::TimedOut,
                    "server did not finish shutting down before timeout",
                )
            })??;
        }
        Target::Ssh(_) | Target::Tailscale(_) => {
            // Wait for the remote proxy stream to close once the remote daemon stops.
            let _ = timeout(io_timeout, client.reader.read()).await;
        }
    }
    Ok(())
}

pub async fn start_local_with_timeout(
    path: &Path,
    state: &Path,
    auto_start: bool,
    io_timeout: Duration,
) -> io::Result<StartOutcome> {
    start_local_configured(path, state, auto_start, io_timeout, None).await
}

pub async fn start_local_configured(
    path: &Path,
    state: &Path,
    auto_start: bool,
    io_timeout: Duration,
    scrollback: Option<u32>,
) -> io::Result<StartOutcome> {
    if available(path).await? {
        return Ok(StartOutcome::AlreadyRunning);
    }
    if !auto_start {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "local Teatime server is not running",
        ));
    }
    let logs = state.join("logs");
    crate::storage::private_dir(&logs)?;
    let log_path = logs.join("server.log");
    rotate_log_if_oversized(&log_path);
    use std::os::unix::fs::OpenOptionsExt as _;
    let log = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(&log_path)?;
    if !log.metadata()?.is_file() {
        return Err(invalid("server log must be a regular file"));
    }
    let mut command = Command::new(std::env::current_exe()?);
    command
        .arg("--socket")
        .arg(path)
        .arg("server")
        .arg("run")
        .arg("--color")
        .arg("never");
    if let Some(lines) = scrollback {
        command.arg("--scrollback").arg(lines.to_string());
    }
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(log);
    // SAFETY: setsid is async-signal-safe and makes the daemon independent of the client's TTY.
    unsafe {
        command.pre_exec(|| {
            teatime_unix::cvt(libc::setsid())?;
            Ok(())
        });
    }
    // The existing per-socket lease elects one daemon when launches race.
    // Tokio reaps the child opportunistically without killing it on handle drop.
    let _daemon = command.spawn()?;
    let wait = io_timeout.min(Duration::from_secs(10));
    timeout(wait, async {
        while !available(path).await? {
            sleep(Duration::from_millis(40)).await;
        }
        Ok::<(), io::Error>(())
    })
    .await
    .map_err(|_| io::Error::other(format!("server did not start; see {}", log_path.display())))??;
    Ok(StartOutcome::Started)
}

fn rotate_log_if_oversized(path: &Path) {
    if let Ok(meta) = fs::symlink_metadata(path)
        && meta.is_file()
        && meta.len() >= MAX_LOG_BYTES
    {
        let mut rotated = path.as_os_str().to_os_string();
        rotated.push(".1");
        let _ = fs::rename(path, rotated);
    }
}

async fn available(path: &Path) -> io::Result<bool> {
    match timeout(Duration::from_secs(2), UnixStream::connect(path)).await? {
        Ok(stream) => {
            verify_peer(&stream)?;
            Ok(true)
        }
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::ConnectionRefused | io::ErrorKind::NotFound
            ) =>
        {
            Ok(false)
        }
        Err(error) => Err(error),
    }
}

pub async fn proxy(path: &Path, io_timeout: Duration) -> io::Result<()> {
    let stream = timeout(io_timeout, UnixStream::connect(path)).await??;
    verify_peer(&stream)?;
    let (mut receive, mut send) = stream.into_split();
    let mut input = tokio::io::stdin();
    let mut output = tokio::io::stdout();
    let inbound = async {
        tokio::io::copy(&mut input, &mut send).await?;
        send.shutdown().await
    };
    let outbound = async {
        tokio::io::copy(&mut receive, &mut output).await?;
        output.flush().await
    };
    tokio::pin!(outbound);
    tokio::select! {
        result = &mut outbound => result,
        result = inbound => { result?; outbound.await }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Remote;

    #[tokio::test]
    async fn resume_never_falls_back_on_downgrade_or_changed_identity() {
        let temp = crate::storage::tests::Temp::new();
        let path = temp.0.join("peer.sock");
        let listener = tokio::net::UnixListener::bind(&path).unwrap();
        let target = Target::Local(path);
        let original = PaneIdentity {
            daemon: [1; 16],
            session: 2,
            pane_id: 3,
        };
        for supported in [false, true] {
            let server = async {
                let (stream, _) = listener.accept().await.unwrap();
                let (reader, mut writer) = stream.into_split();
                let mut requests = FrameReader::new(reader, Incoming::Requests);
                assert!(matches!(requests.read().await.unwrap(),
                    Some(Message::Hello { capabilities, .. }) if capabilities & RESUME_PANE != 0));
                write_frame(
                    &mut writer,
                    &Message::Welcome {
                        version: VERSION,
                        capabilities: ANSI_DISPLAY | if supported { RESUME_PANE } else { 0 },
                    },
                )
                .await
                .unwrap();
                if supported {
                    assert_eq!(
                        requests.read().await.unwrap(),
                        Some(Message::ResumePane {
                            identity: original,
                            size: Size::DEFAULT,
                        })
                    );
                    let replacement = PaneIdentity {
                        daemon: [2; 16],
                        ..original
                    };
                    write_frame(&mut writer, &Message::AttachedIdentity(replacement))
                        .await
                        .unwrap();
                }
                // A downgrade closes after Welcome. A mismatch closes before any input.
                assert_eq!(requests.read().await.unwrap(), None);
            };
            let client = async {
                let result = Reconnect::new(original)
                    .attach(
                        &target,
                        || Ok(Size::DEFAULT),
                        teatime_protocol::ATTACH_CAPABILITIES,
                        0,
                        IO_TIMEOUT,
                    )
                    .await;
                let Err(error) = result else {
                    panic!("resumed unverified pane")
                };
                if supported {
                    assert!(error.to_string().contains("select a session or pane"));
                } else {
                    assert_eq!(error.kind(), io::ErrorKind::Unsupported);
                    assert!(error.to_string().contains("RESUME_PANE"));
                }
            };
            timeout(IO_TIMEOUT, async { tokio::join!(server, client) })
                .await
                .unwrap();
        }
    }

    #[test]
    fn resolves_local_uris_labels_and_ssh_destinations() {
        let mut config = Config::default();
        config.remote_hosts.push(Remote {
            label: "prod".into(),
            host: "ops@prod.example".into(),
        });

        assert_eq!(
            Target::resolve_server_str("unix:///run/user/1000/teatime/control.sock", &config)
                .unwrap(),
            Target::Local(PathBuf::from("/run/user/1000/teatime/control.sock"))
        );
        assert_eq!(
            Target::resolve_server_str("/tmp/custom.sock", &config).unwrap(),
            Target::Local(PathBuf::from("/tmp/custom.sock"))
        );
        assert_eq!(
            Target::resolve_server_str("prod", &config).unwrap(),
            Target::Ssh("ops@prod.example".into())
        );
        assert_eq!(
            Target::resolve_server_str("ssh://alice@box", &config).unwrap(),
            Target::Ssh("alice@box".into())
        );
        assert_eq!(
            Target::resolve_server_str("alice@box", &config).unwrap(),
            Target::Ssh("alice@box".into())
        );
        assert!(Target::resolve_server_str("unix://relative.sock", &config).is_err());
        assert!(Target::resolve_server_str("./relative.sock", &config).is_err());
        assert!(Target::resolve_server_str("ssh://-bad", &config).is_err());
    }
}
