use std::{collections::BTreeMap, io, path::Path, sync::Arc, time::Duration};

use teatime_protocol::{
    ANSI_DISPLAY, ErrorCode, FrameReader, Incoming, MAX_SESSIONS, Message, Name, SessionInfo, Size,
    VERSION, invalid, write_frame,
};
use teatime_unix::verify_peer;
use tokio::{
    io::AsyncWrite,
    net::UnixStream,
    signal::unix::{SignalKind, signal},
    sync::{Mutex, mpsc, oneshot, watch},
    task::JoinSet,
    time::{sleep, timeout},
};

use crate::{
    Fault,
    pty::Pty,
    session::{self, Command},
    socket::Socket,
};

const MAX_CONNECTIONS: usize = 32;
const COMMAND_QUEUE: usize = 16;
const DISPLAY_QUEUE: usize = 4;
const IO_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Clone)]
struct Entry {
    pid: u32,
    commands: mpsc::Sender<Command>,
    finished: watch::Receiver<Option<bool>>,
}

#[derive(Default)]
struct Registry {
    sessions: BTreeMap<Name, Entry>,
    tasks: JoinSet<()>,
}

type Shared = Arc<Mutex<Registry>>;

pub async fn serve(path: &Path) -> io::Result<()> {
    let mut interrupt = signal(SignalKind::interrupt())?;
    let mut terminate = signal(SignalKind::terminate())?;
    let mut hangup = signal(SignalKind::hangup())?;
    let socket = Socket::bind(path).await?;
    let registry = Shared::default();
    let (shutdown, _) = watch::channel(false);
    let mut connections = JoinSet::new();
    let mut connection_id = 0u64;
    let mut retry_accept = Box::pin(sleep(Duration::ZERO));
    tracing::info!(socket = %path.display(), "listening");

    loop {
        tokio::select! {
            _ = interrupt.recv() => break,
            _ = terminate.recv() => break,
            _ = hangup.recv() => break,
            Some(result) = connections.join_next(), if !connections.is_empty() => {
                if let Err(error) = result {
                    tracing::error!(%error, "connection task failed");
                }
            }
            result = async {
                retry_accept.as_mut().await;
                socket.listener.accept().await
            } => match result {
                Ok((stream, _)) => {
                    if connections.len() >= MAX_CONNECTIONS {
                        continue;
                    }
                    connection_id += 1;
                    let id = connection_id;
                    let registry = registry.clone();
                    let stopping = shutdown.subscribe();
                    connections.spawn(async move {
                        if let Err(error) = connection(id, stream, registry, stopping).await {
                            tracing::debug!(connection = id, %error, "connection closed");
                        }
                    });
                }
                Err(error) => {
                    tracing::warn!(%error, "socket accept failed");
                    retry_accept.as_mut().reset(tokio::time::Instant::now() + Duration::from_millis(100));
                }
            }
        }
    }

    shutdown.send_replace(true);
    while let Some(result) = connections.join_next().await {
        if let Err(error) = result {
            tracing::error!(%error, "connection task failed during shutdown");
        }
    }
    let mut tasks = std::mem::take(&mut registry.lock().await.tasks);
    let mut failed = false;
    while let Some(result) = tasks.join_next().await {
        if let Err(error) = result {
            tracing::error!(%error, "session task failed during shutdown");
            failed = true;
        }
    }
    if failed {
        return Err(io::Error::other("session task failed during shutdown"));
    }
    tracing::info!("daemon stopped");
    Ok(())
}

