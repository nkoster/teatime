#[cfg(test)]
use std::os::unix::fs::PermissionsExt;
use std::{
    fs, io,
    os::unix::fs::{FileTypeExt, MetadataExt},
    path::{Path, PathBuf},
    time::Duration,
};
#[cfg(any(feature = "gui", test))]
use std::{fs::DirBuilder, os::unix::fs::DirBuilderExt, sync::Arc};

use serde::{Deserialize, Serialize};
use teatime_protocol::invalid;
use teatime_unix::{effective_uid, paths::runtime_dir, verify_peer};
#[cfg(test)]
use tokio::net::UnixListener;
#[cfg(any(feature = "gui", test))]
use tokio::sync::{mpsc, oneshot};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    net::UnixStream,
    time::timeout,
};
#[cfg(feature = "gui")]
use tokio::{
    sync::watch,
    task::{JoinHandle, JoinSet},
};

use crate::action::Action;

const MAX_CONTROL_FRAME: usize = 64 * 1024;
#[cfg(feature = "gui")]
const MAX_CONTROL_CONNECTIONS: usize = 16;
#[cfg(any(feature = "gui", test))]
const CONTROL_IO_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClientInfo {
    pub id: String,
    pub label: Option<String>,
    pub pid: u32,
    pub windows: usize,
    pub socket: PathBuf,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ControlRequest {
    Info,
    Dispatch { action: Action },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ControlResponse {
    Info(ClientInfo),
    Ok,
    Error { detail: String },
}

#[cfg(any(feature = "gui", test))]
pub struct ControlCommand {
    pub action: Action,
    pub reply: oneshot::Sender<Result<(), String>>,
}

#[cfg(any(feature = "gui", test))]
pub struct ClientMeta {
    pub id: String,
    pub label: Option<String>,
    pub windows: std::sync::atomic::AtomicUsize,
    pub socket: PathBuf,
}

pub fn clients_dir() -> PathBuf {
    runtime_dir().join("clients")
}

#[cfg(feature = "gui")]
pub struct ControlServer {
    shutdown: watch::Sender<bool>,
    task: JoinHandle<()>,
    path: PathBuf,
    identity: (u64, u64),
}

#[cfg(feature = "gui")]
impl ControlServer {
    pub fn start(
        runtime: &tokio::runtime::Handle,
        meta: Arc<ClientMeta>,
        commands: mpsc::Sender<ControlCommand>,
        on_wake: Arc<dyn Fn() + Send + Sync>,
    ) -> io::Result<Self> {
        let path = meta.socket.clone();
        let dir = path
            .parent()
            .ok_or_else(|| invalid("client socket needs a parent"))?;
        ensure_private_dir(dir)?;
        // The desktop lease serializes replacement of this endpoint.
        if let Ok(existing) = fs::symlink_metadata(&path)
            && existing.file_type().is_socket()
            && existing.uid() == effective_uid()
        {
            fs::remove_file(&path)?;
        }
        let _guard = runtime.enter();
        let listener = teatime_unix::bind_private_socket(&path)?;
        let stat = fs::symlink_metadata(&path)?;
        let identity = (stat.dev(), stat.ino());
        let (shutdown, mut stopping) = watch::channel(false);
        let task = runtime.spawn(async move {
            let mut conns = JoinSet::new();
            loop {
                tokio::select! {
                    _ = stopping.changed() => break,
                    Some(_) = conns.join_next(), if !conns.is_empty() => {}
                    accepted = listener.accept() => match accepted {
                        Ok((stream, _)) => {
                            if conns.len() >= MAX_CONTROL_CONNECTIONS {
                                continue;
                            }
                            let meta = meta.clone();
                            let commands = commands.clone();
                            let on_wake = on_wake.clone();
                            conns.spawn(async move {
                                let _ = handle_connection(stream, meta, commands, on_wake).await;
                            });
                        }
                        Err(_) => break,
                    }
                }
            }
            while conns.join_next().await.is_some() {}
        });

        Ok(Self {
            shutdown,
            task,
            path,
            identity,
        })
    }
}

#[cfg(feature = "gui")]
impl Drop for ControlServer {
    fn drop(&mut self) {
        self.shutdown.send_replace(true);
        self.task.abort();
        if let Ok(stat) = fs::symlink_metadata(&self.path)
            && (stat.dev(), stat.ino()) == self.identity
        {
            let _ = fs::remove_file(&self.path);
        }
    }
}

#[cfg(any(feature = "gui", test))]
fn ensure_private_dir(dir: &Path) -> io::Result<()> {
    if let Some(parent) = dir.parent() {
        match DirBuilder::new().mode(0o700).create(parent) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
    }
    match DirBuilder::new().mode(0o700).create(dir) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(error),
    }
    let meta = fs::symlink_metadata(dir)?;
    if !meta.is_dir() || meta.uid() != effective_uid() || meta.mode() & 0o077 != 0 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "client control directory must be private and owned by the current UID",
        ));
    }
    Ok(())
}