async fn create(
    name: Name,
    registry: Shared,
    shutdown: watch::Receiver<bool>,
) -> Result<(), Fault> {
    let mut state = registry.lock().await;
    while let Some(result) = state.tasks.try_join_next() {
        if let Err(error) = result {
            tracing::error!(%error, "session task failed");
        }
    }
    if *shutdown.borrow() {
        return Err(Fault::new(ErrorCode::System, "daemon is shutting down"));
    }
    if state.sessions.contains_key(&name) {
        return Err(Fault::new(ErrorCode::Exists, "session already exists"));
    }
    if state.sessions.len() >= MAX_SESSIONS {
        return Err(Fault::new(ErrorCode::Capacity, "session limit reached"));
    }
    let spawned = tokio::task::spawn_blocking(|| Pty::spawn(Size::DEFAULT)).await;
    let pty = match spawned {
        Ok(Ok(pty)) => pty,
        Ok(Err(error)) => {
            tracing::warn!(session = %name, %error, "PTY shell spawn failed");
            return Err(Fault::new(ErrorCode::System, "could not spawn PTY shell"));
        }
        Err(error) => {
            tracing::error!(session = %name, %error, "PTY spawn task failed");
            return Err(Fault::new(ErrorCode::System, "PTY spawn task failed"));
        }
    };
    let pid = pty.pid as u32;
    let (commands, inbox) = mpsc::channel(COMMAND_QUEUE);
    let (finished, completion) = watch::channel(None);
    state.sessions.insert(
        name.clone(),
        Entry {
            pid,
            commands,
            finished: completion,
        },
    );
    tracing::info!(session = %name, pid, "session created");
    let registry = registry.clone();
    state.tasks.spawn(async move {
        let result = session::run(pty, inbox, shutdown).await;
        match &result {
            Ok(status) => tracing::info!(session = %name, pid, %status, "session exited"),
            Err(error) => tracing::error!(session = %name, pid, %error, "session cleanup failed"),
        }
        registry.lock().await.sessions.remove(&name);
        finished.send_replace(Some(result.is_ok()));
    });
    Ok(())
}

async fn lookup(registry: &Shared, name: &Name) -> Result<Entry, Fault> {
    registry
        .lock()
        .await
        .sessions
        .get(name)
        .cloned()
        .ok_or_else(Fault::gone)
}

async fn send_command(entry: &Entry, command: Command) -> Result<(), Fault> {
    match timeout(IO_TIMEOUT, entry.commands.send(command)).await {
        Ok(Ok(())) => Ok(()),
        Ok(Err(_)) => Err(Fault::gone()),
        Err(_) => Err(Fault::new(
            ErrorCode::Capacity,
            "session command queue is stalled",
        )),
    }
}

async fn kill(registry: &Shared, name: &Name) -> Result<(), Fault> {
    let mut entry = lookup(registry, name).await?;
    // A natural exit may already have closed the command mailbox.
    if let Err(fault) = send_command(&entry, Command::Kill).await
        && fault.code != ErrorCode::Missing
    {
        return Err(fault);
    }
    match timeout(IO_TIMEOUT, entry.finished.wait_for(Option::is_some)).await {
        Ok(Ok(result)) if *result == Some(true) => Ok(()),
        _ => Err(Fault::new(
            ErrorCode::System,
            "could not confirm shell reaping",
        )),
    }
}

async fn send(writer: &mut (impl AsyncWrite + Unpin), message: Message) -> io::Result<()> {
    timeout(IO_TIMEOUT, write_frame(writer, &message)).await?
}