#[cfg(any(feature = "gui", test))]
async fn handle_connection(
    mut stream: UnixStream,
    meta: Arc<ClientMeta>,
    commands: mpsc::Sender<ControlCommand>,
    on_wake: Arc<dyn Fn() + Send + Sync>,
) -> io::Result<()> {
    verify_peer(&stream)?;
    let request: ControlRequest = timeout(CONTROL_IO_TIMEOUT, read_json(&mut stream)).await??;
    let response = match request {
        ControlRequest::Info => ControlResponse::Info(ClientInfo {
            id: meta.id.clone(),
            label: meta.label.clone(),
            pid: std::process::id(),
            windows: meta.windows.load(std::sync::atomic::Ordering::Relaxed),
            socket: meta.socket.clone(),
        }),
        ControlRequest::Dispatch { action } => match action.validate() {
            Err(error) => ControlResponse::Error {
                detail: error.to_string(),
            },
            Ok(()) => {
                let (reply, done) = oneshot::channel();
                match timeout(
                    CONTROL_IO_TIMEOUT,
                    commands.send(ControlCommand { action, reply }),
                )
                .await
                {
                    Ok(Ok(())) => {
                        on_wake();
                        match timeout(CONTROL_IO_TIMEOUT, done).await {
                            Ok(Ok(Ok(()))) => ControlResponse::Ok,
                            Ok(Ok(Err(detail))) => ControlResponse::Error { detail },
                            _ => ControlResponse::Error {
                                detail: "client did not acknowledge action".into(),
                            },
                        }
                    }
                    _ => ControlResponse::Error {
                        detail: "client control queue is full or closed".into(),
                    },
                }
            }
        },
    };
    timeout(CONTROL_IO_TIMEOUT, write_json(&mut stream, &response)).await?
}

pub async fn list_clients(io_timeout: Duration) -> io::Result<Vec<ClientInfo>> {
    let dir = clients_dir();
    let entries = match fs::read_dir(&dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    let mut clients = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("sock") {
            continue;
        }
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if !meta.file_type().is_socket() || meta.uid() != effective_uid() {
            continue;
        }
        match query_client(&path, io_timeout).await {
            Ok(info) => clients.push(info),
            Err(error)
                if error.kind() == io::ErrorKind::ConnectionRefused
                    && path
                        .file_stem()
                        .and_then(|stem| stem.to_str())
                        .is_some_and(|stem| stem.starts_with("gui-")) =>
            {
                // Older clients used process-specific paths. The current endpoint
                // is cleaned by the desktop lease holder.
                let _ = fs::remove_file(&path);
            }
            Err(_) => {}
        }
    }
    clients.sort_by(|a, b| a.id.cmp(&b.id));
    Ok(clients)
}

pub async fn resolve_client(
    selector: Option<&str>,
    io_timeout: Duration,
) -> io::Result<ClientInfo> {
    let clients = list_clients(io_timeout).await?;
    if clients.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "no running graphical Teatime clients found",
        ));
    }
    match selector {
        Some(sel) => {
            let mut matches: Vec<_> = clients
                .into_iter()
                .filter(|c| c.id == sel || c.label.as_deref() == Some(sel))
                .collect();
            match matches.len() {
                1 => matches
                    .pop()
                    .ok_or_else(|| io::Error::other("missing matched client")),
                0 => Err(io::Error::new(
                    io::ErrorKind::NotFound,
                    format!(
                        "no running client matches '{sel}'; use `teatime clients` to list them"
                    ),
                )),
                _ => Err(invalid(format!(
                    "multiple clients match '{sel}'; specify the unique client ID"
                ))),
            }
        }
        None => {
            let mut clients = clients;
            match clients.len() {
                1 => clients
                    .pop()
                    .ok_or_else(|| io::Error::other("missing client")),
                _ => {
                    let ids = clients
                        .iter()
                        .map(|c| c.id.as_str())
                        .collect::<Vec<_>>()
                        .join(", ");
                    Err(invalid(format!(
                        "multiple clients are running ({ids}); pass -C/--client <ID|LABEL>"
                    )))
                }
            }
        }
    }
}

pub async fn dispatch_to_client(
    client: &ClientInfo,
    action: Action,
    io_timeout: Duration,
) -> io::Result<()> {
    let stream = timeout(io_timeout, UnixStream::connect(&client.socket)).await??;
    dispatch_on_stream(stream, action, io_timeout).await
}