async fn connection(
    id: u64,
    stream: UnixStream,
    registry: Shared,
    mut shutdown: watch::Receiver<bool>,
) -> io::Result<()> {
    verify_peer(&stream)?;
    let (receive, mut writer) = stream.into_split();
    let mut reader = FrameReader::new(receive, Incoming::Requests);

    let hello = tokio::select! {
        _ = shutdown.changed() => return Ok(()),
        message = timeout(IO_TIMEOUT, reader.read()) => message??,
    };
    let Some(hello) = hello else { return Ok(()) };
    let rejection = match hello {
        Message::Hello {
            min,
            max,
            capabilities,
        } if min <= VERSION && max >= VERSION && capabilities & ANSI_DISPLAY != 0 => None,
        Message::Hello { .. } => Some(Fault::new(
            ErrorCode::Incompatible,
            "requires protocol v1 and ANSI display",
        )),
        _ => Some(Fault::new(ErrorCode::Invalid, "expected Hello")),
    };
    if let Some(fault) = rejection {
        return send(&mut writer, fault.message()).await;
    }
    send(
        &mut writer,
        Message::Welcome {
            version: VERSION,
            capabilities: ANSI_DISPLAY,
        },
    )
    .await?;

    let request = tokio::select! {
        _ = shutdown.changed() => return Ok(()),
        message = timeout(IO_TIMEOUT, reader.read()) => message??,
    };
    let Some(request) = request else {
        return Ok(());
    };
    let response = match request {
        Message::New(name) => create(name, registry, shutdown).await.map(|()| Message::Ok),
        Message::List => {
            let state = registry.lock().await;
            Ok(Message::Sessions(
                state
                    .sessions
                    .iter()
                    .map(|(name, entry)| SessionInfo {
                        name: name.clone(),
                        pid: entry.pid,
                    })
                    .collect(),
            ))
        }
        Message::Kill(name) => kill(&registry, &name).await.map(|()| Message::Ok),
        Message::Attach { name, size } => match lookup(&registry, &name).await {
            Ok(entry) => {
                return attach(id, size, entry, &mut reader, &mut writer, shutdown).await;
            }
            Err(fault) => Err(fault),
        },
        _ => Err(Fault::new(
            ErrorCode::Invalid,
            "expected New, List, Attach or Kill",
        )),
    };
    send(&mut writer, response.unwrap_or_else(Fault::message)).await
}

async fn attach(
    id: u64,
    size: Size,
    entry: Entry,
    reader: &mut FrameReader<tokio::net::unix::OwnedReadHalf>,
    writer: &mut tokio::net::unix::OwnedWriteHalf,
    mut shutdown: watch::Receiver<bool>,
) -> io::Result<()> {
    let (events, mut display) = mpsc::channel(DISPLAY_QUEUE);
    let (done, ready) = oneshot::channel();
    if let Err(fault) = send_command(
        &entry,
        Command::Attach {
            id,
            size,
            events,
            done,
        },
    )
    .await
    {
        return send(writer, fault.message()).await;
    }
    match timeout(IO_TIMEOUT, ready).await? {
        Ok(Ok(())) => {}
        Ok(Err(fault)) => return send(writer, fault.message()).await,
        Err(_) => return send(writer, Fault::gone().message()).await,
    }
    // Send the initial snapshot before accepting any attached-mode commands.
    let first = display
        .recv()
        .await
        .ok_or_else(|| invalid("missing snapshot"))?;
    send(writer, first).await?;
    loop {
        tokio::select! {
            _ = shutdown.changed() => return Ok(()),
            event = display.recv() => {
                let Some(event) = event else { return Ok(()) };
                let final_event = matches!(event, Message::Exit(_) | Message::Error { .. });
                send(writer, event).await?;
                if final_event {
                    return Ok(());
                }
            }
            request = reader.read() => {
                let result = match request? {
                    Some(Message::Input(bytes)) => send_command(&entry, Command::Input(id, bytes)).await,
                    Some(Message::Resize(size)) => send_command(&entry, Command::Resize(id, size)).await,
                    Some(Message::Detach) => {
                        let (done, detached) = oneshot::channel();
                        if let Err(fault) = send_command(&entry, Command::Detach(id, done)).await {
                            return send(writer, fault.message()).await;
                        }
                        return match timeout(IO_TIMEOUT, detached).await? {
                            Ok(()) => send(writer, Message::Ok).await,
                            Err(_) => send(writer, Fault::gone().message()).await,
                        };
                    }
                    None => return Ok(()),
                    _ => return send(writer, Fault::new(ErrorCode::Invalid, "expected Input, Resize or Detach").message()).await,
                };
                if let Err(fault) = result {
                    // Once the shell exits, deliver queued output and the Exit frame.
                    if fault.code == ErrorCode::Missing {
                        while let Some(event) = display.recv().await {
                            send(writer, event).await?;
                        }
                        return Ok(());
                    }
                    return send(writer, fault.message()).await;
                }
            }
        }
    }
}