pub async fn dispatch_on_stream(
    mut stream: UnixStream,
    action: Action,
    io_timeout: Duration,
) -> io::Result<()> {
    action.validate()?;
    verify_peer(&stream)?;
    timeout(
        io_timeout,
        write_json(&mut stream, &ControlRequest::Dispatch { action }),
    )
    .await??;
    let response: ControlResponse = timeout(io_timeout, read_json(&mut stream)).await??;
    match response {
        ControlResponse::Ok => Ok(()),
        ControlResponse::Error { detail } => Err(io::Error::other(detail)),
        _ => Err(invalid("unexpected client control response")),
    }
}

async fn query_client(path: &Path, io_timeout: Duration) -> io::Result<ClientInfo> {
    let mut stream = timeout(io_timeout, UnixStream::connect(path)).await??;
    verify_peer(&stream)?;
    timeout(io_timeout, write_json(&mut stream, &ControlRequest::Info)).await??;
    let response: ControlResponse = timeout(io_timeout, read_json(&mut stream)).await??;
    match response {
        ControlResponse::Info(info) => Ok(info),
        ControlResponse::Error { detail } => Err(io::Error::other(detail)),
        _ => Err(invalid("unexpected client info response")),
    }
}

async fn write_json<W: AsyncWrite + Unpin>(
    writer: &mut W,
    value: &impl Serialize,
) -> io::Result<()> {
    let bytes = serde_json::to_vec(value).map_err(io::Error::other)?;
    if bytes.is_empty() || bytes.len() > MAX_CONTROL_FRAME {
        return Err(invalid("control frame exceeds size limit"));
    }
    let len =
        u32::try_from(bytes.len()).map_err(|_| invalid("control frame exceeds size limit"))?;
    writer.write_all(&len.to_be_bytes()).await?;
    writer.write_all(&bytes).await?;
    writer.flush().await
}

async fn read_json<R: AsyncRead + Unpin, T: for<'de> Deserialize<'de>>(
    reader: &mut R,
) -> io::Result<T> {
    let mut header = [0u8; 4];
    reader.read_exact(&mut header).await?;
    let len = usize::try_from(u32::from_be_bytes(header))
        .map_err(|_| invalid("control frame exceeds size limit"))?;
    if !(1..=MAX_CONTROL_FRAME).contains(&len) {
        return Err(invalid("control frame is empty or exceeds size limit"));
    }
    let mut body = vec![0u8; len];
    reader.read_exact(&mut body).await?;
    serde_json::from_slice(&body).map_err(|_| invalid("malformed control JSON"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    #[tokio::test]
    async fn control_server_authenticates_dispatches_and_rejects_oversized_frames() {
        let dir = crate::storage::tests::Temp::new();
        let clients = dir.0.join("clients");
        ensure_private_dir(&clients).unwrap();
        let socket_path = clients.join("test-client.sock");
        let listener = UnixListener::bind(&socket_path).unwrap();
        fs::set_permissions(&socket_path, fs::Permissions::from_mode(0o600)).unwrap();

        let (tx, mut rx) = mpsc::channel(4);
        let meta = Arc::new(ClientMeta {
            id: "test-client".into(),
            label: Some("main-gui".into()),
            windows: AtomicUsize::new(2),
            socket: socket_path.clone(),
        });

        let server = tokio::spawn({
            let meta = meta.clone();
            async move {
                for _ in 0..3 {
                    let (stream, _) = listener.accept().await.unwrap();
                    let _ =
                        handle_connection(stream, meta.clone(), tx.clone(), Arc::new(|| {})).await;
                }
            }
        });

        let handler = tokio::spawn(async move {
            if let Some(cmd) = rx.recv().await {
                assert_eq!(cmd.action, Action::SidebarToggle);
                let _ = cmd.reply.send(Ok(()));
            }
        });

        // 1. Info query succeeds.
        let info = query_client(&socket_path, Duration::from_secs(2))
            .await
            .unwrap();
        assert_eq!(info.id, "test-client");
        assert_eq!(info.label.as_deref(), Some("main-gui"));
        assert_eq!(info.windows, 2);

        // 2. Dispatch succeeds and reaches handler.
        dispatch_to_client(&info, Action::SidebarToggle, Duration::from_secs(2))
            .await
            .unwrap();

        // 3. Oversized prefix is rejected without allocating the body.
        let mut raw = UnixStream::connect(&socket_path).await.unwrap();
        raw.write_all(&((MAX_CONTROL_FRAME as u32) + 1).to_be_bytes())
            .await
            .unwrap();
        let mut buf = [0u8; 1];
        assert_eq!(raw.read(&mut buf).await.unwrap(), 0);

        handler.await.unwrap();
        server.await.unwrap();
    }
}

#[cfg(all(test, feature = "gui", target_os = "linux"))]
mod account_isolation;
